// SPDX-License-Identifier: GPL-3.0-only

//! A safe reader over libarchive's read handle.

use std::ffi::{CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::time::{Duration, SystemTime};

use super::ffi;
use crate::engine::{Error, Kind};

/// The header of the entry the reader stands on.
#[derive(Debug)]
pub struct Header {
    pub raw: Vec<u8>,
    pub kind: Kind,
    /// Permission bits as stored, type bits stripped.
    pub perm: u32,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    /// For a hard link: the stored name of the entry it links to.
    pub hardlink: Option<Vec<u8>>,
    /// For a symbolic link: the stored target.
    pub symlink: Option<Vec<u8>>,
    pub encrypted: bool,
}

pub struct Reader {
    archive: *mut ffi::archive,
}

impl Reader {
    /// Opens `path` with every format and filter libarchive has. `raw` also accepts a lone
    /// compressed file (`notes.txt.gz`) as an archive of one entry; see `Reader::is_bare`.
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self, Error> {
        let name = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| Error::Io(std::io::ErrorKind::InvalidInput.into()))?;
        // SAFETY: a fresh handle, owned by the Reader from here on and freed in Drop.
        let archive = unsafe { ffi::archive_read_new() };
        if archive.is_null() {
            return Err(Error::Io(std::io::ErrorKind::OutOfMemory.into()));
        }
        let reader = Reader { archive };
        // SAFETY: `archive` is a valid read handle; the strings outlive the calls.
        unsafe {
            ffi::archive_read_support_filter_all(archive);
            ffi::archive_read_support_format_all(archive);
            ffi::archive_read_support_format_raw(archive);
            if let Some(password) = password {
                let password = CString::new(password)
                    .map_err(|_| Error::Io(std::io::ErrorKind::InvalidInput.into()))?;
                reader.check(ffi::archive_read_add_passphrase(archive, password.as_ptr()))?;
            }
            reader.check(ffi::archive_read_open_filename(archive, name.as_ptr(), 64 * 1024))?;
        }
        Ok(reader)
    }

    /// Moves to the next entry; `None` at the end. Whatever data of the previous entry was not
    /// read is skipped by libarchive itself.
    pub fn next(&mut self) -> Result<Option<Header>, Error> {
        let mut entry = ptr::null_mut();
        // SAFETY: valid handle; libarchive owns `entry` until the next call.
        let rc = unsafe { ffi::archive_read_next_header(self.archive, &raw mut entry) };
        if rc == ffi::ARCHIVE_EOF {
            return Ok(None);
        }
        self.check(rc)?;
        // SAFETY: `entry` is valid until the next read call; everything is copied out.
        unsafe {
            let raw = bytes(ffi::archive_entry_pathname(entry)).unwrap_or_default();
            let filetype = ffi::archive_entry_filetype(entry) & ffi::AE_IFMT;
            let symlink = bytes(ffi::archive_entry_symlink(entry));
            let kind = match filetype {
                ffi::AE_IFREG => Kind::File,
                ffi::AE_IFDIR => Kind::Dir,
                ffi::AE_IFLNK => Kind::Symlink(None),
                // Some formats leave the type unset on plain files: zip from tools that wrote
                // no Unix attributes. A trailing slash is how those mark folders.
                0 if raw.ends_with(b"/") => Kind::Dir,
                0 => Kind::File,
                _ => Kind::Other,
            };
            let size = (ffi::archive_entry_size_is_set(entry) != 0)
                .then(|| u64::try_from(ffi::archive_entry_size(entry)).unwrap_or(0));
            let modified = (ffi::archive_entry_mtime_is_set(entry) != 0).then(|| {
                time(
                    ffi::archive_entry_mtime(entry),
                    ffi::archive_entry_mtime_nsec(entry),
                )
            });
            Ok(Some(Header {
                raw,
                kind,
                perm: ffi::archive_entry_perm(entry) & 0o7777,
                size,
                modified,
                hardlink: bytes(ffi::archive_entry_hardlink(entry)),
                symlink,
                encrypted: ffi::archive_entry_is_encrypted(entry) != 0,
            }))
        }
    }

    /// The next block of the current entry's data and its offset in the file, `None` when the
    /// entry is done. Offsets jump over holes of a sparse file.
    pub fn block(&mut self) -> Result<Option<(&[u8], u64)>, Error> {
        let mut buffer = ptr::null();
        let mut size = 0;
        let mut offset = 0i64;
        // SAFETY: valid handle; the block stays valid until the next read call, which needs
        // `&mut self` and so cannot happen while the returned slice is alive.
        let rc = unsafe {
            ffi::archive_read_data_block(self.archive, &raw mut buffer, &raw mut size, &raw mut offset)
        };
        if rc == ffi::ARCHIVE_EOF {
            return Ok(None);
        }
        self.check(rc)?;
        let offset = u64::try_from(offset).unwrap_or(0);
        if size == 0 || buffer.is_null() {
            return Ok(Some((&[], offset)));
        }
        // SAFETY: libarchive hands out `size` readable bytes at `buffer`.
        Ok(Some((unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), size) }, offset)))
    }

    /// Reads the current entry's data to the end and drops it: what testing an archive is.
    pub fn drain(&mut self) -> Result<u64, Error> {
        let mut total = 0;
        while let Some((block, _)) = self.block()? {
            total += block.len() as u64;
        }
        Ok(total)
    }

    /// Bytes of the file read so far: the honest measure of progress for compressed streams,
    /// whose unpacked size is unknown until the end.
    pub fn consumed(&self) -> u64 {
        // SAFETY: valid handle; -1 is the filter nearest the file.
        u64::try_from(unsafe { ffi::archive_filter_bytes(self.archive, -1) }).unwrap_or(0)
    }

    pub fn is_zip(&self) -> bool {
        // SAFETY: valid handle.
        let format = unsafe { ffi::archive_format(self.archive) };
        format & ffi::ARCHIVE_FORMAT_BASE_MASK == ffi::ARCHIVE_FORMAT_ZIP
    }

    /// The container to write a changed copy in: zip, or any tar. `None` for what is only read.
    pub fn container(&self) -> Option<super::write::Container> {
        // SAFETY: valid handle.
        let format = unsafe { ffi::archive_format(self.archive) } & ffi::ARCHIVE_FORMAT_BASE_MASK;
        match format {
            ffi::ARCHIVE_FORMAT_ZIP => Some(super::write::Container::Zip),
            ffi::ARCHIVE_FORMAT_TAR => Some(super::write::Container::Tar),
            _ => None,
        }
    }

    /// The compressor around the container, if this program can write it again.
    pub fn compressor(&self) -> Option<super::write::Compressor> {
        use super::write::Compressor;
        // SAFETY: valid handle; filter 0 is the one nearest the reader.
        let (count, code) = unsafe {
            (
                ffi::archive_filter_count(self.archive),
                ffi::archive_filter_code(self.archive, 0),
            )
        };
        // One filter is the plain file; two is a compressor over it; more is a chain.
        match (count, code) {
            (..=1, _) | (_, ffi::ARCHIVE_FILTER_NONE) => Some(Compressor::None),
            (2, ffi::ARCHIVE_FILTER_GZIP) => Some(Compressor::Gzip),
            (2, ffi::ARCHIVE_FILTER_BZIP2) => Some(Compressor::Bzip2),
            (2, ffi::ARCHIVE_FILTER_XZ) => Some(Compressor::Xz),
            (2, ffi::ARCHIVE_FILTER_ZSTD) => Some(Compressor::Zstd),
            _ => None,
        }
    }

    /// The format and the compressor around it as libarchive names them: `ZIP 2.0
    /// (deflation)`, `GNU tar format, gzip`, or the compressor alone for a lone compressed file.
    pub fn describe(&self) -> String {
        // SAFETY: valid handle; the strings belong to the handle and are copied at once;
        // filter 0 is the one nearest the reader.
        let (format, filter) = unsafe {
            let format = bytes(ffi::archive_format_name(self.archive));
            let filter = if ffi::archive_filter_code(self.archive, 0) == ffi::ARCHIVE_FILTER_NONE {
                None
            } else {
                bytes(ffi::archive_filter_name(self.archive, 0))
            };
            (format, filter)
        };
        let text = |raw: Vec<u8>| String::from_utf8_lossy(&raw).into_owned();
        match (format.map(text), filter.map(text)) {
            (_, Some(filter)) if self.is_bare() => filter,
            (Some(format), Some(filter)) => format!("{format}, {filter}"),
            (Some(format), None) => format,
            (None, Some(filter)) => filter,
            (None, None) => String::new(),
        }
    }

    /// A lone compressed file read through the raw format: one entry, no stored name.
    pub fn is_bare(&self) -> bool {
        // SAFETY: valid handle.
        let format = unsafe { ffi::archive_format(self.archive) };
        format & ffi::ARCHIVE_FORMAT_BASE_MASK == ffi::ARCHIVE_FORMAT_RAW
    }

    /// Whether anything decompresses the stream. The raw format accepts any file at all; with
    /// no filter under it, what it accepted is not an archive.
    pub fn is_compressed(&self) -> bool {
        // SAFETY: valid handle; filter indices run 0..count.
        unsafe {
            let count = ffi::archive_filter_count(self.archive);
            (0..count).any(|n| ffi::archive_filter_code(self.archive, n) != ffi::ARCHIVE_FILTER_NONE)
        }
    }

    fn check(&self, rc: libc::c_int) -> Result<(), Error> {
        if rc >= ffi::ARCHIVE_WARN {
            if rc == ffi::ARCHIVE_WARN {
                tracing::debug!("libarchive: {}", self.message());
            }
            return Ok(());
        }
        Err(classify(&self.message()))
    }

    fn message(&self) -> String {
        // SAFETY: valid handle; the string belongs to the handle and is copied at once.
        unsafe { bytes(ffi::archive_error_string(self.archive)) }
            .map(|text| String::from_utf8_lossy(&text).into_owned())
            .unwrap_or_default()
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: the handle is owned here and freed once.
        unsafe {
            ffi::archive_read_free(self.archive);
        }
    }
}

/// Maps libarchive's explanation to what the window can act on. The texts are libarchive's
/// own and have been stable for years; anything unrecognised stays a damaged archive with the
/// reader's words attached.
pub fn classify(message: &str) -> Error {
    if message.contains("Passphrase required") {
        Error::PasswordRequired
    } else if message.contains("Incorrect passphrase") {
        Error::WrongPassword
    } else if message.contains("Unrecognized archive format") {
        Error::Unsupported
    } else {
        Error::Corrupt(message.to_owned())
    }
}

/// # Safety
/// `text` is null or a valid NUL-terminated string.
unsafe fn bytes(text: *const libc::c_char) -> Option<Vec<u8>> {
    // SAFETY: per the contract above.
    (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_bytes().to_vec())
}

fn time(seconds: libc::time_t, nanos: libc::c_long) -> SystemTime {
    let nanos = u32::try_from(nanos).unwrap_or(0);
    match u64::try_from(seconds) {
        Ok(seconds) => SystemTime::UNIX_EPOCH + Duration::new(seconds, nanos),
        Err(_) => SystemTime::UNIX_EPOCH - Duration::new(seconds.unsigned_abs(), 0),
    }
}

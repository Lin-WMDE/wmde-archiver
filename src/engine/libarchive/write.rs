// SPDX-License-Identifier: GPL-3.0-only

//! A safe writer over libarchive's write handle: zip, and tar under a compressor.

use std::ffi::CString;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use super::ffi;
use super::read::classify;
use crate::engine::{Control, Error};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Container {
    Zip,
    /// POSIX pax, restricted: plain ustar headers unless a name or size needs more.
    Tar,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Compressor {
    None,
    Gzip,
    Bzip2,
    Xz,
    Zstd,
}

pub struct Writer {
    archive: *mut ffi::archive,
    entry: *mut ffi::archive_entry,
}

impl Writer {
    /// Creates `path`. `options` is libarchive's option string (`zip:compression-level=9`,
    /// `hdrcharset=CP866` and the like); `password` encrypts a zip with AES-256.
    pub fn create(
        path: &Path,
        container: Container,
        compressor: Compressor,
        options: &str,
        password: Option<&str>,
    ) -> Result<Self, Error> {
        let name = cstring(path.as_os_str().as_bytes())?;
        // SAFETY: fresh handles, owned by the Writer from here on and freed in Drop.
        let (archive, entry) = unsafe { (ffi::archive_write_new(), ffi::archive_entry_new()) };
        let writer = Writer { archive, entry };
        if archive.is_null() || entry.is_null() {
            return Err(Error::Io(std::io::ErrorKind::OutOfMemory.into()));
        }
        // SAFETY: valid handle; the strings outlive the calls.
        unsafe {
            writer.check(match container {
                Container::Zip => ffi::archive_write_set_format_zip(archive),
                Container::Tar => ffi::archive_write_set_format_pax_restricted(archive),
            })?;
            writer.check(match compressor {
                Compressor::None => ffi::archive_write_add_filter_none(archive),
                Compressor::Gzip => ffi::archive_write_add_filter_gzip(archive),
                Compressor::Bzip2 => ffi::archive_write_add_filter_bzip2(archive),
                Compressor::Xz => ffi::archive_write_add_filter_xz(archive),
                Compressor::Zstd => ffi::archive_write_add_filter_zstd(archive),
            })?;
            let mut options = options.to_owned();
            if let Some(password) = password {
                let password = cstring(password.as_bytes())?;
                writer.check(ffi::archive_write_set_passphrase(archive, password.as_ptr()))?;
                if !options.is_empty() {
                    options.push(',');
                }
                options.push_str("zip:encryption=aes256");
            }
            if !options.is_empty() {
                let options = cstring(options.as_bytes())?;
                writer.check(ffi::archive_write_set_options(archive, options.as_ptr()))?;
            }
            writer.check(ffi::archive_write_open_filename(archive, name.as_ptr()))?;
        }
        Ok(writer)
    }

    pub fn dir(&mut self, name: &str, perm: u32, modified: Option<SystemTime>) -> Result<(), Error> {
        self.header(name, ffi::AE_IFDIR, perm, Some(0), modified, None, None)?;
        self.finish_entry()
    }

    pub fn symlink(&mut self, name: &str, target: &str, modified: Option<SystemTime>) -> Result<(), Error> {
        self.header(name, ffi::AE_IFLNK, 0o777, Some(0), modified, Some(target), None)?;
        self.finish_entry()
    }

    /// Writes a file of `size` bytes read from `data`. `control` is told about every block
    /// and may stop the copy.
    pub fn file(
        &mut self,
        name: &str,
        perm: u32,
        modified: Option<SystemTime>,
        size: u64,
        data: &mut dyn Read,
        control: &Control,
        mut progress: impl FnMut(u64),
    ) -> Result<(), Error> {
        self.header(name, ffi::AE_IFREG, perm, Some(size), modified, None, None)?;
        let mut buffer = vec![0u8; 256 * 1024];
        let mut left = size;
        while left > 0 {
            if control.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let want = usize::try_from(left.min(buffer.len() as u64)).unwrap_or(buffer.len());
            let got = data.read(&mut buffer[..want])?;
            if got == 0 {
                // The file shrank while being read; the header already promised `size` bytes.
                return Err(Error::Io(std::io::ErrorKind::UnexpectedEof.into()));
            }
            self.write_data(&buffer[..got])?;
            left -= got as u64;
            progress(got as u64);
        }
        self.finish_entry()
    }

    /// A hard link to an entry written earlier.
    pub fn hardlink(&mut self, name: &str, target: &str, perm: u32, modified: Option<SystemTime>) -> Result<(), Error> {
        self.header(name, ffi::AE_IFREG, perm, Some(0), modified, None, Some(target))?;
        self.finish_entry()
    }

    /// Starts a file whose data is then handed over in pieces with `data` and closed with
    /// `end`: for copying an entry out of another archive.
    pub fn begin_file(&mut self, name: &str, perm: u32, modified: Option<SystemTime>, size: u64) -> Result<(), Error> {
        self.header(name, ffi::AE_IFREG, perm, Some(size), modified, None, None)
    }

    pub fn data(&mut self, data: &[u8]) -> Result<(), Error> {
        self.write_data(data)
    }

    pub fn end(&mut self) -> Result<(), Error> {
        self.finish_entry()
    }

    /// Finishes the archive. Dropping a writer without this leaves a truncated file.
    pub fn close(self) -> Result<(), Error> {
        // SAFETY: valid handle, closed once.
        let rc = unsafe { ffi::archive_write_close(self.archive) };
        self.check(rc)
    }

    fn header(
        &mut self,
        name: &str,
        kind: libc::mode_t,
        perm: u32,
        size: Option<u64>,
        modified: Option<SystemTime>,
        target: Option<&str>,
        hardlink: Option<&str>,
    ) -> Result<(), Error> {
        let name = cstring(name.as_bytes())?;
        let target = target.map(|t| cstring(t.as_bytes())).transpose()?;
        let hardlink = hardlink.map(|t| cstring(t.as_bytes())).transpose()?;
        // SAFETY: the entry belongs to this writer and is reset before each use.
        unsafe {
            ffi::archive_entry_clear(self.entry);
            ffi::archive_entry_copy_pathname(self.entry, name.as_ptr());
            ffi::archive_entry_set_filetype(self.entry, kind);
            ffi::archive_entry_set_perm(self.entry, perm & 0o7777);
            if let Some(size) = size {
                ffi::archive_entry_set_size(self.entry, i64::try_from(size).unwrap_or(i64::MAX));
            }
            if let Some(modified) = modified {
                let since = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
                ffi::archive_entry_set_mtime(
                    self.entry,
                    libc::time_t::try_from(since.as_secs()).unwrap_or(0),
                    libc::c_long::from(since.subsec_nanos()),
                );
            }
            if let Some(target) = &target {
                ffi::archive_entry_copy_symlink(self.entry, target.as_ptr());
            }
            if let Some(hardlink) = &hardlink {
                ffi::archive_entry_copy_hardlink(self.entry, hardlink.as_ptr());
            }
            self.check(ffi::archive_write_header(self.archive, self.entry))
        }
    }

    fn write_data(&mut self, data: &[u8]) -> Result<(), Error> {
        let mut rest = data;
        while !rest.is_empty() {
            // SAFETY: valid handle; `rest` is readable for its length.
            let written = unsafe { ffi::archive_write_data(self.archive, rest.as_ptr().cast(), rest.len()) };
            let written = usize::try_from(written).map_err(|_| self.error())?;
            if written == 0 {
                return Err(self.error());
            }
            rest = &rest[written..];
        }
        Ok(())
    }

    fn finish_entry(&mut self) -> Result<(), Error> {
        // SAFETY: valid handle.
        let rc = unsafe { ffi::archive_write_finish_entry(self.archive) };
        self.check(rc)
    }

    fn check(&self, rc: libc::c_int) -> Result<(), Error> {
        if rc >= ffi::ARCHIVE_WARN {
            return Ok(());
        }
        Err(self.error())
    }

    fn error(&self) -> Error {
        // SAFETY: valid handle; errno and the string belong to it.
        unsafe {
            let errno = ffi::archive_errno(self.archive);
            if errno == libc::ENOSPC {
                return Error::NoSpace;
            }
            let text = ffi::archive_error_string(self.archive);
            let text = if text.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(text).to_string_lossy().into_owned()
            };
            classify(&text)
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // SAFETY: both handles are owned here and freed once. archive_write_free closes an
        // archive that was not closed; the result is a truncated file the caller removes.
        unsafe {
            ffi::archive_write_free(self.archive);
            ffi::archive_entry_free(self.entry);
        }
    }
}

fn cstring(bytes: &[u8]) -> Result<CString, Error> {
    CString::new(bytes).map_err(|_| Error::Io(std::io::ErrorKind::InvalidInput.into()))
}

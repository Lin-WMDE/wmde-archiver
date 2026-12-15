// SPDX-License-Identifier: GPL-3.0-only

//! Writing unpacked entries into a staging folder without ever leaving it.
//!
//! Symbolic links are created last, after every file and folder: while files are being
//! written no link exists under the root, so no write can be carried through one to
//! somewhere else. Every folder on the way to an entry is checked to be a real folder.

use std::fs;
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::{Error, names};

/// Free space never touched by an unpack: enough for the system to keep working when an
/// archive turns out larger than the disk.
pub const RESERVE: u64 = 64 * 1024 * 1024;

/// Walks `rel` under `root` making the folders that are missing. `None` when something that
/// is not a folder stands in the way - a file, or a link - and the entry cannot be placed.
pub fn make_dirs(root: &Path, rel: &str) -> Result<Option<PathBuf>, Error> {
    let mut path = root.to_path_buf();
    for part in rel.split('/').filter(|part| !part.is_empty()) {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_dir() => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&path)?,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(Some(path))
}

/// Opens a new file for the entry at `rel`, making its folders. `None` when the place is
/// taken by a folder or blocked. A file already there - an archive may hold the same name
/// twice, and the later copy wins as in tar - is replaced.
pub fn create_file(root: &Path, rel: &str) -> Result<Option<(fs::File, PathBuf)>, Error> {
    let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    let Some(dir) = make_dirs(root, parent)? else {
        return Ok(None);
    };
    let path = dir.join(name);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() => fs::remove_file(&path)?,
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    Ok(Some((file, path)))
}

/// Gives a finished file its permissions - never setuid, setgid or sticky - and its time.
pub fn finish_file(
    file: &fs::File,
    perm: u32,
    modified: Option<std::time::SystemTime>,
) -> Result<(), Error> {
    // An entry with no permissions at all (zip from Windows) still has to be readable.
    let perm = match perm & 0o777 {
        0 => 0o644,
        perm => perm | 0o400,
    };
    file.set_permissions(fs::Permissions::from_mode(perm))?;
    if let Some(modified) = modified {
        file.set_modified(modified)?;
    }
    Ok(())
}

/// Creates the symbolic link `rel` -> `target` if the link stays inside `root` and every
/// folder above it is a real folder. Returns whether it was made.
pub fn place_link(root: &Path, rel: &str, target: &str) -> Result<bool, Error> {
    if !names::link_stays_inside(rel, target) {
        return Ok(false);
    }
    let (parent, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    let Some(dir) = make_dirs(root, parent)? else {
        return Ok(false);
    };
    let path = dir.join(name);
    if fs::symlink_metadata(&path).is_ok() {
        return Ok(false);
    }
    std::os::unix::fs::symlink(target, &path)?;
    Ok(true)
}

/// Renames `from` to `to` unless `to` exists: a finished archive never replaces a file that
/// appeared under its name while it was being written.
pub fn rename_noreplace(from: &Path, to: &Path) -> Result<(), Error> {
    use std::os::unix::ffi::OsStrExt;
    let cstring = |path: &Path| {
        std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|_| Error::Io(io::ErrorKind::InvalidInput.into()))
    };
    let (from_c, to_c) = (cstring(from)?, cstring(to)?);
    // SAFETY: two valid C strings, both relative to the working directory or absolute.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from_c.as_ptr(),
            libc::AT_FDCWD,
            to_c.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::EINVAL) {
        // A file system without RENAME_NOREPLACE: a hard link fails on an existing name too.
        fs::hard_link(from, to)?;
        fs::remove_file(from)?;
        return Ok(());
    }
    Err(error.into())
}

/// Keeps an unpack from filling the disk. Counts down a budget of free space and asks the
/// file system again only when the budget runs out, so the check costs nothing per block.
pub struct Space {
    root: PathBuf,
    budget: u64,
}

impl Space {
    pub fn new(root: &Path) -> Self {
        Space {
            root: root.to_path_buf(),
            budget: 0,
        }
    }

    /// Accounts for `bytes` about to be written; `NoSpace` when they would eat the reserve.
    pub fn take(&mut self, bytes: u64) -> Result<(), Error> {
        if bytes > self.budget {
            let free = available(&self.root)?;
            if free < RESERVE + bytes {
                return Err(Error::NoSpace);
            }
            self.budget = free - RESERVE;
        }
        self.budget -= bytes;
        Ok(())
    }
}

/// Bytes an unprivileged process may still write on the file system holding `path`.
pub fn available(path: &Path) -> Result<u64, Error> {
    let name = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()))
        .map_err(|_| Error::Io(io::ErrorKind::InvalidInput.into()))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: a valid C string and a buffer of the right type.
    if unsafe { libc::statvfs(name.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: statvfs succeeded and filled the struct.
    let stat = unsafe { stat.assume_init() };
    Ok(u64::from(stat.f_bavail).saturating_mul(u64::from(stat.f_frsize)))
}

/// What the check of an unpacked tree removed, as paths relative to its root.
///
/// Run over everything a backend unpacked before any of it is placed. Removes what is not a
/// file, folder or link; removes links that lead out of the root; clears setuid, setgid and
/// sticky bits; and makes every folder enterable, so the tree can be moved and cleaned up.
pub fn verify(root: &Path) -> Result<Vec<String>, Error> {
    let mut removed = Vec::new();
    verify_dir(root, root, &mut removed)?;
    Ok(removed)
}

fn verify_dir(root: &Path, dir: &Path, removed: &mut Vec<String>) -> Result<(), Error> {
    for item in fs::read_dir(dir)? {
        let item = item?;
        let path = item.path();
        let meta = fs::symlink_metadata(&path)?;
        let rel = path
            .strip_prefix(root)
            .map(|rel| rel.to_string_lossy().into_owned())
            .unwrap_or_default();
        let kind = meta.file_type();
        if kind.is_symlink() {
            let target = fs::read_link(&path)?;
            if !names::link_stays_inside(&rel, &target.to_string_lossy()) {
                fs::remove_file(&path)?;
                removed.push(rel);
            }
        } else if kind.is_dir() {
            let mode = meta.permissions().mode();
            if mode & 0o700 != 0o700 || mode & 0o7000 != 0 {
                fs::set_permissions(&path, fs::Permissions::from_mode((mode & 0o777) | 0o700))?;
            }
            verify_dir(root, &path, removed)?;
        } else if kind.is_file() {
            let mode = meta.permissions().mode();
            if mode & 0o7000 != 0 {
                fs::set_permissions(&path, fs::Permissions::from_mode(mode & 0o777))?;
            }
        } else {
            fs::remove_file(&path)?;
            removed.push(rel);
        }
    }
    Ok(())
}

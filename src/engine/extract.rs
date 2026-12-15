// SPDX-License-Identifier: GPL-3.0-only

//! Unpacking an archive into a folder: through a hidden staging folder inside the
//! destination, checked, then moved into place.
//!
//! Nothing lands in the destination until the backend has finished and the unpacked tree has
//! been checked (`disk::verify`). Moving into place is a rename on the same file system, so
//! it costs nothing however large the archive. Cancelling or failing leaves the destination
//! as it was, minus nothing: the staging folder goes away with whatever was in it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::{Backend, CodePage, Control, Error, disk, format, libarchive, names, sevenzip};

/// What to unpack and where.
#[derive(Clone, Debug, Default)]
pub struct Request {
    pub archive: PathBuf,
    pub destination: PathBuf,
    pub password: Option<String>,
    /// The code page for names that are not UTF-8; detected per name when `None`.
    pub code_page: Option<CodePage>,
    /// Paths inside the archive to unpack, folders with everything under them. Empty: all.
    pub selection: Vec<String>,
    /// A folder inside the archive whose contents are unpacked without it: the folder the
    /// archive window is showing when a selection is extracted from it.
    pub base: String,
    /// One item at the top goes into the destination as is; several go into a new folder
    /// named after the archive, so unpacking never scatters files.
    pub smart: bool,
}

/// What to do with an item whose name is taken in the destination.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Resolution {
    Replace,
    Skip,
    /// Place it under a free name: `name (2).ext`.
    KeepBoth,
}

/// Asked when a file is about to land where a file already is. Returns the choice and
/// whether it applies to every later clash; `None` cancels the whole unpack.
pub trait Ask {
    fn conflict(&self, existing: &Path) -> Option<(Resolution, bool)>;
}

/// Asks nothing: every clash keeps both. For unpacking into a fresh folder, where a clash only
/// comes from two entries of the same name.
pub struct KeepBoth;

impl Ask for KeepBoth {
    fn conflict(&self, _: &Path) -> Option<(Resolution, bool)> {
        Some((Resolution::KeepBoth, true))
    }
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// The top-level items now in the destination.
    pub placed: Vec<PathBuf>,
    /// Entries left out because they could not be placed safely, by their names in the
    /// archive.
    pub skipped: Vec<String>,
}

pub fn extract(request: &Request, control: &Control, ask: &dyn Ask) -> Result<Outcome, Error> {
    fs::create_dir_all(&request.destination)?;
    let staging = Staging::create(&request.destination)?;
    let root = staging.path();
    let password = request.password.as_deref();

    let mut skipped = match format::backend_for(&request.archive)? {
        Backend::Libarchive => {
            let wanted = |rel: &str| {
                request.selection.is_empty()
                    || request
                        .selection
                        .iter()
                        .any(|item| rel == item || rel.strip_prefix(item.as_str()).is_some_and(|rest| rest.starts_with('/')))
            };
            libarchive::unpack(&request.archive, root, &wanted, password, request.code_page, control)?
        }
        Backend::SevenZip => sevenzip::unpack(&request.archive, root, &request.selection, password, control)?,
    };
    skipped.extend(disk::verify(root)?);

    let top = if request.base.is_empty() {
        root.to_path_buf()
    } else {
        match names::sanitize(&request.base, false) {
            Some(base) => root.join(base),
            None => return Ok(Outcome { placed: Vec::new(), skipped }),
        }
    };
    let mut items = match fs::read_dir(&top) {
        Ok(items) => items.map(|item| item.map(|item| item.path())).collect::<Result<Vec<_>, _>>()?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    items.sort();

    let mut placer = Placer {
        ask,
        always: None,
        placed: Vec::new(),
    };
    if request.smart && items.len() > 1 {
        let name = request
            .archive
            .file_name()
            .map(|name| names::stem(&name.to_string_lossy()))
            .unwrap_or_default();
        placer.place(&top, &request.destination.join(name), true)?;
    } else {
        for item in items {
            let Some(name) = item.file_name() else { continue };
            placer.place(&item, &request.destination.join(name), true)?;
        }
    }
    Ok(Outcome {
        placed: placer.placed,
        skipped,
    })
}

/// Tests an archive by reading every entry to the end.
pub fn test(archive: &Path, password: Option<&str>, control: &Control) -> Result<(), Error> {
    match format::backend_for(archive)? {
        Backend::Libarchive => libarchive::test(archive, password, control),
        Backend::SevenZip => sevenzip::test(archive, password, control),
    }
}

struct Placer<'a> {
    ask: &'a dyn Ask,
    /// The answer given "for all", once there is one.
    always: Option<Resolution>,
    placed: Vec<PathBuf>,
}

impl Placer<'_> {
    /// Moves `source` to `target`. Folders that meet merge; a file that meets a file asks.
    /// `top` marks the items the caller reports as placed.
    fn place(&mut self, source: &Path, target: &Path, top: bool) -> Result<(), Error> {
        let existing = match fs::symlink_metadata(target) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::rename(source, target)?;
                if top {
                    self.placed.push(target.to_path_buf());
                }
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        let incoming = fs::symlink_metadata(source)?;

        if existing.file_type().is_dir() && incoming.file_type().is_dir() {
            let mut children = fs::read_dir(source)?
                .map(|child| child.map(|child| child.path()))
                .collect::<Result<Vec<_>, _>>()?;
            children.sort();
            for child in children {
                if let Some(name) = child.file_name() {
                    self.place(&child, &target.join(name), false)?;
                }
            }
            if top {
                self.placed.push(target.to_path_buf());
            }
            return Ok(());
        }

        // A folder never replaces a file and a file never replaces a folder: what is lost
        // that way is too much to put behind one button. Such a pair keeps both.
        let resolution = if existing.file_type().is_dir() || incoming.file_type().is_dir() {
            Resolution::KeepBoth
        } else if let Some(always) = self.always {
            always
        } else {
            let (resolution, for_all) = self.ask.conflict(target).ok_or(Error::Cancelled)?;
            if for_all {
                self.always = Some(resolution);
            }
            resolution
        };

        match resolution {
            Resolution::Skip => {}
            Resolution::Replace => {
                // rename(2) replaces a file atomically.
                fs::rename(source, target)?;
                if top {
                    self.placed.push(target.to_path_buf());
                }
            }
            Resolution::KeepBoth => {
                let free = free_name(target);
                fs::rename(source, &free)?;
                if top {
                    self.placed.push(free);
                }
            }
        }
        Ok(())
    }
}

/// `name (2).ext`, `name (3).ext` and so on: the first that is free. The number goes before
/// the last extension, or after a name without one.
pub fn free_name(taken: &Path) -> PathBuf {
    let name = taken
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem.to_owned(), format!(".{extension}")),
        _ => (name.clone(), String::new()),
    };
    (2u32..)
        .map(|n| taken.with_file_name(format!("{stem} ({n}){extension}")))
        .find(|candidate| fs::symlink_metadata(candidate).is_err())
        .unwrap_or_else(|| taken.to_path_buf())
}

/// A hidden folder inside the destination that holds an unpack until it is placed, removed
/// with whatever is left in it.
pub struct Staging {
    path: PathBuf,
}

impl Staging {
    pub fn create(destination: &Path) -> Result<Self, Error> {
        let pid = std::process::id();
        for attempt in 0u32..100 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| since.subsec_nanos())
                .unwrap_or(0);
            let path = destination.join(format!(".wmde-archiver-{pid}-{nanos:x}{attempt}"));
            match fs::create_dir(&path) {
                Ok(()) => {
                    // A path without links in it: nothing below can be redirected through
                    // a link somewhere above.
                    let path = fs::canonicalize(&path)?;
                    return Ok(Staging { path });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(Error::Io(io::ErrorKind::AlreadyExists.into()))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.path) {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!("could not remove {}: {error}", self.path.display());
            }
        }
    }
}

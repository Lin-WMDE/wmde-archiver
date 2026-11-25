// SPDX-License-Identifier: GPL-3.0-only

//! Packing files into a new archive.
//!
//! The archive is written under a hidden temporary name next to its target and renamed into
//! place only once it is complete, without replacing anything that appeared there meanwhile.
//! A failed or cancelled run leaves nothing behind.

use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::libarchive::write::{Compressor, Container, Writer};
use super::{Control, Error, disk, extract, rar, sevenzip};

/// The formats a new archive can take, in the order the form offers them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Zip,
    SevenZip,
    TarZst,
    TarXz,
    TarGz,
    Rar,
}

impl Format {
    pub const ALL: [Self; 6] = [
        Self::Zip,
        Self::SevenZip,
        Self::TarZst,
        Self::TarXz,
        Self::TarGz,
        Self::Rar,
    ];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => ".zip",
            Self::SevenZip => ".7z",
            Self::TarZst => ".tar.zst",
            Self::TarXz => ".tar.xz",
            Self::TarGz => ".tar.gz",
            Self::Rar => ".rar",
        }
    }

    /// The name the form shows and the settings keep.
    pub fn key(self) -> &'static str {
        &self.extension()[1..]
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|format| format.key() == key)
    }

    /// Whether the format can carry a password. tar cannot.
    pub fn encrypts(self) -> bool {
        matches!(self, Self::Zip | Self::SevenZip | Self::Rar)
    }

    /// Whether the format can hide the names of its entries behind the password too.
    pub fn hides_names(self) -> bool {
        matches!(self, Self::SevenZip | Self::Rar)
    }

    /// Whether this system can write the format: RAR needs RARLAB's program, which is
    /// never shipped and only present when the user installed it.
    pub fn available(self) -> bool {
        match self {
            Self::Rar => rar::available(),
            _ => true,
        }
    }
}

/// How hard to compress, as the form offers it. Each format maps the four steps onto its
/// own scale.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Level {
    Store,
    Fast,
    #[default]
    Normal,
    Maximum,
}

impl Level {
    pub const ALL: [Self; 4] = [Self::Store, Self::Fast, Self::Normal, Self::Maximum];

    pub fn key(self) -> &'static str {
        match self {
            Self::Store => "store",
            Self::Fast => "fast",
            Self::Normal => "normal",
            Self::Maximum => "maximum",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.key() == key)
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    /// Files and folders to pack; each goes in under its own name.
    pub sources: Vec<PathBuf>,
    pub target: PathBuf,
    pub format: Format,
    pub level: Level,
    pub password: Option<String>,
    /// Encrypt the names too, so the listing needs the password (7z and RAR).
    pub hide_names: bool,
}

/// What happens once the new archive is written.
#[derive(Clone, Copy, Debug, Default)]
pub struct After {
    /// Read the new archive through to check it.
    pub test: bool,
    /// Move the packed files to the trash - only once the archive is written and, when it is
    /// tested, has passed.
    pub trash: bool,
}

/// The step of packing that failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Create,
    Test,
    Trash,
}

/// Writes the archive, then does what `after` asks. A step runs only when every step before
/// it succeeded, so the packed files stay where they are unless the archive is there - and
/// read back whole, when asked to be.
pub fn pack(request: &Request, after: After, control: &Control) -> Result<(), (Step, Error)> {
    pack_with(request, after, control, extract::test, trash)
}

pub(super) fn pack_with(
    request: &Request,
    after: After,
    control: &Control,
    test: impl FnOnce(&Path, Option<&str>, &Control) -> Result<(), Error>,
    trash: impl FnOnce(&[PathBuf]) -> Result<(), Error>,
) -> Result<(), (Step, Error)> {
    create(request, control).map_err(|error| (Step::Create, error))?;
    if after.test {
        test(&request.target, request.password.as_deref(), control).map_err(|error| (Step::Test, error))?;
    }
    if after.trash {
        trash(&request.sources).map_err(|error| (Step::Trash, error))?;
    }
    Ok(())
}

/// Moves files to the trash of the file manager, as its own Delete does.
fn trash(sources: &[PathBuf]) -> Result<(), Error> {
    ::trash::delete_all(sources).map_err(|error| Error::Tool(error.to_string()))
}

pub fn create(request: &Request, control: &Control) -> Result<(), Error> {
    if fs::symlink_metadata(&request.target).is_ok() {
        return Err(Error::Io(io::ErrorKind::AlreadyExists.into()));
    }
    let partial = partial_path(&request.target);
    let password = request
        .password
        .as_deref()
        .filter(|password| !password.is_empty() && request.format.encrypts());
    let result = match request.format {
        Format::SevenZip => {
            sevenzip::create(&request.sources, &partial, request.level, password, request.hide_names, control)
        }
        Format::Rar => rar::create(&request.sources, &partial, request.level, password, request.hide_names, control),
        _ => write_libarchive(request, &partial, password, control),
    };
    match result.and_then(|()| disk::rename_noreplace(&partial, &request.target)) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&partial);
            Err(error)
        }
    }
}

/// `.wmde-archiver-<pid>-photos.zip` next to `photos.zip`: hidden, and still ending in the
/// archive's own extension, which RARLAB's program would otherwise add on its own.
pub(super) fn partial_path(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    target.with_file_name(format!(".wmde-archiver-{}-{name}", std::process::id()))
}

/// libarchive's options for a container under a compressor at a level.
pub(super) fn options(container: Container, compressor: Compressor, level: Level) -> String {
    let pick = |store, fast, normal, max| match level {
        Level::Store => store,
        Level::Fast => fast,
        Level::Normal => normal,
        Level::Maximum => max,
    };
    match (container, compressor) {
        (Container::Zip, _) => match level {
            Level::Store => "zip:compression=store".to_owned(),
            _ => format!("zip:compression=deflate,zip:compression-level={}", pick(0, 1, 6, 9)),
        },
        (Container::Tar, Compressor::Zstd) => {
            format!("zstd:compression-level={},zstd:threads=0", pick(1, 1, 3, 19))
        }
        (Container::Tar, Compressor::Xz) => format!("xz:compression-level={},xz:threads=0", pick(0, 1, 6, 9)),
        (Container::Tar, Compressor::Gzip) => format!("gzip:compression-level={}", pick(0, 1, 6, 9)),
        (Container::Tar, Compressor::Bzip2) => format!("bzip2:compression-level={}", pick(1, 1, 9, 9)),
        (Container::Tar, Compressor::None) => String::new(),
    }
}

/// zip and tar through libarchive.
fn write_libarchive(request: &Request, partial: &Path, password: Option<&str>, control: &Control) -> Result<(), Error> {
    let (container, compressor) = match request.format {
        Format::Zip => (Container::Zip, Compressor::None),
        Format::TarZst => (Container::Tar, Compressor::Zstd),
        Format::TarXz => (Container::Tar, Compressor::Xz),
        Format::TarGz => (Container::Tar, Compressor::Gzip),
        Format::SevenZip | Format::Rar => unreachable!("packed by their own programs"),
    };
    let options = options(container, compressor, request.level);

    let items = collect(&request.sources, "")?;
    let total: u64 = items.iter().filter(|item| item.kind == ItemKind::File).map(|item| item.size).sum();
    control.set_total(total.max(1));
    let mut done = 0u64;

    let mut writer = Writer::create(partial, container, compressor, &options, password)?;
    write_items(&mut writer, &items, control, &mut done)?;
    writer.close()
}

/// Writes collected items, counting their bytes into `done`.
pub(super) fn write_items(writer: &mut Writer, items: &[Item], control: &Control, done: &mut u64) -> Result<(), Error> {
    for item in items {
        if control.is_cancelled() {
            return Err(Error::Cancelled);
        }
        control.set_current(&item.name);
        match &item.kind {
            ItemKind::Dir => writer.dir(&item.name, item.perm, item.modified)?,
            ItemKind::Link(target) => writer.symlink(&item.name, target, item.modified)?,
            ItemKind::File => {
                let mut file = fs::File::open(&item.path)?;
                writer.file(&item.name, item.perm, item.modified, item.size, &mut file, control, |n| {
                    *done += n;
                    control.set_done(*done);
                })?;
            }
        }
    }
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum ItemKind {
    File,
    Dir,
    Link(String),
}

#[derive(Debug)]
pub(super) struct Item {
    pub path: PathBuf,
    /// The name inside the archive: relative, `/`-separated.
    pub name: String,
    pub kind: ItemKind,
    pub size: u64,
    pub perm: u32,
    pub modified: Option<std::time::SystemTime>,
}

/// Everything under the sources, folders before what they hold, named under `into` (a
/// folder inside the archive, empty for the top). Links are kept as links and never
/// followed; sockets, pipes and devices are not packed.
pub(super) fn collect(sources: &[PathBuf], into: &str) -> Result<Vec<Item>, Error> {
    let mut items = Vec::new();
    for source in sources {
        let name = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| Error::Io(io::ErrorKind::InvalidInput.into()))?;
        let name = if into.is_empty() { name } else { format!("{into}/{name}") };
        walk(source, name, &mut items)?;
    }
    Ok(items)
}

fn walk(path: &Path, name: String, items: &mut Vec<Item>) -> Result<(), Error> {
    let meta = fs::symlink_metadata(path)?;
    let kind = meta.file_type();
    let perm = meta.permissions().mode() & 0o7777;
    let modified = meta.modified().ok();
    if kind.is_symlink() {
        let target = fs::read_link(path)?.to_string_lossy().into_owned();
        items.push(Item { path: path.to_path_buf(), name, kind: ItemKind::Link(target), size: 0, perm, modified });
    } else if kind.is_dir() {
        items.push(Item { path: path.to_path_buf(), name: name.clone(), kind: ItemKind::Dir, size: 0, perm, modified });
        let mut children = fs::read_dir(path)?
            .map(|child| child.map(|child| child.path()))
            .collect::<Result<Vec<_>, _>>()?;
        children.sort();
        for child in children {
            if let Some(child_name) = child.file_name() {
                walk(&child, format!("{name}/{}", child_name.to_string_lossy()), items)?;
            }
        }
    } else if kind.is_file() {
        items.push(Item { path: path.to_path_buf(), name, kind: ItemKind::File, size: meta.size(), perm, modified });
    }
    Ok(())
}

// SPDX-License-Identifier: GPL-3.0-only

//! Changing an archive: adding files to it, deleting entries from it, renaming and moving them
//! inside it.
//!
//! No archive format can be changed in the middle. zip and tar are copied into a new file next
//! to the old one, entry by entry, leaving out what is deleted, storing what is moved under its
//! new path and appending what is added; 7z and RAR are rewritten by their own programs the same
//! way. The new file replaces the old
//! one only once it is complete, so a failure or a cancel leaves the archive as it was.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::create::{self, Level};
use super::libarchive::read::Reader;
use super::libarchive::write::{Compressor, Container, Writer};
use super::{Backend, CodePage, Control, Error, Kind, format, names, rar, sevenzip};

#[derive(Clone, Debug)]
pub enum Change {
    /// Files and folders from disk, each under its own name inside the folder `into` of the
    /// archive (empty for the top).
    Add { sources: Vec<PathBuf>, into: String },
    /// Paths inside the archive; a folder goes with everything under it.
    Delete { names: Vec<String> },
    /// Paths inside the archive and where each goes, as (from, to); a folder goes with
    /// everything under it. A rename keeps the folder, a move changes it.
    Rename { moves: Vec<(String, String)> },
}

#[derive(Clone, Debug)]
pub struct Request {
    pub archive: PathBuf,
    pub change: Change,
    pub password: Option<String>,
    /// How names that are not UTF-8 are read; the copy stores them as UTF-8.
    pub code_page: Option<CodePage>,
    /// The archive hides its names behind the password (7z): the new one has to as well.
    pub hide_names: bool,
}

pub fn apply(request: &Request, control: &Control) -> Result<(), Error> {
    let password = request.password.as_deref().filter(|password| !password.is_empty());
    let rar = match format::backend_for(&request.archive)? {
        Backend::Libarchive => return rewrite(request, password, control),
        Backend::SevenZip => format::is_rar(&request.archive)?,
    };
    // The file itself, not a link to it: the programs would put the new archive in place of
    // the link and leave the file as it was.
    let archive = &fs::canonicalize(&request.archive)?;
    // They also write the new archive with the default mode; it gets the old one back, so a
    // private archive stays private.
    let mode = fs::metadata(archive)?.permissions().mode() & 0o777;
    let work = Work::new(archive)?;
    by_program(request, archive, &work.0, rar, password, control)?;
    drop(work);
    fs::set_permissions(archive, fs::Permissions::from_mode(mode))?;
    Ok(())
}

/// A hidden folder beside the archive for the program to write the new one in: a program
/// killed on cancel leaves its half-written file there, and the folder goes with it.
struct Work(PathBuf);

impl Work {
    fn new(archive: &Path) -> Result<Self, Error> {
        let mut path = create::partial_path(archive).into_os_string();
        path.push(".work");
        let path = PathBuf::from(path);
        fs::create_dir(&path)?;
        Ok(Work(path))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        // Nothing to report: the folder is ours and only ever holds a partial archive.
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 7z and RAR: changed by their own programs.
fn by_program(request: &Request, archive: &Path, work: &Path, rar: bool, password: Option<&str>, control: &Control) -> Result<(), Error> {
    if rar && !rar::available() {
        return Err(Error::Unsupported);
    }
    if let (Change::Add { .. }, Some(password)) = (&request.change, password) {
        sevenzip::check_password(archive, password, control)?;
    }
    if rar {
        return match &request.change {
            Change::Add { sources, into } => rar::add(archive, work, sources, into, password, control),
            Change::Delete { names } => rar::delete(archive, work, names, password, control),
            Change::Rename { moves } => rar::rename(archive, work, moves, password, control),
        };
    }
    match &request.change {
        Change::Add { sources, into } => {
            sevenzip::add(archive, work, sources, into, password, request.hide_names, control)
        }
        Change::Delete { names } => sevenzip::delete(archive, work, names, password, request.hide_names, control),
        Change::Rename { moves } => sevenzip::rename(archive, work, moves, password, request.hide_names, control),
    }
}

/// Whether `path` (inside the archive) is one of `names` or lies under one of them.
fn listed(path: &str, names: &[String]) -> bool {
    names
        .iter()
        .any(|name| path == name || path.strip_prefix(name.as_str()).is_some_and(|rest| rest.starts_with('/')))
}

/// Where `path` (inside the archive) goes: under the first pair whose old path is `path` itself
/// or a folder above it, otherwise nowhere.
fn moved(path: &str, moves: &[(String, String)]) -> String {
    for (from, to) in moves {
        if path == from {
            return to.clone();
        }
        if let Some(rest) = path.strip_prefix(from.as_str()).filter(|rest| rest.starts_with('/')) {
            return format!("{to}{rest}");
        }
    }
    path.to_owned()
}

/// zip and tar: a copy through libarchive.
fn rewrite(request: &Request, password: Option<&str>, control: &Control) -> Result<(), Error> {
    // The file itself, not a link to it: the copy replaces the file the link points at.
    let archive = &fs::canonicalize(&request.archive)?;
    let (deleted, added, moves) = match &request.change {
        Change::Delete { names } => (names.clone(), Vec::new(), Vec::new()),
        Change::Add { sources, into } => (Vec::new(), create::collect(sources, into)?, Vec::new()),
        Change::Rename { moves } => (Vec::new(), Vec::new(), moves.clone()),
    };
    let replaced: HashSet<&str> = added.iter().map(|item| item.name.as_str()).collect();

    let original = fs::metadata(archive)?;
    let added_bytes: u64 = added.iter().map(|item| item.size).sum();
    control.set_total(original.len() + added_bytes);

    let mut reader = Reader::open(archive, password)?;
    let partial = create::partial_path(archive);
    let result = (|| -> Result<(), Error> {
        let mut writer: Option<Writer> = None;
        let mut done = 0u64;
        while let Some(header) = reader.next()? {
            if control.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let (container, compressor) = match (reader.container(), reader.compressor()) {
                (Some(container), Some(compressor)) if !reader.is_bare() => (container, compressor),
                _ => return Err(Error::Unsupported),
            };
            if writer.is_none() {
                writer = Some(Writer::create(
                    &partial,
                    container,
                    compressor,
                    &create::options(container, compressor, Level::Normal),
                    password,
                )?);
            }
            let Some(writer) = writer.as_mut() else {
                return Err(Error::Unsupported);
            };

            let name = names::decode(&header.raw, request.code_page);
            let path = names::sanitize(&name, container == Container::Zip);
            let path_text = path.as_deref().unwrap_or(&name);
            // Deleted, or about to be replaced by a file of the same name being added.
            if listed(path_text, &deleted) || replaced.contains(path_text) {
                done = reader.consumed();
                control.set_done(done);
                continue;
            }
            if header.encrypted && password.is_none() {
                return Err(Error::PasswordRequired);
            }
            // Names that could not be placed safely are copied as they are: a rewrite leaves
            // out only what it was asked to.
            let stored = moved(&path.clone().unwrap_or(name), &moves);
            control.set_current(&stored);
            match header.kind {
                Kind::Dir => writer.dir(&stored, header.perm, header.modified)?,
                Kind::Symlink(_) => {
                    let target = header.symlink.as_deref().map(|t| names::decode(t, request.code_page)).unwrap_or_default();
                    writer.symlink(&stored, &target, header.modified)?;
                }
                Kind::File if header.hardlink.is_some() && header.size.unwrap_or(0) == 0 => {
                    // The target of a hard link is another entry of the archive, which may have
                    // moved as well; a symbolic link points into the file system and stays.
                    let target = header.hardlink.as_deref().map(|t| names::decode(t, request.code_page)).unwrap_or_default();
                    writer.hardlink(&stored, &moved(&target, &moves), header.perm, header.modified)?;
                }
                Kind::File => {
                    let size = header.size.unwrap_or(0);
                    writer.begin_file(&stored, header.perm, header.modified, size)?;
                    let mut written = 0u64;
                    while let Some((block, offset)) = reader.block()? {
                        if control.is_cancelled() {
                            return Err(Error::Cancelled);
                        }
                        // A hole of a sparse file comes back as zeros: the copy is not sparse.
                        fill(writer, offset.saturating_sub(written))?;
                        written = written.max(offset);
                        writer.data(block)?;
                        written += block.len() as u64;
                        control.set_done(reader.consumed());
                    }
                    fill(writer, size.saturating_sub(written))?;
                    writer.end()?;
                }
                Kind::Other => {}
            }
            done = reader.consumed();
            control.set_done(done);
        }

        let mut writer = match writer {
            Some(writer) => writer,
            // An archive with no entries says nothing about its format; the name has to.
            None => {
                let (container, compressor) = from_name(archive).ok_or(Error::Unsupported)?;
                Writer::create(
                    &partial,
                    container,
                    compressor,
                    &create::options(container, compressor, Level::Normal),
                    password,
                )?
            }
        };
        create::write_items(&mut writer, &added, control, &mut done)?;
        writer.close()
    })();

    match result {
        Ok(()) => {
            fs::set_permissions(&partial, fs::Permissions::from_mode(original.permissions().mode() & 0o777))?;
            fs::File::open(&partial)?.sync_all()?;
            // rename(2) replaces the old archive in one step.
            fs::rename(&partial, archive)?;
            Ok(())
        }
        Err(error) => {
            let _ = fs::remove_file(&partial);
            Err(error)
        }
    }
}

fn fill(writer: &mut Writer, mut zeros: u64) -> Result<(), Error> {
    const ZERO: [u8; 64 * 1024] = [0; 64 * 1024];
    while zeros > 0 {
        let n = usize::try_from(zeros.min(ZERO.len() as u64)).unwrap_or(ZERO.len());
        writer.data(&ZERO[..n])?;
        zeros -= n as u64;
    }
    Ok(())
}

/// The format of an archive with nothing in it, from its name.
fn from_name(archive: &Path) -> Option<(Container, Compressor)> {
    let name = archive.file_name()?.to_string_lossy().to_lowercase();
    let pairs = [
        (".zip", Container::Zip, Compressor::None),
        (".tar.gz", Container::Tar, Compressor::Gzip),
        (".tgz", Container::Tar, Compressor::Gzip),
        (".tar.xz", Container::Tar, Compressor::Xz),
        (".txz", Container::Tar, Compressor::Xz),
        (".tar.zst", Container::Tar, Compressor::Zstd),
        (".tzst", Container::Tar, Compressor::Zstd),
        (".tar.bz2", Container::Tar, Compressor::Bzip2),
        (".tbz2", Container::Tar, Compressor::Bzip2),
        (".tar", Container::Tar, Compressor::None),
    ];
    pairs
        .into_iter()
        .find(|(suffix, ..)| name.ends_with(suffix))
        .map(|(_, container, compressor)| (container, compressor))
}

// SPDX-License-Identifier: GPL-3.0-only

//! libarchive in process: zip, the tar family, iso, cab, cpio, deb, rpm and the rest of what
//! it reads, and a lone compressed file as an archive of one.

mod ffi;
pub mod read;
pub mod write;

use std::path::Path;

use super::disk::{self, Space};
use super::{CodePage, Control, Entry, Error, Kind, Listing, names};
use read::Reader;

/// Lists the archive. Data is skipped, not decompressed, wherever the format allows.
pub fn list(path: &Path, password: Option<&str>, page: Option<CodePage>) -> Result<Listing, Error> {
    let mut reader = Reader::open(path, password)?;
    let mut headers = Vec::new();
    while let Some(header) = reader.next()? {
        if reader.is_bare() && !reader.is_compressed() {
            return Err(Error::Unsupported);
        }
        headers.push(header);
    }

    let zip = reader.is_zip();
    let bare = reader.is_bare();
    let format = reader.describe();
    let editable = !bare && reader.container().is_some() && reader.compressor().is_some();
    let code_page = page.or_else(|| names::detect(headers.iter().map(|h| h.raw.as_slice())));
    let entries = headers
        .into_iter()
        .map(|header| {
            let path = if bare {
                Some(bare_name(path))
            } else {
                names::sanitize(&names::decode(&header.raw, code_page), zip)
            };
            let kind = match header.kind {
                Kind::Symlink(_) => Kind::Symlink(
                    header
                        .symlink
                        .as_deref()
                        .map(|target| names::decode(target, code_page)),
                ),
                kind => kind,
            };
            Entry {
                raw: header.raw,
                path,
                kind,
                size: header.size,
                packed: None,
                modified: header.modified,
                encrypted: header.encrypted,
            }
        })
        .collect();
    Ok(Listing {
        entries,
        code_page,
        backslashes: zip,
        editable,
        format,
    })
}

/// Unpacks the entries `wanted` accepts into `root`, an empty staging folder. Returns the
/// names left out because they could not be placed safely.
pub fn unpack(
    path: &Path,
    root: &Path,
    wanted: &dyn Fn(&str) -> bool,
    password: Option<&str>,
    page: Option<CodePage>,
    control: &Control,
) -> Result<Vec<String>, Error> {
    let mut reader = Reader::open(path, password)?;
    control.set_total(std::fs::metadata(path)?.len());
    let mut space = Space::new(root);
    let mut skipped = Vec::new();
    let mut links = Vec::new();
    let mut hardlinks = Vec::new();

    while let Some(header) = reader.next()? {
        if control.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let zip = reader.is_zip();
        let name = names::decode(&header.raw, page);
        let rel = if reader.is_bare() {
            if !reader.is_compressed() {
                return Err(Error::Unsupported);
            }
            Some(bare_name(path))
        } else {
            names::sanitize(&name, zip)
        };
        let Some(rel) = rel else {
            if !names::names_the_top(&name, zip) {
                skipped.push(name);
            }
            continue;
        };
        if !wanted(&rel) {
            continue;
        }
        control.set_current(&rel);

        match header.kind {
            Kind::Dir => {
                if disk::make_dirs(root, &rel)?.is_none() {
                    skipped.push(rel);
                }
            }
            Kind::Symlink(_) => match header.symlink.as_deref() {
                Some(target) => links.push((rel, names::decode(target, page))),
                None => skipped.push(rel),
            },
            Kind::Other => skipped.push(rel),
            // A hard link without data of its own points at an entry already unpacked.
            Kind::File if header.hardlink.is_some() && header.size.unwrap_or(0) == 0 => {
                let target = header
                    .hardlink
                    .as_deref()
                    .and_then(|target| names::sanitize(&names::decode(target, page), zip));
                match target {
                    Some(target) => hardlinks.push((rel, target)),
                    None => skipped.push(rel),
                }
            }
            Kind::File => {
                if header.encrypted && password.is_none() {
                    return Err(Error::PasswordRequired);
                }
                let Some((file, _)) = disk::create_file(root, &rel)? else {
                    skipped.push(rel);
                    continue;
                };
                let mut end = 0u64;
                while let Some((block, offset)) = reader.block()? {
                    if control.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    let block_end = offset + block.len() as u64;
                    // An entry may not grow past what its header promised: that is how a
                    // crafted archive turns a few kilobytes into a full disk.
                    if header.size.is_some_and(|size| block_end > size) {
                        return Err(Error::Corrupt(format!("{rel}: more data than declared")));
                    }
                    space.take(block.len() as u64)?;
                    std::os::unix::fs::FileExt::write_all_at(&file, block, offset)?;
                    end = end.max(block_end);
                    control.set_done(reader.consumed());
                }
                // A sparse file may end in a hole.
                if let Some(size) = header.size.filter(|size| *size > end) {
                    file.set_len(size)?;
                }
                disk::finish_file(&file, header.perm, header.modified)?;
            }
        }
        control.set_done(reader.consumed());
    }

    for (rel, target) in hardlinks {
        let source = root.join(&target);
        let ok = std::fs::symlink_metadata(&source).is_ok_and(|meta| meta.file_type().is_file())
            && match disk::create_file(root, &rel)? {
                Some((_, path)) => {
                    std::fs::remove_file(&path)?;
                    std::fs::hard_link(&source, &path).is_ok()
                }
                None => false,
            };
        if !ok {
            skipped.push(rel);
        }
    }
    for (rel, target) in links {
        if !disk::place_link(root, &rel, &target)? {
            skipped.push(rel);
        }
    }
    Ok(skipped)
}

/// Reads every entry's data to the end, which is how an archive is tested: a damaged one fails
/// on the first bad block, a wrong password on the first encrypted entry.
pub fn test(path: &Path, password: Option<&str>, control: &Control) -> Result<(), Error> {
    let mut reader = Reader::open(path, password)?;
    control.set_total(std::fs::metadata(path)?.len());
    while let Some(header) = reader.next()? {
        if control.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if reader.is_bare() && !reader.is_compressed() {
            return Err(Error::Unsupported);
        }
        if header.encrypted && password.is_none() {
            return Err(Error::PasswordRequired);
        }
        control.set_current(&String::from_utf8_lossy(&header.raw));
        reader.drain()?;
        control.set_done(reader.consumed());
    }
    Ok(())
}

/// The name of the one file inside a lone compressed file: its own name without the
/// compressor's extension.
fn bare_name(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.rsplit_once('.') {
        Some((head, _)) if !head.is_empty() => head.to_owned(),
        _ => format!("{name}.out"),
    }
}

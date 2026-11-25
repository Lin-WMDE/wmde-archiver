// SPDX-License-Identifier: GPL-3.0-only

//! Which backend reads an archive, decided by the first bytes of the file and never by its
//! name: a renamed archive opens all the same, and a file merely called `.zip` does not
//! reach a reader that would trust the name.

use std::io::Read;
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    /// libarchive, in process.
    Libarchive,
    /// The 7z program: the 7z format and RAR.
    SevenZip,
}

const SEVEN_ZIP: &[u8] = &[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C];
const RAR: &[u8] = b"Rar!\x1A\x07";

/// Picks the backend for the file at `path`.
pub fn backend_for(path: &Path) -> std::io::Result<Backend> {
    Ok(backend_for_head(&head(path)?))
}

/// Whether the file at `path` is a RAR archive, which only RARLAB's program can change.
pub fn is_rar(path: &Path) -> std::io::Result<bool> {
    Ok(head(path)?.starts_with(RAR))
}

fn head(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut head = vec![0u8; 8];
    let mut file = std::fs::File::open(path)?;
    let mut filled = 0;
    while filled < head.len() {
        match file.read(&mut head[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    head.truncate(filled);
    Ok(head)
}

fn backend_for_head(head: &[u8]) -> Backend {
    if head.starts_with(SEVEN_ZIP) || head.starts_with(RAR) {
        Backend::SevenZip
    } else {
        Backend::Libarchive
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_picks_the_backend() {
        assert_eq!(
            backend_for_head(&[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, 0, 4]),
            Backend::SevenZip
        );
        assert_eq!(backend_for_head(b"Rar!\x1A\x07\x00"), Backend::SevenZip);
        assert_eq!(backend_for_head(b"Rar!\x1A\x07\x01\x00"), Backend::SevenZip);
        assert_eq!(backend_for_head(b"PK\x03\x04"), Backend::Libarchive);
        assert_eq!(backend_for_head(b""), Backend::Libarchive);
    }
}

// SPDX-License-Identifier: GPL-3.0-only

//! Entry names: decoding the bytes an archive stores, and turning the result into a path
//! that cannot leave the folder it is unpacked into.
//!
//! A zip written by Windows Explorer stores names in the OEM code page of the machine that
//! made it, with no flag saying so - CP866 on a Ukrainian or Russian Windows. Some older tools
//! used the ANSI page, CP1251, instead. A name that is valid UTF-8 is taken as UTF-8; anything
//! else is one of the two, told apart by where its letters fall.

use encoding_rs::{Encoding, IBM866, WINDOWS_1251};

/// How names that are not UTF-8 are read.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum CodePage {
    /// The OEM page of Cyrillic Windows, used by Explorer's own zip folders.
    #[default]
    Cp866,
    /// The ANSI page of Cyrillic Windows.
    Cp1251,
}

impl CodePage {
    pub const ALL: [Self; 2] = [Self::Cp866, Self::Cp1251];

    fn encoding(self) -> &'static Encoding {
        match self {
            Self::Cp866 => IBM866,
            Self::Cp1251 => WINDOWS_1251,
        }
    }
}

/// Decodes one stored name. UTF-8 wins whenever the bytes are valid UTF-8, whatever `page`
/// says: a flagged entry next to an unflagged one is common in the same archive.
pub fn decode(raw: &[u8], page: Option<CodePage>) -> String {
    if let Ok(text) = std::str::from_utf8(raw) {
        return text.to_owned();
    }
    let page = page.unwrap_or_else(|| detect([raw]).unwrap_or_default());
    page.encoding().decode_without_bom_handling(raw).0.into_owned()
}

/// Picks the code page for the names that are not UTF-8, or `None` when all of them are.
///
/// Every byte above 0x7F is scored by whether it is a Cyrillic letter in each page. The
/// ranges barely overlap where it matters: CP866 keeps capitals at 0x80-0x9F, which CP1251
/// fills with punctuation, and its box drawing at 0xB0-0xDF, where CP1251 has its capitals.
/// A tie goes to CP866, what Explorer writes.
pub fn detect<'a>(names: impl IntoIterator<Item = &'a [u8]>) -> Option<CodePage> {
    let (mut oem, mut ansi, mut seen) = (0usize, 0usize, false);
    for raw in names {
        if std::str::from_utf8(raw).is_ok() {
            continue;
        }
        seen = true;
        for &byte in raw.iter().filter(|byte| **byte >= 0x80) {
            oem += usize::from(cp866_letter(byte));
            ansi += usize::from(cp1251_letter(byte));
        }
    }
    seen.then_some(if ansi > oem {
        CodePage::Cp1251
    } else {
        CodePage::Cp866
    })
}

fn cp866_letter(byte: u8) -> bool {
    matches!(byte, 0x80..=0xAF | 0xE0..=0xF7)
}

fn cp1251_letter(byte: u8) -> bool {
    // 0xA5 U+0490, 0xA8 U+0401, 0xAA U+0404, 0xAF U+0407, 0xB2 U+0406, 0xB3 U+0456, 0xB4 U+0491,
    // 0xB8 U+0451, 0xBA U+0454, 0xBF U+0457.
    matches!(
        byte,
        0xC0..=0xFF | 0xA5 | 0xA8 | 0xAA | 0xAF | 0xB2 | 0xB3 | 0xB4 | 0xB8 | 0xBA | 0xBF
    )
}

/// Turns a decoded name into a relative path of normal components joined by `/`, or `None`
/// when no such path exists.
///
/// Leading slashes go, as GNU tar drops them: the entry still lands inside the destination.
/// A `..` component anywhere refuses the name outright - there is no reading of it that is
/// both faithful and safe. Some Windows tools wrote zip names with backslashes, which zip
/// forbids; for zip they are taken as the separators they were meant to be.
pub fn sanitize(name: &str, backslash_separates: bool) -> Option<String> {
    let name = if backslash_separates {
        name.replace('\\', "/")
    } else {
        name.to_owned()
    };
    let mut parts = Vec::new();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Whether `name` is the folder the archive unpacks into, as the `./` that `tar -cf x.tar .`
/// starts with: [`sanitize`] leaves nothing of it, and there is nothing to make or to refuse.
pub fn names_the_top(name: &str, backslash_separates: bool) -> bool {
    let separators: &[char] = if backslash_separates { &['/', '\\'] } else { &['/'] };
    name.split(separators).all(|part| part.is_empty() || part == ".")
}

/// Whether a symbolic link at `link` (a sanitized relative path) pointing at `target` stays
/// inside the folder it was unpacked into. Judged on the text alone, as the link will be read
/// once it exists: an absolute target, or more `..` than the link has folders above it, leaves.
pub fn link_stays_inside(link: &str, target: &str) -> bool {
    if target.is_empty() || target.starts_with('/') {
        return false;
    }
    let mut depth: Vec<&str> = link.split('/').collect();
    depth.pop();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if depth.pop().is_none() {
                    return false;
                }
            }
            part => depth.push(part),
        }
    }
    true
}

/// The name a folder unpacked from `archive` takes: the file name without its archive
/// extensions - `photos.tar.gz` gives `photos`, `set.part1.rar` gives `set`, `big.7z.001`
/// gives `big`.
pub fn stem(archive: &str) -> String {
    let mut name = archive;
    // A numbered volume suffix first, then the format, then a tar inside a compressor.
    if let Some((head, tail)) = name.rsplit_once('.') {
        if !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_digit()) && head.contains('.') {
            name = head;
        }
    }
    if let Some((head, _)) = name.rsplit_once('.') {
        if !head.is_empty() {
            name = head;
        }
    }
    for suffix in [".tar", ".TAR"] {
        if let Some(head) = name.strip_suffix(suffix) {
            if !head.is_empty() {
                name = head;
            }
        }
    }
    if let Some((head, tail)) = name.rsplit_once('.') {
        let lower = tail.to_ascii_lowercase();
        if let Some(number) = lower.strip_prefix("part") {
            if !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) && !head.is_empty() {
                name = head;
            }
        }
    }
    name.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cp866(text: &str) -> Vec<u8> {
        IBM866.encode(text).0.into_owned()
    }

    fn cp1251(text: &str) -> Vec<u8> {
        WINDOWS_1251.encode(text).0.into_owned()
    }

    #[test]
    fn utf8_is_taken_as_is() {
        assert_eq!(decode("Звіт.docx".as_bytes(), None), "Звіт.docx");
        assert_eq!(detect([b"plain.txt".as_slice(), "Звіт".as_bytes()]), None);
    }

    #[test]
    fn explorer_names_read_as_cp866() {
        let names = [cp866("Протокол за грудень.docx"), cp866("Фото/весна.jpg")];
        assert_eq!(
            detect(names.iter().map(Vec::as_slice)),
            Some(CodePage::Cp866)
        );
        assert_eq!(decode(&names[0], None), "Протокол за грудень.docx");
    }

    #[test]
    fn ansi_names_read_as_cp1251() {
        let names = [cp1251("Відомість.xlsx"), cp1251("Протокол засідання.pdf")];
        assert_eq!(
            detect(names.iter().map(Vec::as_slice)),
            Some(CodePage::Cp1251)
        );
        assert_eq!(decode(&names[0], None), "Відомість.xlsx");
    }

    #[test]
    fn a_chosen_page_overrides_detection() {
        let raw = cp1251("Привіт");
        assert_eq!(decode(&raw, Some(CodePage::Cp1251)), "Привіт");
        assert_ne!(decode(&raw, Some(CodePage::Cp866)), "Привіт");
    }

    #[test]
    fn sanitize_keeps_names_inside() {
        assert_eq!(sanitize("a/b/c.txt", false).as_deref(), Some("a/b/c.txt"));
        assert_eq!(sanitize("./a//b/", false).as_deref(), Some("a/b"));
        assert_eq!(sanitize("/etc/passwd", false).as_deref(), Some("etc/passwd"));
        assert_eq!(sanitize("a/../../b", false), None);
        assert_eq!(sanitize("..", false), None);
        assert_eq!(sanitize("/", false), None);
        assert_eq!(sanitize("a\\b.txt", false).as_deref(), Some("a\\b.txt"));
        assert_eq!(sanitize("a\\b.txt", true).as_deref(), Some("a/b.txt"));
        assert_eq!(sanitize("..\\evil", true), None);
    }

    #[test]
    fn only_dots_and_slashes_name_the_top() {
        for name in ["./", ".", "/", ""] {
            assert!(names_the_top(name, false), "{name}");
        }
        assert!(names_the_top(".\\", true));
        assert!(!names_the_top(".\\", false));
        assert!(!names_the_top("../", false));
        assert!(!names_the_top("./a", false));
    }

    #[test]
    fn links_are_judged_by_their_text() {
        assert!(link_stays_inside("docs/link", "../other/o.txt"));
        assert!(link_stays_inside("a/b/l", "../../c"));
        assert!(!link_stays_inside("a/b/l", "../../../c"));
        assert!(!link_stays_inside("l", "../x"));
        assert!(!link_stays_inside("l", "/etc/passwd"));
        assert!(!link_stays_inside("l", ""));
        assert!(link_stays_inside("l", "sibling"));
    }

    #[test]
    fn stems_drop_archive_extensions() {
        assert_eq!(stem("photos.zip"), "photos");
        assert_eq!(stem("photos.tar.gz"), "photos");
        assert_eq!(stem("photos.tgz"), "photos");
        assert_eq!(stem("set.part1.rar"), "set");
        assert_eq!(stem("big.7z.001"), "big");
        assert_eq!(stem("notes.txt.gz"), "notes.txt");
        assert_eq!(stem("noext"), "noext");
        assert_eq!(stem(".hidden.zip"), ".hidden");
        assert_eq!(stem("v1.2.zip"), "v1.2");
    }
}

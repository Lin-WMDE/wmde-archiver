// SPDX-License-Identifier: GPL-3.0-only

//! Every command on every format. An archive that can be changed goes through one cycle -
//! create, list, test, unpack all and a selection, a cancelled change, add, replace, delete,
//! rename, move, a change through a link to it, delete everything and add again - with and
//! without a password. A format that is only read is listed, tested, unpacked and refused a
//! change. One test per format, so a failure names it.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::super::create::{self, Format, Level};
use super::super::edit::{self, Change};
use super::super::extract::{self, KeepBoth, Request};
use super::super::libarchive::write::{Compressor, Container, Writer};
use super::super::{CodePage, Control, Error, Kind, rar, sevenzip};
use super::{Item, Temp, change, pack, paths, tree, unpack, write};

/// The formats a change is written back in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Type {
    Zip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    SevenZip,
    Rar,
}

impl Type {
    fn extension(self) -> &'static str {
        match self {
            Self::Zip => ".zip",
            Self::Tar => ".tar",
            Self::TarGz => ".tar.gz",
            Self::TarBz2 => ".tar.bz2",
            Self::TarXz => ".tar.xz",
            Self::TarZst => ".tar.zst",
            Self::SevenZip => ".7z",
            Self::Rar => ".rar",
        }
    }

    /// Whether the programs the format needs are installed; says which one is missing.
    fn ready(self) -> bool {
        let missing = match self {
            Self::SevenZip if !sevenzip::available() => Some("7z"),
            Self::Rar if !rar::available() => Some("rar"),
            // RAR is read through 7z.
            Self::Rar if !sevenzip::available() => Some("7z"),
            _ => None,
        };
        if let Some(program) = missing {
            eprintln!("{self:?}: the {program} program is not installed; skipping");
        }
        missing.is_none()
    }

    /// Packs `sources` into a new archive at `target`.
    fn create(self, sources: &[PathBuf], target: &Path, password: Option<&str>, hide_names: bool) {
        let format = match self {
            Self::Zip => Format::Zip,
            Self::TarGz => Format::TarGz,
            Self::TarXz => Format::TarXz,
            Self::TarZst => Format::TarZst,
            Self::SevenZip => Format::SevenZip,
            Self::Rar => Format::Rar,
            // Not offered for a new archive, but changed all the same once opened.
            Self::Tar | Self::TarBz2 => {
                let compressor = if self == Self::Tar { Compressor::None } else { Compressor::Bzip2 };
                let options = create::options(Container::Tar, compressor, Level::Normal);
                let mut writer = Writer::create(target, Container::Tar, compressor, &options, None).unwrap();
                let items = create::collect(sources, "").unwrap();
                create::write_items(&mut writer, &items, &Control::default(), &mut 0).unwrap();
                writer.close().unwrap();
                return;
            }
        };
        pack(sources, target, format, Level::Normal, password, hide_names).unwrap();
    }

    /// Whether `bytes` begin the way an archive of this type does.
    fn magic(self, bytes: &[u8]) -> bool {
        match self {
            Self::Zip => bytes.starts_with(b"PK\x03\x04"),
            Self::Tar => bytes.get(257..262) == Some(b"ustar".as_slice()),
            Self::TarGz => bytes.starts_with(&[0x1F, 0x8B]),
            Self::TarBz2 => bytes.starts_with(b"BZh"),
            Self::TarXz => bytes.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0]),
            Self::TarZst => bytes.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]),
            Self::SevenZip => bytes.starts_with(&[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C]),
            Self::Rar => bytes.starts_with(b"Rar!\x1A\x07"),
        }
    }

    fn hides_names(self) -> bool {
        matches!(self, Self::SevenZip | Self::Rar)
    }
}

const REPORT: &str = "звіт за рік\n";

/// The tree every archive starts from, a link and a name with a wildcard in it included.
fn start_tree(temp: &Temp) -> Vec<PathBuf> {
    let src = temp.join("src");
    fs::create_dir_all(src.join("docs/2026")).unwrap();
    fs::write(src.join("docs/report.txt"), REPORT.repeat(200)).unwrap();
    fs::write(src.join("docs/2026/plan.txt"), b"plan").unwrap();
    // A name a program could take for a pattern, next to one the pattern would match.
    fs::write(src.join("docs/a*b.txt"), b"star").unwrap();
    fs::write(src.join("docs/axb.txt"), b"x").unwrap();
    std::os::unix::fs::symlink("report.txt", src.join("docs/latest")).unwrap();
    fs::write(src.join("readme.txt"), b"read me").unwrap();
    vec![src.join("docs"), src.join("readme.txt")]
}

/// One archive under test and what every step checks it against.
struct Subject<'a> {
    kind: Type,
    archive: PathBuf,
    password: Option<&'a str>,
    hide_names: bool,
    temp: &'a Temp,
}

impl Subject<'_> {
    fn label(&self, step: &str) -> String {
        let password = match (self.password, self.hide_names) {
            (None, _) => "",
            (Some(_), false) => " with a password",
            (Some(_), true) => " with hidden names",
        };
        format!("{:?}{password}, {step}", self.kind)
    }

    fn apply(&self, step: &str, what: Change) {
        change(&self.archive, what, self.password, self.hide_names)
            .unwrap_or_else(|error| panic!("{}: {error}", self.label(step)));
    }

    /// What holds after every step: the entries, the format, the mode of the file, nothing
    /// left beside it, a clean test, and the encryption as it was.
    fn holds(&self, step: &str, expected: &[&str]) {
        let label = self.label(step);
        let mut expected: Vec<String> = expected.iter().map(|path| (*path).to_owned()).collect();
        expected.sort();
        assert_eq!(paths(&self.archive, self.password), expected, "{label}");
        // An empty archive says little about its format; the next step adds to it.
        if !expected.is_empty() {
            assert!(self.kind.magic(&fs::read(&self.archive).unwrap()), "{label}: the format changed");
        }
        let mode = fs::metadata(&self.archive).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640, "{label}: the mode of the archive changed");
        let beside: Vec<_> = fs::read_dir(self.archive.parent().unwrap())
            .unwrap()
            .map(|item| item.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(beside.len(), 1, "{label}: left beside the archive: {beside:?}");
        extract::test(&self.archive, self.password, &Control::default())
            .unwrap_or_else(|error| panic!("{label}: the test failed: {error}"));
        if let Some(password) = self.password {
            // An empty archive has no names to hide.
            if self.hide_names && !expected.is_empty() {
                assert!(
                    matches!(super::super::list(&self.archive, None, None), Err(Error::PasswordRequired)),
                    "{label}: the names are no longer hidden"
                );
            }
            let listing = super::super::list(&self.archive, Some(password), None).unwrap();
            assert!(
                listing.entries.iter().filter(|entry| entry.kind == Kind::File).all(|entry| entry.encrypted),
                "{label}: a file is not encrypted"
            );
        }
    }

    /// Unpacks everything into a fresh folder and compares the tree and some contents.
    fn unpacks(&self, step: &str, expected: &[&str], contents: &[(&str, &[u8])]) {
        let label = self.label(step);
        let out = self.temp.join(&format!("out-{step}"));
        unpack(&self.archive, &out, self.password, false).unwrap_or_else(|error| panic!("{label}: {error}"));
        assert_eq!(tree(&out), expected, "{label}");
        for (path, bytes) in contents {
            assert_eq!(fs::read(out.join(path)).unwrap(), *bytes, "{label}: {path}");
        }
    }
}

/// The whole cycle on one format.
fn cycle(kind: Type, password: Option<&str>, hide_names: bool) {
    if !kind.ready() {
        return;
    }
    let temp = Temp::new(&format!("cycle{}", kind.extension()));
    let sources = start_tree(&temp);
    // The archive alone in its folder, so whatever a change leaves beside it shows.
    fs::create_dir(temp.join("shelf")).unwrap();
    let archive = temp.join(&format!("shelf/set{}", kind.extension()));
    kind.create(&sources, &archive, password, hide_names);
    fs::set_permissions(&archive, fs::Permissions::from_mode(0o640)).unwrap();
    let subject = Subject {
        kind,
        archive: archive.clone(),
        password,
        hide_names,
        temp: &temp,
    };
    let report = REPORT.repeat(200);

    // Created, listed, tested, unpacked.
    assert!(super::super::list(&archive, password, None).unwrap().editable, "{}", subject.label("listed"));
    let start = [
        "docs",
        "docs/2026",
        "docs/2026/plan.txt",
        "docs/a*b.txt",
        "docs/axb.txt",
        "docs/latest",
        "docs/report.txt",
        "readme.txt",
    ];
    subject.holds("create", &start);
    subject.unpacks(
        "create",
        &[
            "docs/",
            "docs/2026/",
            "docs/2026/plan.txt",
            "docs/a*b.txt",
            "docs/axb.txt",
            "docs/latest",
            "docs/report.txt",
            "readme.txt",
        ],
        &[("docs/report.txt", report.as_bytes()), ("docs/a*b.txt", b"star"), ("docs/latest", report.as_bytes())],
    );
    let out = temp.join("out-create");
    assert_eq!(fs::read_link(out.join("docs/latest")).unwrap(), Path::new("report.txt"), "{}", subject.label("link"));

    // Two items at the top: unpacked into a folder named after the archive.
    let smart = temp.join("out-smart");
    let outcome = unpack(&archive, &smart, password, true).unwrap();
    assert_eq!(outcome.placed, [smart.join("set")], "{}", subject.label("smart unpack"));

    // A selection from inside a folder, without the folder.
    let picked = temp.join("out-selection");
    let request = Request {
        archive: archive.clone(),
        destination: picked.clone(),
        password: password.map(str::to_owned),
        selection: vec!["docs/2026".into(), "docs/a*b.txt".into()],
        base: "docs".into(),
        ..Request::default()
    };
    extract::extract(&request, &Control::default(), &KeepBoth).unwrap();
    assert_eq!(tree(&picked), ["2026/", "2026/plan.txt", "a*b.txt"], "{}", subject.label("selection"));

    // Without the password, or with a wrong one, a change that has to read the encrypted
    // data is refused and the archive stays as it was. RAR with visible names is left out:
    // rar may delete there without reading anything encrypted.
    if let Some(password) = password.filter(|_| kind != Type::Rar || hide_names) {
        let before = fs::read(&archive).unwrap();
        let delete = || Change::Delete { names: vec!["docs/axb.txt".into()] };
        let wrong = change(&archive, delete(), Some(&format!("{password}x")), hide_names);
        assert!(matches!(wrong, Err(Error::WrongPassword)), "{}: {wrong:?}", subject.label("wrong password"));
        let none = change(&archive, delete(), None, hide_names);
        assert!(matches!(none, Err(Error::PasswordRequired)), "{}: {none:?}", subject.label("no password"));
        assert_eq!(fs::read(&archive).unwrap(), before, "{}", subject.label("refused"));
        subject.holds("refused", &start);
    }
    // Adding under a wrong password is refused too: the new files would need another
    // password than the old ones.
    if let Some(password) = password {
        let before = fs::read(&archive).unwrap();
        let extra = temp.join("extra.txt");
        fs::write(&extra, b"extra").unwrap();
        let add = Change::Add { sources: vec![extra], into: String::new() };
        let wrong = change(&archive, add, Some(&format!("{password}x")), hide_names);
        assert!(matches!(wrong, Err(Error::WrongPassword)), "{}: {wrong:?}", subject.label("add, wrong password"));
        assert_eq!(fs::read(&archive).unwrap(), before, "{}", subject.label("add, wrong password"));
        subject.holds("add refused", &start);
    }

    // A cancelled change leaves the archive as it was, to the byte.
    let before = fs::read(&archive).unwrap();
    let control = Control::default();
    control.cancel();
    let cancelled = edit::apply(
        &edit::Request {
            archive: archive.clone(),
            change: Change::Delete { names: vec!["readme.txt".into()] },
            password: password.map(str::to_owned),
            code_page: None,
            hide_names,
        },
        &control,
    );
    assert!(matches!(cancelled, Err(Error::Cancelled)), "{}: {cancelled:?}", subject.label("cancel"));
    assert_eq!(fs::read(&archive).unwrap(), before, "{}", subject.label("cancel"));
    subject.holds("cancel", &start);

    // Add: a file at the top, a folder into a folder, and a file over one of the same name.
    fs::create_dir_all(temp.join("new/more/deep")).unwrap();
    fs::write(temp.join("new/новий.txt"), b"new").unwrap();
    fs::write(temp.join("new/more/new.txt"), b"more").unwrap();
    fs::write(temp.join("new/more/deep/deep.txt"), b"deep").unwrap();
    fs::create_dir_all(temp.join("over")).unwrap();
    fs::write(temp.join("over/readme.txt"), b"replaced").unwrap();
    subject.apply("add a file", Change::Add { sources: vec![temp.join("new/новий.txt")], into: String::new() });
    subject.apply("add a folder", Change::Add { sources: vec![temp.join("new/more")], into: "docs/2026".into() });
    subject.apply("replace a file", Change::Add { sources: vec![temp.join("over/readme.txt")], into: String::new() });
    subject.holds(
        "add",
        &[
            "docs",
            "docs/2026",
            "docs/2026/more",
            "docs/2026/more/deep",
            "docs/2026/more/deep/deep.txt",
            "docs/2026/more/new.txt",
            "docs/2026/plan.txt",
            "docs/a*b.txt",
            "docs/axb.txt",
            "docs/latest",
            "docs/report.txt",
            "readme.txt",
            "новий.txt",
        ],
    );
    subject.unpacks(
        "add",
        &[
            "docs/",
            "docs/2026/",
            "docs/2026/more/",
            "docs/2026/more/deep/",
            "docs/2026/more/deep/deep.txt",
            "docs/2026/more/new.txt",
            "docs/2026/plan.txt",
            "docs/a*b.txt",
            "docs/axb.txt",
            "docs/latest",
            "docs/report.txt",
            "readme.txt",
            "новий.txt",
        ],
        &[
            ("readme.txt", b"replaced"),
            ("новий.txt", b"new"),
            ("docs/2026/more/deep/deep.txt", b"deep"),
            ("docs/report.txt", report.as_bytes()),
        ],
    );

    // Delete: a folder with what is under it and a file at once, then the name with a
    // wildcard, which must not take the name it would match along.
    subject.apply("delete", Change::Delete { names: vec!["docs/2026/more".into(), "новий.txt".into()] });
    subject.apply("delete a*b", Change::Delete { names: vec!["docs/a*b.txt".into()] });
    subject.holds(
        "delete",
        &["docs", "docs/2026", "docs/2026/plan.txt", "docs/axb.txt", "docs/latest", "docs/report.txt", "readme.txt"],
    );

    // Rename a file and a folder in place, then move: one file deeper, two at once, one up
    // to the top.
    subject.apply("rename a file", Change::Rename { moves: vec![("readme.txt".into(), "прочитай мене.txt".into())] });
    subject.apply("rename a folder", Change::Rename { moves: vec![("docs".into(), "папка".into())] });
    subject.apply(
        "move a file",
        Change::Rename { moves: vec![("прочитай мене.txt".into(), "папка/2026/прочитай мене.txt".into())] },
    );
    subject.apply(
        "move two",
        Change::Rename {
            moves: vec![
                ("папка/report.txt".into(), "папка/2026/report.txt".into()),
                ("папка/axb.txt".into(), "папка/2026/axb.txt".into()),
            ],
        },
    );
    subject.apply("move up", Change::Rename { moves: vec![("папка/2026/plan.txt".into(), "plan.txt".into())] });
    let renamed = [
        "plan.txt",
        "папка",
        "папка/2026",
        "папка/2026/axb.txt",
        "папка/2026/report.txt",
        "папка/2026/прочитай мене.txt",
        "папка/latest",
    ];
    subject.holds("rename", &renamed);
    subject.unpacks(
        "rename",
        &[
            "plan.txt",
            "папка/",
            "папка/2026/",
            "папка/2026/axb.txt",
            "папка/2026/report.txt",
            "папка/2026/прочитай мене.txt",
            "папка/latest",
        ],
        &[
            ("plan.txt", b"plan"),
            ("папка/2026/прочитай мене.txt", b"replaced"),
            ("папка/2026/report.txt", report.as_bytes()),
        ],
    );
    // A moved link keeps its target as written.
    let link = temp.join("out-rename/папка/latest");
    assert_eq!(fs::read_link(link).unwrap(), Path::new("report.txt"), "{}", subject.label("rename"));

    // Through a link to the archive: the archive changes, the link stays a link.
    let alias = temp.join(&format!("alias{}", kind.extension()));
    std::os::unix::fs::symlink(&archive, &alias).unwrap();
    change(&alias, Change::Rename { moves: vec![("plan.txt".into(), "план.txt".into())] }, password, hide_names)
        .unwrap_or_else(|error| panic!("{}: {error}", subject.label("through a link")));
    assert!(fs::symlink_metadata(&alias).unwrap().file_type().is_symlink(), "{}", subject.label("through a link"));
    let mut through: Vec<&str> = renamed.iter().copied().filter(|path| *path != "plan.txt").collect();
    through.push("план.txt");
    subject.holds("through a link", &through);

    // Everything deleted, then something added: the format is kept.
    subject.apply("delete all", Change::Delete { names: vec!["план.txt".into(), "папка".into()] });
    subject.holds("delete all", &[]);
    subject.apply("add to empty", Change::Add { sources: vec![temp.join("new/новий.txt")], into: String::new() });
    subject.holds("add to empty", &["новий.txt"]);
    subject.unpacks("add to empty", &["новий.txt"], &[("новий.txt", b"new")]);

}

#[test]
fn zip() {
    cycle(Type::Zip, None, false);
}

#[test]
fn zip_with_a_password() {
    cycle(Type::Zip, Some("ключ"), false);
}

#[test]
fn tar() {
    cycle(Type::Tar, None, false);
}

#[test]
fn tar_gz() {
    cycle(Type::TarGz, None, false);
}

#[test]
fn tar_bz2() {
    cycle(Type::TarBz2, None, false);
}

#[test]
fn tar_xz() {
    cycle(Type::TarXz, None, false);
}

#[test]
fn tar_zst() {
    cycle(Type::TarZst, None, false);
}

#[test]
fn seven_zip() {
    cycle(Type::SevenZip, None, false);
}

#[test]
fn seven_zip_with_a_password() {
    cycle(Type::SevenZip, Some("ключ"), false);
}

#[test]
fn seven_zip_with_hidden_names() {
    assert!(Type::SevenZip.hides_names());
    cycle(Type::SevenZip, Some("ключ"), true);
}

#[test]
fn rar() {
    cycle(Type::Rar, None, false);
}

#[test]
fn rar_with_a_password() {
    cycle(Type::Rar, Some("ключ"), false);
}

#[test]
fn rar_with_hidden_names() {
    cycle(Type::Rar, Some("ключ"), true);
}

/// zip names written in a DOS code page come out of a change as UTF-8. CP866 has no `і`, so
/// the names do without it.
#[test]
fn zip_in_cp866_is_rewritten_in_utf8() {
    let temp = Temp::new("cp866edit");
    let archive = temp.join("листи.zip");
    write(&archive, Container::Zip, Compressor::None, "zip:hdrcharset=CP866", None, &[
        Item::File("Звернення за листопад.txt", b"1", 0o644),
        Item::File("Фото/зима.jpg", b"2", 0o644),
    ]);
    assert_eq!(super::super::list(&archive, None, None).unwrap().code_page, Some(CodePage::Cp866));
    let request = edit::Request {
        archive: archive.clone(),
        change: Change::Delete { names: vec!["Звернення за листопад.txt".into()] },
        password: None,
        code_page: Some(CodePage::Cp866),
        hide_names: false,
    };
    edit::apply(&request, &Control::default()).unwrap();
    let listing = super::super::list(&archive, None, None).unwrap();
    assert_eq!(listing.code_page, None);
    assert_eq!(paths(&archive, None), ["Фото/зима.jpg"]);
}

/// Runs a program that makes a test archive; `false` when it is not installed.
fn made_by(program: &str, args: &[&str], dir: &Path) -> bool {
    match Command::new(program).args(args).current_dir(dir).status() {
        Ok(status) => {
            assert!(status.success(), "{program} {args:?}");
            true
        }
        Err(_) => {
            eprintln!("{program} is not installed; skipping");
            false
        }
    }
}

/// A format this program reads but never writes: listed, tested, unpacked, and every change
/// refused without touching the file.
fn read_only(archive: &Path, password: Option<&str>, expected: &[&str], tree_expected: &[&str], contents: &[(&str, &[u8])]) {
    let label = archive.file_name().unwrap().to_string_lossy().into_owned();
    let listing = super::super::list(archive, password, None).unwrap_or_else(|error| panic!("{label}: {error}"));
    assert!(!listing.editable, "{label}: offered for changes");
    assert_eq!(paths(archive, password), expected, "{label}");
    extract::test(archive, password, &Control::default()).unwrap_or_else(|error| panic!("{label}: {error}"));
    let out = archive.with_file_name(format!("out-{label}"));
    unpack(archive, &out, password, false).unwrap_or_else(|error| panic!("{label}: {error}"));
    assert_eq!(tree(&out), tree_expected, "{label}");
    for (path, bytes) in contents {
        assert_eq!(fs::read(out.join(path)).unwrap(), *bytes, "{label}: {path}");
    }

    let before = fs::read(archive).unwrap();
    let extra = archive.with_file_name("extra.txt");
    fs::write(&extra, b"extra").unwrap();
    for what in [
        Change::Add { sources: vec![extra], into: String::new() },
        Change::Delete { names: vec![expected[0].to_owned()] },
        Change::Rename { moves: vec![(expected[0].to_owned(), "renamed".into())] },
    ] {
        let result = change(archive, what.clone(), password, false);
        assert!(matches!(result, Err(Error::Unsupported)), "{label}: {what:?} gave {result:?}");
    }
    assert_eq!(fs::read(archive).unwrap(), before, "{label}: changed");
}

/// A lone file under a compressor: one entry, named after the file.
fn lone(program: &str, args: &[&str], name: &str) {
    let temp = Temp::new(&format!("lone-{program}"));
    fs::write(temp.join("notes.txt"), b"lines").unwrap();
    let mut args = args.to_vec();
    args.push("notes.txt");
    if !made_by(program, &args, &temp.0) {
        return;
    }
    read_only(&temp.join(name), None, &["notes.txt"], &["notes.txt"], &[("notes.txt", b"lines")]);
}

#[test]
fn lone_gz() {
    lone("gzip", &["-k"], "notes.txt.gz");
}

#[test]
fn lone_bz2() {
    lone("bzip2", &["-k"], "notes.txt.bz2");
}

#[test]
fn lone_xz() {
    lone("xz", &["-k"], "notes.txt.xz");
}

#[test]
fn lone_zst() {
    lone("zstd", &["-q"], "notes.txt.zst");
}

#[test]
fn lone_lz4() {
    lone("lz4", &["-q", "-m"], "notes.txt.lz4");
}

/// An archive bsdtar writes in a format, or under a compressor, this program cannot write.
fn by_bsdtar(name: &str, options: &[&str]) {
    let temp = Temp::new(&format!("bsdtar-{name}"));
    fs::create_dir_all(temp.join("docs")).unwrap();
    fs::write(temp.join("docs/report.txt"), b"report").unwrap();
    fs::write(temp.join("readme.txt"), b"read me").unwrap();
    let mut args = vec!["-c", "-f", name];
    args.extend_from_slice(options);
    args.extend_from_slice(&["docs", "readme.txt"]);
    if !made_by("bsdtar", &args, &temp.0) {
        return;
    }
    read_only(
        &temp.join(name),
        None,
        &["docs", "docs/report.txt", "readme.txt"],
        &["docs/", "docs/report.txt", "readme.txt"],
        &[("docs/report.txt", b"report"), ("readme.txt", b"read me")],
    );
}

#[test]
fn tar_lz4() {
    by_bsdtar("set.tar.lz4", &["--lz4"]);
}

#[test]
fn tar_lzma() {
    by_bsdtar("set.tar.lzma", &["--lzma"]);
}

#[test]
fn cpio() {
    by_bsdtar("set.cpio", &["--format", "newc"]);
}

#[test]
fn iso() {
    by_bsdtar("set.iso", &["--format", "iso9660"]);
}

/// CRC-32 as zip and RAR use it.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 0 { crc >> 1 } else { (crc >> 1) ^ 0xEDB8_8320 };
        }
    }
    !crc
}

/// A RAR 4 archive with its files stored as they are: what reading RAR needs, without
/// RARLAB's program, which alone writes the format. `None` is a folder.
fn rar4(entries: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
    fn block(kind: u8, flags: u16, body: &[u8]) -> Vec<u8> {
        let mut rest = vec![kind];
        rest.extend(flags.to_le_bytes());
        rest.extend(u16::try_from(7 + body.len()).unwrap().to_le_bytes());
        rest.extend(body);
        let mut out = u16::try_from(crc32(&rest) & 0xFFFF).unwrap().to_le_bytes().to_vec();
        out.extend(rest);
        out
    }
    let mut out = b"Rar!\x1A\x07\x00".to_vec();
    out.extend(block(0x73, 0, &[0; 6]));
    for (name, data) in entries {
        let bytes = data.unwrap_or_default();
        let size = u32::try_from(bytes.len()).unwrap();
        let mut body = Vec::new();
        body.extend(size.to_le_bytes()); // packed
        body.extend(size.to_le_bytes()); // unpacked
        body.push(3); // made on Unix
        body.extend(crc32(bytes).to_le_bytes());
        body.extend(0x5B8F_6000u32.to_le_bytes()); // a DOS time
        body.push(29); // the version needed to unpack
        body.push(0x30); // stored
        body.extend(u16::try_from(name.len()).unwrap().to_le_bytes());
        let mode: u32 = if data.is_some() { 0o100_644 } else { 0o40_755 };
        body.extend(mode.to_le_bytes());
        body.extend(name.as_bytes());
        // 0x8000: data follows the header; 0x00E0: a folder.
        let flags = if data.is_some() { 0x8000 } else { 0x80E0 };
        out.extend(block(0x74, flags, &body));
        out.extend(bytes);
    }
    out.extend(block(0x7B, 0x4000, &[]));
    out
}

/// RAR is read through 7z and changed only through RARLAB's program: without it the archive
/// opens, tests and unpacks, and every change is refused.
#[test]
fn rar_read() {
    if !Type::SevenZip.ready() {
        return;
    }
    let temp = Temp::new("rar4");
    let archive = temp.join("set.rar");
    fs::write(&archive, rar4(&[("docs", None), ("docs/a.txt", Some(b"alpha")), ("top.txt", Some(b"top level"))])).unwrap();
    if rar::available() {
        let listing = super::super::list(&archive, None, None).unwrap();
        assert!(listing.editable);
        assert_eq!(listing.format, "RAR");
        return;
    }
    read_only(
        &archive,
        None,
        &["docs", "docs/a.txt", "top.txt"],
        &["docs/", "docs/a.txt", "top.txt"],
        &[("docs/a.txt", b"alpha"), ("top.txt", b"top level")],
    );
}

/// A change cancelled while the program is at work on a big archive: the program is killed,
/// the archive stays as it was, and nothing the program was writing stays beside it.
#[test]
fn seven_zip_cancelled_midway() {
    if !Type::SevenZip.ready() {
        return;
    }
    let temp = Temp::new("cancel7z");
    let src = temp.join("src");
    fs::create_dir_all(&src).unwrap();
    // Noise does not compress, so rewriting the solid block takes a while.
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let noise: Vec<u8> = (0..32 << 20)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()[3]
        })
        .collect();
    fs::write(src.join("noise.bin"), &noise).unwrap();
    fs::write(src.join("small.txt"), b"small").unwrap();
    fs::create_dir(temp.join("shelf")).unwrap();
    let archive = temp.join("shelf/big.7z");
    pack(&[src.join("noise.bin"), src.join("small.txt")], &archive, Format::SevenZip, Level::Fast, None, false).unwrap();
    let before = fs::read(&archive).unwrap();

    let control = Control::default();
    let request = edit::Request {
        archive: archive.clone(),
        change: Change::Delete { names: vec!["small.txt".into()] },
        password: None,
        code_page: None,
        hide_names: false,
    };
    // Cancelled as soon as the program has begun writing the new archive.
    let writing = || {
        fs::read_dir(temp.join("shelf")).unwrap().any(|item| {
            let path = item.unwrap().path();
            path.is_dir() && fs::read_dir(&path).is_ok_and(|mut inside| inside.next().is_some())
        })
    };
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            let started = std::time::Instant::now();
            while !writing() && started.elapsed() < std::time::Duration::from_secs(20) {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            control.cancel();
        });
        edit::apply(&request, &control)
    });
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(fs::read(&archive).unwrap() == before, "the archive changed");
    let beside: Vec<_> = fs::read_dir(temp.join("shelf"))
        .unwrap()
        .map(|item| item.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(beside, ["big.7z"], "left beside the archive");
}

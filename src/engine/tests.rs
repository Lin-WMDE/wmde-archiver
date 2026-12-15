// SPDX-License-Identifier: GPL-3.0-only

//! The engine against real archives, written here with libarchive (and the 7z program where
//! it is installed): the round trip, and every kind of archive built to escape its folder.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;
use std::time::SystemTime;

use super::extract::{self, Ask, KeepBoth, Request, Resolution};
use super::libarchive::write::{Compressor, Container, Writer};
use super::{CodePage, Control, Error, Kind};

/// What `main` does first: entry names convert through the C library only in a UTF-8 locale.
fn locale() {
    static ONCE: Once = Once::new();
    // SAFETY: once per process, with a valid C string.
    ONCE.call_once(|| unsafe {
        libc::setlocale(libc::LC_CTYPE, c"C.UTF-8".as_ptr());
    });
}

/// A folder of its own per test, removed afterwards.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        locale();
        let path = std::env::temp_dir().join(format!(
            "wmde-archiver-test-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        Temp(path)
    }

    fn join(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// One thing to put into a test archive.
enum Item<'a> {
    Dir(&'a str),
    File(&'a str, &'a [u8], u32),
    Link(&'a str, &'a str),
}

fn write(path: &Path, container: Container, compressor: Compressor, options: &str, password: Option<&str>, items: &[Item]) {
    let control = Control::default();
    let mut writer = Writer::create(path, container, compressor, options, password).unwrap();
    for item in items {
        match *item {
            Item::Dir(name) => writer.dir(name, 0o755, None).unwrap(),
            Item::File(name, data, perm) => writer
                .file(name, perm, None, data.len() as u64, &mut &data[..], &control, |_| {})
                .unwrap(),
            Item::Link(name, target) => writer.symlink(name, target, None).unwrap(),
        }
    }
    writer.close().unwrap();
}

fn unpack(archive: &Path, destination: &Path, password: Option<&str>, smart: bool) -> Result<extract::Outcome, Error> {
    let request = Request {
        archive: archive.to_path_buf(),
        destination: destination.to_path_buf(),
        password: password.map(str::to_owned),
        smart,
        ..Request::default()
    };
    extract::extract(&request, &Control::default(), &KeepBoth)
}

/// Every path under `root`, relative and sorted, folders marked with a trailing slash.
fn tree(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for item in fs::read_dir(dir).unwrap() {
            let path = item.unwrap().path();
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_dir() {
                out.push(format!("{rel}/"));
                walk(root, &path, out);
            } else {
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn zip_round_trip() {
    let temp = Temp::new("zip");
    let archive = temp.join("photos.zip");
    write(&archive, Container::Zip, Compressor::None, "", None, &[
        Item::Dir("summer"),
        Item::File("summer/sea.txt", b"blue", 0o644),
        Item::File("notes.txt", b"hello", 0o600),
        Item::Link("summer/latest", "sea.txt"),
    ]);

    let listing = super::list(&archive, None, None).unwrap();
    let paths: Vec<_> = listing.entries.iter().filter_map(|e| e.path.clone()).collect();
    assert_eq!(paths, ["summer", "summer/sea.txt", "notes.txt", "summer/latest"]);
    assert_eq!(listing.entries[0].kind, Kind::Dir);
    assert_eq!(listing.entries[3].kind, Kind::Symlink(Some("sea.txt".into())));
    assert_eq!(listing.code_page, None);

    // Two items at the top: they go into a folder named after the archive.
    let out = temp.join("out");
    let outcome = unpack(&archive, &out, None, true).unwrap();
    assert_eq!(outcome.placed, [out.join("photos")]);
    assert!(outcome.skipped.is_empty());
    assert_eq!(tree(&out), ["photos/", "photos/notes.txt", "photos/summer/", "photos/summer/latest", "photos/summer/sea.txt"]);
    assert_eq!(fs::read(out.join("photos/summer/latest")).unwrap(), b"blue");
    assert_eq!(fs::metadata(out.join("photos/notes.txt")).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn nothing_leaves_the_destination() {
    let temp = Temp::new("escape");
    let archive = temp.join("evil.tar.gz");
    write(&archive, Container::Tar, Compressor::Gzip, "", None, &[
        Item::File("../evil.txt", b"x", 0o644),
        Item::File("ok/../../evil2.txt", b"x", 0o644),
        Item::File("/abs.txt", b"rooted", 0o644),
        Item::File("ok/file.txt", b"fine", 0o644),
        Item::Link("ok/passwd", "/etc/passwd"),
        Item::Link("ok/up", "../../outside"),
        Item::Link("ok/near", "file.txt"),
        // The classic: a link to outside, then a file written through it.
        Item::Link("esc", ".."),
        Item::File("esc/pwned.txt", b"x", 0o644),
        Item::File("suid", b"x", 0o4755),
    ]);

    let out = temp.join("out");
    let outcome = unpack(&archive, &out, None, false).unwrap();
    assert_eq!(tree(&out), ["abs.txt", "esc/", "esc/pwned.txt", "ok/", "ok/file.txt", "ok/near", "suid"]);
    assert!(!temp.join("evil.txt").exists());
    assert!(!temp.join("evil2.txt").exists());
    assert!(!temp.join("pwned.txt").exists());
    let mut skipped = outcome.skipped.clone();
    skipped.sort();
    assert_eq!(skipped, ["../evil.txt", "esc", "ok/../../evil2.txt", "ok/passwd", "ok/up"]);
    assert_eq!(fs::metadata(out.join("suid")).unwrap().permissions().mode() & 0o7777, 0o755);
    // Nothing of the staging folder is left behind.
    assert!(fs::read_dir(&out).unwrap().all(|item| !item.unwrap().file_name().to_string_lossy().starts_with(".wmde-archiver")));
}

#[test]
fn explorer_zip_names_come_out_right() {
    let temp = Temp::new("cp866");
    let archive = temp.join("звіти.zip");
    write(&archive, Container::Zip, Compressor::None, "zip:hdrcharset=CP866", None, &[
        Item::File("Протокол за грудень.txt", b"1", 0o644),
        Item::File("Фото/весна.jpg", b"2", 0o644),
    ]);

    let listing = super::list(&archive, None, None).unwrap();
    assert_eq!(listing.code_page, Some(CodePage::Cp866));
    let paths: Vec<_> = listing.entries.iter().filter_map(|e| e.path.clone()).collect();
    assert_eq!(paths, ["Протокол за грудень.txt", "Фото/весна.jpg"]);

    let out = temp.join("out");
    unpack(&archive, &out, None, false).unwrap();
    assert_eq!(tree(&out), ["Протокол за грудень.txt", "Фото/", "Фото/весна.jpg"]);
}

#[test]
fn zip_passwords() {
    let temp = Temp::new("aes");
    let archive = temp.join("secret.zip");
    write(&archive, Container::Zip, Compressor::None, "", Some("пароль"), &[Item::File("a.txt", b"data", 0o644)]);

    let listing = super::list(&archive, None, None).unwrap();
    assert!(listing.entries[0].encrypted);
    assert!(matches!(unpack(&archive, &temp.join("o1"), None, false), Err(Error::PasswordRequired)));
    assert!(matches!(unpack(&archive, &temp.join("o2"), Some("wrong"), false), Err(Error::WrongPassword)));
    unpack(&archive, &temp.join("o3"), Some("пароль"), false).unwrap();
    assert_eq!(fs::read(temp.join("o3/a.txt")).unwrap(), b"data");
    // A failed unpack leaves nothing behind but the folder it was pointed at.
    assert_eq!(tree(&temp.join("o1")), Vec::<String>::new());
}

#[test]
fn clashes_keep_both_and_folders_merge() {
    let temp = Temp::new("clash");
    let archive = temp.join("set.tar");
    write(&archive, Container::Tar, Compressor::None, "", None, &[
        Item::Dir("set"),
        Item::File("set/a.txt", b"new", 0o644),
        Item::File("set/b.txt", b"b", 0o644),
    ]);
    let out = temp.join("out");
    fs::create_dir_all(out.join("set")).unwrap();
    fs::write(out.join("set/a.txt"), b"old").unwrap();

    // One folder at the top: placed as is, merged with the one already there.
    let outcome = unpack(&archive, &out, None, true).unwrap();
    assert_eq!(outcome.placed, [out.join("set")]);
    assert_eq!(tree(&out), ["set/", "set/a (2).txt", "set/a.txt", "set/b.txt"]);
    assert_eq!(fs::read(out.join("set/a.txt")).unwrap(), b"old");
    assert_eq!(fs::read(out.join("set/a (2).txt")).unwrap(), b"new");
}

#[test]
fn replace_and_skip_follow_the_answer() {
    struct Always(Resolution);
    impl Ask for Always {
        fn conflict(&self, _: &Path) -> Option<(Resolution, bool)> {
            Some((self.0, false))
        }
    }
    struct Refuse;
    impl Ask for Refuse {
        fn conflict(&self, _: &Path) -> Option<(Resolution, bool)> {
            None
        }
    }

    let temp = Temp::new("answer");
    let archive = temp.join("one.tar");
    write(&archive, Container::Tar, Compressor::None, "", None, &[Item::File("a.txt", b"new", 0o644)]);
    let out = temp.join("out");
    fs::create_dir_all(&out).unwrap();
    let request = Request {
        archive: archive.clone(),
        destination: out.clone(),
        ..Request::default()
    };

    fs::write(out.join("a.txt"), b"old").unwrap();
    extract::extract(&request, &Control::default(), &Always(Resolution::Skip)).unwrap();
    assert_eq!(fs::read(out.join("a.txt")).unwrap(), b"old");

    extract::extract(&request, &Control::default(), &Always(Resolution::Replace)).unwrap();
    assert_eq!(fs::read(out.join("a.txt")).unwrap(), b"new");

    assert!(matches!(extract::extract(&request, &Control::default(), &Refuse), Err(Error::Cancelled)));
    assert_eq!(tree(&out), ["a.txt"]);
}

#[test]
fn a_selection_from_inside_a_folder() {
    let temp = Temp::new("select");
    let archive = temp.join("docs.zip");
    write(&archive, Container::Zip, Compressor::None, "", None, &[
        Item::File("docs/2026/report.txt", b"r", 0o644),
        Item::File("docs/2026/plan.txt", b"p", 0o644),
        Item::File("docs/top.txt", b"t", 0o644),
        Item::File("other.txt", b"o", 0o644),
    ]);
    let out = temp.join("out");
    let request = Request {
        archive,
        destination: out.clone(),
        selection: vec!["docs/2026".into(), "docs/top.txt".into()],
        base: "docs".into(),
        ..Request::default()
    };
    extract::extract(&request, &Control::default(), &KeepBoth).unwrap();
    assert_eq!(tree(&out), ["2026/", "2026/plan.txt", "2026/report.txt", "top.txt"]);
}

#[test]
fn compressed_tars_and_tests() {
    let temp = Temp::new("filters");
    for (name, compressor) in [
        ("a.tar.gz", Compressor::Gzip),
        ("a.tar.xz", Compressor::Xz),
        ("a.tar.zst", Compressor::Zstd),
        ("a.tar.bz2", Compressor::Bzip2),
    ] {
        let archive = temp.join(name);
        write(&archive, Container::Tar, compressor, "", None, &[Item::File("f.txt", b"payload", 0o644)]);
        extract::test(&archive, None, &Control::default()).unwrap();
        let out = temp.join(&format!("out-{name}"));
        unpack(&archive, &out, None, true).unwrap();
        assert_eq!(fs::read(out.join("f.txt")).unwrap(), b"payload");
    }
}

#[test]
fn damaged_and_foreign_files_are_told_apart() {
    let temp = Temp::new("bad");
    let text = temp.join("readme.txt");
    fs::write(&text, b"just text, not an archive").unwrap();
    assert!(matches!(super::list(&text, None, None), Err(Error::Unsupported)));

    let archive = temp.join("cut.tar.gz");
    let big: Vec<u8> = (0..200_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    write(&archive, Container::Tar, Compressor::Gzip, "", None, &[Item::File("big.bin", &big, 0o644)]);
    let bytes = fs::read(&archive).unwrap();
    fs::write(&archive, &bytes[..bytes.len() / 2]).unwrap();
    assert!(extract::test(&archive, None, &Control::default()).is_err());
}

#[test]
fn a_lone_gzip_is_one_file() {
    let temp = Temp::new("bare");
    let plain = temp.join("notes.txt");
    fs::write(&plain, b"lines").unwrap();
    let Ok(status) = Command::new("gzip").arg("-k").arg(&plain).status() else {
        eprintln!("gzip is not installed; skipping");
        return;
    };
    assert!(status.success());
    let listing = super::list(&temp.join("notes.txt.gz"), None, None).unwrap();
    assert_eq!(listing.entries.len(), 1);
    assert_eq!(listing.entries[0].path.as_deref(), Some("notes.txt"));
    let out = temp.join("out");
    unpack(&temp.join("notes.txt.gz"), &out, None, true).unwrap();
    assert_eq!(fs::read(out.join("notes.txt")).unwrap(), b"lines");
}

/// The 7z program: `None` where it is not installed, and the test skips.
fn seven_zip() -> Option<()> {
    if super::sevenzip::available() {
        Some(())
    } else {
        eprintln!("the 7z program is not installed; skipping");
        None
    }
}

fn seven_zip_create(dir: &Path, archive: &Path, password: Option<&str>, items: &[&str]) {
    let mut command = Command::new("7z");
    command.current_dir(dir).args(["a", "-bso0", "-bsp0", "-snl"]);
    if password.is_some() {
        command.args(["-p", "-mhe=on"]);
    }
    command.arg(archive).args(items).stdin(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    if let Some(password) = password {
        writeln!(child.stdin.take().unwrap(), "{password}").unwrap();
    }
    assert!(child.wait().unwrap().success());
}

#[test]
fn seven_zip_round_trip() {
    if seven_zip().is_none() {
        return;
    }
    let temp = Temp::new("7z");
    let src = temp.join("src");
    fs::create_dir_all(src.join("docs/2026")).unwrap();
    fs::write(src.join("docs/2026/report.txt"), b"r").unwrap();
    fs::write(src.join("docs/a*b.txt"), b"star").unwrap();
    std::os::unix::fs::symlink("2026/report.txt", src.join("docs/near")).unwrap();
    let archive = temp.join("docs.7z");
    seven_zip_create(&src, &archive, None, &["docs"]);

    let listing = super::list(&archive, None, None).unwrap();
    let mut paths: Vec<_> = listing.entries.iter().filter_map(|e| e.path.clone()).collect();
    paths.sort();
    assert_eq!(paths, ["docs", "docs/2026", "docs/2026/report.txt", "docs/a*b.txt", "docs/near"]);

    let out = temp.join("out");
    unpack(&archive, &out, None, true).unwrap();
    assert_eq!(tree(&out), ["docs/", "docs/2026/", "docs/2026/report.txt", "docs/a*b.txt", "docs/near"]);
    assert_eq!(fs::read(out.join("docs/near")).unwrap(), b"r");
    extract::test(&archive, None, &Control::default()).unwrap();
}

#[test]
fn seven_zip_passwords_go_through_stdin() {
    if seven_zip().is_none() {
        return;
    }
    let temp = Temp::new("7zaes");
    fs::write(temp.join("a.txt"), b"secret data").unwrap();
    let archive = temp.join("locked.7z");
    seven_zip_create(&temp.0, &archive, Some("пароль"), &["a.txt"]);

    // The names are encrypted too: even the listing needs the password.
    assert!(matches!(super::list(&archive, None, None), Err(Error::PasswordRequired)));
    assert!(matches!(super::list(&archive, Some("wrong"), None), Err(Error::WrongPassword)));
    assert_eq!(super::list(&archive, Some("пароль"), None).unwrap().entries.len(), 1);
    assert!(matches!(unpack(&archive, &temp.join("o1"), None, false), Err(Error::PasswordRequired)));
    unpack(&archive, &temp.join("o2"), Some("пароль"), false).unwrap();
    assert_eq!(fs::read(temp.join("o2/a.txt")).unwrap(), b"secret data");
}

use super::create::{self, Format, Level};

/// A small tree to pack: a folder with a file and a link, and a file beside it.
fn source_tree(temp: &Temp) -> Vec<PathBuf> {
    let src = temp.join("src");
    fs::create_dir_all(src.join("album")).unwrap();
    fs::write(src.join("album/photo.txt"), "кадр ".repeat(2000)).unwrap();
    std::os::unix::fs::symlink("photo.txt", src.join("album/cover")).unwrap();
    fs::write(src.join("readme.txt"), b"read me").unwrap();
    vec![src.join("album"), src.join("readme.txt")]
}

fn pack(sources: &[PathBuf], target: &Path, format: Format, level: Level, password: Option<&str>, hide_names: bool) -> Result<(), Error> {
    let request = create::Request {
        sources: sources.to_vec(),
        target: target.to_path_buf(),
        format,
        level,
        password: password.map(str::to_owned),
        hide_names,
    };
    create::create(&request, &Control::default())
}

#[test]
fn every_format_packs_and_comes_back() {
    let temp = Temp::new("pack");
    let sources = source_tree(&temp);
    let mut formats = vec![Format::Zip, Format::TarZst, Format::TarXz, Format::TarGz];
    if seven_zip().is_some() {
        formats.push(Format::SevenZip);
    }
    for format in formats {
        let target = temp.join(&format!("set{}", format.extension()));
        pack(&sources, &target, format, Level::Normal, None, false).unwrap();
        extract::test(&target, None, &Control::default()).unwrap();
        let out = temp.join(&format!("out-{}", format.key()));
        unpack(&target, &out, None, false).unwrap();
        assert_eq!(
            tree(&out),
            ["album/", "album/cover", "album/photo.txt", "readme.txt"],
            "{format:?}"
        );
        assert_eq!(fs::read_link(out.join("album/cover")).unwrap(), Path::new("photo.txt"));
        assert_eq!(fs::read(out.join("readme.txt")).unwrap(), b"read me");
    }
}

/// The request `pack` above builds, for the steps that follow packing.
fn zip_request(sources: &[PathBuf], target: &Path) -> create::Request {
    create::Request {
        sources: sources.to_vec(),
        target: target.to_path_buf(),
        format: Format::Zip,
        level: Level::Normal,
        password: None,
        hide_names: false,
    }
}

#[test]
fn a_failed_test_keeps_the_packed_files() {
    let temp = Temp::new("aftertest");
    let sources = source_tree(&temp);
    let target = temp.join("kept.zip");
    let trashed = std::cell::Cell::new(false);
    let after = create::After { test: true, trash: true };
    let result = create::pack_with(
        &zip_request(&sources, &target),
        after,
        &Control::default(),
        |_, _, _| Err(Error::Corrupt("made up".into())),
        |_| {
            trashed.set(true);
            Ok(())
        },
    );
    assert!(matches!(result, Err((create::Step::Test, Error::Corrupt(_)))));
    assert!(!trashed.get());
    assert!(target.exists(), "the archive stays for a look");
    assert!(sources.iter().all(|source| source.exists()));
}

#[test]
fn a_failed_pack_neither_tests_nor_trashes() {
    let temp = Temp::new("afterfail");
    let sources = source_tree(&temp);
    let target = temp.join("taken.zip");
    fs::write(&target, b"in the way").unwrap();
    let (tested, trashed) = (std::cell::Cell::new(false), std::cell::Cell::new(false));
    let result = create::pack_with(
        &zip_request(&sources, &target),
        create::After { test: true, trash: true },
        &Control::default(),
        |_, _, _| {
            tested.set(true);
            Ok(())
        },
        |_| {
            trashed.set(true);
            Ok(())
        },
    );
    assert!(matches!(result, Err((create::Step::Create, _))));
    assert!(!tested.get() && !trashed.get());
}

#[test]
fn a_tested_archive_hands_its_sources_to_the_trash() {
    let temp = Temp::new("aftertrash");
    let sources = source_tree(&temp);
    let target = temp.join("done.zip");
    let mut handed = Vec::new();
    create::pack_with(
        &zip_request(&sources, &target),
        create::After { test: true, trash: true },
        &Control::default(),
        extract::test,
        |sources| {
            handed = sources.to_vec();
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(handed, sources);

    // Neither step asked for: the archive alone.
    let plain = temp.join("plain.zip");
    create::pack_with(
        &zip_request(&sources, &plain),
        create::After::default(),
        &Control::default(),
        |_, _, _| panic!("not asked to test"),
        |_| panic!("not asked to trash"),
    )
    .unwrap();
    assert!(plain.exists());
}

#[test]
fn the_level_is_honoured() {
    let temp = Temp::new("levels");
    let sources = source_tree(&temp);
    let stored = temp.join("stored.zip");
    let packed = temp.join("packed.zip");
    pack(&sources, &stored, Format::Zip, Level::Store, None, false).unwrap();
    pack(&sources, &packed, Format::Zip, Level::Maximum, None, false).unwrap();
    assert!(fs::metadata(&stored).unwrap().len() > 2 * fs::metadata(&packed).unwrap().len());
}

#[test]
fn packed_passwords_hold() {
    let temp = Temp::new("packpw");
    let sources = source_tree(&temp);
    let zip = temp.join("locked.zip");
    pack(&sources, &zip, Format::Zip, Level::Normal, Some("ключ"), false).unwrap();
    assert!(matches!(unpack(&zip, &temp.join("o1"), None, false), Err(Error::PasswordRequired)));
    unpack(&zip, &temp.join("o2"), Some("ключ"), false).unwrap();
    assert_eq!(fs::read(temp.join("o2/readme.txt")).unwrap(), b"read me");

    // tar has no password; one given anyway is ignored rather than pretended.
    let tar = temp.join("open.tar.gz");
    pack(&sources, &tar, Format::TarGz, Level::Normal, Some("ключ"), false).unwrap();
    unpack(&tar, &temp.join("o3"), None, false).unwrap();

    if seven_zip().is_some() {
        let seven = temp.join("hidden.7z");
        pack(&sources, &seven, Format::SevenZip, Level::Fast, Some("ключ"), true).unwrap();
        assert!(matches!(super::list(&seven, None, None), Err(Error::PasswordRequired)));
        assert_eq!(super::list(&seven, Some("ключ"), None).unwrap().entries.len(), 4);
    }
}

#[test]
fn an_existing_target_is_never_replaced() {
    let temp = Temp::new("taken");
    let sources = source_tree(&temp);
    let target = temp.join("taken.zip");
    fs::write(&target, b"somebody's file").unwrap();
    assert!(pack(&sources, &target, Format::Zip, Level::Normal, None, false).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"somebody's file");
    // No partial archive is left next to it.
    assert!(fs::read_dir(&temp.0).unwrap().all(|item| !item.unwrap().file_name().to_string_lossy().starts_with(".wmde-archiver")));
}

use super::edit::{self, Change};

fn change(archive: &Path, change: Change, password: Option<&str>, hide_names: bool) -> Result<(), Error> {
    let request = edit::Request {
        archive: archive.to_path_buf(),
        change,
        password: password.map(str::to_owned),
        code_page: None,
        hide_names,
    };
    edit::apply(&request, &Control::default())
}

fn paths(archive: &Path, password: Option<&str>) -> Vec<String> {
    let mut paths: Vec<_> = super::list(archive, password, None)
        .unwrap()
        .entries
        .into_iter()
        .filter_map(|entry| entry.path)
        .collect();
    paths.sort();
    paths
}

#[test]
fn zip_and_tar_take_additions_and_deletions() {
    let temp = Temp::new("edit");
    let sources = source_tree(&temp);
    let extra = temp.join("extra.txt");
    fs::write(&extra, b"added later").unwrap();
    for format in [Format::Zip, Format::TarZst] {
        let archive = temp.join(&format!("edit{}", format.extension()));
        pack(&sources, &archive, format, Level::Normal, None, false).unwrap();
        assert!(super::list(&archive, None, None).unwrap().editable);

        change(&archive, Change::Add { sources: vec![extra.clone()], into: "album".into() }, None, false).unwrap();
        assert_eq!(
            paths(&archive, None),
            ["album", "album/cover", "album/extra.txt", "album/photo.txt", "readme.txt"],
            "{format:?}"
        );

        // A folder goes with everything under it.
        change(&archive, Change::Delete { names: vec!["album".into()] }, None, false).unwrap();
        assert_eq!(paths(&archive, None), ["readme.txt"], "{format:?}");

        let out = temp.join(&format!("edit-out-{}", format.key()));
        unpack(&archive, &out, None, false).unwrap();
        assert_eq!(fs::read(out.join("readme.txt")).unwrap(), b"read me");
        assert!(fs::read_dir(&temp.0).unwrap().all(|i| !i.unwrap().file_name().to_string_lossy().starts_with(".wmde-archiver")));
    }
}

#[test]
fn an_encrypted_zip_stays_encrypted() {
    let temp = Temp::new("editpw");
    let sources = source_tree(&temp);
    let archive = temp.join("locked.zip");
    pack(&sources, &archive, Format::Zip, Level::Normal, Some("ключ"), false).unwrap();
    assert!(matches!(
        change(&archive, Change::Delete { names: vec!["readme.txt".into()] }, None, false),
        Err(Error::PasswordRequired)
    ));
    change(&archive, Change::Delete { names: vec!["readme.txt".into()] }, Some("ключ"), false).unwrap();
    let listing = super::list(&archive, None, None).unwrap();
    assert!(listing.entries.iter().filter(|e| e.kind == Kind::File).all(|e| e.encrypted));
    assert!(matches!(unpack(&archive, &temp.join("o1"), None, false), Err(Error::PasswordRequired)));
    unpack(&archive, &temp.join("o2"), Some("ключ"), false).unwrap();
    assert_eq!(tree(&temp.join("o2")), ["album/", "album/cover", "album/photo.txt"]);
}

#[test]
fn seven_zip_takes_additions_and_deletions() {
    if seven_zip().is_none() {
        return;
    }
    let temp = Temp::new("edit7z");
    let sources = source_tree(&temp);
    let extra = temp.join("extra.txt");
    fs::write(&extra, b"added later").unwrap();
    let archive = temp.join("edit.7z");
    pack(&sources, &archive, Format::SevenZip, Level::Fast, Some("ключ"), true).unwrap();

    change(&archive, Change::Add { sources: vec![extra.clone()], into: "album".into() }, Some("ключ"), true).unwrap();
    change(&archive, Change::Add { sources: vec![extra], into: String::new() }, Some("ключ"), true).unwrap();
    // The names are still hidden.
    assert!(matches!(super::list(&archive, None, None), Err(Error::PasswordRequired)));
    assert_eq!(
        paths(&archive, Some("ключ")),
        ["album", "album/cover", "album/extra.txt", "album/photo.txt", "extra.txt", "readme.txt"]
    );

    change(&archive, Change::Delete { names: vec!["album".into()] }, Some("ключ"), true).unwrap();
    assert_eq!(paths(&archive, Some("ключ")), ["extra.txt", "readme.txt"]);
}

#[test]
fn zip_and_tar_rename_and_move() {
    let temp = Temp::new("rename");
    let sources = source_tree(&temp);
    for format in [Format::Zip, Format::TarGz] {
        let archive = temp.join(&format!("rename{}", format.extension()));
        pack(&sources, &archive, format, Level::Normal, None, false).unwrap();

        // A file renamed in place, then a folder with everything under it.
        change(&archive, Change::Rename { moves: vec![("readme.txt".into(), "прочитай.txt".into())] }, None, false).unwrap();
        change(&archive, Change::Rename { moves: vec![("album".into(), "фото".into())] }, None, false).unwrap();
        assert_eq!(paths(&archive, None), ["прочитай.txt", "фото", "фото/cover", "фото/photo.txt"], "{format:?}");

        // A move into another folder.
        change(&archive, Change::Rename { moves: vec![("прочитай.txt".into(), "фото/прочитай.txt".into())] }, None, false).unwrap();
        assert_eq!(paths(&archive, None), ["фото", "фото/cover", "фото/photo.txt", "фото/прочитай.txt"], "{format:?}");

        let out = temp.join(&format!("rename-out-{}", format.key()));
        unpack(&archive, &out, None, false).unwrap();
        assert_eq!(fs::read(out.join("фото/прочитай.txt")).unwrap(), b"read me");
        assert_eq!(fs::read_link(out.join("фото/cover")).unwrap(), Path::new("photo.txt"));
        assert!(fs::read_dir(&temp.0).unwrap().all(|i| !i.unwrap().file_name().to_string_lossy().starts_with(".wmde-archiver")));
    }
}

#[test]
fn seven_zip_renames_and_moves() {
    if seven_zip().is_none() {
        return;
    }
    let temp = Temp::new("rename7z");
    let sources = source_tree(&temp);
    let archive = temp.join("rename.7z");
    pack(&sources, &archive, Format::SevenZip, Level::Fast, Some("ключ"), true).unwrap();

    change(&archive, Change::Rename { moves: vec![("album".into(), "фото".into())] }, Some("ключ"), true).unwrap();
    change(&archive, Change::Rename { moves: vec![("readme.txt".into(), "фото/readme.txt".into())] }, Some("ключ"), true).unwrap();
    // The names are still hidden.
    assert!(matches!(super::list(&archive, None, None), Err(Error::PasswordRequired)));
    assert_eq!(paths(&archive, Some("ключ")), ["фото", "фото/cover", "фото/photo.txt", "фото/readme.txt"]);
}

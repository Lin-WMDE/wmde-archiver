// SPDX-License-Identifier: GPL-3.0-only

//! The 7z program: the 7z format in full, and RAR for reading.
//!
//! Every run gets `LC_ALL=C.UTF-8`, so names come out as UTF-8, and `TZ=UTC`, so the times
//! it prints need no guessing. The password goes in on standard input, which 7z reads when
//! it needs one - never on the command line, where any process on the machine could read it.
//! Without a password an empty line goes in instead, so an encrypted archive fails at once
//! rather than waiting on a prompt nobody sees.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use super::create::Level;
use super::tool::{self, Run};
use super::{Control, Entry, Error, Kind, Listing, names};

const PROGRAM: &str = "7z";

fn command() -> Command {
    let mut command = Command::new(PROGRAM);
    command.env("LC_ALL", "C.UTF-8").env("TZ", "UTC");
    command
}

/// Runs 7z with the password, or an empty line, on its standard input.
///
/// Changing an encrypted archive asks twice - once to open the old one, once for the new one
/// it writes - so the password goes in three times; lines nobody reads cost nothing.
fn run(command: Command, password: Option<&str>, control: Option<&Control>, progress: bool) -> Result<Run, Error> {
    let input = password.map_or_else(|| "\n".to_owned(), |password| format!("{password}\n").repeat(3));
    tool::run(command, &input, control, progress)
}

/// Turns what 7z said into an error, or `None` when the run counts as a success: exit 0,
/// a warning (1), or errors that are all links it refused, which the check of the unpacked
/// tree would have removed anyway.
fn judge(run: &Run, password: Option<&str>) -> Option<Error> {
    match run.code {
        Some(0 | 1) => return None,
        Some(255) | None => return Some(Error::Cancelled),
        _ => {}
    }
    let text = &run.stderr;
    if text.contains("Wrong password")
        || text.contains("Cannot open encrypted archive")
        || text.contains("Can not open encrypted archive")
        || text.contains("Data Error in encrypted file")
    {
        return Some(if password.is_some_and(|p| !p.is_empty()) {
            Error::WrongPassword
        } else {
            Error::PasswordRequired
        });
    }
    if text.contains("Cannot open the file as archive") || text.contains("Can not open the file as archive") {
        return Some(Error::Unsupported);
    }
    if text.contains("No space left") || text.contains("There is not enough space") {
        return Some(Error::NoSpace);
    }
    let errors: Vec<&str> = text.lines().filter(|line| line.starts_with("ERROR:")).collect();
    if !errors.is_empty() && errors.iter().all(|line| line.contains("Dangerous link path was ignored")) {
        return None;
    }
    let message = errors
        .first()
        .map_or_else(|| text.trim().to_owned(), |line| (*line).to_owned());
    Some(Error::Tool(message))
}

/// The links 7z refused, as `path : target` texts.
fn refused_links(stderr: &str) -> Vec<String> {
    stderr
        .lines()
        .filter_map(|line| line.split_once("Dangerous link path was ignored : "))
        .map(|(_, rest)| rest.split(" : ").next().unwrap_or(rest).to_owned())
        .collect()
}

pub fn list(path: &Path, password: Option<&str>) -> Result<Listing, Error> {
    let mut command = command();
    command.args(["l", "-slt", "-ba", "--"]).arg(path);
    let run = run(command, password, None, false)?;
    if let Some(error) = judge(&run, password) {
        return Err(error);
    }
    let rar = super::format::is_rar(path)?;
    Ok(Listing {
        entries: parse_listing(&String::from_utf8_lossy(&run.stdout)),
        code_page: None,
        backslashes: false,
        // 7z itself rewrites a 7z; RAR needs RARLAB's program.
        editable: !rar || super::rar::available(),
        format: if rar { "RAR" } else { "7z" }.to_owned(),
    })
}

/// Parses `7z l -slt -ba`: blocks of `Key = Value` lines, one block per entry.
fn parse_listing(text: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    for block in text.split("\n\n") {
        let field = |key: &str| {
            block.lines().find_map(|line| {
                line.strip_prefix(key)
                    .and_then(|rest| rest.strip_prefix(" = "))
                    .map(str::trim_end)
            })
        };
        let Some(name) = field("Path") else {
            continue;
        };
        let attributes = field("Attributes").unwrap_or("");
        // `D drwxr-xr-x`, `A -rw-r--r--`, `A lrwxrwxrwx`; RAR from Windows has only the letters.
        let unix = attributes.split_whitespace().nth(1).unwrap_or("");
        let kind = if field("Folder") == Some("+") || attributes.starts_with('D') || unix.starts_with('d') {
            Kind::Dir
        } else if unix.starts_with('l') {
            Kind::Symlink(None)
        } else if unix.is_empty() || unix.starts_with('-') {
            Kind::File
        } else {
            Kind::Other
        };
        let number = |key: &str| field(key).and_then(|value| value.parse::<u64>().ok());
        entries.push(Entry {
            raw: name.as_bytes().to_vec(),
            path: names::sanitize(name, false),
            kind,
            size: number("Size"),
            packed: number("Packed Size"),
            modified: field("Modified").and_then(parse_time),
            encrypted: field("Encrypted") == Some("+"),
        });
    }
    entries
}

/// `2026-11-25 14:24:28.4494823`, in UTC because of `TZ=UTC`.
fn parse_time(text: &str) -> Option<SystemTime> {
    let (date, time) = text.split_once(' ')?;
    let mut date = date.split('-').map(str::parse::<i64>);
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let (clock, fraction) = time.split_once('.').unwrap_or((time, ""));
    let mut clock = clock.split(':').map(str::parse::<i64>);
    let (hour, minute, second) = (clock.next()?.ok()?, clock.next()?.ok()?, clock.next()?.ok()?);
    let seconds = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second;
    let nanos = format!("{fraction:0<9}")
        .get(..9)
        .and_then(|digits| digits.parse::<u32>().ok())
        .unwrap_or(0);
    let seconds = u64::try_from(seconds).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::new(seconds, nanos))
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Unpacks `selection` (everything when empty) into `root`, an empty staging folder. Returns
/// the links 7z refused to create.
pub fn unpack(
    path: &Path,
    root: &Path,
    selection: &[String],
    password: Option<&str>,
    control: &Control,
) -> Result<Vec<String>, Error> {
    let mut output = OsString::from("-o");
    output.push(root);
    let mut command = command();
    // -spd: names are names, not wildcards - a file may well be called `a*b.txt`.
    command
        .args(["x", "-y", "-bso0", "-bsp1", "-spd"])
        .arg(output)
        .arg("--")
        .arg(path)
        .args(selection);
    let run = run(command, password, Some(control), true)?;
    if let Some(error) = judge(&run, password) {
        return Err(error);
    }
    Ok(refused_links(&run.stderr))
}

pub fn test(path: &Path, password: Option<&str>, control: &Control) -> Result<(), Error> {
    let mut command = command();
    command.args(["t", "-bso0", "-bsp1", "--"]).arg(path);
    let run = run(command, password, Some(control), true)?;
    judge(&run, password).map_or(Ok(()), Err)
}

/// Whether `password` opens the archive, tried on its smallest encrypted file. 7z and rar add
/// new files under whatever password they are given without opening the old ones, so a wrong
/// one would leave the archive under two passwords. Works for RAR too: 7z reads it.
pub fn check_password(path: &Path, password: &str, control: &Control) -> Result<(), Error> {
    let listing = list(path, Some(password))?;
    let smallest = listing
        .entries
        .iter()
        .filter(|entry| entry.encrypted && entry.kind == Kind::File)
        .min_by_key(|entry| entry.size.unwrap_or(u64::MAX));
    let Some(entry) = smallest else {
        return Ok(());
    };
    let mut command = command();
    command
        .args(["t", "-bso0", "-bsp1", "-spd", "--"])
        .arg(path)
        .arg(String::from_utf8_lossy(&entry.raw).as_ref());
    let run = run(command, Some(password), Some(control), true)?;
    judge(&run, Some(password)).map_or(Ok(()), Err)
}

/// Packs `sources` into a new 7z archive at `target`. Each source goes in under its own
/// name: 7z keeps only the last component of a path it is given.
pub fn create(
    sources: &[PathBuf],
    target: &Path,
    level: Level,
    password: Option<&str>,
    hide_names: bool,
    control: &Control,
) -> Result<(), Error> {
    let mut command = command();
    command
        .args(["a", "-t7z", "-bso0", "-bsp1", "-snl", "-spd"])
        .arg(format!(
            "-mx={}",
            match level {
                Level::Store => 0,
                Level::Fast => 1,
                Level::Normal => 5,
                Level::Maximum => 9,
            }
        ));
    if password.is_some() {
        // A bare -p makes 7z read the password from standard input.
        command.arg("-p");
        if hide_names {
            command.arg("-mhe=on");
        }
    }
    command.arg("--").arg(target).args(sources);
    let run = run(command, password, Some(control), true)?;
    strict(&run, password)
}

/// Like `judge`, but a warning fails too: when packing, a warning means a file that could not
/// be read and is missing from the archive.
pub(super) fn strict(run: &Run, password: Option<&str>) -> Result<(), Error> {
    if run.code == Some(1) {
        let warning = run
            .stderr
            .lines()
            .find(|line| line.starts_with("WARNING"))
            .unwrap_or(run.stderr.trim());
        return Err(Error::Tool(warning.to_owned()));
    }
    judge(run, password).map_or(Ok(()), Err)
}

/// Deletes `names` (paths inside the archive; a folder goes with what is under it).
pub fn delete(
    archive: &Path,
    work: &Path,
    names: &[String],
    password: Option<&str>,
    hide_names: bool,
    control: &Control,
) -> Result<(), Error> {
    let mut command = command();
    command.args(["d", "-bso0", "-bsp1", "-spd", "-y"]);
    command.arg(work_switch(work));
    secret(&mut command, password, hide_names);
    command.arg("--").arg(archive).args(names);
    let run = run(command, password, Some(control), true)?;
    strict(&run, password)
}

/// Renames or moves entries, each (from, to) a pair of paths inside the archive. `rn` takes a
/// folder with everything under it and makes the folders a new path needs.
pub fn rename(
    archive: &Path,
    work: &Path,
    moves: &[(String, String)],
    password: Option<&str>,
    hide_names: bool,
    control: &Control,
) -> Result<(), Error> {
    let mut command = command();
    command.args(["rn", "-bso0", "-bsp1", "-spd", "-y"]);
    command.arg(work_switch(work));
    secret(&mut command, password, hide_names);
    command.arg("--").arg(archive);
    for (from, to) in moves {
        command.arg(from).arg(to);
    }
    let run = run(command, password, Some(control), true)?;
    strict(&run, password)
}

/// Adds `sources` under the folder `into` of the archive (empty for the top).
///
/// 7z names an added file after its last path component and has no switch to put it
/// elsewhere, so for a folder inside the archive the sources are laid out under that path in
/// a scratch folder, as links, and added from there. 7z follows those links and stores what
/// they point at.
pub fn add(
    archive: &Path,
    work: &Path,
    sources: &[PathBuf],
    into: &str,
    password: Option<&str>,
    hide_names: bool,
    control: &Control,
) -> Result<(), Error> {
    let mut command = command();
    command.args(["a", "-bso0", "-bsp1", "-spd", "-y"]);
    command.arg(work_switch(work));
    secret(&mut command, password, hide_names);
    let scratch;
    if into.is_empty() {
        command.arg("-snl").arg("--").arg(archive).args(sources);
    } else {
        scratch = Scratch::new()?;
        let folder = scratch.0.join(into);
        std::fs::create_dir_all(&folder)?;
        for source in sources {
            if let Some(name) = source.file_name() {
                std::os::unix::fs::symlink(source, folder.join(name))?;
            }
        }
        let top = into.split('/').next().unwrap_or(into);
        command.current_dir(&scratch.0).arg("--").arg(archive).arg(top);
    }
    let run = run(command, password, Some(control), true)?;
    strict(&run, password)
}

/// `-w`: the folder 7z writes the new archive in before it takes the place of the old one.
/// The caller owns the folder and removes it, so a kill on cancel leaves nothing behind.
pub(super) fn work_switch(work: &Path) -> OsString {
    let mut switch = OsString::from("-w");
    switch.push(work);
    switch
}

/// The password switches: a bare -p reads it from standard input; -mhe keeps the names
/// encrypted when the archive had them so, since 7z writes a new archive either way.
fn secret(command: &mut Command, password: Option<&str>, hide_names: bool) {
    if password.is_some() {
        command.arg("-p");
        if hide_names {
            command.arg("-mhe=on");
        }
    }
}

/// A folder under the temporary directory, removed with what is in it.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self, Error> {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|since| since.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("wmde-archiver-{}-{nanos:x}", std::process::id()));
        std::fs::create_dir(&path)?;
        Ok(Scratch(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether the 7z program is installed: the tests that need it skip themselves without it.
#[cfg(test)]
pub fn available() -> bool {
    use std::process::Stdio;
    command()
        .arg("i")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_blocks_become_entries() {
        let text = "Path = docs\nSize = 0\nPacked Size = 0\nModified = 2026-11-25 14:24:28.4494823\nAttributes = D drwxr-xr-x\nEncrypted = -\n\n\
                    Path = docs/a*b.txt\nSize = 5\nPacked Size = \nModified = 1970-01-02 00:00:01\nAttributes = A -rw-r--r--\nEncrypted = +\n\n\
                    Path = docs/link\nSize = 14\nAttributes = A lrwxrwxrwx\nEncrypted = -\n\n\
                    Path = Windows.txt\nSize = 3\nAttributes = A\nEncrypted = -\n";
        let entries = parse_listing(text);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].kind, Kind::Dir);
        assert_eq!(entries[1].path.as_deref(), Some("docs/a*b.txt"));
        assert_eq!(entries[1].size, Some(5));
        assert_eq!(entries[1].packed, None);
        assert!(entries[1].encrypted);
        assert_eq!(
            entries[1].modified,
            Some(SystemTime::UNIX_EPOCH + Duration::from_secs(86_401))
        );
        assert_eq!(entries[2].kind, Kind::Symlink(None));
        assert_eq!(entries[3].kind, Kind::File);
    }

    #[test]
    fn civil_days_are_counted_from_the_epoch() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(2026, 11, 25), 20_782);
    }

    #[test]
    fn refused_links_are_named() {
        let stderr = "ERROR: Dangerous link path was ignored : docs/link : ../other/o.txt\n";
        assert_eq!(refused_links(stderr), vec!["docs/link".to_owned()]);
        let run = Run {
            code: Some(2),
            stdout: Vec::new(),
            stderr: stderr.to_owned(),
        };
        assert!(judge(&run, None).is_none());
    }

    #[test]
    fn password_errors_depend_on_whether_one_was_given() {
        let run = Run {
            code: Some(2),
            stdout: Vec::new(),
            stderr: "ERROR: x.7z : Cannot open encrypted archive. Wrong password?".into(),
        };
        assert!(matches!(judge(&run, None), Some(Error::PasswordRequired)));
        assert!(matches!(judge(&run, Some("x")), Some(Error::WrongPassword)));
    }
}

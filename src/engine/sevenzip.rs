// SPDX-License-Identifier: GPL-3.0-only

//! The 7z program: the 7z format in full, and RAR for reading.
//!
//! Every run gets `LC_ALL=C.UTF-8`, so names come out as UTF-8, and `TZ=UTC`, so the times
//! it prints need no guessing. The password goes in on standard input, which 7z reads when
//! it needs one - never on the command line, where any process on the machine could read it.
//! Without a password an empty line goes in instead, so an encrypted archive fails at once
//! rather than waiting on a prompt nobody sees.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime};

use super::{Backend, Control, Entry, Error, Kind, Listing, names};

const PROGRAM: &str = "7z";

fn command() -> Command {
    let mut command = Command::new(PROGRAM);
    command.env("LC_ALL", "C.UTF-8").env("TZ", "UTC");
    command
}

/// What a finished run left behind.
struct Run {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: String,
}

/// Runs `command`, feeding the password, reporting percentages to `control` when `progress`
/// is set, and killing the program as soon as `control` is cancelled.
fn run(mut command: Command, password: Option<&str>, control: Option<&Control>, progress: bool) -> Result<Run, Error> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Error::Tool("the 7z program is not installed".into())
        } else {
            Error::Io(error)
        }
    })?;

    if let Some(mut stdin) = child.stdin.take() {
        let line = format!("{}\n", password.unwrap_or(""));
        // A program that never asks closes its end; that is not an error here.
        let _ = stdin.write_all(line.as_bytes());
    }

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (code, stdout, stderr) = thread::scope(|scope| {
        let stderr = scope.spawn(move || read_all(stderr));
        let stdout = scope.spawn(move || match (progress, control) {
            (true, Some(control)) => {
                control.set_total(100);
                read_percent(stdout, control);
                Vec::new()
            }
            _ => read_all(stdout),
        });
        let code = wait(&mut child, control);
        (
            code,
            stdout.join().unwrap_or_default(),
            stderr.join().unwrap_or_default(),
        )
    });
    let code = code?;
    let stderr = String::from_utf8_lossy(&stderr).into_owned();
    if control.is_some_and(Control::is_cancelled) {
        return Err(Error::Cancelled);
    }
    Ok(Run { code, stdout, stderr })
}

fn read_all(stream: Option<impl Read>) -> Vec<u8> {
    let mut bytes = Vec::new();
    if let Some(mut stream) = stream {
        let _ = stream.read_to_end(&mut bytes);
    }
    bytes
}

/// Follows `-bsp1` output - percentages redrawn in place with backspaces - into `control`.
fn read_percent(stream: Option<impl Read>, control: &Control) {
    let Some(mut stream) = stream else {
        return;
    };
    let mut number = None::<u64>;
    let mut buffer = [0u8; 4096];
    while let Ok(n) = stream.read(&mut buffer) {
        if n == 0 {
            break;
        }
        for &byte in &buffer[..n] {
            match byte {
                b'0'..=b'9' => number = Some(number.unwrap_or(0) * 10 + u64::from(byte - b'0')),
                b'%' => {
                    if let Some(percent) = number.take() {
                        control.set_done(percent.min(100));
                    }
                }
                _ => number = None,
            }
        }
    }
}

fn wait(child: &mut Child, control: Option<&Control>) -> Result<Option<i32>, Error> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code());
        }
        if control.is_some_and(Control::is_cancelled) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(50));
    }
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
    Ok(Listing {
        backend: Backend::SevenZip,
        entries: parse_listing(&String::from_utf8_lossy(&run.stdout)),
        code_page: None,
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

/// Whether the 7z program is installed. The package depends on it, so `false` means a
/// broken system rather than a choice.
pub fn available() -> bool {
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

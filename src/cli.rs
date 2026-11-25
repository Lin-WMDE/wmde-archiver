// SPDX-License-Identifier: GPL-3.0-only

//! The command line. The file manager drives every archive operation through it, so this is
//! the contract between the two packages.
//!
//! ```text
//! wmde-archiver [FILE...]                         open each archive in a window of its own
//! wmde-archiver --extract-here FILE...            unpack next to each archive
//! wmde-archiver --extract-to [--dest DIR] FILE... unpack into DIR, asking for it when absent
//! wmde-archiver --compress FILE...                ask how, then pack FILEs into one archive
//! ```
//!
//! Relative paths are resolved against the working directory here, once: nothing later has
//! to know where the process was started from.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// What one run of the program does.
#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    /// Archive windows. An empty list opens one window with no archive in it.
    Open(Vec<PathBuf>),
    /// Unpack each archive into the folder that holds it.
    ExtractHere(Vec<PathBuf>),
    /// Unpack into one folder; `None` means the folder is asked for first.
    ExtractTo {
        dest: Option<PathBuf>,
        archives: Vec<PathBuf>,
    },
    /// Pack the files into a new archive, asking for its name and format first.
    Compress(Vec<PathBuf>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    /// The named mode was given no files to work on.
    NoFiles(&'static str),
    /// `--dest` without a folder after it.
    NoDest,
    /// `--dest` anywhere but after `--extract-to`.
    StrayDest,
    /// An option this program does not have.
    Unknown(String),
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoFiles(mode) => write!(f, "{mode} needs at least one file"),
            Self::NoDest => write!(f, "--dest needs a folder"),
            Self::StrayDest => write!(f, "--dest only goes with --extract-to"),
            Self::Unknown(option) => write!(f, "unknown option {option}"),
        }
    }
}

pub const USAGE: &str = "usage: wmde-archiver [FILE...]
       wmde-archiver --extract-here FILE...
       wmde-archiver --extract-to [--dest DIR] FILE...
       wmde-archiver --compress FILE...";

/// Parses the arguments after the program name. `cwd` resolves relative paths.
pub fn parse(args: impl IntoIterator<Item = OsString>, cwd: &Path) -> Result<Mode, ParseError> {
    #[derive(Clone, Copy, PartialEq)]
    enum Verb {
        Open,
        ExtractHere,
        ExtractTo,
        Compress,
    }

    let mut verb = Verb::Open;
    let mut dest = None;
    let mut files = Vec::new();
    let mut options_done = false;
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        if !options_done && is_option(&arg) {
            match arg.to_str() {
                Some("--") => options_done = true,
                // The verb is the first option or none: a second one would make the line mean
                // two things, and the file manager never writes that.
                Some("--extract-here") if verb == Verb::Open && files.is_empty() => {
                    verb = Verb::ExtractHere;
                }
                Some("--extract-to") if verb == Verb::Open && files.is_empty() => {
                    verb = Verb::ExtractTo;
                }
                Some("--compress") if verb == Verb::Open && files.is_empty() => {
                    verb = Verb::Compress;
                }
                Some("--dest") => {
                    if verb != Verb::ExtractTo {
                        return Err(ParseError::StrayDest);
                    }
                    let folder = args.next().ok_or(ParseError::NoDest)?;
                    dest = Some(absolute(cwd, &folder));
                }
                _ => return Err(ParseError::Unknown(arg.to_string_lossy().into_owned())),
            }
            continue;
        }
        files.push(absolute(cwd, &arg));
    }

    match verb {
        Verb::Open => Ok(Mode::Open(files)),
        _ if files.is_empty() => Err(ParseError::NoFiles(match verb {
            Verb::ExtractHere => "--extract-here",
            Verb::ExtractTo => "--extract-to",
            _ => "--compress",
        })),
        Verb::ExtractHere => Ok(Mode::ExtractHere(files)),
        Verb::ExtractTo => Ok(Mode::ExtractTo {
            dest,
            archives: files,
        }),
        Verb::Compress => Ok(Mode::Compress(files)),
    }
}

/// A lone `-` is a file name, not an option.
fn is_option(arg: &OsStr) -> bool {
    let bytes = arg.as_encoded_bytes();
    bytes.len() > 1 && bytes[0] == b'-'
}

fn absolute(cwd: &Path, arg: &OsStr) -> PathBuf {
    let path = Path::new(arg);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &[&str]) -> Result<Mode, ParseError> {
        parse(line.iter().map(OsString::from), Path::new("/home/u"))
    }

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn plain_files_open_windows() {
        assert_eq!(
            run(&["a.zip", "/tmp/b.7z"]),
            Ok(Mode::Open(paths(&["/home/u/a.zip", "/tmp/b.7z"])))
        );
        assert_eq!(run(&[]), Ok(Mode::Open(Vec::new())));
    }

    #[test]
    fn verbs_take_their_files() {
        assert_eq!(
            run(&["--extract-here", "a.zip"]),
            Ok(Mode::ExtractHere(paths(&["/home/u/a.zip"])))
        );
        assert_eq!(
            run(&["--compress", "x", "y"]),
            Ok(Mode::Compress(paths(&["/home/u/x", "/home/u/y"])))
        );
        assert_eq!(
            run(&["--extract-to", "a.zip"]),
            Ok(Mode::ExtractTo {
                dest: None,
                archives: paths(&["/home/u/a.zip"])
            })
        );
        assert_eq!(
            run(&["--extract-to", "--dest", "out", "a.zip"]),
            Ok(Mode::ExtractTo {
                dest: Some(PathBuf::from("/home/u/out")),
                archives: paths(&["/home/u/a.zip"])
            })
        );
    }

    #[test]
    fn a_verb_without_files_is_refused() {
        assert_eq!(
            run(&["--extract-here"]),
            Err(ParseError::NoFiles("--extract-here"))
        );
        assert_eq!(run(&["--compress"]), Err(ParseError::NoFiles("--compress")));
    }

    #[test]
    fn dest_belongs_to_extract_to_only() {
        assert_eq!(
            run(&["--extract-here", "--dest", "o", "a"]),
            Err(ParseError::StrayDest)
        );
        assert_eq!(run(&["--extract-to", "--dest"]), Err(ParseError::NoDest));
    }

    #[test]
    fn a_second_verb_is_an_unknown_option() {
        assert_eq!(
            run(&["--compress", "a", "--extract-here", "b"]),
            Err(ParseError::Unknown("--extract-here".into()))
        );
        assert_eq!(run(&["--bogus"]), Err(ParseError::Unknown("--bogus".into())));
    }

    #[test]
    fn double_dash_ends_options() {
        assert_eq!(
            run(&["--compress", "--", "--odd-name", "-"]),
            Ok(Mode::Compress(paths(&["/home/u/--odd-name", "/home/u/-"])))
        );
        assert_eq!(run(&["-"]), Ok(Mode::Open(paths(&["/home/u/-"]))));
    }
}

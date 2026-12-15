// SPDX-License-Identifier: GPL-3.0-only

//! RARLAB's rar, for creating and changing RAR archives. Reading RAR goes through 7z.
//!
//! The program is proprietary and its licence forbids shipping it inside another package, so
//! it is never a dependency: it is used when the user has installed it, and the formats it
//! writes are simply not offered otherwise.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::create::Level;
use super::tool::{self, Run};
use super::{Control, Error};

const PROGRAM: &str = "rar";

/// Whether `rar` is on the PATH. Looked up rather than run: the program prints a banner and
/// a trial notice on every start.
pub fn available() -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            let candidate = dir.join(PROGRAM);
            std::fs::metadata(&candidate).is_ok_and(|meta| {
                use std::os::unix::fs::PermissionsExt;
                meta.is_file() && meta.permissions().mode() & 0o111 != 0
            })
        })
    })
}

fn command() -> Command {
    let mut command = Command::new(PROGRAM);
    command.env("LC_ALL", "C.UTF-8");
    command
}

/// The password for every prompt rar may show: once and again to confirm when creating,
/// once more to read an archive whose names are encrypted. Lines nobody reads cost nothing.
fn input(password: Option<&str>) -> String {
    password.map_or_else(|| "\n".to_owned(), |password| format!("{password}\n").repeat(3))
}

/// Packs `sources` into a new RAR archive at `target`, each under its own name.
pub fn create(
    sources: &[PathBuf],
    target: &Path,
    level: Level,
    password: Option<&str>,
    hide_names: bool,
    control: &Control,
) -> Result<(), Error> {
    let mut command = command();
    // -ep1: no base folders in the names; -ol: links as links; -y: no questions.
    command.args(["a", "-ep1", "-ol", "-y"]).arg(match level {
        Level::Store => "-m0",
        Level::Fast => "-m1",
        Level::Normal => "-m3",
        Level::Maximum => "-m5",
    });
    if password.is_some() {
        command.arg(if hide_names { "-hp" } else { "-p" });
    }
    command.arg("--").arg(target).args(sources);
    let run = tool::run(command, &input(password), Some(control), true)?;
    judge(&run)
}

/// Adds `sources` to an existing RAR archive, under the folder `into` (empty for the top).
pub fn add(archive: &Path, work: &Path, sources: &[PathBuf], into: &str, password: Option<&str>, control: &Control) -> Result<(), Error> {
    let mut command = command();
    command.args(["a", "-ep1", "-ol", "-y"]);
    command.arg(super::sevenzip::work_switch(work));
    if !into.is_empty() {
        command.arg(format!("-ap{into}"));
    }
    if password.is_some() {
        command.arg("-p");
    }
    command.arg("--").arg(archive).args(sources);
    let run = tool::run(command, &input(password), Some(control), true)?;
    judge(&run)
}

/// Deletes `names` (paths inside the archive) from a RAR archive.
pub fn delete(archive: &Path, work: &Path, names: &[String], password: Option<&str>, control: &Control) -> Result<(), Error> {
    let mut command = command();
    command.args(["d", "-y"]);
    command.arg(super::sevenzip::work_switch(work));
    if password.is_some() {
        command.arg("-p");
    }
    command.arg("--").arg(archive).args(names);
    let run = tool::run(command, &input(password), Some(control), true)?;
    judge(&run)
}

/// Renames or moves entries of a RAR archive, each (from, to) a pair of paths inside it.
pub fn rename(archive: &Path, work: &Path, moves: &[(String, String)], password: Option<&str>, control: &Control) -> Result<(), Error> {
    let mut command = command();
    command.args(["rn", "-y"]);
    command.arg(super::sevenzip::work_switch(work));
    if password.is_some() {
        command.arg("-p");
    }
    command.arg("--").arg(archive);
    for (from, to) in moves {
        command.arg(from).arg(to);
    }
    let run = tool::run(command, &input(password), Some(control), true)?;
    judge(&run)
}

/// rar's exit codes: 0 done, 1 a warning (a file it could not read), 11 a wrong password,
/// 255 stopped; anything else is an error worth showing as it is.
fn judge(run: &Run) -> Result<(), Error> {
    match run.code {
        Some(0) => Ok(()),
        Some(11) => Err(Error::WrongPassword),
        Some(255) | None => Err(Error::Cancelled),
        Some(5 | 9) if run.stderr.contains("No space") || run.stdout_text().contains("No space") => {
            Err(Error::NoSpace)
        }
        _ => {
            let text = run.stderr.trim();
            let text = if text.is_empty() { run.stdout_text() } else { text.to_owned() };
            Err(Error::Tool(text.lines().last().unwrap_or("rar failed").to_owned()))
        }
    }
}

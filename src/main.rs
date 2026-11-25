// SPDX-License-Identifier: GPL-3.0-only

mod app;
mod cli;
// The window reaches the engine stage by stage; until then the tests are its only caller.
#[allow(dead_code)]
mod engine;
mod localize;
mod progress;
mod spawn;
mod unity;

use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    // First, while this is the only thread: setlocale is not thread safe. Entry names pass
    // through the C library's charset conversion inside libarchive, and in the "C" locale a
    // Rust program starts in, every non-ASCII name fails to convert. Only the character
    // type is set - number and date formats stay the toolkit's business.
    // SAFETY: no other thread exists yet, and the argument is a valid C string.
    unsafe {
        libc::setlocale(libc::LC_CTYPE, c"C.UTF-8".as_ptr());
    }

    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    let mode = match cli::parse(std::env::args_os().skip(1), &cwd) {
        Ok(mode) => mode,
        Err(error) => {
            eprintln!("wmde-archiver: {error}\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };

    localize::localize();

    let result = match mode {
        cli::Mode::Open(mut archives) => {
            // One window per process, as in the rest of the stack: every archive after the
            // first goes to a copy of this program of its own.
            let rest = if archives.len() > 1 {
                archives.split_off(1)
            } else {
                Vec::new()
            };
            for archive in rest {
                open_elsewhere(&archive);
            }
            app::run(app::Flags::Browse(archives.pop()))
        }
        cli::Mode::ExtractHere(archives) => app::run(app::Flags::Job(progress::Job::new(
            archives,
            progress::Destination::Beside,
        ))),
        cli::Mode::ExtractTo { dest, archives } => app::run(app::Flags::Job(progress::Job::new(
            archives,
            dest.map_or(progress::Destination::Ask, progress::Destination::Folder),
        ))),
        cli::Mode::Compress(_) => {
            eprintln!("wmde-archiver: this mode is not available yet");
            return ExitCode::FAILURE;
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!("the window failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn open_elsewhere(archive: &std::path::Path) {
    let program = std::env::current_exe().unwrap_or_else(|_| "wmde-archiver".into());
    let mut command = Command::new(program);
    command.arg("--").arg(archive);
    if let Err(error) = spawn::detached(&mut command) {
        tracing::error!("could not open {} in a window of its own: {error}", archive.display());
    }
}

// SPDX-License-Identifier: GPL-3.0-only

//! Archives behind one interface. Each format goes to whatever serves it best on the system:
//! libarchive in process for zip, the tar family and everything else it reads; the 7z
//! program for 7z and RAR. See `format::Backend`.
//!
//! Everything here blocks. The window runs it on a worker thread and watches a `Control`.

pub mod create;
pub mod disk;
pub mod edit;
pub mod extract;
pub mod format;
pub mod libarchive;
pub mod names;
pub mod rar;
pub mod sevenzip;
mod tool;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::SystemTime;

pub use format::Backend;
pub use names::CodePage;

/// What an entry is on disk once unpacked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Kind {
    File,
    Dir,
    /// A symbolic link; the target text when the format reports it.
    Symlink(Option<String>),
    /// Anything else an archive can hold: devices, pipes, sockets. Never unpacked.
    Other,
}

/// One entry of an archive as listed.
#[derive(Clone, Debug)]
pub struct Entry {
    /// The name exactly as stored, kept so it can be decoded again with another code page.
    pub raw: Vec<u8>,
    /// The decoded name, `/`-separated and relative. `None` when it cannot be placed safely:
    /// such an entry is shown but never unpacked.
    pub path: Option<String>,
    pub kind: Kind,
    pub size: Option<u64>,
    pub packed: Option<u64>,
    pub modified: Option<SystemTime>,
    pub encrypted: bool,
}

/// The contents of an archive.
#[derive(Clone, Debug)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// The code page the names that are not UTF-8 were read with; `None` when every name was
    /// UTF-8.
    pub code_page: Option<CodePage>,
    /// Backslashes in names are separators: a zip, where some Windows tools wrote them.
    pub backslashes: bool,
    /// Whether files can be added to and deleted from it on this system.
    pub editable: bool,
    /// The format as the reader names it, for the information dialog.
    pub format: String,
}

impl Listing {
    /// Decodes every name again with another code page.
    pub fn recode(&mut self, page: CodePage) {
        self.code_page = Some(page);
        for entry in &mut self.entries {
            let name = names::decode(&entry.raw, Some(page));
            entry.path = names::sanitize(&name, self.backslashes);
        }
    }
}

#[derive(Debug)]
pub enum Error {
    /// An entry or the whole archive is encrypted and no password was given.
    PasswordRequired,
    /// The password given does not open it.
    WrongPassword,
    /// Not an archive anything here can read.
    Unsupported,
    /// The archive is damaged; the text is the reader's own explanation.
    Corrupt(String),
    /// The destination ran out of room.
    NoSpace,
    Cancelled,
    Io(std::io::Error),
    /// A helper program failed; the text is what it said.
    Tool(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PasswordRequired => write!(f, "a password is required"),
            Self::WrongPassword => write!(f, "the password is wrong"),
            Self::Unsupported => write!(f, "not a supported archive"),
            Self::Corrupt(text) => write!(f, "the archive is damaged: {text}"),
            Self::NoSpace => write!(f, "no space left on the destination"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::Io(error) => write!(f, "{error}"),
            Self::Tool(text) => write!(f, "{text}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        if error.raw_os_error() == Some(libc::ENOSPC) {
            Self::NoSpace
        } else {
            Self::Io(error)
        }
    }
}

/// Shared between a worker and the window: how far it got, and whether to stop.
///
/// Progress is in abstract units: bytes of the archive read for libarchive, percent for the
/// 7z program. Only the ratio means anything.
#[derive(Debug, Default)]
pub struct Control {
    cancelled: AtomicBool,
    done: AtomicU64,
    total: AtomicU64,
    current: Mutex<String>,
}

impl Control {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn set_total(&self, total: u64) {
        self.total.store(total, Ordering::Relaxed);
    }

    pub fn set_done(&self, done: u64) {
        self.done.store(done, Ordering::Relaxed);
    }

    /// The fraction done, or `None` before the total is known.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        let done = self.done.load(Ordering::Relaxed);
        // reason: a progress fraction; f32 precision is plenty for a bar.
        #[allow(clippy::cast_precision_loss)]
        (total > 0).then(|| (done.min(total) as f32) / (total as f32))
    }

    /// The name of the entry being worked on.
    pub fn set_current(&self, name: &str) {
        if let Ok(mut current) = self.current.lock() {
            name.clone_into(&mut current);
        }
    }

    pub fn current(&self) -> String {
        self.current.lock().map(|c| c.clone()).unwrap_or_default()
    }
}

/// Lists an archive. `page` forces the code page for names that are not UTF-8.
pub fn list(path: &Path, password: Option<&str>, page: Option<CodePage>) -> Result<Listing, Error> {
    match format::backend_for(path)? {
        Backend::Libarchive => libarchive::list(path, password, page),
        Backend::SevenZip => sevenzip::list(path, password),
    }
}

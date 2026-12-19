// SPDX-License-Identifier: GPL-3.0-only

//! Dragging entries out of the archive window.
//!
//! A Wayland drag source never learns where it was dropped, so the drag offers two kinds of
//! data and the target picks:
//!
//! - [`MIME`], taken by the file manager (its tabs, its sidebar, the desktop) and by other
//!   archive windows: who the archiver is on the session bus and which drag this is. The
//!   target then calls `ExtractTo` on [`Service`] with a folder, and the window unpacks the
//!   selection straight there, with its progress window and its questions. The call returns
//!   once that is over, so another archive window knows when to add what landed;
//! - `text/uri-list`, for any other program: the selection is unpacked into a folder of the
//!   cache when the target asks for it - on the drop - and the list names what landed there.
//!
//! The data and the interface are a contract with `wmde-files` (`src/archiver.rs` there).

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use cosmic::iced::clipboard::mime::AsMimeTypes;
use tokio::sync::mpsc::UnboundedSender;

use crate::engine::extract::{self, KeepBoth};
use crate::engine::{CodePage, Control, disk};

/// The type the file manager takes first: `<unique bus name>\n<token>\n`.
pub const MIME: &str = "application/x-wmde-archiver-extract";
/// Where [`Service`] is served.
pub const PATH: &str = "/fun/wmde/Archiver";
/// The interface of [`Service`].
const INTERFACE: &str = "fun.wmde.Archiver.Drop";

const URI_LIST: &str = "text/uri-list";

/// The selection a press on a row offers for dragging, kept by the window to check the
/// `ExtractTo` that may follow the drop.
#[derive(Clone, Debug)]
pub struct Offer {
    pub token: u64,
    pub selection: Vec<String>,
    /// The folder of the archive the selection is taken from.
    pub base: String,
    /// The unpacked size of the selection.
    pub size: u64,
}

impl Offer {
    pub fn new(selection: Vec<String>, base: String, size: u64) -> Self {
        Offer {
            token: token(),
            selection,
            base,
            size,
        }
    }
}

/// A token nobody guesses: the drop target has to have been handed it.
fn token() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos()),
    );
    hasher.finish()
}

/// What the clipboard thread has to tell the window.
#[derive(Clone, Debug)]
pub enum Note {
    /// The cache has no room for the selection: nothing was unpacked.
    NoSpace { needed: u64, free: u64, folder: PathBuf },
    Failed(String),
}

/// The data of a drag out of the window.
#[derive(Clone)]
pub struct DragOut {
    /// The window's unique name on the session bus; empty while the service is not up, and
    /// then only the file list is offered.
    pub bus: String,
    pub offer: Offer,
    pub archive: PathBuf,
    pub password: Option<String>,
    pub code_page: Option<CodePage>,
    pub notes: UnboundedSender<Note>,
    /// The file list, made once per drag: a target may ask for it more than once.
    unpacked: Arc<OnceLock<Option<Vec<u8>>>>,
}

impl DragOut {
    pub fn new(
        bus: String,
        offer: Offer,
        archive: PathBuf,
        password: Option<String>,
        code_page: Option<CodePage>,
        notes: UnboundedSender<Note>,
    ) -> Self {
        DragOut {
            bus,
            offer,
            archive,
            password,
            code_page,
            notes,
            unpacked: Arc::new(OnceLock::new()),
        }
    }

    /// Unpacks the selection into a fresh folder of the cache and lists what landed there.
    fn unpack(&self) -> Option<Vec<u8>> {
        let folder = match crate::browser::open_folder() {
            Ok(folder) => folder,
            Err(error) => {
                let _ = self.notes.send(Note::Failed(error.to_string()));
                return None;
            }
        };
        let free = disk::available(&folder).unwrap_or(0);
        if !room(free, self.offer.size) {
            let _ = std::fs::remove_dir(&folder);
            let _ = self.notes.send(Note::NoSpace {
                needed: self.offer.size,
                free,
                folder: folder.parent().map(PathBuf::from).unwrap_or(folder),
            });
            return None;
        }
        let request = extract::Request {
            archive: self.archive.clone(),
            destination: folder.clone(),
            password: self.password.clone(),
            code_page: self.code_page,
            selection: self.offer.selection.clone(),
            base: self.offer.base.clone(),
            smart: false,
        };
        // A fresh folder: a clash only comes from two entries of the same name.
        match extract::extract(&request, &Control::default(), &KeepBoth) {
            Ok(outcome) => Some(uri_list(&outcome.placed)),
            Err(error) => {
                let _ = std::fs::remove_dir_all(&folder);
                tracing::error!("could not unpack the dragged entries: {error}");
                let _ = self.notes.send(Note::Failed(crate::progress::describe(&error)));
                None
            }
        }
    }
}

impl AsMimeTypes for DragOut {
    fn available(&self) -> Cow<'static, [String]> {
        let mut available = Vec::with_capacity(2);
        if !self.bus.is_empty() {
            available.push(MIME.to_owned());
        }
        available.push(URI_LIST.to_owned());
        Cow::Owned(available)
    }

    fn as_bytes(&self, mime_type: &str) -> Option<Cow<'static, [u8]>> {
        match mime_type {
            MIME if !self.bus.is_empty() => Some(Cow::Owned(label(&self.bus, self.offer.token))),
            URI_LIST => self.unpacked.get_or_init(|| self.unpack()).clone().map(Cow::Owned),
            _ => None,
        }
    }
}

/// The content of [`MIME`].
pub fn label(bus: &str, token: u64) -> Vec<u8> {
    format!("{bus}\n{token}\n").into_bytes()
}

/// The bus name and token of a [`label`]; `None` for anything else.
pub fn read_label(data: &[u8]) -> Option<(String, u64)> {
    let text = std::str::from_utf8(data).ok()?;
    let mut lines = text.lines();
    let bus = lines.next()?.to_owned();
    let token = lines.next()?.parse().ok()?;
    Some((bus, token))
}

/// Whether `size` bytes fit where `free` bytes are left, with the engine's reserve kept.
pub fn room(free: u64, size: u64) -> bool {
    free >= size.saturating_add(disk::RESERVE)
}

fn uri_list(paths: &[PathBuf]) -> Vec<u8> {
    let mut list = String::new();
    for path in paths {
        if let Ok(url) = url::Url::from_file_path(path) {
            list.push_str(url.as_str());
            list.push_str("\r\n");
        }
    }
    list.into_bytes()
}

/// Where the window answers an `ExtractTo`: `true` once the selection is unpacked. Dropped
/// unanswered, it answers `false`.
pub type Reply = UnboundedSender<bool>;

/// An `ExtractTo` for the window: the drag's token, the folder and where to answer.
pub type Request = (u64, PathBuf, Reply);

/// The object a drop target calls: unpack the drag `token` into `folder`.
pub struct Service {
    pub requests: UnboundedSender<Request>,
}

#[zbus::interface(name = "fun.wmde.Archiver.Drop")]
impl Service {
    /// Returns once the job is over: `true` when the selection was unpacked into `folder`,
    /// `false` when the window refused the call, the user cancelled or the unpacking failed.
    async fn extract_to(&self, token: u64, folder: String) -> bool {
        let (reply, mut answer) = tokio::sync::mpsc::unbounded_channel();
        if self.requests.send((token, PathBuf::from(folder), reply)).is_err() {
            return false;
        }
        answer.recv().await.unwrap_or(false)
    }
}

/// Asks the archive window `bus` to unpack its drag `token` into `folder`, and waits until it
/// has: `true` when the selection landed there.
pub async fn extract_from(connection: &zbus::Connection, bus: &str, token: u64, folder: &Path) -> zbus::Result<bool> {
    let folder = folder
        .to_str()
        .ok_or_else(|| zbus::Error::Failure("the folder name is not UTF-8".to_owned()))?;
    let reply = connection
        .call_method(Some(bus), PATH, Some(INTERFACE), "ExtractTo", &(token, folder))
        .await?;
    reply.body().deserialize()
}

/// Serves [`Service`] on a connection of its own; the connection is kept by the window and
/// its unique name goes into every drag.
pub async fn serve(requests: UnboundedSender<Request>) -> zbus::Result<zbus::Connection> {
    zbus::connection::Builder::session()
        .serve_at(PATH, Service { requests })
        .build()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_is_name_and_token_on_lines_of_their_own() {
        assert_eq!(label(":1.42", 7), b":1.42\n7\n");
        assert_eq!(read_label(&label(":1.42", 7)), Some((":1.42".to_owned(), 7)));
        assert_eq!(read_label(b"file:///tmp/a\r\n"), None);
    }

    #[test]
    fn room_keeps_the_reserve() {
        let mib = 1024 * 1024;
        assert!(room(100 * mib, 10 * mib));
        assert!(!room(70 * mib, 10 * mib));
        assert!(room(disk::RESERVE, 0));
        assert!(!room(0, u64::MAX));
    }

    #[test]
    fn the_file_list_is_file_urls() {
        let list = uri_list(&[PathBuf::from("/tmp/a b.txt"), PathBuf::from("/tmp/папка")]);
        assert_eq!(
            String::from_utf8(list).unwrap(),
            "file:///tmp/a%20b.txt\r\nfile:///tmp/%D0%BF%D0%B0%D0%BF%D0%BA%D0%B0\r\n"
        );
    }
}

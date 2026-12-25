// SPDX-License-Identifier: GPL-3.0-only

//! The application. It runs in one of two shapes:
//!
//! - an archive window: the archive's name in the title bar, the menu bar on the strip under
//!   it, then the file manager's address row, the list of what lies in the folder shown and
//!   the status bar. What it starts - unpacking, a test, opening a file - runs in the
//!   progress window beside it;
//! - a job without a main window, started by the file manager: the progress window opens
//!   when the job has run long enough or has something to ask, and the process ends with it.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::Arc;
use std::time::Duration;

use cosmic::app::{Core, Settings, Task, WindowAction, WindowType};
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named, key::Physical};
use cosmic::iced::{Length, Size, Subscription, event, window};
use cosmic::ApplicationExt;
use cosmic::prelude::*;
use cosmic::widget;
use cosmic::widget::about::About;
use cosmic::widget::menu::KeyBind;
use cosmic::widget::table::Entity;

use crate::browser::{self, Browser, Column, Dropped, Node, State};
use crate::drag::{self, DragOut, Note, Offer};
use crate::engine::create::Step;
use crate::engine::edit::{self, Change};
use crate::engine::extract::{Outcome, Resolution};
use crate::engine::{Error, Listing};
use crate::fl;
use crate::menu::{self, Action};
use crate::progress::{self, Event, Job, PROGRESS_APP_ID, Phase};
use crate::unity;

/// The archive window's app id: the basename of `res/fun.wmde.Archiver.desktop` and its
/// `Icon=`, and the name the settings are kept under.
pub const APP_ID: &str = "fun.wmde.Archiver";

const REPOSITORY_URL: &str = "https://github.com/Lin-WMDE/wmde-archiver";
/// Problems of every WMDE program are reported in one place.
const ISSUES_URL: &str = "https://github.com/Lin-WMDE/wmde-desktop/issues";

/// The archive window as it opens.
const WINDOW_SIZE: Size = Size::new(860.0, 560.0);

/// How the process starts.
pub enum Flags {
    /// An archive window, empty or showing this archive.
    Browse(Option<PathBuf>),
    /// A job, with no main window.
    Job(Job),
}

/// What the folder chooser was opened for in the archive window.
#[derive(Debug)]
struct Pending {
    selection: Vec<String>,
    base: String,
}

#[derive(Clone, Debug)]
pub enum Message {
    /// A command from the menu bar, a context menu or a key.
    Menu(Action),
    /// A menu opening as a surface of its own.
    Surface(cosmic::surface::Action<Message>),
    /// Redraws a running job and moves its progress to the panel.
    Tick,
    FolderChosen(Option<PathBuf>),
    ArchiveChosen(Option<PathBuf>),
    OpenArchive,
    Worker(Event),
    Listed(Arc<Result<Listing, Error>>),
    /// Files to add, from the chooser or dropped on the window.
    AddFiles(Vec<PathBuf>),
    Dropped(Vec<PathBuf>),
    DeleteConfirm,
    DeleteCancel,
    RenameInput(String),
    RenameConfirm,
    RenameCancel,
    /// A drop on a folder row or on a part of the path: the folder, inside the archive.
    DropOn(String, Dropped),
    /// A drag came over a folder row or a part of the path.
    DropHover(String),
    /// A drag left a folder row or a part of the path, or was let go there unreadable.
    DropLeave(String),
    UnlockInput(String),
    UnlockSubmit,
    OpenFolder(String),
    RowClick(u64, Entity),
    /// The left button let go over a row: a press on a row of a selection narrows it now,
    /// unless a drag took the press.
    RowRelease(u64, Entity),
    /// A press on the list away from the rows: nothing to drag.
    ListPress,
    /// The selection started to drag.
    DragStart,
    /// The window's service on the session bus is up, or could not be.
    DropService(Option<zbus::Connection>),
    /// A drop target - the file manager or another archive window - asks to unpack the drag
    /// with this token into this folder, and waits for the answer.
    ExtractTo(u64, PathBuf, drag::Reply),
    /// The archive window rows were dragged in from has answered: whether they are unpacked,
    /// to be added to this folder inside the archive.
    Brought(String, Result<bool, String>),
    /// Something the drag has to tell from the clipboard thread.
    DragNote(Note),
    NoticeClose,
    RowOpen(u64, Entity),
    /// A right click on a row, before its context menu opens.
    RowPress(u64, Entity),
    GoUp,
    InfoClose,
    Sort(Column),
    /// A key nobody took, in the window it was pressed in.
    Key(window::Id, Key, Option<Physical>, Modifiers),
    Modifiers(Modifiers),
    PasswordInput(String),
    PasswordSubmit,
    PasswordCancel,
    Conflict(Resolution),
    ConflictForAll(bool),
    FormName(String),
    FormFormat(usize),
    FormLevel(usize),
    FormPassword(String),
    FormHideNames(bool),
    FormBrowse,
    FormFolder(Option<PathBuf>),
    FormTest(bool),
    FormTrash(bool),
    FormCreate,
    Cancel,
    Close,
    /// The title bar of the progress window was used, but for its close button.
    Window(window::Id, WindowAction),
    /// A close asked for while the window still exists.
    WindowCloseRequest(window::Id),
    /// A window that is already gone.
    WindowClosed(window::Id),
}

pub struct App {
    core: Core,
    browser: Option<Browser>,
    job: Option<Job>,
    /// A job with no archive window: the process ends with it.
    standalone: bool,
    progress_window: Option<window::Id>,
    unity: Option<unity::Sender>,
    modifiers: Modifiers,
    pending: Option<Pending>,
    /// Paths inside the archive the delete question is about.
    deleting: Option<Vec<String>>,
    /// The rename dialog: the path inside the archive and the name typed so far.
    renaming: Option<(String, String)>,
    /// The information dialog is open.
    info: bool,
    /// A file or folder chooser of the archive window is open. The portal opens every request
    /// in a window of its own, tied to no parent, so the window holds back its commands
    /// itself until the answer comes: one chooser at a time.
    choosing: bool,
    /// What a drag of the selection carries, made at the press on a selected row.
    drag_offer: Option<Offer>,
    /// A press on a row of a selection of several, waiting for the release to narrow it.
    narrow: Option<(u64, Entity)>,
    /// The connection serving `drag::Service`, kept for as long as the window lives; its
    /// unique name goes into every drag.
    bus: Option<zbus::Connection>,
    /// Where the clipboard thread sends what a drag has to tell.
    notes: tokio::sync::mpsc::UnboundedSender<Note>,
    /// The answer owed to the `ExtractTo` the job runs for.
    extracting: Option<drag::Reply>,
    /// The folder of the cache another archive window is unpacking dragged rows into.
    bringing: Option<PathBuf>,
    /// That folder once the job adding from it runs; removed when the job ends.
    brought: Option<PathBuf>,
    /// A message over the window: a title and a text.
    notice: Option<(String, String)>,
    key_binds: HashMap<KeyBind, Action>,
    about: About,
    /// The width of the archive window: a list opened later fits its columns to it.
    window_width: f32,
}

impl App {
    fn title(&self) -> String {
        match &self.browser {
            Some(browser) => fl!("window-title", archive = browser.archive_name()),
            None => fl!("app-title"),
        }
    }

    fn retitle(&mut self) -> Task<Message> {
        let title = self.title();
        match self.core.main_window_id() {
            Some(id) => self.set_window_title(title, id),
            None => Task::none(),
        }
    }

    /// Opens the progress window unless it is open already.
    fn open_progress(&mut self) -> Task<Message> {
        if self.progress_window.is_some() {
            return Task::none();
        }
        let Some(job) = &self.job else {
            return Task::none();
        };
        let title = job.window_title();
        let (id, open) = window::open(job.window().settings(PROGRESS_APP_ID));
        self.progress_window = Some(id);
        // The title the compositor shows is read once, when the window opens.
        let _ = self.set_window_title(title, id);
        open.map(|_| cosmic::action::none())
    }

    /// Asks the question the job stands on: opens the window, or grows the open one to fit
    /// the question, and gives the keyboard to the field the question needs.
    fn ask(&mut self) -> Task<Message> {
        let open = match (self.progress_window, &self.job) {
            (Some(id), Some(job)) => window::resize(id, job.size()),
            _ => self.open_progress(),
        };
        let focus = match self.job.as_ref().map(|job| &job.phase) {
            Some(Phase::Password { .. }) => widget::text_input::focus(progress::password_id()),
            Some(Phase::Form) => widget::text_input::focus(progress::name_id()),
            _ => Task::none(),
        };
        Task::batch([open, focus])
    }

    fn publish(&mut self) {
        let (Some(job), Some(unity)) = (self.job.as_mut(), self.unity.as_ref()) else {
            return;
        };
        // reason: a percentage between 0 and 100.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let percent = (job.fraction() * 100.0) as u8;
        if job.published != Some(percent) {
            job.published = Some(percent);
            unity.send(unity::Update {
                progress: f64::from(percent) / 100.0,
                visible: true,
            });
        }
    }

    /// Ends the job: the process when it has no archive window, the progress window when it
    /// does.
    fn end_job(&mut self) -> Task<Message> {
        // Not unpacked, or the answer was given when it was.
        if let Some(reply) = self.extracting.take() {
            let _ = reply.send(false);
        }
        if let Some(folder) = self.brought.take()
            && let Err(error) = std::fs::remove_dir_all(&folder)
        {
            tracing::warn!("could not remove {}: {error}", folder.display());
        }
        if let Some(unity) = &self.unity {
            unity.send(unity::Update {
                progress: 0.0,
                visible: false,
            });
        }
        if self.standalone {
            return cosmic::iced::exit();
        }
        if let Some(job) = self.job.take()
            && let Some(browser) = self.browser.as_mut()
            && job.problems.is_empty()
            && let Some(password) = job.password()
        {
            // A password that worked once is not asked for again in the same window.
            browser.password = Some(password);
        }
        match self.progress_window.take() {
            Some(id) => window::close(id),
            None => Task::none(),
        }
    }

    /// Starts a job from the archive window; one at a time.
    fn start_job(&mut self, mut job: Job) -> Task<Message> {
        if self.job.is_some() {
            return Task::none();
        }
        let task = job.start();
        self.job = Some(job);
        task
    }

    /// What follows the end of one archive: the next, the report, or the end.
    fn next(&mut self) -> Task<Message> {
        let Some(job) = self.job.as_mut() else {
            return Task::none();
        };
        if job.advance() {
            return job.start();
        }
        if job.problems.is_empty() {
            return self.end_job();
        }
        job.phase = Phase::Finished;
        self.ask()
    }

    fn packed(&mut self, result: &Arc<Result<(), (Step, Error)>>) -> Task<Message> {
        let Some(job) = self.job.as_mut() else {
            return Task::none();
        };
        match result.as_ref() {
            Ok(()) | Err((_, Error::Cancelled)) => self.end_job(),
            Err((step, error)) => {
                job.record(progress::describe(error), Vec::new());
                job.report_title = match step {
                    Step::Create => None,
                    Step::Test => Some(fl!("pack-test-failed")),
                    Step::Trash => Some(fl!("pack-trash-failed")),
                };
                job.phase = Phase::Finished;
                self.ask()
            }
        }
    }

    /// The archive changed: show it again, or say why it did not.
    fn edited(&mut self, result: &Arc<Result<(), Error>>) -> Task<Message> {
        let Some(job) = self.job.as_mut() else {
            return Task::none();
        };
        match result.as_ref() {
            Ok(()) => {
                let end = self.end_job();
                let reload = self.browser.as_mut().map_or_else(Task::none, Browser::load);
                Task::batch([end, reload])
            }
            Err(Error::PasswordRequired | Error::WrongPassword) => {
                let wrong = matches!(result.as_ref(), Err(Error::WrongPassword));
                job.phase = Phase::Password {
                    input: String::new(),
                    wrong,
                };
                self.ask()
            }
            Err(Error::Cancelled) => self.end_job(),
            Err(error) => {
                job.record(progress::describe(error), Vec::new());
                job.phase = Phase::Finished;
                self.ask()
            }
        }
    }

    /// Adds files to the open folder of the archive shown.
    fn add(&mut self, files: Vec<PathBuf>) -> Task<Message> {
        let into = self.browser.as_ref().map(|browser| browser.folder.clone()).unwrap_or_default();
        self.add_into(files, into)
    }

    /// Adds files to the folder `into` of the archive shown (empty for the top).
    fn add_into(&mut self, files: Vec<PathBuf>, into: String) -> Task<Message> {
        if files.is_empty() {
            return Task::none();
        }
        self.change(Change::Add { sources: files, into })
    }

    /// Why the name typed in the rename dialog cannot be taken; `Some("")` when there is
    /// nothing to say but the name is still not one to take (empty, or the old name).
    fn rename_problem(&self) -> Option<String> {
        let (path, input) = self.renaming.as_ref()?;
        let name = input.trim();
        let (parent, old) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
        if name.is_empty() || name == old {
            return Some(String::new());
        }
        if name.contains('/') {
            return Some(fl!("rename-slash"));
        }
        if name == "." || name == ".." {
            return Some(fl!("rename-dots"));
        }
        let to = if parent.is_empty() { name.to_owned() } else { format!("{parent}/{name}") };
        if self.browser.as_ref().is_some_and(|browser| browser.exists(&to)) {
            return Some(fl!("rename-exists", name = name));
        }
        None
    }

    /// Takes the name typed in the rename dialog.
    fn rename(&mut self) -> Task<Message> {
        if self.rename_problem().is_some() {
            return Task::none();
        }
        let Some((path, input)) = self.renaming.take() else {
            return Task::none();
        };
        let to = match path.rsplit_once('/') {
            Some((parent, _)) => format!("{parent}/{}", input.trim()),
            None => input.trim().to_owned(),
        };
        self.change(Change::Rename { moves: vec![(path, to)] })
    }

    /// A drop on the folder `folder` of the archive: files from disk are added to it, the rows
    /// of this window's own drag move into it, rows from another archive window are copied
    /// into it.
    fn drop_on(&mut self, folder: String, dropped: Dropped) -> Task<Message> {
        if let Some(browser) = self.browser.as_mut() {
            browser.drop_hover = None;
        }
        match dropped {
            Dropped::Files(files) => self.add_into(files, folder),
            Dropped::Archive(Some((bus, token))) => {
                let own = self
                    .bus
                    .as_ref()
                    .and_then(zbus::Connection::unique_name)
                    .is_some_and(|name| name.as_str() == bus);
                if !own {
                    return self.bring(bus, token, folder);
                }
                match self.drag_offer.clone() {
                    Some(offer) if offer.token == token => self.move_into(&offer, folder),
                    _ => Task::none(),
                }
            }
            Dropped::Archive(None) => Task::none(),
        }
    }

    /// Rows dragged in from the archive window `bus`: that window unpacks them into a folder
    /// of the cache, with its own progress and questions, and they are added to `into` from
    /// there once it answers.
    fn bring(&mut self, bus: String, token: u64, into: String) -> Task<Message> {
        let Some(browser) = &self.browser else {
            return Task::none();
        };
        if !browser.is_ready() || !browser.editable() || self.choosing {
            return Task::none();
        }
        if self.job.is_some() || self.bringing.is_some() {
            self.notice = Some((fl!("busy-title"), fl!("busy-body")));
            return Task::none();
        }
        let Some(connection) = self.bus.clone() else {
            return Task::none();
        };
        let folder = match browser::open_folder() {
            Ok(folder) => folder,
            Err(error) => {
                tracing::error!("no folder to bring dragged rows through: {error}");
                return Task::none();
            }
        };
        self.bringing = Some(folder.clone());
        cosmic::task::future(async move {
            let result = drag::extract_from(&connection, &bus, token, &folder)
                .await
                .map_err(|error| error.to_string());
            Message::Brought(into, result)
        })
    }

    /// The window the rows came from has answered: add what it unpacked, then let the folder
    /// go with the job that adds from it.
    fn brought(&mut self, into: String, result: Result<bool, String>) -> Task<Message> {
        let Some(folder) = self.bringing.take() else {
            return Task::none();
        };
        let mut sources = Vec::new();
        match result {
            Ok(true) => {
                if let Ok(items) = std::fs::read_dir(&folder) {
                    sources = items.flatten().map(|item| item.path()).collect();
                    sources.sort();
                }
            }
            // That window has shown why, or the user cancelled there.
            Ok(false) => {}
            Err(error) => tracing::error!("the archive window the rows came from did not unpack them: {error}"),
        }
        let mut task = Task::none();
        let mut started = false;
        if !sources.is_empty() {
            if self.job.is_some() {
                self.notice = Some((fl!("busy-title"), fl!("busy-body")));
            } else {
                task = self.add_into(sources, into);
                started = self.job.is_some();
            }
        }
        if started {
            self.brought = Some(folder);
        } else if let Err(error) = std::fs::remove_dir_all(&folder) {
            tracing::warn!("could not remove {}: {error}", folder.display());
        }
        task
    }

    /// Moves the dragged rows into `folder`. Nothing is overwritten: a name already there
    /// stops the whole move.
    fn move_into(&mut self, offer: &Offer, folder: String) -> Task<Message> {
        let Some(browser) = &self.browser else {
            return Task::none();
        };
        // Already there.
        if offer.base == folder {
            return Task::none();
        }
        let title = fl!("move-failed-title");
        if offer
            .selection
            .iter()
            .any(|path| folder == *path || folder.strip_prefix(path.as_str()).is_some_and(|rest| rest.starts_with('/')))
        {
            self.notice = Some((title, fl!("move-into-itself")));
            return Task::none();
        }
        let moves: Vec<(String, String)> = offer
            .selection
            .iter()
            .map(|path| {
                let name = path.rsplit('/').next().unwrap_or(path);
                let to = if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") };
                (path.clone(), to)
            })
            .collect();
        let taken: Vec<&str> = moves
            .iter()
            .filter(|(_, to)| browser.exists(to))
            .map(|(_, to)| to.rsplit('/').next().unwrap_or(to))
            .collect();
        if !taken.is_empty() {
            let place = if folder.is_empty() {
                browser.archive_name()
            } else {
                folder.rsplit('/').next().unwrap_or(&folder).to_owned()
            };
            let names = taken.iter().map(|name| format!("«{name}»")).collect::<Vec<_>>().join(", ");
            self.notice = Some((title, fl!("move-exists", folder = place, names = names)));
            return Task::none();
        }
        if self.job.is_some() {
            self.notice = Some((fl!("busy-title"), fl!("busy-body")));
            return Task::none();
        }
        self.change(Change::Rename { moves })
    }

    /// Starts a change of the archive shown; nothing while a job runs or a chooser is open.
    fn change(&mut self, change: Change) -> Task<Message> {
        let Some(browser) = &self.browser else {
            return Task::none();
        };
        if !browser.is_ready() || !browser.editable() || self.job.is_some() || self.choosing {
            return Task::none();
        }
        let ask_first = browser.password.is_none() && browser.any_encrypted();
        let request = edit::Request {
            archive: browser.archive.clone(),
            change,
            password: browser.password.clone(),
            code_page: browser.code_page(),
            hide_names: browser.hides_names,
        };
        let mut job = Job::edit(request, ask_first);
        if ask_first {
            self.job = Some(job);
            return self.ask();
        }
        let task = job.start();
        self.job = Some(job);
        task
    }

    fn tested(&mut self, result: &Arc<Result<(), Error>>) -> Task<Message> {
        let Some(job) = self.job.as_mut() else {
            return Task::none();
        };
        match result.as_ref() {
            Ok(()) => {
                job.notice = Some(fl!("test-ok"));
                job.phase = Phase::Finished;
                self.ask()
            }
            Err(Error::PasswordRequired | Error::WrongPassword) => {
                let wrong = matches!(result.as_ref(), Err(Error::WrongPassword));
                job.phase = Phase::Password {
                    input: String::new(),
                    wrong,
                };
                self.ask()
            }
            Err(Error::Cancelled) => self.end_job(),
            Err(error) => {
                job.record(progress::describe(error), Vec::new());
                job.phase = Phase::Finished;
                self.ask()
            }
        }
    }

    fn finished(&mut self, result: &Arc<Result<Outcome, Error>>) -> Task<Message> {
        let Some(job) = self.job.as_mut() else {
            return Task::none();
        };
        match result.as_ref() {
            Ok(outcome) => {
                if !outcome.skipped.is_empty() {
                    job.record(
                        fl!("skipped-unsafe", count = outcome.skipped.len()),
                        outcome.skipped.clone(),
                    );
                }
                if job.opens()
                    && let Some(file) = outcome.placed.first()
                {
                    open_with_application(file);
                }
                if let Some(reply) = self.extracting.take() {
                    let _ = reply.send(true);
                }
                self.next()
            }
            Err(Error::PasswordRequired | Error::WrongPassword) => {
                let wrong = matches!(result.as_ref(), Err(Error::WrongPassword));
                job.phase = Phase::Password {
                    input: String::new(),
                    wrong,
                };
                self.ask()
            }
            Err(Error::Cancelled) => self.end_job(),
            Err(error) => {
                job.record(progress::describe(error), Vec::new());
                self.next()
            }
        }
    }

    /// The close button or Alt+F4 on the progress window: stop whatever runs, then go.
    fn close_progress(&mut self) -> Task<Message> {
        let Some(job) = self.job.as_mut() else {
            return Task::none();
        };
        match &job.phase {
            // The worker stops at its next block and reports `Cancelled`, which ends the job
            // once the staging folder has been cleaned up.
            Phase::Running => {
                job.cancel();
                Task::none()
            }
            Phase::Conflict { .. } => {
                if let Phase::Conflict { reply, .. } = std::mem::replace(&mut job.phase, Phase::Running) {
                    let _ = reply.send(None);
                }
                Task::none()
            }
            _ => self.end_job(),
        }
    }

    /// Opens a file from the archive with its application, through a folder in the cache.
    fn open_entry(&mut self, node: &Node) -> Task<Message> {
        let Some(browser) = &self.browser else {
            return Task::none();
        };
        let folder = match browser::open_folder() {
            Ok(folder) => folder,
            Err(error) => {
                tracing::error!("no folder to open files from archives in: {error}");
                return Task::none();
            }
        };
        let base = node.path.rsplit_once('/').map_or("", |(parent, _)| parent).to_owned();
        let job = Job::unpack_selection(
            browser.archive.clone(),
            folder,
            vec![node.path.clone()],
            base,
            browser.password.clone(),
            browser.code_page(),
            true,
        );
        self.start_job(job)
    }

    /// A row of the list asked to open: a folder opens in place, a file in its application.
    fn activate(&mut self, node: Node) -> Task<Message> {
        if node.folder {
            if let Some(browser) = self.browser.as_mut() {
                browser.open_folder(node.path);
            }
            Task::none()
        } else {
            self.open_entry(&node)
        }
    }

    /// Opens a chooser unless one is open already.
    fn choose(&mut self, chooser: Task<Message>) -> Task<Message> {
        if self.choosing {
            return Task::none();
        }
        self.choosing = true;
        chooser
    }

    /// What the commands can act on right now.
    fn menu_state(&self) -> menu::State {
        let idle = self.job.is_none() && !self.choosing;
        let Some(browser) = &self.browser else {
            return menu::State {
                idle,
                ..menu::State::default()
            };
        };
        let ready = idle && browser.is_ready();
        menu::State {
            idle,
            ready,
            editable: ready && browser.editable(),
            selected: browser.selected_count(),
            open: idle && !matches!(browser.state, State::Loading),
            code_page: browser.code_page(),
        }
    }

    fn menu_action(&mut self, action: Action) -> Task<Message> {
        let state = self.menu_state();
        match action {
            Action::OpenArchive if state.idle => return self.choose(ask_archive()),
            Action::Close => {
                if let Some(id) = self.core.main_window_id() {
                    return window::close(id);
                }
            }
            Action::Repository => open_with_application(REPOSITORY_URL),
            Action::ReportProblem => open_with_application(ISSUES_URL),
            Action::About => return self.open_about(self.about.clone()),
            Action::Info if state.ready => self.info = true,
            Action::Reload if state.open => {
                if let Some(browser) = self.browser.as_mut() {
                    return browser.load();
                }
            }
            Action::CodePage(page) if state.ready && state.code_page.is_some() => {
                if let Some(browser) = self.browser.as_mut() {
                    browser.recode(page);
                }
            }
            Action::Open if state.ready => {
                if let Some(node) = self.browser.as_ref().and_then(Browser::selected_node).cloned() {
                    return self.activate(node);
                }
            }
            Action::Extract if state.ready => {
                let Some(browser) = &self.browser else {
                    return Task::none();
                };
                // Nothing selected means what the window shows: the whole archive at the top,
                // the open folder further down.
                let mut selection = browser.selection();
                if selection.is_empty() && !browser.folder.is_empty() {
                    selection.push(browser.folder.clone());
                }
                self.pending = Some(Pending {
                    selection,
                    base: browser.folder.clone(),
                });
                let start = browser.archive.parent().map(Path::to_path_buf);
                return self.choose(ask_folder(start));
            }
            Action::Test if state.ready => {
                if let Some(browser) = &self.browser {
                    let job = Job::test(browser.archive.clone(), browser.password.clone());
                    return self.start_job(job);
                }
            }
            Action::Add if state.editable => return self.choose(ask_files()),
            Action::SelectAll if state.ready => {
                if let Some(browser) = self.browser.as_mut() {
                    browser.select_all();
                }
            }
            Action::Delete if state.editable && state.selected > 0 => {
                if let Some(browser) = &self.browser {
                    self.deleting = Some(browser.selection());
                }
            }
            Action::Rename if state.editable && state.selected == 1 => {
                if let Some(node) = self.browser.as_ref().and_then(Browser::selected_node) {
                    self.renaming = Some((node.path.clone(), node.name.clone()));
                    return Task::batch([
                        widget::text_input::focus(rename_id()),
                        widget::text_input::select_all(rename_id()),
                    ]);
                }
            }
            _ => {}
        }
        Task::none()
    }

    /// A key the window did not take: a command's key, or moving through the folders.
    fn key(&mut self, key: &Key, physical: Option<&Physical>, modifiers: Modifiers) -> Task<Message> {
        // Under an open dialog none of the window's keys act; Escape is `on_escape`.
        if self.info || self.deleting.is_some() || self.renaming.is_some() || self.notice.is_some() {
            return Task::none();
        }
        let bound = self
            .key_binds
            .iter()
            .find(|(bind, _)| bind.matches(modifiers, key, physical))
            .map(|(_, action)| *action);
        if let Some(action) = bound {
            return self.menu_action(action);
        }
        let Some(browser) = self.browser.as_mut() else {
            return Task::none();
        };
        if !browser.is_ready() {
            return Task::none();
        }
        match key {
            Key::Named(Named::Backspace) if modifiers.is_empty() => {
                browser.up();
            }
            Key::Named(Named::ArrowLeft) if modifiers.alt() => browser.back(),
            Key::Named(Named::ArrowRight) if modifiers.alt() => browser.forward(),
            Key::Named(Named::ArrowUp) if modifiers.alt() => {
                browser.up();
            }
            _ => {}
        }
        Task::none()
    }

    /// The data a drag of the selection carries now; `None` when nothing can be dragged.
    fn drag_out(&self) -> Option<DragOut> {
        let browser = self.browser.as_ref()?;
        let offer = self.drag_offer.clone()?;
        // An offer made for another selection is stale: the rows changed under it.
        if self.job.is_some() || self.choosing || offer.selection != browser.selection() {
            return None;
        }
        let bus = self
            .bus
            .as_ref()
            .and_then(zbus::Connection::unique_name)
            .map(ToString::to_string)
            .unwrap_or_default();
        Some(DragOut::new(
            bus,
            offer,
            browser.archive.clone(),
            browser.password.clone(),
            browser.code_page(),
            self.notes.clone(),
        ))
    }

    /// A drop target took a drag of the selection into `folder`: unpack it there, as Unpack
    /// to does, with the questions in the progress window. `reply` hears when that is over;
    /// a refused call drops it, which answers `false`.
    fn extract_to(&mut self, token: u64, folder: PathBuf, reply: drag::Reply) -> Task<Message> {
        let (Some(offer), Some(browser)) = (&self.drag_offer, &self.browser) else {
            return Task::none();
        };
        if offer.token != token {
            tracing::warn!("a drop asked for a drag that is not this window's last");
            return Task::none();
        }
        if self.job.is_some() {
            self.notice = Some((fl!("busy-title"), fl!("busy-body")));
            return Task::none();
        }
        let job = Job::unpack_selection(
            browser.archive.clone(),
            folder,
            offer.selection.clone(),
            offer.base.clone(),
            browser.password.clone(),
            browser.code_page(),
            false,
        );
        self.extracting = Some(reply);
        self.start_job(job)
    }

    fn empty_view(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        widget::container(
            widget::column::with_children([
                widget::text::body(fl!("no-archive")).into(),
                widget::button::standard(fl!("open-archive"))
                    .on_press_maybe((!self.choosing).then_some(Message::OpenArchive))
                    .into(),
            ])
            .spacing(spacing.space_s)
            .align_x(cosmic::iced::Alignment::Center),
        )
        .center(Length::Fill)
        .into()
    }
}

impl cosmic::Application for App {
    type Executor = cosmic::executor::Default;
    type Flags = Flags;
    type Message = Message;

    /// Matches the basename of `res/fun.wmde.Archiver.desktop` and its `Icon=`: the toolkit
    /// hands this out as the Wayland app id, and that is the only thing tying the running
    /// window to its entry and icon.
    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, flags: Self::Flags) -> (Self, Task<Self::Message>) {
        let (notes_tx, mut notes_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App {
            core,
            browser: None,
            job: None,
            standalone: false,
            progress_window: None,
            unity: Some(unity::spawn()),
            modifiers: Modifiers::empty(),
            pending: None,
            deleting: None,
            renaming: None,
            info: false,
            choosing: false,
            drag_offer: None,
            narrow: None,
            bus: None,
            notes: notes_tx,
            extracting: None,
            bringing: None,
            brought: None,
            notice: None,
            key_binds: menu::key_binds(),
            about: About::default()
                .name(fl!("app-title"))
                .icon(widget::icon::from_name(APP_ID))
                .version(env!("CARGO_PKG_VERSION"))
                .author("WMDE")
                .comments(fl!("comment"))
                .license("GPL-3.0-only")
                .license_url("https://spdx.org/licenses/GPL-3.0-only")
                .links([
                    (fl!("repository"), REPOSITORY_URL),
                    (fl!("support"), ISSUES_URL),
                ]),
            window_width: WINDOW_SIZE.width,
        };
        let task = match flags {
            Flags::Browse(archive) => {
                let load = match archive {
                    Some(archive) => {
                        let mut browser = Browser::new(archive, app.window_width);
                        let load = browser.load();
                        app.browser = Some(browser);
                        load
                    }
                    None => Task::none(),
                };
                // The drop service and the two channels that bring its calls and the drag's
                // notes into the window.
                let (requests_tx, mut requests_rx) = tokio::sync::mpsc::unbounded_channel();
                let serve = cosmic::task::future(async move {
                    match drag::serve(requests_tx).await {
                        Ok(connection) => Message::DropService(Some(connection)),
                        Err(error) => {
                            tracing::error!("no drop service on the session bus: {error}");
                            Message::DropService(None)
                        }
                    }
                });
                let requests = cosmic::task::stream(cosmic::iced::futures::stream::poll_fn(move |context| {
                    requests_rx
                        .poll_recv(context)
                        .map(|request| request.map(|(token, folder, reply)| Message::ExtractTo(token, folder, reply)))
                }));
                let notes = cosmic::task::stream(cosmic::iced::futures::stream::poll_fn(move |context| {
                    notes_rx.poll_recv(context).map(|note| note.map(Message::DragNote))
                }));
                Task::batch([app.retitle(), load, serve, requests, notes])
            }
            Flags::Job(mut job) => {
                app.standalone = true;
                let task = match job.phase {
                    Phase::Choosing => ask_folder(None),
                    Phase::Form => Task::none(),
                    _ => job.start(),
                };
                let form = matches!(job.phase, Phase::Form);
                app.job = Some(job);
                if form {
                    // The form is the first thing a packing job shows; nothing to wait for.
                    let ask = app.ask();
                    return (app, Task::batch([task, ask]));
                }
                task
            }
        };
        (app, task)
    }

    /// The menu bar lives on the strip under the title bar: the title bar of the Normal
    /// variant carries only the title and the window buttons.
    fn header_strip(&self) -> Vec<Element<'_, Self::Message>> {
        vec![menu::bar(&self.core, &self.key_binds, self.menu_state())]
    }

    fn on_window_resize(&mut self, id: window::Id, width: f32, _height: f32) {
        if self.core.main_window_id() == Some(id) {
            self.window_width = width;
            if let Some(browser) = self.browser.as_mut() {
                browser.set_window_width(width);
            }
        }
    }

    fn update(&mut self, message: Self::Message) -> Task<Self::Message> {
        match message {
            Message::Menu(action) => return self.menu_action(action),
            Message::Surface(action) => return cosmic::task::message(cosmic::Action::Surface(action)),
            Message::Tick => {
                let due = self
                    .job
                    .as_ref()
                    .is_some_and(|job| matches!(job.phase, Phase::Running) && job.due());
                self.publish();
                if due {
                    return self.open_progress();
                }
            }
            Message::FolderChosen(folder) => {
                self.choosing = false;
                if let Some(job) = self.job.as_mut()
                    && matches!(job.phase, Phase::Choosing)
                {
                    return match folder {
                        Some(folder) => {
                            job.set_destination(folder);
                            job.start()
                        }
                        None => self.end_job(),
                    };
                }
                if let (Some(pending), Some(folder), Some(browser)) = (self.pending.take(), folder, &self.browser) {
                    let job = Job::unpack_selection(
                        browser.archive.clone(),
                        folder,
                        pending.selection,
                        pending.base,
                        browser.password.clone(),
                        browser.code_page(),
                        false,
                    );
                    return self.start_job(job);
                }
            }
            Message::OpenArchive => return self.choose(ask_archive()),
            Message::ArchiveChosen(Some(archive)) => {
                self.choosing = false;
                self.info = false;
                let mut browser = Browser::new(archive, self.window_width);
                let load = browser.load();
                self.browser = Some(browser);
                return Task::batch([self.retitle(), load]);
            }
            Message::ArchiveChosen(None) => self.choosing = false,
            Message::Listed(result) => {
                if let Some(browser) = self.browser.as_mut() {
                    browser.listed(&result);
                    if matches!(browser.state, State::Locked { .. }) {
                        return widget::text_input::focus(progress::password_id());
                    }
                }
            }
            Message::AddFiles(files) => {
                self.choosing = false;
                return self.add(files);
            }
            Message::Dropped(files) => return self.add(files),
            Message::DeleteConfirm => {
                if let Some(names) = self.deleting.take() {
                    return self.change(Change::Delete { names });
                }
            }
            Message::DeleteCancel => self.deleting = None,
            Message::RenameInput(text) => {
                if let Some((_, input)) = self.renaming.as_mut() {
                    *input = text;
                }
            }
            Message::RenameConfirm => return self.rename(),
            Message::RenameCancel => self.renaming = None,
            Message::DropOn(folder, dropped) => return self.drop_on(folder, dropped),
            Message::DropHover(folder) => {
                if let Some(browser) = self.browser.as_mut() {
                    browser.drop_hover = Some(folder);
                }
            }
            Message::DropLeave(folder) => {
                if let Some(browser) = self.browser.as_mut()
                    && browser.drop_hover.as_ref() == Some(&folder)
                {
                    browser.drop_hover = None;
                }
            }
            Message::UnlockInput(text) => {
                if let Some(State::Locked { input, .. }) = self.browser.as_mut().map(|b| &mut b.state) {
                    *input = text;
                }
            }
            Message::UnlockSubmit => {
                if let Some(browser) = self.browser.as_mut()
                    && let State::Locked { input, .. } = &browser.state
                    && !input.is_empty()
                {
                    browser.password = Some(input.clone());
                    return browser.load();
                }
            }
            Message::OpenFolder(folder) => {
                if let Some(browser) = self.browser.as_mut() {
                    browser.open_folder(folder);
                }
            }
            Message::RowClick(generation, entity) => {
                let (ctrl, shift) = (self.modifiers.control(), self.modifiers.shift());
                if let Some(browser) = self.browser.as_mut() {
                    // A plain press on a row of a selection of several keeps the selection for
                    // a drag; the release narrows it if no drag took the press.
                    if !ctrl && !shift && browser.is_selected(generation, entity) && browser.selected_count() > 1 {
                        self.narrow = Some((generation, entity));
                    } else {
                        self.narrow = None;
                        browser.click(generation, entity, ctrl, shift);
                    }
                    // Only a press on a selected row drags.
                    self.drag_offer = browser.is_selected(generation, entity).then(|| browser.offer()).flatten();
                }
            }
            Message::RowRelease(generation, entity) => {
                if self.narrow.take() == Some((generation, entity))
                    && let Some(browser) = self.browser.as_mut()
                {
                    browser.click(generation, entity, false, false);
                    self.drag_offer = browser.offer();
                }
            }
            Message::ListPress => {
                self.narrow = None;
                self.drag_offer = None;
            }
            Message::DragStart => self.narrow = None,
            Message::DropService(connection) => self.bus = connection,
            Message::ExtractTo(token, folder, reply) => return self.extract_to(token, folder, reply),
            Message::Brought(into, result) => return self.brought(into, result),
            Message::DragNote(note) => {
                self.notice = Some(match note {
                    Note::NoSpace { needed, free, folder } => (
                        fl!("drag-no-space-title"),
                        fl!(
                            "drag-no-space",
                            needed = cosmic::units::size(needed),
                            free = cosmic::units::size(free),
                            reserve = cosmic::units::size(crate::engine::disk::RESERVE),
                            folder = folder.to_string_lossy()
                        ),
                    ),
                    Note::Failed(reason) => (fl!("drag-failed-title"), reason),
                });
            }
            Message::NoticeClose => self.notice = None,
            Message::RowOpen(generation, entity) => {
                if let Some(node) = self.browser.as_ref().and_then(|b| b.node(generation, entity)).cloned() {
                    return self.activate(node);
                }
            }
            Message::RowPress(generation, entity) => {
                if let Some(browser) = self.browser.as_mut() {
                    browser.press(generation, entity);
                }
            }
            Message::GoUp => {
                if let Some(browser) = self.browser.as_mut() {
                    browser.up();
                }
            }
            Message::InfoClose => self.info = false,
            Message::Sort(column) => {
                if let Some(browser) = self.browser.as_mut() {
                    browser.sort_by(column);
                }
            }
            Message::Key(id, key, physical, modifiers) => {
                if self.core.main_window_id() == Some(id) {
                    return self.key(&key, physical.as_ref(), modifiers);
                }
            }
            Message::Modifiers(modifiers) => self.modifiers = modifiers,
            Message::Worker(Event::Conflict(path, reply)) => {
                if let Some(job) = self.job.as_mut() {
                    job.phase = Phase::Conflict {
                        path,
                        reply,
                        for_all: false,
                    };
                    return self.ask();
                }
            }
            Message::Worker(Event::Unpacked(result)) => return self.finished(&result),
            Message::Worker(Event::Packed(result)) => return self.packed(&result),
            Message::Worker(Event::Tested(result)) => return self.tested(&result),
            Message::Worker(Event::Edited(result)) => return self.edited(&result),
            Message::FormName(name) => {
                if let Some(form) = self.job.as_mut().and_then(Job::form_mut) {
                    form.name = name;
                    form.error = None;
                }
            }
            Message::FormFormat(format) => {
                if let Some(form) = self.job.as_mut().and_then(Job::form_mut) {
                    form.format = format;
                    form.error = None;
                }
            }
            Message::FormLevel(level) => {
                if let Some(form) = self.job.as_mut().and_then(Job::form_mut) {
                    form.level = level;
                }
            }
            Message::FormPassword(password) => {
                if let Some(form) = self.job.as_mut().and_then(Job::form_mut) {
                    form.password = password;
                }
            }
            Message::FormHideNames(hide) => {
                if let Some(form) = self.job.as_mut().and_then(Job::form_mut) {
                    form.hide_names = hide;
                }
            }
            Message::FormBrowse => {
                if let Some(form) = self.job.as_mut().and_then(Job::form_mut)
                    && !form.browsing
                {
                    form.browsing = true;
                    return ask_archive_folder(form.folder().to_path_buf());
                }
            }
            Message::FormFolder(folder) => {
                if let Some(form) = self.job.as_mut().and_then(Job::form_mut) {
                    form.browsing = false;
                    if let Some(folder) = folder {
                        form.set_folder(folder);
                    }
                }
            }
            Message::FormTest(test) => {
                if let Some(form) = self.job.as_mut().and_then(Job::form_mut) {
                    form.test = test;
                }
            }
            Message::FormTrash(trash) => {
                if let Some(form) = self.job.as_mut().and_then(Job::form_mut) {
                    form.trash = trash;
                }
            }
            Message::FormCreate => {
                if let Some(job) = self.job.as_mut()
                    && matches!(job.phase, Phase::Form)
                    && !job.form_mut().is_some_and(|form| form.browsing)
                    && let Some(task) = job.submit()
                {
                    return task;
                }
            }
            Message::PasswordInput(text) => {
                if let Some(Phase::Password { input, .. }) = self.job.as_mut().map(|job| &mut job.phase) {
                    *input = text;
                }
            }
            Message::PasswordSubmit => {
                if let Some(job) = self.job.as_mut()
                    && let Phase::Password { input, .. } = &job.phase
                    && !input.is_empty()
                {
                    let password = input.clone();
                    job.set_password(password);
                    return job.start();
                }
            }
            Message::PasswordCancel => {
                if let Some(job) = self.job.as_mut() {
                    // Unpacking several archives goes on with the next; anything else stops.
                    if !job.is_unpack() {
                        return self.end_job();
                    }
                    job.record(fl!("password-skipped"), Vec::new());
                    return self.next();
                }
            }
            Message::Conflict(resolution) => {
                if let Some(job) = self.job.as_mut()
                    && matches!(job.phase, Phase::Conflict { .. })
                    && let Phase::Conflict { reply, for_all, .. } =
                        std::mem::replace(&mut job.phase, Phase::Running)
                {
                    let _ = reply.send(Some((resolution, for_all)));
                }
            }
            Message::ConflictForAll(checked) => {
                if let Some(Phase::Conflict { for_all, .. }) = self.job.as_mut().map(|job| &mut job.phase) {
                    *for_all = checked;
                }
            }
            Message::Cancel => {
                if let Some(job) = &self.job {
                    job.cancel();
                }
            }
            Message::Close => return self.end_job(),
            Message::Window(id, action) => return self.core.window_action(id, action),
            Message::WindowCloseRequest(id) => {
                if self.progress_window == Some(id) {
                    return self.close_progress();
                }
            }
            Message::WindowClosed(id) => {
                if self.progress_window == Some(id) {
                    self.progress_window = None;
                    if let Some(job) = &self.job {
                        job.cancel();
                    }
                    if self.standalone {
                        return self.end_job();
                    }
                    self.job = None;
                }
            }
        }
        Task::none()
    }

    /// A notice, the information about the archive, the rename dialog or the delete question,
    /// over the archive window.
    fn dialog(&self) -> Option<Element<'_, Self::Message>> {
        if let Some((title, body)) = &self.notice {
            return Some(
                widget::alert(title.clone(), Message::NoticeClose)
                    .body(body.clone())
                    .into(),
            );
        }
        if self.info {
            return self.browser.as_ref().and_then(Browser::info_view);
        }
        if let Some((_, input)) = &self.renaming {
            let problem = self.rename_problem();
            let mut control = widget::column::with_capacity(2)
                .spacing(cosmic::theme::spacing().space_xxs)
                .push(
                    widget::text_input("", input.clone())
                        .on_input(Message::RenameInput)
                        .on_submit(|_| Message::RenameConfirm)
                        .id(rename_id()),
                );
            if let Some(text) = problem.as_ref().filter(|text| !text.is_empty()) {
                control = control.push(widget::text::caption(text.clone()));
            }
            return Some(
                widget::dialog()
                    .title(fl!("rename"))
                    .control(control)
                    .primary_action(
                        widget::button::suggested(fl!("rename"))
                            .on_press_maybe(problem.is_none().then_some(Message::RenameConfirm)),
                    )
                    .secondary_action(widget::button::standard(fl!("cancel")).on_press(Message::RenameCancel))
                    .into(),
            );
        }
        let names = self.deleting.as_ref()?;
        let body = match names.as_slice() {
            [only] => fl!("delete-one", name = only.rsplit('/').next().unwrap_or(only)),
            _ => fl!("delete-many", count = names.len()),
        };
        Some(
            widget::dialog()
                .title(fl!("delete-title"))
                .body(body)
                .primary_action(widget::button::destructive(fl!("delete")).on_press(Message::DeleteConfirm))
                .secondary_action(widget::button::standard(fl!("cancel")).on_press(Message::DeleteCancel))
                .into(),
        )
    }

    fn view(&self) -> Element<'_, Self::Message> {
        match &self.browser {
            Some(browser) => browser.view(&self.key_binds, self.menu_state(), self.drag_out()),
            None => self.empty_view(),
        }
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Self::Message> {
        match &self.job {
            Some(job) if self.progress_window == Some(id) => {
                progress::frame(&self.core, id, job.window(), job.header_title(), job.view())
            }
            _ => widget::space::horizontal().into(),
        }
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Self::Message> {
        Some(Message::WindowClosed(id))
    }

    /// Escape, and the X of the dialog's own window: the open dialog closes, as its OK or
    /// Cancel. The dialog has a window of its own, so its keys never reach `App::key`.
    fn on_escape(&mut self) -> Task<Self::Message> {
        self.info = false;
        self.deleting = None;
        self.renaming = None;
        self.notice = None;
        Task::none()
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        let mut subscriptions = vec![event::listen_with(|event, status, id| match event {
            cosmic::iced::Event::Window(window::Event::CloseRequested) => {
                Some(Message::WindowCloseRequest(id))
            }
            cosmic::iced::Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                Some(Message::Modifiers(modifiers))
            }
            cosmic::iced::Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                physical_key,
                modifiers,
                ..
            }) if status == event::Status::Ignored => Some(Message::Key(id, key, Some(physical_key), modifiers)),
            _ => None,
        })];
        if self
            .job
            .as_ref()
            .is_some_and(|job| matches!(job.phase, Phase::Running))
        {
            subscriptions.push(cosmic::iced::time::every(Duration::from_millis(100)).map(|_| Message::Tick));
        }
        Subscription::batch(subscriptions)
    }
}

/// The folder chooser, through the portal, starting in `start` when given.
///
/// Every chooser asks to be modal, which the WMDE portal does not honour yet: it gets no parent
/// window to be modal to. `App::choosing` and `Form::browsing` keep it to one at a time.
fn ask_folder(start: Option<PathBuf>) -> Task<Message> {
    cosmic::task::future(async move {
        let mut dialog = cosmic::dialog::file_chooser::open::Dialog::new()
            .title(fl!("choose-folder"))
            .accept_label(fl!("unpack-here"))
            .modal(true);
        if let Some(start) = start {
            dialog = dialog.directory(start);
        }
        let chosen = dialog
            .open_folder()
            .await
            .ok()
            .and_then(|response| response.url().to_file_path().ok());
        Message::FolderChosen(chosen)
    })
}

/// The folder chooser for where a new archive goes, starting where the form points now.
fn ask_archive_folder(start: PathBuf) -> Task<Message> {
    cosmic::task::future(async move {
        let chosen = cosmic::dialog::file_chooser::open::Dialog::new()
            .title(fl!("choose-archive-folder"))
            .accept_label(fl!("choose"))
            .modal(true)
            .directory(start)
            .open_folder()
            .await
            .ok()
            .and_then(|response| response.url().to_file_path().ok());
        Message::FormFolder(chosen)
    })
}

/// The file chooser for files to add to the archive shown.
fn ask_files() -> Task<Message> {
    cosmic::task::future(async move {
        let chosen = cosmic::dialog::file_chooser::open::Dialog::new()
            .title(fl!("add-files"))
            .accept_label(fl!("add"))
            .modal(true)
            .open_files()
            .await
            .map(|response| response.urls().iter().filter_map(|url| url.to_file_path().ok()).collect())
            .unwrap_or_default();
        Message::AddFiles(chosen)
    })
}

/// The file chooser for an archive to open in an empty window.
fn ask_archive() -> Task<Message> {
    cosmic::task::future(async move {
        let chosen = cosmic::dialog::file_chooser::open::Dialog::new()
            .title(fl!("open-archive"))
            .modal(true)
            .open_file()
            .await
            .ok()
            .and_then(|response| response.url().to_file_path().ok());
        Message::ArchiveChosen(chosen)
    })
}

/// Hands a file or a web address to the application the system opens it with.
///
/// Through `gio open`, not `xdg-open`: the latter knows no WMDE desktop, falls back to its
/// generic mode and types a file by its content alone, so a short text file comes out as
/// `application/octet-stream` and lands in the browser. GIO types it by name and content, as
/// Files does, and reads `wmde-mimeapps.list`.
fn open_with_application(target: impl AsRef<OsStr>) {
    let target = target.as_ref();
    let mut command = process::Command::new("gio");
    command.arg("open");
    command.arg(target);
    if let Err(error) = crate::spawn::detached(&mut command) {
        tracing::error!("could not open {}: {error}", target.display());
    }
}

pub fn run(flags: Flags) -> cosmic::iced::Result {
    let mut settings =
        Settings::default().window_type(WindowType::normal(WINDOW_SIZE, Size::new(360.0, 180.0)));
    if matches!(flags, Flags::Job(_)) {
        settings = settings.no_main_window(true);
    }
    cosmic::app::run::<App>(settings, flags)
}

/// The name field of the rename dialog, which takes the keyboard when the dialog opens.
fn rename_id() -> widget::Id {
    widget::Id::new("rename")
}

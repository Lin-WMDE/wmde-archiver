// SPDX-License-Identifier: GPL-3.0-only

//! The progress window and the job behind it: unpacking one archive after another, asking
//! for a folder, a password or what to do with a name that is taken, and saying what went
//! wrong at the end.
//!
//! The engine runs on a thread of its own. It reports through a channel the window reads as
//! a stream of messages; a question it asks blocks that thread until the window answers.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use cosmic::app::{Chrome, Core, Task, WindowPreset};
use cosmic::iced::futures::stream;
use cosmic::iced::{Alignment, Length, Size, window};
use cosmic::prelude::*;
use cosmic::widget;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::app::Message;
use crate::engine::extract::{self, Ask, Outcome, Request, Resolution};
use crate::engine::{Control, Error};
use crate::fl;

/// The progress window's own app id: the panel groups and paints by app id, so this is what
/// gives the window its own button, its icon (`res/fun.wmde.Archiver.progress.desktop`) and
/// the progress bar. Four places carry it - that entry, the icon, this constant and the tiling
/// exception in wmde-comp.
pub const PROGRESS_APP_ID: &str = "fun.wmde.Archiver.progress";

/// Resizable, as the file manager's operations window is; no maximize, nothing to fill a
/// screen with.
pub const PROGRESS_WINDOW: WindowPreset =
    WindowPreset::utility(Size::new(460.0, 200.0), Size::new(360.0, 170.0));

/// How long a job runs before it is worth a window. Unpacking a small archive finishes well
/// inside this, and nothing flashes on screen.
pub const OPEN_DELAY: Duration = Duration::from_millis(500);

/// Where the archives go.
#[derive(Clone, Debug)]
pub enum Destination {
    /// Next to each archive, in a folder named after it unless it has a single top item.
    Beside,
    /// Into this folder, as they are.
    Folder(PathBuf),
    /// Into a folder asked for first.
    Ask,
}

/// What the worker tells the window.
#[derive(Clone, Debug)]
pub enum Event {
    /// A file is about to land where one already is. The answer goes back on the sender;
    /// `None` cancels the job.
    Conflict(PathBuf, mpsc::Sender<Option<(Resolution, bool)>>),
    Done(Arc<Result<Outcome, Error>>),
}

/// Where the job stands.
#[derive(Debug)]
pub enum Phase {
    /// Waiting for the folder chooser.
    Choosing,
    Running,
    Password { input: String, wrong: bool },
    Conflict {
        path: PathBuf,
        reply: mpsc::Sender<Option<(Resolution, bool)>>,
        for_all: bool,
    },
    /// All archives done, with something to report.
    Finished,
}

/// Something that went wrong with one archive.
#[derive(Debug)]
pub struct Problem {
    pub archive: String,
    pub text: String,
    /// Entries left out, by their names in the archive.
    pub names: Vec<String>,
}

pub struct Job {
    archives: Vec<PathBuf>,
    pub destination: Destination,
    index: usize,
    password: Option<String>,
    pub phase: Phase,
    control: Arc<Control>,
    started: Instant,
    pub problems: Vec<Problem>,
    /// The last whole percent sent to the panel.
    pub published: Option<u8>,
}

impl Job {
    pub fn new(archives: Vec<PathBuf>, destination: Destination) -> Self {
        let phase = match destination {
            Destination::Ask => Phase::Choosing,
            _ => Phase::Running,
        };
        Job {
            archives,
            destination,
            index: 0,
            password: None,
            phase,
            control: Arc::new(Control::default()),
            started: Instant::now(),
            problems: Vec::new(),
            published: None,
        }
    }

    fn archive(&self) -> &Path {
        &self.archives[self.index]
    }

    fn archive_name(&self) -> String {
        file_name(self.archive())
    }

    /// Starts the engine on the current archive.
    pub fn start(&mut self) -> Task<Message> {
        let archive = self.archive().to_path_buf();
        let (destination, smart) = match &self.destination {
            Destination::Folder(folder) => (folder.clone(), false),
            Destination::Beside | Destination::Ask => (
                archive.parent().map(Path::to_path_buf).unwrap_or_default(),
                true,
            ),
        };
        let request = Request {
            archive,
            destination,
            password: self.password.clone(),
            smart,
            ..Request::default()
        };
        self.phase = Phase::Running;
        self.control = Arc::new(Control::default());
        let control = self.control.clone();

        let (tx, mut rx) = unbounded_channel();
        std::thread::spawn(move || {
            let asker = Asker(tx.clone());
            let result = extract::extract(&request, &control, &asker);
            let _ = tx.send(Event::Done(Arc::new(result)));
        });
        cosmic::task::stream(stream::poll_fn(move |context| {
            rx.poll_recv(context).map(|event| event.map(Message::Worker))
        }))
    }

    pub fn cancel(&self) {
        self.control.cancel();
    }

    /// Whether the job has run long enough to deserve its window.
    pub fn due(&self) -> bool {
        self.started.elapsed() >= OPEN_DELAY
    }

    /// The fraction done over all archives.
    pub fn fraction(&self) -> f32 {
        let current = self.control.fraction().unwrap_or(0.0);
        // reason: a handful of archives; f32 is plenty for a progress bar.
        #[allow(clippy::cast_precision_loss)]
        let total = self.archives.len() as f32;
        #[allow(clippy::cast_precision_loss)]
        let done = self.index as f32;
        ((done + current) / total).clamp(0.0, 1.0)
    }

    /// Moves to the next archive; `false` when there is none.
    pub fn advance(&mut self) -> bool {
        self.index += 1;
        self.password = None;
        self.index < self.archives.len()
    }

    pub fn set_password(&mut self, password: String) {
        self.password = Some(password);
    }

    /// Records what an archive left out or why it failed.
    pub fn record(&mut self, text: String, names: Vec<String>) {
        self.problems.push(Problem {
            archive: self.archive_name(),
            text,
            names,
        });
    }

    /// The title in the window's header bar: it is redrawn every frame, so it can count.
    pub fn header_title(&self) -> String {
        match self.phase {
            Phase::Running => {
                // reason: a percentage between 0 and 100.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let percent = (self.fraction() * 100.0) as u32;
                fl!("progress-percent", percent = percent)
            }
            _ => fl!("progress-title"),
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        match &self.phase {
            Phase::Choosing => widget::space::horizontal().into(),
            Phase::Running => self.running_view(),
            Phase::Password { input, wrong } => self.password_view(input, *wrong),
            Phase::Conflict { path, for_all, .. } => conflict_view(path, *for_all),
            Phase::Finished => self.finished_view(),
        }
    }

    fn running_view(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let (space_xxs, space_s) = (spacing.space_xxs, spacing.space_s);

        let mut what = fl!("unpacking", archive = self.archive_name());
        if self.archives.len() > 1 {
            let (number, count) = (self.index + 1, self.archives.len());
            what = fl!("unpacking-of", what = what, number = number, count = count);
        }
        widget::column::with_children([
            widget::text::body(what).into(),
            widget::determinate_linear(self.fraction())
                .width(Length::Fill)
                .girth(Length::Fixed(4.0))
                .into(),
            widget::text::caption(self.control.current()).into(),
            widget::row::with_children([
                widget::space::horizontal().into(),
                widget::button::standard(fl!("cancel"))
                    .on_press(Message::Cancel)
                    .into(),
            ])
            .spacing(space_xxs)
            .align_y(Alignment::Center)
            .into(),
        ])
        .spacing(space_xxs)
        .padding(space_s)
        .width(Length::Fill)
        .into()
    }

    fn password_view(&self, input: &str, wrong: bool) -> Element<'_, Message> {
        let mut control = widget::column::with_capacity(2).spacing(cosmic::theme::spacing().space_xxs);
        control = control.push(
            widget::text_input("", input.to_owned())
                .password()
                .on_input(Message::PasswordInput)
                .on_submit(|_| Message::PasswordSubmit)
                .id(password_id()),
        );
        if wrong {
            control = control.push(widget::text::caption(fl!("password-wrong")));
        }
        widget::dialog()
            .title(fl!("password-title"))
            .body(fl!("password-body", archive = self.archive_name()))
            .control(control)
            .primary_action(widget::button::suggested(fl!("unpack")).on_press(Message::PasswordSubmit))
            .secondary_action(widget::button::standard(fl!("cancel")).on_press(Message::PasswordCancel))
            .into()
    }

    fn finished_view(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let mut lines = widget::column::with_capacity(self.problems.len()).spacing(spacing.space_xxs);
        for problem in &self.problems {
            lines = lines.push(widget::text::body(format!("{}: {}", problem.archive, problem.text)));
            for name in &problem.names {
                lines = lines.push(widget::text::caption(name.clone()));
            }
        }
        widget::dialog()
            .title(fl!("finished-title"))
            .control(widget::scrollable(lines).height(Length::Fill))
            .primary_action(widget::button::standard(fl!("close")).on_press(Message::Close))
            .into()
    }
}

fn conflict_view(path: &Path, for_all: bool) -> Element<'_, Message> {
    let folder = path.parent().map(file_name).unwrap_or_default();
    widget::dialog()
        .title(fl!("conflict-title", name = file_name(path)))
        .body(fl!("conflict-body", folder = folder))
        .control(
            widget::checkbox(for_all)
                .label(fl!("conflict-for-all"))
                .on_toggle(Message::ConflictForAll),
        )
        .primary_action(widget::button::suggested(fl!("replace")).on_press(Message::Conflict(Resolution::Replace)))
        .secondary_action(widget::button::standard(fl!("skip")).on_press(Message::Conflict(Resolution::Skip)))
        .tertiary_action(widget::button::text(fl!("keep-both")).on_press(Message::Conflict(Resolution::KeepBoth)))
        .into()
}

/// The password field, named so it can take the keyboard when the question appears.
pub fn password_id() -> widget::Id {
    widget::Id::new("password")
}

/// What the window says about an error the engine returned.
pub fn describe(error: &Error) -> String {
    match error {
        Error::Unsupported => fl!("error-unsupported"),
        Error::Corrupt(details) => fl!("error-corrupt", details = details.as_str()),
        Error::NoSpace => fl!("error-no-space"),
        Error::Io(error) => error.to_string(),
        Error::Tool(text) => text.clone(),
        Error::PasswordRequired | Error::WrongPassword | Error::Cancelled => error.to_string(),
    }
}

/// Draws the progress window.
pub fn frame<'a>(core: &Core, id: window::Id, title: String, body: Element<'a, Message>) -> Element<'a, Message> {
    PROGRESS_WINDOW.view(
        core,
        id,
        Chrome::dialog(title, Message::WindowCloseRequest(id), Message::WindowDrag(id)),
        widget::container(body).width(Length::Fill).height(Length::Fill),
    )
}

/// The worker's side of a question: send it, block until the window answers.
struct Asker(UnboundedSender<Event>);

impl Ask for Asker {
    fn conflict(&self, existing: &Path) -> Option<(Resolution, bool)> {
        let (reply, answer) = mpsc::channel();
        self.0.send(Event::Conflict(existing.to_path_buf(), reply)).ok()?;
        answer.recv().ok().flatten()
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

// SPDX-License-Identifier: GPL-3.0-only

//! The application. It runs in one of two shapes:
//!
//! - an archive window: the archive's name in the title bar, the commands on the strip under
//!   it, then the path inside the archive and the list of what lies there;
//! - a job without a main window, started by the file manager: the progress window opens
//!   when the job has run long enough or has something to ask, and the process ends with it.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::{Length, Limits, Size, Subscription, event, window};
use cosmic::prelude::*;
use cosmic::widget;

use crate::engine::Error;
use crate::engine::extract::{Outcome, Resolution};
use crate::fl;
use crate::progress::{self, Event, Job, PROGRESS_APP_ID, Phase};
use crate::unity;

/// The archive window's app id: the basename of `res/fun.wmde.Archiver.desktop` and its
/// `Icon=`, and the name the settings are kept under.
pub const APP_ID: &str = "fun.wmde.Archiver";

/// The commands on the strip, in the order they stand there.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    Add,
    Extract,
    Test,
    Delete,
}

impl Command {
    const ALL: [Self; 4] = [Self::Add, Self::Extract, Self::Test, Self::Delete];

    fn label(self) -> String {
        match self {
            Self::Add => fl!("add"),
            Self::Extract => fl!("extract"),
            Self::Test => fl!("test"),
            Self::Delete => fl!("delete"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Add => "add-files-to-archive-symbolic",
            Self::Extract => "extract-archive-symbolic",
            Self::Test => "check-outlined-symbolic",
            Self::Delete => "edit-delete-symbolic",
        }
    }
}

/// How the process starts.
pub enum Flags {
    /// An archive window, empty or showing this archive.
    Browse(Option<PathBuf>),
    /// A job, with no main window.
    Job(Job),
}

#[derive(Clone, Debug)]
pub enum Message {
    Command(Command),
    /// Redraws a running job and moves its progress to the panel.
    Tick,
    FolderChosen(Option<PathBuf>),
    Worker(Event),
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
    FormCreate,
    Cancel,
    Close,
    WindowDrag(window::Id),
    /// A close asked for while the window still exists.
    WindowCloseRequest(window::Id),
    /// A window that is already gone.
    WindowClosed(window::Id),
}

pub struct App {
    core: Core,
    archive: Option<PathBuf>,
    job: Option<Job>,
    progress_window: Option<window::Id>,
    unity: Option<unity::Sender>,
}

impl App {
    fn title(&self) -> String {
        match self.archive.as_deref().and_then(|path| path.file_name()) {
            Some(name) => fl!("window-title", archive = name.to_string_lossy()),
            None => fl!("app-title"),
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
        let (preset, title) = (job.preset(), job.window_title());
        let mut settings = preset.settings(PROGRESS_APP_ID);
        // Without this the toolkit closes the window by itself on a close request and only
        // tells afterwards, too late to stop the worker first.
        settings.exit_on_close_request = false;
        let (id, open) = window::open(settings);
        self.progress_window = Some(id);
        // The title the compositor shows is read once, when the window opens.
        let _ = self.set_window_title(title, id);
        open.map(|_| cosmic::action::none())
    }

    /// Asks the question the job stands on: opens the window and gives the keyboard to the
    /// password field when that is the question.
    fn ask(&mut self) -> Task<Message> {
        let open = self.open_progress();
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

    fn quit(&mut self) -> Task<Message> {
        if let Some(unity) = &self.unity {
            unity.send(unity::Update {
                progress: 0.0,
                visible: false,
            });
        }
        cosmic::iced::exit()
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
            return self.quit();
        }
        job.phase = Phase::Finished;
        self.ask()
    }

    fn packed(&mut self, result: &Arc<Result<(), Error>>) -> Task<Message> {
        let Some(job) = self.job.as_mut() else {
            return Task::none();
        };
        match result.as_ref() {
            Ok(()) | Err(Error::Cancelled) => self.quit(),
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
                self.next()
            }
            Err(Error::PasswordRequired) => {
                job.phase = Phase::Password {
                    input: String::new(),
                    wrong: false,
                };
                self.ask()
            }
            Err(Error::WrongPassword) => {
                job.phase = Phase::Password {
                    input: String::new(),
                    wrong: true,
                };
                self.ask()
            }
            Err(Error::Cancelled) => self.quit(),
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
        match std::mem::replace(&mut job.phase, Phase::Finished) {
            // The worker stops at its next block and reports `Cancelled`, which ends the
            // process once the staging folder has been cleaned up.
            Phase::Running => {
                job.phase = Phase::Running;
                job.cancel();
                Task::none()
            }
            Phase::Conflict { reply, .. } => {
                job.phase = Phase::Running;
                let _ = reply.send(None);
                Task::none()
            }
            _ => self.quit(),
        }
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

    fn init(mut core: Core, flags: Self::Flags) -> (Self, Task<Self::Message>) {
        core.window.title_bar = cosmic::app::TitleBar::Normal;
        let mut app = App {
            core,
            archive: None,
            job: None,
            progress_window: None,
            unity: None,
        };
        let task = match flags {
            Flags::Browse(archive) => {
                app.archive = archive;
                let title = app.title();
                match app.core.main_window_id() {
                    Some(id) => app.set_window_title(title, id),
                    None => Task::none(),
                }
            }
            Flags::Job(mut job) => {
                app.unity = Some(unity::spawn());
                let task = match job.phase {
                    Phase::Choosing => ask_folder(),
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

    /// The commands live on the strip under the title bar: the title bar of the Normal
    /// variant carries only the title and the window buttons.
    fn header_strip(&self) -> Vec<Element<'_, Self::Message>> {
        Command::ALL
            .into_iter()
            .map(|command| {
                widget::button::text(command.label())
                    .leading_icon(widget::icon::from_name(command.icon()).size(16))
                    .into()
            })
            .collect()
    }

    fn update(&mut self, message: Self::Message) -> Task<Self::Message> {
        match message {
            Message::Command(_) => {}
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
                let Some(job) = self.job.as_mut() else {
                    return Task::none();
                };
                return match folder {
                    Some(folder) => {
                        job.set_destination(folder);
                        job.start()
                    }
                    None => self.quit(),
                };
            }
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
            Message::FormCreate => {
                if let Some(job) = self.job.as_mut()
                    && matches!(job.phase, Phase::Form)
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
            Message::Close => return self.quit(),
            Message::WindowDrag(id) => return self.core.drag(Some(id)),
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
                    return self.quit();
                }
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Self::Message> {
        let text = match self.archive {
            Some(_) => self.title(),
            None => fl!("no-archive"),
        };
        widget::container(widget::text::body(text))
            .center(Length::Fill)
            .into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Self::Message> {
        match &self.job {
            Some(job) if self.progress_window == Some(id) => {
                progress::frame(&self.core, id, job.preset(), job.header_title(), job.view())
            }
            _ => widget::space::horizontal().into(),
        }
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Self::Message> {
        Some(Message::WindowClosed(id))
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        let mut subscriptions = vec![event::listen_with(|event, _, id| match event {
            cosmic::iced::Event::Window(window::Event::CloseRequested) => {
                Some(Message::WindowCloseRequest(id))
            }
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

/// The folder chooser, through the portal.
fn ask_folder() -> Task<Message> {
    cosmic::task::future(async {
        let chosen = cosmic::dialog::file_chooser::open::Dialog::new()
            .title(fl!("choose-folder"))
            .accept_label(fl!("unpack-here"))
            .modal(false)
            .open_folder()
            .await
            .ok()
            .and_then(|response| response.url().to_file_path().ok());
        Message::FolderChosen(chosen)
    })
}

pub fn run(flags: Flags) -> cosmic::iced::Result {
    let mut settings = Settings::default()
        .size(Size::new(860.0, 560.0))
        .size_limits(Limits::NONE.min_width(360.0).min_height(180.0));
    if matches!(flags, Flags::Job(_)) {
        settings = settings.no_main_window(true);
    }
    cosmic::app::run::<App>(settings, flags)
}

// SPDX-License-Identifier: GPL-3.0-only

//! The progress window and the job behind it.
//!
//! Two kinds of job: unpacking one archive after another, asking for a folder, a password or
//! what to do with a name that is taken; and packing files into a new archive, asking first
//! how. Either says what went wrong at the end.
//!
//! The engine runs on a thread of its own. It reports through a channel the window reads as
//! a stream of messages; a question it asks blocks that thread until the window answers.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use cosmic::app::{Core, Task, Template, WindowAction, WindowType};
use cosmic::cosmic_config::{self, ConfigGet, ConfigSet};
use cosmic::iced::futures::stream;
use cosmic::iced::{Alignment, Length, Size, window};
use cosmic::prelude::*;
use cosmic::widget;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::app::Message;
use crate::engine::create::{self, After, Format, Level, Step};
use crate::engine::edit;
use crate::engine::extract::{self, Ask, Outcome, Request, Resolution};
use crate::engine::{CodePage, Control, Error};
use crate::fl;

/// The progress window's own app id: the panel groups and paints by app id, so this is what
/// gives the window its own button, its icon (`res/fun.wmde.Archiver.progress.desktop`) and
/// the progress bar. Four places carry it - that entry, the icon, this constant and the tiling
/// exception in wmde-comp.
pub const PROGRESS_APP_ID: &str = "fun.wmde.Archiver.progress";

/// The window's size for what it shows: a progress bar needs little, a question needs its
/// buttons in view, the form its six fields. Resizable, as the file manager's operations
/// window is; no maximize, nothing to fill a screen with.
const RUNNING_SIZE: Size = Size::new(460.0, 200.0);
const QUESTION_SIZE: Size = Size::new(500.0, 330.0);
/// The report is as tall as what it says, its list up to [`LIST_ROWS`] rows.
const REPORT_WIDTH: f32 = 520.0;
/// Rows the report's list shows before it scrolls.
const LIST_ROWS: usize = 10;
/// Height of a line of the report (`text::body` and `text::caption`).
const LINE_HEIGHT: f32 = 17.0;
/// Characters a line of the report holds before it wraps, on the short side: a line counted
/// as wrapped when it is not leaves a little room, while one counted whole when it wraps would
/// make a short list scroll.
const LINE_CHARS: usize = 64;
/// A frame of a pixel on each side: of the window, and of the report's list.
const FRAME: f32 = 2.0;
const FORM_SIZE: Size = Size::new(480.0, 660.0);

/// How long a job runs before it is worth a window. Unpacking a small archive finishes well
/// inside this, and nothing flashes on screen.
const OPEN_DELAY: Duration = Duration::from_millis(500);

/// The settings the form remembers between runs.
const CONFIG_VERSION: u64 = 1;

/// Where unpacked archives go.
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
    Unpacked(Arc<Result<Outcome, Error>>),
    Packed(Arc<Result<(), (Step, Error)>>),
    Tested(Arc<Result<(), Error>>),
    Edited(Arc<Result<(), Error>>),
}

/// Where the job stands.
#[derive(Debug)]
pub enum Phase {
    /// Waiting for the folder chooser.
    Choosing,
    /// The form for a new archive.
    Form,
    Running,
    Password { input: String, wrong: bool },
    Conflict {
        path: PathBuf,
        reply: mpsc::Sender<Option<(Resolution, bool)>>,
        for_all: bool,
    },
    /// Done, with something to report.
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

/// The form for a new archive.
#[derive(Debug)]
pub struct Form {
    sources: Vec<PathBuf>,
    folder: PathBuf,
    pub name: String,
    formats: Vec<Format>,
    format_labels: Vec<String>,
    pub format: usize,
    level_labels: Vec<String>,
    pub level: usize,
    pub password: String,
    pub hide_names: bool,
    /// Read the new archive through once it is written.
    pub test: bool,
    /// Move the packed files to the trash once the archive is written (and tested).
    pub trash: bool,
    /// The folder chooser of Browse is open: Browse and Create wait for it.
    pub browsing: bool,
    pub error: Option<String>,
}

impl Form {
    fn new(sources: Vec<PathBuf>) -> Self {
        let folder = sources
            .first()
            .and_then(|source| source.parent())
            .map(Path::to_path_buf)
            .unwrap_or_default();
        // One file: its name without its extension, as Windows names a zipped file. Several:
        // the folder that holds them.
        let name = match sources.as_slice() {
            [only] if only.is_dir() => file_name(only),
            [only] => {
                let name = file_name(only);
                match name.rsplit_once('.') {
                    Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
                    _ => name,
                }
            }
            _ => Some(file_name(&folder)).filter(|name| !name.is_empty()).unwrap_or_else(|| fl!("archive")),
        };
        let formats: Vec<Format> = Format::ALL.into_iter().filter(|format| format.available()).collect();
        let (remembered_format, remembered_level) = remembered();
        Form {
            sources,
            folder,
            name,
            format_labels: formats.iter().map(|format| format.key().to_owned()).collect(),
            format: remembered_format
                .and_then(|wanted| formats.iter().position(|format| *format == wanted))
                .unwrap_or(0),
            formats,
            level_labels: Level::ALL.into_iter().map(level_label).collect(),
            level: Level::ALL
                .iter()
                .position(|level| *level == remembered_level.unwrap_or_default())
                .unwrap_or(2),
            password: String::new(),
            hide_names: false,
            // Neither is remembered: losing the originals is never a default.
            test: false,
            trash: false,
            browsing: false,
            error: None,
        }
    }

    /// Another folder for the archive, from the folder chooser.
    pub fn set_folder(&mut self, folder: PathBuf) {
        self.folder = folder;
        self.error = None;
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn format(&self) -> Format {
        self.formats[self.format]
    }

    fn level(&self) -> Level {
        Level::ALL[self.level]
    }

    fn target(&self) -> PathBuf {
        self.folder.join(format!("{}{}", self.name.trim(), self.format().extension()))
    }

    /// The request the form describes, or what is wrong with it.
    fn request(&self) -> Result<create::Request, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(fl!("name-empty"));
        }
        if name.contains('/') {
            return Err(fl!("name-slash"));
        }
        let target = self.target();
        if std::fs::symlink_metadata(&target).is_ok() {
            return Err(fl!("name-taken", name = file_name(&target)));
        }
        let format = self.format();
        let password = (format.encrypts() && !self.password.is_empty()).then(|| self.password.clone());
        Ok(create::Request {
            sources: self.sources.clone(),
            target,
            format,
            level: self.level(),
            hide_names: password.is_some() && format.hides_names() && self.hide_names,
            password,
        })
    }

    fn view(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let mut controls = widget::column::with_capacity(6).spacing(spacing.space_s);
        controls = controls.push(field(
            fl!("name"),
            widget::text_input("", self.name.clone())
                .on_input(Message::FormName)
                .on_submit(|_| Message::FormCreate)
                .id(name_id())
                .into(),
        ));
        controls = controls.push(
            widget::row::with_children([
                widget::text::caption(fl!("create-in", folder = self.folder.to_string_lossy()))
                    .width(Length::Fill)
                    .into(),
                widget::button::standard(fl!("browse"))
                    .on_press_maybe((!self.browsing).then_some(Message::FormBrowse))
                    .into(),
            ])
            .spacing(spacing.space_xxs)
            .align_y(Alignment::Center),
        );
        controls = controls.push(field(
            fl!("format"),
            widget::dropdown(&self.format_labels, Some(self.format), Message::FormFormat).into(),
        ));
        controls = controls.push(field(
            fl!("level"),
            widget::dropdown(&self.level_labels, Some(self.level), Message::FormLevel).into(),
        ));
        if self.format().encrypts() {
            controls = controls.push(field(
                fl!("password"),
                widget::text_input(fl!("password-none"), self.password.clone())
                    .password()
                    .on_input(Message::FormPassword)
                    .on_submit(|_| Message::FormCreate)
                    .into(),
            ));
            if self.format().hides_names() && !self.password.is_empty() {
                controls = controls.push(
                    widget::checkbox(self.hide_names)
                        .label(fl!("hide-names"))
                        .on_toggle(Message::FormHideNames),
                );
            }
        }
        controls = controls.push(
            widget::checkbox(self.test)
                .label(fl!("test-after"))
                .on_toggle(Message::FormTest),
        );
        controls = controls.push(
            widget::checkbox(self.trash)
                .label(fl!("trash-after"))
                .on_toggle(Message::FormTrash),
        );
        if let Some(error) = &self.error {
            controls = controls.push(widget::text::caption(error.clone()));
        }

        sheet()
            .title(fl!("create-title"))
            .control(controls)
            .primary_action(
                widget::button::suggested(fl!("create"))
                    .on_press_maybe((!self.browsing).then_some(Message::FormCreate)),
            )
            .secondary_action(widget::button::standard(fl!("cancel")).on_press(Message::Close))
            .into()
    }
}

/// What the job does.
#[derive(Debug)]
enum Work {
    Unpack {
        archives: Vec<PathBuf>,
        destination: Destination,
        index: usize,
        password: Option<String>,
        /// Paths inside the archive; empty for everything.
        selection: Vec<String>,
        /// The folder inside the archive the selection is taken from, dropped from the paths.
        base: String,
        code_page: Option<CodePage>,
        /// Open the one unpacked file with its application afterwards.
        open: bool,
    },
    Test {
        archive: PathBuf,
        password: Option<String>,
    },
    Edit(edit::Request),
    Pack {
        form: Form,
        /// The archive being written, once the form is done.
        target: Option<PathBuf>,
    },
}

pub struct Job {
    work: Work,
    pub phase: Phase,
    /// Said when the job ends well and has something to say: a test that found nothing.
    pub notice: Option<String>,
    control: Arc<Control>,
    started: Instant,
    pub problems: Vec<Problem>,
    /// The last whole percent sent to the panel.
    pub published: Option<u8>,
    /// The title of the report when it is not the work's usual one: an archive that was
    /// written but failed its test, or whose files stayed out of the trash.
    pub report_title: Option<String>,
}

impl Job {
    pub fn unpack(archives: Vec<PathBuf>, destination: Destination) -> Self {
        let phase = match destination {
            Destination::Ask => Phase::Choosing,
            _ => Phase::Running,
        };
        Self::with(
            Work::Unpack {
                archives,
                destination,
                index: 0,
                password: None,
                selection: Vec::new(),
                base: String::new(),
                code_page: None,
                open: false,
            },
            phase,
        )
    }

    /// Unpacks a selection from the archive window into `folder`. With `open`, the one file
    /// selected is opened with its application once it is out.
    pub fn unpack_selection(
        archive: PathBuf,
        folder: PathBuf,
        selection: Vec<String>,
        base: String,
        password: Option<String>,
        code_page: Option<CodePage>,
        open: bool,
    ) -> Self {
        Self::with(
            Work::Unpack {
                archives: vec![archive],
                destination: Destination::Folder(folder),
                index: 0,
                password,
                selection,
                base,
                code_page,
                open,
            },
            Phase::Running,
        )
    }

    /// Reads the whole archive to check it.
    pub fn test(archive: PathBuf, password: Option<String>) -> Self {
        Self::with(Work::Test { archive, password }, Phase::Running)
    }

    /// Adds to or deletes from an archive. With `ask_first`, the password is asked for before
    /// anything runs: some of the archive is encrypted and none is known yet.
    pub fn edit(request: edit::Request, ask_first: bool) -> Self {
        let phase = if ask_first {
            Phase::Password {
                input: String::new(),
                wrong: false,
            }
        } else {
            Phase::Running
        };
        Self::with(Work::Edit(request), phase)
    }

    pub fn pack(sources: Vec<PathBuf>) -> Self {
        Self::with(
            Work::Pack {
                form: Form::new(sources),
                target: None,
            },
            Phase::Form,
        )
    }

    fn with(work: Work, phase: Phase) -> Self {
        Job {
            work,
            phase,
            notice: None,
            control: Arc::new(Control::default()),
            started: Instant::now(),
            problems: Vec::new(),
            published: None,
            report_title: None,
        }
    }

    pub fn is_unpack(&self) -> bool {
        matches!(self.work, Work::Unpack { .. })
    }

    pub fn form_mut(&mut self) -> Option<&mut Form> {
        match &mut self.work {
            Work::Pack { form, .. } => Some(form),
            Work::Unpack { .. } | Work::Test { .. } | Work::Edit(_) => None,
        }
    }

    /// The password the job ended up with, so the window can keep it for the next one.
    pub fn password(&self) -> Option<String> {
        match &self.work {
            Work::Unpack { password, .. } | Work::Test { password, .. } => password.clone(),
            Work::Edit(request) => request.password.clone(),
            Work::Pack { .. } => None,
        }
    }

    /// Whether the job opens the file it unpacked.
    pub fn opens(&self) -> bool {
        matches!(self.work, Work::Unpack { open: true, .. })
    }

    /// The archive the job is working on, by name.
    fn archive_name(&self) -> String {
        match &self.work {
            Work::Unpack { archives, index, .. } => archives.get(*index).map(|a| file_name(a)).unwrap_or_default(),
            Work::Test { archive, .. } => file_name(archive),
            Work::Edit(request) => file_name(&request.archive),
            Work::Pack { form, target } => target.as_deref().map_or_else(|| form.name.clone(), file_name),
        }
    }

    pub fn set_destination(&mut self, folder: PathBuf) {
        if let Work::Unpack { destination, .. } = &mut self.work {
            *destination = Destination::Folder(folder);
        }
    }

    /// Starts the engine on the current archive.
    pub fn start(&mut self) -> Task<Message> {
        let (archives, destination, index, password, selection, base, code_page) = match &self.work {
            Work::Unpack {
                archives,
                destination,
                index,
                password,
                selection,
                base,
                code_page,
                ..
            } => (archives, destination, index, password, selection, base, code_page),
            Work::Test { archive, password } => {
                let (archive, password) = (archive.clone(), password.clone());
                return self.run(move |control, _| {
                    Event::Tested(Arc::new(extract::test(&archive, password.as_deref(), control)))
                });
            }
            Work::Edit(request) => {
                let request = request.clone();
                return self.run(move |control, _| Event::Edited(Arc::new(edit::apply(&request, control))));
            }
            Work::Pack { .. } => return Task::none(),
        };
        let archive = archives[*index].clone();
        let (destination, smart) = match destination {
            Destination::Folder(folder) => (folder.clone(), false),
            Destination::Beside | Destination::Ask => (
                archive.parent().map(Path::to_path_buf).unwrap_or_default(),
                true,
            ),
        };
        let request = Request {
            archive,
            destination,
            password: password.clone(),
            code_page: *code_page,
            selection: selection.clone(),
            base: base.clone(),
            smart,
        };
        self.run(move |control, tx| {
            let asker = Asker(tx.clone());
            Event::Unpacked(Arc::new(extract::extract(&request, control, &asker)))
        })
    }

    /// Checks the form and, if it holds, starts packing. `None` when the form has an error,
    /// which it now shows.
    pub fn submit(&mut self) -> Option<Task<Message>> {
        let Work::Pack { form, target } = &mut self.work else {
            return None;
        };
        let request = match form.request() {
            Ok(request) => request,
            Err(error) => {
                form.error = Some(error);
                return None;
            }
        };
        remember(request.format, request.level);
        *target = Some(request.target.clone());
        let after = After {
            test: form.test,
            trash: form.trash,
        };
        self.started = Instant::now();
        Some(self.run(move |control, _| Event::Packed(Arc::new(create::pack(&request, after, control)))))
    }

    /// Runs `work` on a thread of its own and turns what it sends into messages.
    fn run(
        &mut self,
        work: impl FnOnce(&Control, &UnboundedSender<Event>) -> Event + Send + 'static,
    ) -> Task<Message> {
        self.phase = Phase::Running;
        self.control = Arc::new(Control::default());
        let control = self.control.clone();
        let (tx, mut rx) = unbounded_channel();
        std::thread::spawn(move || {
            let event = work(&control, &tx);
            let _ = tx.send(event);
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

    /// The fraction done over the whole job.
    pub fn fraction(&self) -> f32 {
        let current = self.control.fraction().unwrap_or(0.0);
        match &self.work {
            Work::Unpack { archives, index, .. } => {
                // reason: a handful of archives; f32 is plenty for a progress bar.
                #[allow(clippy::cast_precision_loss)]
                let (done, total) = (*index as f32, archives.len() as f32);
                ((done + current) / total).clamp(0.0, 1.0)
            }
            Work::Pack { .. } | Work::Test { .. } | Work::Edit(_) => current,
        }
    }

    /// Moves to the next archive; `false` when there is none.
    pub fn advance(&mut self) -> bool {
        match &mut self.work {
            Work::Unpack {
                archives,
                index,
                password,
                ..
            } => {
                *index += 1;
                *password = None;
                *index < archives.len()
            }
            Work::Pack { .. } | Work::Test { .. } | Work::Edit(_) => false,
        }
    }

    pub fn set_password(&mut self, given: String) {
        match &mut self.work {
            Work::Unpack { password, .. } | Work::Test { password, .. } => *password = Some(given),
            Work::Edit(request) => request.password = Some(given),
            Work::Pack { .. } => {}
        }
    }

    /// Records what an archive left out or why it failed.
    pub fn record(&mut self, text: String, names: Vec<String>) {
        self.problems.push(Problem {
            archive: self.archive_name(),
            text,
            names,
        });
    }

    /// The size the window needs for the current phase.
    pub fn size(&self) -> Size {
        match self.phase {
            Phase::Choosing | Phase::Running => RUNNING_SIZE,
            Phase::Password { .. } | Phase::Conflict { .. } => QUESTION_SIZE,
            Phase::Finished => self.report_size(),
            Phase::Form => FORM_SIZE,
        }
    }

    /// The size of the report: the title bar, the sheet's padding, its title, the list and the
    /// buttons, as `finished_view` and `Sheet` lay them out.
    fn report_size(&self) -> Size {
        let cosmic::cosmic_theme::Spacing {
            space_m,
            space_s,
            space_l,
            ..
        } = cosmic::theme::spacing();
        let sheet = 2.0 * f32::from(space_m)
            + HEADING_HEIGHT
            + f32::from(space_s)
            + self.report().height()
            // The gap above the buttons, and the buttons: a text button is `space_l` tall.
            + 2.0 * f32::from(space_l);
        Size::new(REPORT_WIDTH, FRAME + title_bar_height() + sheet)
    }

    /// What the report says. One archive's problem is a line over the list of the names it
    /// left out; the problems of several archives all go into the list, each with its names
    /// under it.
    fn report(&self) -> Report {
        let text = |problem: &Problem| format!("{}: {}", problem.archive, problem.text);
        let mut report = Report::default();
        if let [problem] = self.problems.as_slice() {
            report.summary.push(text(problem));
            report.list.extend(problem.names.iter().cloned().map(Row::Name));
        } else {
            for problem in &self.problems {
                report.list.push(Row::Text(text(problem)));
                report.list.extend(problem.names.iter().cloned().map(Row::Name));
            }
        }
        if let Some(notice) = &self.notice {
            report.summary.push(notice.clone());
        }
        report
    }

    pub fn window(&self) -> WindowType {
        Template::Progress { size: self.size() }.into()
    }

    /// The title the compositor shows, read once when the window opens.
    pub fn window_title(&self) -> String {
        match self.work {
            Work::Pack { .. } => fl!("packing-title"),
            Work::Test { .. } => fl!("testing-title"),
            Work::Edit(_) => fl!("updating-title"),
            Work::Unpack { .. } => fl!("progress-title"),
        }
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
            Phase::Form => fl!("create-title"),
            _ => self.window_title(),
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        match (&self.phase, &self.work) {
            (Phase::Form, Work::Pack { form, .. }) => form.view(),
            (Phase::Running, _) => self.running_view(),
            (Phase::Password { input, wrong }, _) => self.password_view(input, *wrong),
            (Phase::Conflict { path, for_all, .. }, _) => conflict_view(path, *for_all),
            (Phase::Finished, _) => self.finished_view(),
            _ => widget::space::horizontal().into(),
        }
    }

    fn running_view(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let what = match &self.work {
            Work::Unpack { archives, index, .. } => {
                let what = fl!("unpacking", archive = self.archive_name());
                if archives.len() > 1 {
                    let (number, count) = (index + 1, archives.len());
                    fl!("unpacking-of", what = what, number = number, count = count)
                } else {
                    what
                }
            }
            Work::Pack { .. } => fl!("packing", archive = self.archive_name()),
            Work::Test { .. } => fl!("testing", archive = self.archive_name()),
            Work::Edit(_) => fl!("updating", archive = self.archive_name()),
        };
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
            .spacing(spacing.space_xxs)
            .align_y(Alignment::Center)
            .into(),
        ])
        .spacing(spacing.space_xxs)
        .padding(spacing.space_s)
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
        sheet()
            .title(fl!("password-title"))
            .body(fl!("password-body", archive = self.archive_name()))
            .control(control)
            .primary_action(
                widget::button::suggested(if self.is_unpack() { fl!("unpack") } else { fl!("continue") })
                    .on_press(Message::PasswordSubmit),
            )
            .secondary_action(widget::button::standard(fl!("cancel")).on_press(Message::PasswordCancel))
            .into()
    }

    fn finished_view(&self) -> Element<'_, Message> {
        let cosmic::cosmic_theme::Spacing {
            space_xxxs,
            space_xxs,
            space_xs,
            space_s,
            ..
        } = cosmic::theme::spacing();
        let report = self.report();
        let mut content = widget::column::with_capacity(2).spacing(space_xs).height(Length::Fill);
        if !report.summary.is_empty() {
            let lines = report.summary.into_iter().map(|line| widget::text::body(line).into());
            content = content.push(widget::column::with_children(lines).spacing(space_xxs));
        }
        if !report.list.is_empty() {
            // Names sit under the archive they belong to, a step in, when the list has both.
            let grouped = report.list.iter().any(|row| matches!(row, Row::Text(_)));
            let rows = report.list.into_iter().map(|row| match row {
                Row::Text(text) => widget::text::body(text).into(),
                Row::Name(name) if grouped => widget::container(widget::text::caption(name))
                    .padding(cosmic::iced::Padding::default().left(f32::from(space_s)))
                    .into(),
                Row::Name(name) => widget::text::caption(name).into(),
            });
            // The right padding is the band the scrollbar runs in: it floats over the rows.
            let rows = widget::column::with_children(rows)
                .spacing(space_xxxs)
                .width(Length::Fill)
                .padding(cosmic::iced::Padding {
                    top: f32::from(space_xxs),
                    right: f32::from(space_s),
                    bottom: f32::from(space_xxs),
                    left: f32::from(space_xs),
                });
            content = content.push(list_box(widget::scrollable(rows).width(Length::Fill).height(Length::Fill)));
        }
        let title = match self.work {
            _ if self.report_title.is_some() => self.report_title.clone().unwrap_or_default(),
            Work::Pack { .. } => fl!("pack-failed"),
            Work::Test { .. } if self.problems.is_empty() => fl!("test-passed"),
            Work::Test { .. } => fl!("test-failed"),
            Work::Edit(_) => fl!("update-failed"),
            Work::Unpack { .. } => fl!("finished-title"),
        };
        // The window is sized to the report (`report_size`); the list takes what is left of
        // it, so a line that wraps more than counted scrolls instead of pushing the buttons out.
        sheet()
            .title(title)
            .control(content)
            .fill()
            .primary_action(widget::button::standard(fl!("close")).on_press(Message::Close))
            .into()
    }
}

/// A question or the form, filling the progress window.
///
/// The layout of libcosmic's `widget::dialog` - title, text, controls, then the buttons - without
/// its card: the dialog is drawn to float over a window, with a background, a frame and a shadow
/// of its own, and inside a window of its own that card showed as a panel with bands of window
/// around it. Here the content lies on the window itself, and the buttons stand at its bottom.
fn sheet<'a>() -> Sheet<'a> {
    Sheet {
        title: None,
        body: None,
        controls: Vec::new(),
        fill: false,
        primary: None,
        secondary: None,
        tertiary: None,
    }
}

struct Sheet<'a> {
    title: Option<String>,
    body: Option<String>,
    controls: Vec<Element<'a, Message>>,
    /// The last control takes the height the window has left, rather than the space above
    /// the buttons.
    fill: bool,
    primary: Option<Element<'a, Message>>,
    secondary: Option<Element<'a, Message>>,
    tertiary: Option<Element<'a, Message>>,
}

impl<'a> Sheet<'a> {
    fn title(mut self, title: String) -> Self {
        self.title = Some(title);
        self
    }

    fn body(mut self, body: String) -> Self {
        self.body = Some(body);
        self
    }

    fn control(mut self, control: impl Into<Element<'a, Message>>) -> Self {
        self.controls.push(control.into());
        self
    }

    fn fill(mut self) -> Self {
        self.fill = true;
        self
    }

    fn primary_action(mut self, button: impl Into<Element<'a, Message>>) -> Self {
        self.primary = Some(button.into());
        self
    }

    fn secondary_action(mut self, button: impl Into<Element<'a, Message>>) -> Self {
        self.secondary = Some(button.into());
        self
    }

    fn tertiary_action(mut self, button: impl Into<Element<'a, Message>>) -> Self {
        self.tertiary = Some(button.into());
        self
    }
}

impl<'a> From<Sheet<'a>> for Element<'a, Message> {
    fn from(sheet: Sheet<'a>) -> Self {
        let cosmic::cosmic_theme::Spacing {
            space_l,
            space_m,
            space_s,
            space_xxs,
            ..
        } = cosmic::theme::spacing();
        // The dialog's own spacing: the text right under the title, the controls apart.
        let mut content = widget::column::with_capacity(2 + 2 * sheet.controls.len());
        let mut gap = None;
        if let Some(title) = sheet.title {
            content = content.push(heading(title));
            gap = Some(space_xxs);
        }
        if let Some(body) = sheet.body {
            if let Some(gap) = gap {
                content = content.push(widget::space::vertical().height(Length::Fixed(gap.into())));
            }
            content = content.push(widget::container(widget::scrollable(widget::text::body(body))).max_height(300.0));
            gap = Some(space_s);
        }
        for control in sheet.controls {
            if gap.is_some() {
                content = content.push(widget::space::vertical().height(Length::Fixed(space_s.into())));
            }
            content = content.push(control);
            gap = Some(space_s);
        }

        let mut buttons = widget::row::with_capacity(4).spacing(space_xxs);
        if let Some(button) = sheet.tertiary {
            buttons = buttons.push(button);
        }
        buttons = buttons.push(widget::space::horizontal());
        if let Some(button) = sheet.secondary {
            buttons = buttons.push(button);
        }
        if let Some(button) = sheet.primary {
            buttons = buttons.push(button);
        }

        let mut sheet_column = widget::column::with_capacity(3);
        if sheet.fill {
            sheet_column = sheet_column.push(content.height(Length::Fill));
        } else {
            sheet_column = sheet_column
                .push(content)
                .push(widget::space::vertical().height(Length::Fill));
        }
        // At least the dialog's gap above the buttons, whatever the window's height.
        sheet_column
            .push(widget::container(buttons).padding(cosmic::iced::Padding::default().top(f32::from(space_l))))
            .padding(space_m)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

/// The title of a sheet: a dialog's title, as `widget::dialog` sets it.
fn heading<'a>(title: String) -> widget::Text<'a, cosmic::Theme, cosmic::Renderer> {
    widget::text::title4(title)
}

/// The line height of [`heading`], for one line of it.
const HEADING_HEIGHT: f32 = 30.0;

/// What the report says: lines over the list, and the list.
#[derive(Default)]
struct Report {
    summary: Vec<String>,
    list: Vec<Row>,
}

/// A row of the report's list.
enum Row {
    /// An archive and what went wrong with it.
    Text(String),
    /// An entry it left out.
    Name(String),
}

impl Row {
    fn text(&self) -> &str {
        match self {
            Row::Text(text) | Row::Name(text) => text,
        }
    }
}

impl Report {
    /// The height `finished_view` lays the report out in: the lines, the gap, the list in its
    /// frame with its padding, up to [`LIST_ROWS`] rows of it.
    fn height(&self) -> f32 {
        let cosmic::cosmic_theme::Spacing {
            space_xxxs,
            space_xxs,
            space_xs,
            ..
        } = cosmic::theme::spacing();
        let summary = lines_height(self.summary.iter().map(String::as_str), f32::from(space_xxs));
        if self.list.is_empty() {
            return summary;
        }
        let gap = if self.summary.is_empty() { 0.0 } else { f32::from(space_xs) };
        let list = lines_height(self.list.iter().map(Row::text), f32::from(space_xxxs));
        let most = lines_height(std::iter::repeat_n("", LIST_ROWS), f32::from(space_xxxs));
        summary + gap + FRAME + 2.0 * f32::from(space_xxs) + list.min(most)
    }
}

/// The height of `lines` of the report, `gap` apart, wraps counted by [`LINE_CHARS`].
fn lines_height<'a>(lines: impl Iterator<Item = &'a str>, gap: f32) -> f32 {
    let (count, rows) = lines.fold((0usize, 0usize), |(count, rows), line| {
        (count + 1, rows + line.chars().count().div_ceil(LINE_CHARS).max(1))
    });
    // reason: counts of lines, far below where f32 loses whole numbers.
    #[allow(clippy::cast_precision_loss)]
    let height = rows as f32 * LINE_HEIGHT + count.saturating_sub(1) as f32 * gap;
    height
}

/// The frame of the report's list: the look of a field, as the archive window's path.
fn list_box<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    widget::container(content)
        .padding(1)
        .class(cosmic::theme::Container::custom(|theme| widget::container::Style {
            background: Some(cosmic::iced::Color::from(theme.cosmic().background(false).base).into()),
            border: cosmic::iced::Border {
                color: cosmic::iced::Color::from(theme.cosmic().background(false).divider),
                width: 1.0,
                radius: [2.0; 4].into(),
            },
            // A one pixel frame drawn between pixels smears over two rows.
            snap: true,
            ..Default::default()
        }))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// The height of the window's title bar, which its size includes. libcosmic's header bar is
/// 32 and the padding above and below it: the theme's (`header_padding`), or the toolkit's
/// for the header density when the theme leaves it unset (`HeaderBar::view`).
fn title_bar_height() -> f32 {
    let padding = cosmic::theme::header_padding();
    let (top, bottom) = if padding == [0, 0, 0, 0] {
        match cosmic::config::header_size() {
            cosmic::cosmic_theme::Density::Compact => (3, 4),
            _ => (7, 8),
        }
    } else {
        (padding[0], padding[2])
    };
    32.0 + f32::from(top) + f32::from(bottom)
}

/// A labelled control of the form: the label over it.
fn field<'a>(label: String, control: Element<'a, Message>) -> Element<'a, Message> {
    widget::column::with_children([widget::text::body(label).into(), control])
        .spacing(cosmic::theme::spacing().space_xxxs)
        .into()
}

fn conflict_view(path: &Path, for_all: bool) -> Element<'_, Message> {
    let folder = path.parent().map(file_name).unwrap_or_default();
    sheet()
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

fn level_label(level: Level) -> String {
    match level {
        Level::Store => fl!("level-store"),
        Level::Fast => fl!("level-fast"),
        Level::Normal => fl!("level-normal"),
        Level::Maximum => fl!("level-maximum"),
    }
}

/// The format and level the form was last submitted with.
fn remembered() -> (Option<Format>, Option<Level>) {
    let Ok(config) = cosmic_config::Config::new(crate::app::APP_ID, CONFIG_VERSION) else {
        return (None, None);
    };
    let format = config.get::<String>("format").ok().and_then(|key| Format::from_key(&key));
    let level = config.get::<String>("level").ok().and_then(|key| Level::from_key(&key));
    (format, level)
}

fn remember(format: Format, level: Level) {
    match cosmic_config::Config::new(crate::app::APP_ID, CONFIG_VERSION) {
        Ok(config) => {
            if let Err(error) = config
                .set("format", format.key().to_owned())
                .and_then(|()| config.set("level", level.key().to_owned()))
            {
                tracing::warn!("could not remember the archive format: {error}");
            }
        }
        Err(error) => tracing::warn!("no settings for {}: {error}", crate::app::APP_ID),
    }
}

/// The password field, named so it can take the keyboard when the question appears.
pub fn password_id() -> widget::Id {
    widget::Id::new("password")
}

/// The name field of the form, which takes the keyboard when the form opens.
pub fn name_id() -> widget::Id {
    widget::Id::new("name")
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
pub fn frame<'a>(
    core: &Core,
    id: window::Id,
    window: WindowType,
    title: String,
    body: Element<'a, Message>,
) -> Element<'a, Message> {
    window.view(
        core,
        id,
        title,
        move |action| match action {
            WindowAction::Close => Message::WindowCloseRequest(id),
            action => Message::Window(id, action),
        },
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

#[cfg(test)]
mod tests {
    use super::*;

    fn report(summary: &[&str], names: usize) -> Report {
        Report {
            summary: summary.iter().map(|line| (*line).to_owned()).collect(),
            list: (0..names).map(|i| Row::Name(format!("../escape-{i}.txt"))).collect(),
        }
    }

    #[test]
    fn lines_count_their_wraps() {
        assert_eq!(lines_height(["a.zip: no password"].into_iter(), 8.0), LINE_HEIGHT);
        assert_eq!(lines_height(["one", "two", "three"].into_iter(), 8.0), 3.0 * LINE_HEIGHT + 16.0);
        let long = "x".repeat(LINE_CHARS * 2 + 1);
        assert_eq!(lines_height([long.as_str()].into_iter(), 8.0), 3.0 * LINE_HEIGHT);
    }

    #[test]
    fn the_report_is_as_tall_as_what_it_says() {
        let cosmic::cosmic_theme::Spacing {
            space_xxxs,
            space_xxs,
            space_xs,
            ..
        } = cosmic::theme::spacing();
        let (row_gap, padding, gap) = (f32::from(space_xxxs), 2.0 * f32::from(space_xxs), f32::from(space_xs));
        // A line and no list.
        assert_eq!(report(&["a.zip: no password"], 0).height(), LINE_HEIGHT);
        // A line over a list of two names.
        assert_eq!(
            report(&["a.zip: 2 left out"], 2).height(),
            LINE_HEIGHT + gap + FRAME + padding + 2.0 * LINE_HEIGHT + row_gap
        );
        // A long list stops at LIST_ROWS rows and scrolls.
        let most = LIST_ROWS as f32 * LINE_HEIGHT + (LIST_ROWS - 1) as f32 * row_gap;
        assert_eq!(report(&["a.zip: 40 left out"], 40).height(), LINE_HEIGHT + gap + FRAME + padding + most);
    }
}

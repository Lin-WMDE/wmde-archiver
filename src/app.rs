// SPDX-License-Identifier: GPL-3.0-only

//! The archive window: the archive's name in the title bar, the commands on the strip under
//! it, then the path inside the archive and the list of what lies there.

use std::path::PathBuf;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::{Length, Limits, Size};
use cosmic::prelude::*;
use cosmic::widget;

use crate::fl;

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

#[derive(Clone, Debug)]
pub enum Message {
    Command(Command),
}

pub struct App {
    core: Core,
    archive: Option<PathBuf>,
}

impl App {
    fn title(&self) -> String {
        match self.archive.as_deref().and_then(|path| path.file_name()) {
            Some(name) => fl!("window-title", archive = name.to_string_lossy()),
            None => fl!("app-title"),
        }
    }
}

impl cosmic::Application for App {
    type Executor = cosmic::executor::Default;
    type Flags = Option<PathBuf>;
    type Message = Message;

    /// Matches the basename of `res/fun.wmde.Archiver.desktop` and its `Icon=`: the toolkit
    /// hands this out as the Wayland app id, and that is the only thing tying the running
    /// window to its entry and icon.
    const APP_ID: &'static str = "fun.wmde.Archiver";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, archive: Self::Flags) -> (Self, Task<Self::Message>) {
        core.window.title_bar = cosmic::app::TitleBar::Normal;
        let mut app = App { core, archive };
        let id = app.core.main_window_id().unwrap();
        let title = app.title();
        let task = app.set_window_title(title, id);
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
            Message::Command(_) => Task::none(),
        }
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
}

pub fn run(archive: Option<PathBuf>) -> cosmic::iced::Result {
    let settings = Settings::default()
        .size(Size::new(860.0, 560.0))
        .size_limits(Limits::NONE.min_width(360.0).min_height(180.0));
    cosmic::app::run::<App>(settings, archive)
}

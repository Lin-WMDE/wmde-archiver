// SPDX-License-Identifier: GPL-3.0-only

//! The menu bar of the archive window, the context menu of its rows and the keys behind
//! both. Every command of the window lives here: there is no row of command buttons.

use std::collections::HashMap;
use std::sync::LazyLock;

use cosmic::iced::keyboard::{Key, key::Named};
use cosmic::widget::menu::{self, ItemHeight, ItemWidth, KeyBind, key_bind::Modifier};
use cosmic::widget::responsive_menu_bar;
use cosmic::{Core, Element};

use crate::app::Message;
use crate::engine::CodePage;
use crate::fl;

/// The width of the menus, the viewer's.
const MENU_WIDTH: u16 = 320;

static MENU_ID: LazyLock<cosmic::widget::Id> = LazyLock::new(|| cosmic::widget::Id::new("responsive-menu"));

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Action {
    OpenArchive,
    Info,
    Close,
    Add,
    /// The one selected row: a folder opens in place, a file in its application.
    Open,
    Extract,
    Test,
    /// The one selected row, under a new name in the same folder.
    Rename,
    Delete,
    Reload,
    CodePage(CodePage),
    Repository,
    ReportProblem,
    About,
    /// On a key only, as in the file manager.
    SelectAll,
}

impl menu::Action for Action {
    type Message = Message;

    fn message(&self) -> Message {
        Message::Menu(*self)
    }
}

/// What the commands can act on right now.
#[derive(Clone, Copy, Debug, Default)]
pub struct State {
    /// No job runs.
    pub idle: bool,
    /// An archive is listed and no job runs.
    pub ready: bool,
    /// Files can be added to and deleted from it.
    pub editable: bool,
    /// Rows selected in the folder shown.
    pub selected: usize,
    /// An archive is open, listed or not, and no job runs: it can be read again.
    pub open: bool,
    /// The code page of names that are not UTF-8; `None` when every name is UTF-8.
    pub code_page: Option<CodePage>,
}

/// The keys of the commands. The menus show them next to their entries; `App::key` runs them.
pub fn key_binds() -> HashMap<KeyBind, Action> {
    let bind = |modifiers: &[Modifier], key: Key| KeyBind {
        modifiers: modifiers.to_vec(),
        key,
    };
    let letter = |c: &str| Key::Character(c.into());
    HashMap::from([
        (bind(&[Modifier::Ctrl], letter("o")), Action::OpenArchive),
        (bind(&[Modifier::Alt], Key::Named(Named::Enter)), Action::Info),
        (bind(&[Modifier::Ctrl], letter("w")), Action::Close),
        (bind(&[Modifier::Ctrl, Modifier::Shift], letter("a")), Action::Add),
        (bind(&[], Key::Named(Named::Enter)), Action::Open),
        (bind(&[Modifier::Ctrl], letter("e")), Action::Extract),
        (bind(&[Modifier::Ctrl], letter("t")), Action::Test),
        (bind(&[], Key::Named(Named::F2)), Action::Rename),
        (bind(&[], Key::Named(Named::Delete)), Action::Delete),
        (bind(&[], Key::Named(Named::F5)), Action::Reload),
        (bind(&[Modifier::Ctrl], letter("a")), Action::SelectAll),
    ])
}

fn entry(label: String, action: Action, enabled: bool) -> menu::Item<Action, String> {
    menu::Item::Entry(menu::Entry::new(label, action).enabled(enabled))
}

pub fn page_label(page: CodePage) -> String {
    match page {
        CodePage::Cp866 => "CP866".to_owned(),
        CodePage::Cp1251 => "CP1251".to_owned(),
    }
}

// reason: cosmic's `into_element` takes the default-hasher HashMap.
#[allow(clippy::implicit_hasher)]
pub fn bar<'a>(core: &Core, key_binds: &HashMap<KeyBind, Action>, state: State) -> Element<'a, Message> {
    let file = vec![
        entry(fl!("menu-open-archive"), Action::OpenArchive, state.idle),
        entry(fl!("menu-info"), Action::Info, state.ready),
        menu::Item::Divider,
        entry(fl!("close"), Action::Close, true),
    ];
    let commands = vec![
        entry(fl!("menu-add"), Action::Add, state.editable),
        entry(fl!("menu-extract"), Action::Extract, state.ready),
        entry(fl!("test"), Action::Test, state.ready),
        entry(fl!("rename"), Action::Rename, state.editable && state.selected == 1),
        entry(fl!("delete"), Action::Delete, state.editable && state.selected > 0),
    ];
    // The code pages only mean something for names that are not UTF-8.
    let pages = CodePage::ALL
        .into_iter()
        .map(|page| {
            menu::Item::Entry(
                menu::Entry::new(page_label(page), Action::CodePage(page))
                    .checked(state.code_page == Some(page))
                    .enabled(state.ready && state.code_page.is_some()),
            )
        })
        .collect();
    let view = vec![
        entry(fl!("reload"), Action::Reload, state.open),
        menu::Item::Divider,
        menu::Item::Folder(fl!("names-encoding"), pages),
    ];
    let help = vec![
        entry(fl!("repository"), Action::Repository, true),
        entry(fl!("report-problem"), Action::ReportProblem, true),
        menu::Item::Divider,
        entry(fl!("about"), Action::About, true),
    ];

    responsive_menu_bar()
        .item_height(ItemHeight::Dynamic(20))
        .item_width(ItemWidth::Uniform(MENU_WIDTH))
        .spacing(cosmic::theme::spacing().space_xxxs.into())
        .into_element(
            core,
            key_binds,
            MENU_ID.clone(),
            Message::Surface,
            vec![
                (fl!("menu-file"), file),
                (fl!("menu-commands"), commands),
                (fl!("menu-view"), view),
                (fl!("menu-help"), help),
            ],
        )
}

/// The context menu of a row. A right click selects the row first, so it acts on the
/// selection like the menu bar does.
// reason: cosmic's `menu::items` takes the default-hasher HashMap.
#[allow(clippy::implicit_hasher)]
pub fn context(key_binds: &HashMap<KeyBind, Action>, state: State) -> Vec<menu::Tree<Message>> {
    menu::items(
        key_binds,
        vec![
            entry(fl!("open"), Action::Open, state.ready && state.selected == 1),
            entry(fl!("menu-extract"), Action::Extract, state.ready),
            entry(fl!("rename"), Action::Rename, state.editable && state.selected == 1),
            entry(fl!("delete"), Action::Delete, state.editable && state.selected > 0),
            menu::Item::Divider,
            entry(fl!("menu-info"), Action::Info, state.ready),
        ],
    )
}

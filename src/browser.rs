// SPDX-License-Identifier: GPL-3.0-only

//! What the archive window shows: the archive as a tree of folders, the folder open in it,
//! and the table of that folder.
//!
//! Archives often store no entries for their folders - `docs/2026/report.txt` alone stands
//! for two folders and a file - so the tree supplies every folder a path passes through.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use cosmic::iced::alignment::Horizontal;
use cosmic::iced::clipboard::mime::AllowedMimeTypes;
use cosmic::iced::{Alignment, Length};
use cosmic::prelude::*;
use cosmic::widget::icon::IconFallback;
use cosmic::widget::table::{self, Entity, ItemCategory, ItemInterface};
use cosmic::widget::{self, Icon};

use crate::app::Message;
use crate::engine::{self, CodePage, Entry, Error, Kind, Listing};
use crate::fl;

/// One item of a folder.
#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    /// The full path inside the archive.
    pub path: String,
    pub folder: bool,
    pub size: Option<u64>,
    pub packed: Option<u64>,
    pub modified: Option<SystemTime>,
    pub encrypted: bool,
}

impl Node {
    fn folder(path: &str) -> Self {
        Node {
            name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            path: path.to_owned(),
            folder: true,
            size: None,
            packed: None,
            modified: None,
            encrypted: false,
        }
    }
}

/// Every folder of the archive with what it holds, folders first and then by name.
#[derive(Debug, Default)]
pub struct Tree {
    children: HashMap<String, Vec<Node>>,
}

impl Tree {
    pub fn build(entries: &[Entry]) -> Self {
        let mut nodes: BTreeMap<String, Node> = BTreeMap::new();
        for entry in entries {
            let Some(path) = &entry.path else { continue };
            let mut prefix = String::new();
            let mut parts = path.split('/').peekable();
            while let Some(part) = parts.next() {
                if parts.peek().is_none() {
                    break;
                }
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(part);
                nodes.entry(prefix.clone()).or_insert_with(|| Node::folder(&prefix));
            }
            let folder = entry.kind == Kind::Dir;
            let node = Node {
                name: path.rsplit('/').next().unwrap_or(path).to_owned(),
                path: path.clone(),
                folder,
                size: (!folder).then_some(entry.size).flatten(),
                packed: (!folder).then_some(entry.packed).flatten(),
                modified: entry.modified,
                encrypted: entry.encrypted,
            };
            match nodes.get_mut(path) {
                // An explicit folder entry only brings its time to the folder made for it.
                Some(existing) if existing.folder && folder => {
                    existing.modified = node.modified.or(existing.modified);
                }
                // The same name twice: the later one wins, as when unpacking.
                _ => {
                    nodes.insert(path.clone(), node);
                }
            }
        }

        // A folder's size is what it holds.
        let mut sizes: HashMap<String, (u64, u64)> = HashMap::new();
        for node in nodes.values().filter(|node| !node.folder) {
            let mut path = node.path.as_str();
            while let Some((parent, _)) = path.rsplit_once('/') {
                let sum = sizes.entry(parent.to_owned()).or_default();
                sum.0 += node.size.unwrap_or(0);
                sum.1 += node.packed.unwrap_or(0);
                path = parent;
            }
        }

        let mut children: HashMap<String, Vec<Node>> = HashMap::new();
        children.entry(String::new()).or_default();
        for (path, mut node) in nodes {
            if node.folder {
                children.entry(path.clone()).or_default();
                let (size, packed) = sizes.get(&path).copied().unwrap_or_default();
                node.size = Some(size);
                node.packed = (packed > 0).then_some(packed);
            }
            let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent).to_owned();
            children.entry(parent).or_default().push(node);
        }
        Tree { children }
    }

    pub fn children(&self, folder: &str) -> &[Node] {
        self.children.get(folder).map_or(&[], Vec::as_slice)
    }

    pub fn has_folder(&self, folder: &str) -> bool {
        self.children.contains_key(folder)
    }
}

/// The columns of the list.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Column {
    #[default]
    Name,
    Size,
    Packed,
    Modified,
    Locked,
}

impl Column {
    pub const ALL: [Self; 5] = [Self::Name, Self::Size, Self::Packed, Self::Modified, Self::Locked];
}

impl std::fmt::Display for Column {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Name => fl!("column-name"),
            Self::Size => fl!("column-size"),
            Self::Packed => fl!("column-packed"),
            Self::Modified => fl!("column-modified"),
            Self::Locked => String::new(),
        };
        f.write_str(&text)
    }
}

impl ItemCategory for Column {
    /// Wide enough for the longest value each column prints; the rest goes to the name.
    fn width(&self) -> Length {
        match self {
            Self::Name => Length::Fill,
            // "1023,9 МБ" and its heading.
            Self::Size | Self::Packed => Length::Fixed(96.0),
            // "25.11.2026 14:05".
            Self::Modified => Length::Fixed(128.0),
            // One 16 px lock.
            Self::Locked => Length::Fixed(32.0),
        }
    }

    fn align(&self) -> Horizontal {
        match self {
            Self::Name | Self::Locked => Horizontal::Left,
            _ => Horizontal::Right,
        }
    }
}

/// One line of the list, its cells rendered when the folder is shown rather than on every
/// frame.
#[derive(Clone)]
pub struct Row {
    pub node: Node,
    size: String,
    packed: String,
    modified: String,
    icon: Icon,
}

impl Row {
    fn new(node: Node) -> Self {
        let icon = node_icon(&node);
        Row {
            size: node.size.map(cosmic::units::size).unwrap_or_default(),
            packed: node.packed.map(cosmic::units::size).unwrap_or_default(),
            modified: node.modified.map(local_time).unwrap_or_default(),
            icon,
            node,
        }
    }
}

impl ItemInterface<Column> for Row {
    fn get_icon(&self, category: Column) -> Option<Icon> {
        match category {
            Column::Name => Some(self.icon.clone()),
            Column::Locked if self.node.encrypted => Some(
                widget::icon::from_name("changes-prevent-symbolic").size(16).icon(),
            ),
            _ => None,
        }
    }

    fn get_text(&self, category: Column) -> Cow<'static, str> {
        match category {
            Column::Name => self.node.name.clone().into(),
            Column::Size => self.size.clone().into(),
            Column::Packed => self.packed.clone().into(),
            Column::Modified => self.modified.clone().into(),
            Column::Locked => Cow::Borrowed(""),
        }
    }

    /// Never called: the order is built when the folder is shown, folders always first.
    fn compare(&self, other: &Self, category: Column) -> std::cmp::Ordering {
        compare(&self.node, &other.node, category)
    }
}

fn compare(a: &Node, b: &Node, category: Column) -> std::cmp::Ordering {
    let by_name = || a.name.to_lowercase().cmp(&b.name.to_lowercase());
    match category {
        Column::Name | Column::Locked => by_name(),
        Column::Size => a.size.cmp(&b.size).then_with(by_name),
        Column::Packed => a.packed.cmp(&b.packed).then_with(by_name),
        Column::Modified => a.modified.cmp(&b.modified).then_with(by_name),
    }
}

/// The icon of a file by its name, falling back to the generic icon of its kind.
fn node_icon(node: &Node) -> Icon {
    if node.folder {
        return widget::icon::from_name("folder").size(16).icon();
    }
    let mime = mime_guess::from_path(&node.name).first_or_octet_stream();
    let exact = format!("{}-{}", mime.type_(), mime.subtype());
    let generic = format!("{}-x-generic", mime.type_());
    widget::icon::from_name(exact)
        .size(16)
        .fallback(Some(IconFallback::Names(vec![
            generic.into(),
            "text-x-generic".into(),
        ])))
        .icon()
}

/// `25.11.2026 14:05` in the local time zone.
fn local_time(time: SystemTime) -> String {
    let seconds = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(since) => libc::time_t::try_from(since.as_secs()).unwrap_or(0),
        Err(before) => -libc::time_t::try_from(before.duration().as_secs()).unwrap_or(0),
    };
    let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: valid pointers; localtime_r fills `tm` or returns null.
    if unsafe { libc::localtime_r(&raw const seconds, tm.as_mut_ptr()) }.is_null() {
        return String::new();
    }
    // SAFETY: localtime_r succeeded.
    let tm = unsafe { tm.assume_init() };
    format!(
        "{:02}.{:02}.{} {:02}:{:02}",
        tm.tm_mday,
        tm.tm_mon + 1,
        tm.tm_year + 1900,
        tm.tm_hour,
        tm.tm_min
    )
}

/// Where the window stands with its archive.
#[derive(Debug)]
pub enum State {
    Loading,
    /// The names are encrypted: nothing to show without the password.
    Locked { input: String, wrong: bool },
    Failed(String),
    Ready,
}

pub struct Browser {
    pub archive: PathBuf,
    pub state: State,
    listing: Option<Listing>,
    tree: Tree,
    /// The folder shown, as a path inside the archive; empty for the top.
    pub folder: String,
    pub table: table::MultiSelectModel<Row, Column>,
    /// The columns shown: the packed size only when the format reports it (libarchive does
    /// not, the 7z program does).
    columns: Vec<Column>,
    /// Bumped on every rebuild: a click carries the number of the table it was made on, and
    /// a click from an older table names a row that may now be another.
    pub generation: u64,
    pub password: Option<String>,
    sort: (Column, bool),
    /// The row a Shift click extends from.
    anchor: Option<Entity>,
    /// The listing itself needed the password: a 7z with encrypted names, which a change
    /// has to keep encrypted.
    pub hides_names: bool,
}

impl Browser {
    pub fn new(archive: PathBuf) -> Self {
        Browser {
            archive,
            state: State::Loading,
            listing: None,
            tree: Tree::default(),
            folder: String::new(),
            table: table::Model::new(Column::ALL.to_vec()),
            columns: Column::ALL.to_vec(),
            generation: 0,
            password: None,
            sort: (Column::Name, true),
            anchor: None,
            hides_names: false,
        }
    }

    pub fn archive_name(&self) -> String {
        self.archive
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Lists the archive on a thread of its own.
    pub fn load(&mut self) -> cosmic::app::Task<Message> {
        self.state = State::Loading;
        let archive = self.archive.clone();
        let password = self.password.clone();
        let page = self.listing.as_ref().and_then(|listing| listing.code_page);
        cosmic::task::future(async move {
            let listed = tokio::task::spawn_blocking(move || engine::list(&archive, password.as_deref(), page))
                .await
                .unwrap_or_else(|error| Err(Error::Tool(error.to_string())));
            Message::Listed(Arc::new(listed))
        })
    }

    pub fn listed(&mut self, result: &Result<Listing, Error>) {
        match result {
            Ok(listing) => {
                self.columns = Column::ALL
                    .into_iter()
                    .filter(|column| *column != Column::Packed || listing.entries.iter().any(|e| e.packed.is_some()))
                    .collect();
                self.tree = Tree::build(&listing.entries);
                self.listing = Some(listing.clone());
                if !self.tree.has_folder(&self.folder) {
                    self.folder.clear();
                }
                self.state = State::Ready;
                self.rebuild();
            }
            Err(Error::PasswordRequired) => {
                self.hides_names = true;
                self.state = State::Locked {
                    input: String::new(),
                    wrong: false,
                }
            }
            Err(Error::WrongPassword) => {
                self.state = State::Locked {
                    input: String::new(),
                    wrong: true,
                }
            }
            Err(error) => self.state = State::Failed(crate::progress::describe(error)),
        }
    }

    /// Whether files can be added to and deleted from this archive here.
    pub fn editable(&self) -> bool {
        self.listing.as_ref().is_some_and(|listing| listing.editable)
    }

    /// Whether anything in it is encrypted: a change then needs the password first.
    pub fn any_encrypted(&self) -> bool {
        self.listing
            .as_ref()
            .is_some_and(|listing| listing.entries.iter().any(|entry| entry.encrypted))
    }

    pub fn code_page(&self) -> Option<CodePage> {
        self.listing.as_ref().and_then(|listing| listing.code_page)
    }

    /// Reads the names again with another code page.
    pub fn recode(&mut self, page: CodePage) {
        if let Some(listing) = self.listing.as_mut() {
            listing.recode(page);
            self.tree = Tree::build(&listing.entries);
            if !self.tree.has_folder(&self.folder) {
                self.folder.clear();
            }
            self.rebuild();
        }
    }

    pub fn open_folder(&mut self, folder: String) {
        if self.tree.has_folder(&folder) {
            self.folder = folder;
            self.anchor = None;
            self.rebuild();
        }
    }

    /// One level up; `false` at the top.
    pub fn up(&mut self) -> bool {
        if self.folder.is_empty() {
            return false;
        }
        let parent = self.folder.rsplit_once('/').map_or("", |(parent, _)| parent).to_owned();
        self.open_folder(parent);
        true
    }

    pub fn sort_by(&mut self, column: Column) {
        self.sort = if self.sort.0 == column {
            (column, !self.sort.1)
        } else {
            // Numbers and times read largest first, names from A.
            (column, matches!(column, Column::Name | Column::Locked))
        };
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let mut nodes = self.tree.children(&self.folder).to_vec();
        let (column, ascending) = self.sort;
        nodes.sort_by(|a, b| {
            b.folder.cmp(&a.folder).then_with(|| {
                let order = compare(a, b, column);
                if ascending { order } else { order.reverse() }
            })
        });
        let mut model = table::Model::new(self.columns.clone());
        for node in nodes {
            let _ = model.insert(Row::new(node));
        }
        model.set_sort(Some((column, ascending)));
        self.table = model;
        self.generation += 1;
        self.anchor = None;
    }

    /// A click on a row: alone it selects that row, with Ctrl it toggles it, with Shift it
    /// selects everything from the last plain click.
    pub fn click(&mut self, generation: u64, entity: Entity, ctrl: bool, shift: bool) {
        if generation != self.generation || !self.table.contains_item(entity) {
            return;
        }
        if shift && let Some(anchor) = self.anchor {
            let (Some(from), Some(to)) = (self.table.position(anchor), self.table.position(entity)) else {
                return;
            };
            let (from, to) = (from.min(to), from.max(to));
            self.clear_selection();
            let rows: Vec<Entity> = self.table.iter().collect();
            for row in rows {
                if self.table.position(row).is_some_and(|at| (from..=to).contains(&at)) {
                    self.table.activate(row);
                }
            }
            return;
        }
        if ctrl {
            // Activating an active row deactivates it.
            self.table.activate(entity);
        } else {
            self.clear_selection();
            self.table.activate(entity);
        }
        self.anchor = Some(entity);
    }

    pub fn select_all(&mut self) {
        self.clear_selection();
        let rows: Vec<Entity> = self.table.iter().collect();
        for row in rows {
            self.table.activate(row);
        }
    }

    fn clear_selection(&mut self) {
        let active: Vec<Entity> = self.table.iter().filter(|row| self.table.is_active(*row)).collect();
        for row in active {
            self.table.activate(row);
        }
    }

    /// The node a double click lands on.
    pub fn node(&self, generation: u64, entity: Entity) -> Option<&Node> {
        (generation == self.generation)
            .then(|| self.table.item(entity))
            .flatten()
            .map(|row| &row.node)
    }

    /// The node of the row with this path in the folder shown.
    pub fn node_at(&self, path: &str) -> Option<&Node> {
        self.table
            .iter()
            .filter_map(|row| self.table.item(row))
            .map(|row| &row.node)
            .find(|node| node.path == path)
    }

    /// The paths inside the archive of the selected rows; empty when nothing is selected.
    pub fn selection(&self) -> Vec<String> {
        self.table
            .iter()
            .filter(|row| self.table.is_active(*row))
            .filter_map(|row| self.table.item(row))
            .map(|row| row.node.path.clone())
            .collect()
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.state, State::Ready)
    }

    pub fn view(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        match &self.state {
            State::Loading => centered(fl!("loading")),
            State::Failed(text) => centered(fl!("open-failed", reason = text.as_str())),
            State::Locked { input, wrong } => {
                let mut control = widget::column::with_capacity(2).spacing(spacing.space_xxs);
                control = control.push(
                    widget::text_input("", input.clone())
                        .password()
                        .on_input(Message::UnlockInput)
                        .on_submit(|_| Message::UnlockSubmit)
                        .id(crate::progress::password_id()),
                );
                if *wrong {
                    control = control.push(widget::text::caption(fl!("password-wrong")));
                }
                widget::container(
                    widget::dialog()
                        .title(fl!("password-title"))
                        .body(fl!("password-body", archive = self.archive_name()))
                        .control(control)
                        .primary_action(
                            widget::button::suggested(fl!("open")).on_press(Message::UnlockSubmit),
                        ),
                )
                .center(Length::Fill)
                .into()
            }
            State::Ready => {
                let generation = self.generation;
                let list = widget::table(&self.table)
                    .on_item_left_click(move |entity| Message::RowClick(generation, entity))
                    .on_item_double_click(move |entity| Message::RowOpen(generation, entity))
                    .on_category_left_click(Message::Sort)
                    // Without a spacing the scrollbar is drawn over the last column.
                    .apply(widget::scrollable)
                    .spacing(spacing.space_xxxs)
                    .width(Length::Fill)
                    .height(Length::Fill);
                let content = widget::column::with_capacity(2)
                    .spacing(spacing.space_xxs)
                    .padding(cosmic::iced::Padding {
                        top: 0.0,
                        right: f32::from(spacing.space_xxs),
                        bottom: f32::from(spacing.space_xxs),
                        left: f32::from(spacing.space_xxs),
                    })
                    .push(self.crumbs())
                    .push(list);
                // Files dropped anywhere on the list go into the folder it shows.
                widget::dnd_destination::dnd_destination_for_data::<Dropped, Message>(content, |dropped, _| {
                    Message::Dropped(dropped.map(|dropped| dropped.0).unwrap_or_default())
                })
                .into()
            }
        }
    }

    /// The path inside the archive: the archive itself, then a button per folder.
    fn crumbs(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let crumb = |label: String, folder: String| -> Element<'static, Message> {
            widget::button::custom(widget::text::body(label))
                .padding(spacing.space_xxxs)
                .class(cosmic::theme::Button::Link)
                .on_press(Message::OpenFolder(folder))
                .into()
        };
        let separator = || -> Element<'static, Message> {
            widget::icon::from_name("go-next-symbolic").size(16).icon().into()
        };
        let mut row = widget::row::with_capacity(8)
            .spacing(spacing.space_xxxs)
            .align_y(Alignment::Center)
            .push(crumb(self.archive_name(), String::new()));
        let mut path = String::new();
        for part in self.folder.split('/').filter(|part| !part.is_empty()) {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(part);
            row = row.push(separator()).push(crumb(part.to_owned(), path.clone()));
        }
        row.into()
    }
}

/// Files dropped on the window, as `text/uri-list`.
#[derive(Clone, Debug)]
pub struct Dropped(pub Vec<PathBuf>);

impl AllowedMimeTypes for Dropped {
    fn allowed() -> Cow<'static, [String]> {
        Cow::Owned(vec!["text/uri-list".to_owned()])
    }
}

impl TryFrom<(Vec<u8>, String)> for Dropped {
    type Error = Box<dyn std::error::Error>;

    fn try_from((data, _): (Vec<u8>, String)) -> Result<Self, Self::Error> {
        let text = std::str::from_utf8(&data)?;
        let mut paths = Vec::new();
        // Comment lines start with `#`; anything but a local file is not something to add.
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
            if let Ok(path) = url::Url::parse(line)?.to_file_path() {
                paths.push(path);
            }
        }
        Ok(Dropped(paths))
    }
}

fn centered(text: String) -> Element<'static, Message> {
    widget::container(widget::text::body(text))
        .center(Length::Fill)
        .into()
}

/// A folder for files opened from archives, under the user's cache. Files left there from
/// earlier runs are cleared after a week: the program they were opened in may still have
/// them open for a while after this one exits.
pub fn open_folder() -> std::io::Result<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".cache")))
        .ok_or_else(|| std::io::Error::other("no cache folder"))?
        .join("wmde-archiver");
    std::fs::create_dir_all(&base)?;
    if let Ok(items) = std::fs::read_dir(&base) {
        let week = std::time::Duration::from_secs(7 * 24 * 3600);
        for item in items.flatten() {
            let old = item
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age > week));
            if old {
                let _ = std::fs::remove_dir_all(item.path());
            }
        }
    }
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|since| since.as_nanos())
        .unwrap_or(0);
    let folder = base.join(format!("open-{}-{nanos:x}", std::process::id()));
    std::fs::create_dir(&folder)?;
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, kind: Kind, size: u64) -> Entry {
        Entry {
            raw: path.as_bytes().to_vec(),
            path: Some(path.to_owned()),
            kind,
            size: Some(size),
            packed: None,
            modified: None,
            encrypted: false,
        }
    }

    #[test]
    fn folders_come_from_paths() {
        let tree = Tree::build(&[
            entry("docs/2026/report.txt", Kind::File, 10),
            entry("docs/top.txt", Kind::File, 5),
            entry("readme", Kind::File, 1),
        ]);
        let top: Vec<_> = tree.children("").iter().map(|n| (n.name.as_str(), n.folder, n.size)).collect();
        assert_eq!(top, [("docs", true, Some(15)), ("readme", false, Some(1))]);
        let docs: Vec<_> = tree.children("docs").iter().map(|n| n.path.as_str()).collect();
        assert_eq!(docs, ["docs/2026", "docs/top.txt"]);
        assert!(tree.has_folder("docs/2026"));
        assert!(!tree.has_folder("readme"));
    }

    #[test]
    fn an_explicit_folder_entry_is_not_doubled() {
        let tree = Tree::build(&[
            entry("a", Kind::Dir, 0),
            entry("a/b.txt", Kind::File, 3),
            entry("a", Kind::Dir, 0),
        ]);
        assert_eq!(tree.children("").len(), 1);
        assert_eq!(tree.children("a").len(), 1);
    }
}

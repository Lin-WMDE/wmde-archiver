// SPDX-License-Identifier: GPL-3.0-only

//! What the archive window shows: the archive as a tree of folders, the folder open in it,
//! and the table of that folder.
//!
//! Archives often store no entries for their folders - `docs/2026/report.txt` alone stands
//! for two folders and a file - so the tree supplies every folder a path passes through.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::clipboard::dnd::DndAction;
use cosmic::iced::clipboard::mime::AllowedMimeTypes;
use cosmic::iced::{Alignment, Border, Length};
use cosmic::prelude::*;
use cosmic::widget::icon::IconFallback;
use cosmic::widget::menu::KeyBind;
use cosmic::widget::table::{self, Entity, ItemCategory, ItemInterface};
use cosmic::widget::{self, DndSource, Icon, RcElementWrapper, Widget};
use gio::prelude::*;

use crate::app::Message;
use crate::drag::{DragOut, Offer};
use crate::engine::{self, CodePage, Entry, Error, Kind, Listing};
use crate::fl;
use crate::menu::{self, Action};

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

    /// Files, folders and the unpacked size of the files, over the whole archive.
    pub fn counts(&self) -> (usize, usize, u64) {
        let (files, size) = self
            .children
            .values()
            .flatten()
            .filter(|node| !node.folder)
            .fold((0, 0), |(files, size), node| (files + 1, size + node.size.unwrap_or(0)));
        // Every folder has a list of its own, and so has the top, which is not a folder.
        (files, self.children.len() - 1, size)
    }
}

/// The columns of the list, the file manager's with the type added.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Column {
    #[default]
    Name,
    Type,
    Modified,
    Size,
    Packed,
}

impl Column {
    pub const ALL: [Self; 5] = [Self::Name, Self::Type, Self::Modified, Self::Size, Self::Packed];

    /// The columns that give way to the name in a narrow window, the first to go first.
    const YIELDING: [Self; 4] = [Self::Packed, Self::Type, Self::Modified, Self::Size];

    fn fixed_width(self) -> f32 {
        match self {
            Self::Name => 0.0,
            Self::Type => 180.0,
            Self::Modified => 200.0,
            Self::Size | Self::Packed => 100.0,
        }
    }
}

/// The least the name column is left with: about what it has next to all the others in a
/// window as it opens, 852 wide on a screen of 1280.
const NAME_WIDTH: f32 = 220.0;

/// What a line of the list takes of the window's width besides its columns: the padding of the
/// list and of the row, and the scrollbar.
const LIST_FRAME: f32 = 44.0;

/// Those of `columns` that fit a window of this width and leave the name readable.
fn fitting(columns: &[Column], window_width: f32) -> Vec<Column> {
    let mut shown = columns.to_vec();
    for column in Column::YIELDING {
        let others: f32 = shown.iter().map(|column| column.fixed_width()).sum();
        if window_width - LIST_FRAME - others >= NAME_WIDTH {
            break;
        }
        shown.retain(|other| *other != column);
    }
    shown
}

impl std::fmt::Display for Column {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Name => fl!("column-name"),
            Self::Type => fl!("column-type"),
            Self::Size => fl!("column-size"),
            Self::Packed => fl!("column-packed"),
            Self::Modified => fl!("column-modified"),
        };
        f.write_str(&text)
    }
}

impl ItemCategory for Column {
    /// The file manager's widths for the columns it has; the rest goes to the name.
    fn width(&self) -> Length {
        match self {
            Self::Name => Length::Fill,
            column => Length::Fixed(column.fixed_width()),
        }
    }

    /// Every column reads from the left, numbers too, as in the file manager.
    fn align(&self) -> Horizontal {
        Horizontal::Left
    }
}

/// One line of the list, its cells rendered when the folder is shown rather than on every
/// frame.
#[derive(Clone)]
pub struct Row {
    pub node: Node,
    name: String,
    kind: String,
    size: String,
    packed: String,
    modified: String,
    icon: Icon,
}

impl Row {
    fn new(node: Node) -> Self {
        let kind = kind_of(&node);
        Row {
            // An encrypted file is marked as WinRAR marks it.
            name: if node.encrypted {
                format!("{}*", node.name)
            } else {
                node.name.clone()
            },
            size: node.size.map(cosmic::units::size).unwrap_or_default(),
            packed: node.packed.map(cosmic::units::size).unwrap_or_default(),
            modified: node.modified.map(local_time).unwrap_or_default(),
            icon: kind.icon(),
            kind: kind.description,
            node,
        }
    }
}

impl ItemInterface<Column> for Row {
    fn get_icon(&self, category: Column) -> Option<Icon> {
        (category == Column::Name).then(|| self.icon.clone())
    }

    fn get_text(&self, category: Column) -> Cow<'static, str> {
        match category {
            Column::Name => self.name.clone().into(),
            Column::Type => self.kind.clone().into(),
            Column::Size => self.size.clone().into(),
            Column::Packed => self.packed.clone().into(),
            Column::Modified => self.modified.clone().into(),
        }
    }

    /// Never called: the order is built when the folder is shown, folders always first.
    fn compare(&self, other: &Self, category: Column) -> std::cmp::Ordering {
        compare(self, other, category)
    }
}

fn compare(a: &Row, b: &Row, category: Column) -> std::cmp::Ordering {
    let by_name = || a.node.name.to_lowercase().cmp(&b.node.name.to_lowercase());
    match category {
        Column::Name => by_name(),
        Column::Type => a.kind.to_lowercase().cmp(&b.kind.to_lowercase()).then_with(by_name),
        Column::Size => a.node.size.cmp(&b.node.size).then_with(by_name),
        Column::Packed => a.node.packed.cmp(&b.node.packed).then_with(by_name),
        Column::Modified => a.node.modified.cmp(&b.node.modified).then_with(by_name),
    }
}

/// What a file is by its name, as the file manager tells it: the icon names of its type and
/// what the type is called, in the language of the environment.
#[derive(Clone)]
struct FileKind {
    icons: Vec<String>,
    description: String,
}

impl FileKind {
    /// The icon at the list's 32 px, scalable first as in the file manager.
    fn icon(&self) -> Icon {
        let mut names = self.icons.iter();
        let first = names.next().map_or("text-x-generic", String::as_str);
        let mut fallback: Vec<Cow<'static, str>> = names.map(|name| Cow::Owned(name.clone())).collect();
        fallback.push(Cow::Borrowed("text-x-generic"));
        widget::icon::from_name(first.to_owned())
            .prefer_svg(true)
            .size(32)
            .fallback(Some(IconFallback::Names(fallback)))
            .icon()
    }
}

/// The type is guessed from the name alone - the data is inside the archive - and the answer
/// is kept per type: a folder of a thousand photos asks GIO once.
fn kind_of(node: &Node) -> FileKind {
    static KINDS: LazyLock<Mutex<HashMap<String, FileKind>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    let content_type = if node.folder {
        "inode/directory".to_owned()
    } else {
        gio::content_type_guess(Some(node.name.as_str()), None::<&[u8]>).0.to_string()
    };
    let mut kinds = KINDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    kinds
        .entry(content_type)
        .or_insert_with_key(|content_type| {
            let icons = if node.folder {
                vec!["folder".to_owned()]
            } else {
                gio::content_type_get_icon(content_type)
                    .downcast::<gio::ThemedIcon>()
                    .map(|icon| icon.names().iter().map(ToString::to_string).collect())
                    .unwrap_or_default()
            };
            FileKind {
                icons,
                description: describe(content_type),
            }
        })
        .clone()
}

/// The comments of shared-mime-info are lower case in Ukrainian, so the first letter is
/// raised, as the file manager does. The type itself stands in when GIO has nothing to say.
fn describe(content_type: &str) -> String {
    let description = gio::content_type_get_description(content_type);
    let mut chars = description.trim().chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => content_type.to_owned(),
    }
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
    /// The columns of this archive: the packed size only when the format reports it
    /// (libarchive does not, the 7z program does). A narrow window shows fewer, see `fitting`.
    columns: Vec<Column>,
    window_width: f32,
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
    /// The folders shown so far, for Back and Forward; `at` is the one shown now.
    history: Vec<String>,
    at: usize,
    /// The folder row or part of the path a drag is over, highlighted as a drop target.
    pub drop_hover: Option<String>,
}

/// What the information dialog tells about the archive.
#[derive(Debug)]
pub struct Info {
    pub format: String,
    pub archive_size: Option<u64>,
    pub files: usize,
    pub folders: usize,
    pub unpacked: u64,
    pub encryption: Encryption,
    /// The code page of names that are not UTF-8; `None` when they all are.
    pub code_page: Option<CodePage>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Encryption {
    None,
    Data,
    DataAndNames,
}

impl Browser {
    pub fn new(archive: PathBuf, window_width: f32) -> Self {
        Browser {
            archive,
            state: State::Loading,
            listing: None,
            tree: Tree::default(),
            folder: String::new(),
            table: table::Model::new(Column::ALL.to_vec()),
            columns: Column::ALL.to_vec(),
            window_width,
            generation: 0,
            password: None,
            sort: (Column::Name, true),
            anchor: None,
            hides_names: false,
            history: vec![String::new()],
            at: 0,
            drop_hover: None,
        }
    }

    /// Fits the columns to the window; the rows and what is selected stay as they are.
    pub fn set_window_width(&mut self, width: f32) {
        self.window_width = width;
        self.table.categories(fitting(&self.columns, width));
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
                self.settle();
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

    /// After the tree changed: a folder that is gone takes the window back to the top and
    /// starts the history over.
    fn settle(&mut self) {
        if !self.tree.has_folder(&self.folder) {
            self.folder.clear();
            self.history = vec![String::new()];
            self.at = 0;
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
            self.settle();
            self.rebuild();
        }
    }

    /// Opens a folder of the archive, as a new step of the history.
    pub fn open_folder(&mut self, folder: String) {
        if folder == self.folder || !self.tree.has_folder(&folder) {
            return;
        }
        self.history.truncate(self.at + 1);
        self.history.push(folder.clone());
        self.at = self.history.len() - 1;
        self.show(folder);
    }

    fn show(&mut self, folder: String) {
        self.folder = folder;
        self.anchor = None;
        self.rebuild();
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

    /// The nearest earlier step of the history whose folder is still there.
    fn earlier(&self) -> Option<usize> {
        (0..self.at).rev().find(|&at| self.tree.has_folder(&self.history[at]))
    }

    /// The nearest later step of the history whose folder is still there.
    fn later(&self) -> Option<usize> {
        (self.at + 1..self.history.len()).find(|&at| self.tree.has_folder(&self.history[at]))
    }

    pub fn back(&mut self) {
        if let Some(at) = self.earlier() {
            self.at = at;
            self.show(self.history[at].clone());
        }
    }

    pub fn forward(&mut self) {
        if let Some(at) = self.later() {
            self.at = at;
            self.show(self.history[at].clone());
        }
    }

    pub fn sort_by(&mut self, column: Column) {
        self.sort = if self.sort.0 == column {
            (column, !self.sort.1)
        } else {
            // Numbers and times read largest first, names from A.
            (column, matches!(column, Column::Name | Column::Type))
        };
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let mut rows: Vec<Row> = self.tree.children(&self.folder).iter().cloned().map(Row::new).collect();
        let (column, ascending) = self.sort;
        rows.sort_by(|a, b| {
            b.node.folder.cmp(&a.node.folder).then_with(|| {
                let order = compare(a, b, column);
                if ascending { order } else { order.reverse() }
            })
        });
        let mut model = table::Model::new(fitting(&self.columns, self.window_width));
        for row in rows {
            let _ = model.insert(row);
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

    /// A right click: the row becomes the selection unless it is already part of it, so the
    /// context menu acts on what it was opened over.
    pub fn press(&mut self, generation: u64, entity: Entity) {
        if generation != self.generation || !self.table.contains_item(entity) || self.table.is_active(entity) {
            return;
        }
        self.clear_selection();
        self.table.activate(entity);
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

    /// The selected rows.
    fn selected(&self) -> impl Iterator<Item = &Row> {
        self.table
            .iter()
            .filter(|row| self.table.is_active(*row))
            .filter_map(|row| self.table.item(row))
    }

    /// The node of the one selected row, if exactly one is.
    pub fn selected_node(&self) -> Option<&Node> {
        let mut selected = self.selected();
        match (selected.next(), selected.next()) {
            (Some(row), None) => Some(&row.node),
            _ => None,
        }
    }

    /// Whether `path` (inside the archive) is an entry or a folder of it.
    pub fn exists(&self, path: &str) -> bool {
        let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        self.tree.children(parent).iter().any(|node| node.path == path)
    }

    /// The paths inside the archive of the selected rows; empty when nothing is selected.
    pub fn selection(&self) -> Vec<String> {
        self.selected().map(|row| row.node.path.clone()).collect()
    }

    pub fn selected_count(&self) -> usize {
        self.selected().count()
    }

    /// Whether the row is selected in the table it was clicked on.
    pub fn is_selected(&self, generation: u64, entity: Entity) -> bool {
        generation == self.generation && self.table.is_active(entity)
    }

    /// What a drag of the selection offers now; `None` with nothing selected.
    pub fn offer(&self) -> Option<Offer> {
        if !self.is_ready() {
            return None;
        }
        let rows: Vec<&Row> = self.selected().collect();
        if rows.is_empty() {
            return None;
        }
        // A folder's size is what it holds, so the sum is what the selection unpacks to.
        let size = rows.iter().map(|row| row.node.size.unwrap_or(0)).sum();
        let selection = rows.iter().map(|row| row.node.path.clone()).collect();
        Some(Offer::new(selection, self.folder.clone(), size))
    }

    /// What follows the pointer while the selection is dragged: the icon of the first row and
    /// its name, or how many there are.
    fn drag_icon(&self) -> Element<'static, ()> {
        let rows: Vec<&Row> = self.selected().collect();
        let label = match rows.as_slice() {
            [only] => only.node.name.clone(),
            many => fl!("drag-items", count = many.len()),
        };
        let mut row = widget::row::with_capacity(2)
            .spacing(cosmic::theme::spacing().space_xxs)
            .align_y(Alignment::Center);
        if let Some(first) = rows.first() {
            row = row.push(first.icon.clone());
        }
        widget::container(row.push(widget::text::body(label)))
            .padding(cosmic::theme::spacing().space_xxs)
            .into()
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.state, State::Ready)
    }

    /// What the information dialog shows; `None` before the archive is listed.
    pub fn info(&self) -> Option<Info> {
        let listing = self.listing.as_ref()?;
        let (files, folders, unpacked) = self.tree.counts();
        let encryption = if self.hides_names {
            Encryption::DataAndNames
        } else if self.any_encrypted() {
            Encryption::Data
        } else {
            Encryption::None
        };
        Some(Info {
            format: listing.format.clone(),
            archive_size: std::fs::metadata(&self.archive).ok().map(|meta| meta.len()),
            files,
            folders,
            unpacked,
            encryption,
            code_page: listing.code_page,
        })
    }

    /// The window's body. `drag` is the data a drag from the selected rows carries; `None`
    /// keeps the rows from being dragged.
    pub fn view(
        &self,
        key_binds: &HashMap<KeyBind, Action>,
        state: menu::State,
        drag: Option<DragOut>,
    ) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let body: Element<'_, Message> = match &self.state {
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
                let binds = key_binds.clone();
                // Folder rows take drops: files from disk go into the folder, rows of this
                // window move into it.
                let folders: HashMap<Entity, String> = self
                    .table
                    .iter()
                    .filter_map(|entity| {
                        let row = self.table.item(entity)?;
                        row.node.folder.then(|| (entity, row.node.path.clone()))
                    })
                    .collect();
                let hover = self.drop_hover.clone();
                let list = widget::table(&self.table)
                    // The file manager's list: 32 px icons, 8 px to the name, a 28 px header.
                    .icon_size(32)
                    .icon_spacing(spacing.space_xxs)
                    .header_height(28.0)
                    .on_item_left_click(move |entity| Message::RowClick(generation, entity))
                    .on_item_left_release(move |entity| Message::RowRelease(generation, entity))
                    .on_item_double_click(move |entity| Message::RowOpen(generation, entity))
                    .on_item_right_click(move |entity| Message::RowPress(generation, entity))
                    .item_context(move |_| Some(menu::context(&binds, state)))
                    .item_wrap(move |entity, row| match folders.get(&entity) {
                        Some(folder) => drop_target(row, folder.clone(), hover.as_ref() == Some(folder)),
                        None => row,
                    })
                    .on_category_left_click(Message::Sort)
                    // Without a spacing the scrollbar is drawn over the last column.
                    .apply(widget::scrollable)
                    .spacing(spacing.space_xxxs)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .apply(widget::container)
                    .padding([0, spacing.space_xxs])
                    // A press away from the rows - the rows take their own presses first -
                    // drags nothing.
                    .apply(widget::mouse_area)
                    .on_press(Message::ListPress);
                // The selected rows drag out of the window; see `drag`. Nothing ever leaves the
                // archive: a target that takes only a move - the terminal - moves the cache
                // copy, and the file manager asks the archiver to unpack either way.
                let mut source = DndSource::<Message, DragOut>::with_id(list, widget::Id::new("archive-rows"))
                    .action(DndAction::Copy | DndAction::Move)
                    .on_start(Some(Message::DragStart));
                if let Some(drag) = drag {
                    let icon = RcElementWrapper::new(self.drag_icon());
                    source = source.drag_content(move || drag.clone()).drag_icon(move |_| {
                        let state = Widget::<(), _, _>::state(&icon);
                        (Element::from(icon.clone()), state, cosmic::iced::Vector::ZERO)
                    });
                }
                // Files and rows of another archive window dropped anywhere on the list go
                // into the folder it shows; a drag of the window's own rows lands where it
                // started and brings nothing.
                let folder = self.folder.clone();
                widget::dnd_destination::dnd_destination_for_data::<Dropped, Message>(source, move |dropped, _| {
                    match dropped {
                        Some(Dropped::Files(paths)) => Message::Dropped(paths),
                        Some(archive @ Dropped::Archive(_)) => Message::DropOn(folder.clone(), archive),
                        None => Message::Dropped(Vec::new()),
                    }
                })
                .into()
            }
        };
        let mut column = widget::column::with_capacity(3).push(self.address_row(state)).push(body);
        if self.is_ready() {
            column = column.push(self.status_bar());
        }
        column.into()
    }

    /// The address row: the archive's commands as icons where the file manager has Back and
    /// Forward, then Up, then the file manager's framed field with the path inside the archive
    /// and the button that reads the archive again.
    fn address_row(&self, state: menu::State) -> Element<'_, Message> {
        let cosmic::cosmic_theme::Spacing {
            space_xxxs,
            space_xxs,
            space_s,
            ..
        } = cosmic::theme::spacing();
        let ready = self.is_ready();
        let nav = |icon: &'static str, tip: String, message: Option<Message>| -> Element<'static, Message> {
            widget::tooltip(
                widget::button::custom(widget::icon::from_name(icon).size(16))
                    .padding(space_xxs)
                    .class(cosmic::theme::Button::Icon)
                    .on_press_maybe(message),
                widget::text::body(tip),
                widget::tooltip::Position::Bottom,
            )
            .into()
        };
        // The same action and condition as the menu entry: a greyed out entry is a greyed out
        // button.
        let command = |icon: &'static str, tip: String, action: Action, enabled: bool| {
            nav(icon, tip, enabled.then_some(Message::Menu(action)))
        };

        let mut field = widget::row::with_capacity(16)
            .align_y(Alignment::Center)
            .push(widget::icon::from_name("package-x-generic-symbolic").size(16).icon())
            .push(widget::space::horizontal().width(Length::Fixed(space_xxs.into())));
        let mut crumbs = vec![(self.archive_name(), String::new())];
        let mut path = String::new();
        for part in self.folder.split('/').filter(|part| !part.is_empty()) {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(part);
            crumbs.push((part.to_owned(), path.clone()));
        }
        let last = crumbs.len() - 1;
        for (index, (label, folder)) in crumbs.into_iter().enumerate() {
            if index > 0 {
                field = field.push(widget::icon::from_name("go-next-symbolic").size(16).icon());
            }
            // The folder shown is the heading of the path, as in the file manager.
            let text = if index == last {
                widget::text::heading(label)
            } else {
                widget::text::body(label)
            };
            let crumb: Element<'_, Message> = widget::button::custom(text)
                .padding(space_xxxs)
                .class(cosmic::theme::Button::Link)
                .on_press_maybe(ready.then_some(Message::OpenFolder(folder.clone())))
                .into();
            // A folder above the one shown takes drops as a folder row does.
            field = field.push(if index < last && ready {
                let lit = self.drop_hover.as_ref() == Some(&folder);
                drop_target(crumb, folder, lit)
            } else {
                crumb
            });
        }
        field = field.push(widget::space::horizontal().width(Length::Fill)).push(widget::tooltip(
            widget::button::custom(widget::icon::from_name("view-refresh-symbolic").size(16))
                .padding(space_xxxs)
                .class(cosmic::theme::Button::Icon)
                .on_press_maybe((!matches!(self.state, State::Loading)).then_some(Message::Menu(Action::Reload))),
            widget::text::body(fl!("reload")),
            widget::tooltip::Position::Bottom,
        ));
        let field = widget::container(field)
            .class(cosmic::theme::Container::custom(|theme| widget::container::Style {
                background: Some(cosmic::iced::Color::from(theme.cosmic().background(false).base).into()),
                border: Border {
                    color: cosmic::iced::Color::from(theme.cosmic().background(false).divider),
                    width: 1.0,
                    radius: [2.0; 4].into(),
                },
                // A one pixel frame drawn between pixels smears over two rows.
                snap: true,
                ..Default::default()
            }))
            .padding([0, space_xxs])
            .height(Length::Fixed(32.0))
            .align_y(Vertical::Center)
            .width(Length::Fill);

        widget::row::with_capacity(9)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .padding([space_xxxs, space_xxxs])
            .push(command("add-files-to-archive-symbolic", fl!("menu-add"), Action::Add, state.editable))
            .push(command("extract-archive-symbolic", fl!("menu-extract"), Action::Extract, state.ready))
            .push(command(
                "edit-delete-symbolic",
                fl!("delete"),
                Action::Delete,
                state.editable && state.selected > 0,
            ))
            .push(command("check-outlined-symbolic", fl!("test"), Action::Test, state.ready))
            .push(command("dialog-information-symbolic", fl!("menu-info"), Action::Info, state.ready))
            .push(widget::space::horizontal().width(Length::Fixed(space_s.into())))
            .push(nav(
                "go-up-symbolic",
                fl!("go-up"),
                (ready && !self.folder.is_empty()).then_some(Message::GoUp),
            ))
            .push(widget::space::horizontal().width(Length::Fixed(space_s.into())))
            .push(field)
            .into()
    }

    /// The information dialog: what the archive is and what it holds.
    pub fn info_view(&self) -> Option<Element<'_, Message>> {
        let info = self.info()?;
        let spacing = cosmic::theme::spacing();
        let ratio = info.archive_size.filter(|_| info.unpacked > 0).map(|size| {
            // reason: a percentage of two sizes, rounded; u128 keeps the product in range.
            #[allow(clippy::cast_possible_truncation)]
            let percent = ((u128::from(size) * 100 + u128::from(info.unpacked) / 2) / u128::from(info.unpacked)) as u64;
            fl!("info-ratio-value", percent = percent)
        });
        let lines = [
            (fl!("info-file"), Some(self.archive_name())),
            (fl!("format"), Some(info.format)),
            (fl!("info-archive-size"), info.archive_size.map(cosmic::units::size)),
            (fl!("info-files"), Some(info.files.to_string())),
            (fl!("info-folders"), Some(info.folders.to_string())),
            (fl!("info-unpacked"), Some(cosmic::units::size(info.unpacked))),
            (fl!("info-ratio"), ratio),
            (
                fl!("info-encryption"),
                Some(match info.encryption {
                    Encryption::None => fl!("info-encryption-none"),
                    Encryption::Data => fl!("info-encryption-data"),
                    Encryption::DataAndNames => fl!("info-encryption-names"),
                }),
            ),
            (
                fl!("info-names"),
                Some(match info.code_page {
                    None => "UTF-8".to_owned(),
                    Some(page) => menu::page_label(page),
                }),
            ),
        ];
        let mut grid = widget::column::with_capacity(lines.len()).spacing(spacing.space_xxs);
        for (label, value) in lines {
            let Some(value) = value.filter(|value| !value.is_empty()) else {
                continue;
            };
            grid = grid.push(
                widget::row::with_children([
                    widget::text::body(label).width(Length::Fixed(180.0)).into(),
                    widget::text::body(value).width(Length::Fill).into(),
                ])
                .spacing(spacing.space_xs),
            );
        }
        Some(
            widget::alert(fl!("info-title"), Message::InfoClose)
                .control(grid)
                .into(),
        )
    }

    /// The status bar of the file manager: how many items the folder holds and their size,
    /// or how many are selected and theirs.
    fn status_bar(&self) -> Element<'_, Message> {
        let cosmic::cosmic_theme::Spacing { space_xxxs, space_s, .. } = cosmic::theme::spacing();
        let (count, size) = self
            .selected()
            .fold((0usize, 0u64), |(count, size), row| (count + 1, size + row.node.size.unwrap_or(0)));
        let text = if count > 0 {
            format!("{}  |  {}", fl!("status-selected", selected = count), cosmic::units::size(size))
        } else {
            let nodes = self.tree.children(&self.folder);
            let size: u64 = nodes.iter().map(|node| node.size.unwrap_or(0)).sum();
            format!("{}  |  {}", fl!("status-items", items = nodes.len()), cosmic::units::size(size))
        };
        widget::column::with_children([
            widget::divider::horizontal::default().into(),
            widget::container(widget::text::caption(text))
                .padding([space_xxxs, space_s])
                .width(Length::Fill)
                .into(),
        ])
        .into()
    }
}

/// A folder of the archive as a drop target - a folder row or a part of the path: files from
/// disk go into it, rows of this window move into it. Highlighted, while a drag is over it, the
/// way the file manager highlights a folder; as a layer over the row, so a selected row shows it
/// too.
fn drop_target<'a>(content: Element<'a, Message>, folder: String, lit: bool) -> Element<'a, Message> {
    let mut layer = widget::container(widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fill);
    if lit {
        layer = layer.class(cosmic::theme::Container::custom(|theme| {
            let accent = theme.cosmic().accent_color();
            let mut fill = accent;
            fill.alpha = 0.2;
            widget::container::Style {
                background: Some(cosmic::iced::Background::Color(fill.into())),
                border: Border {
                    color: accent.into(),
                    width: 1.0,
                    radius: theme.cosmic().radius_s().into(),
                },
                ..Default::default()
            }
        }));
    }
    let content = cosmic::iced::widget::Stack::with_children([content, layer.into()]);
    let (enter, leave) = (folder.clone(), folder.clone());
    widget::dnd_destination::DndDestination::for_data::<Dropped>(content, move |dropped, _| match dropped {
        Some(dropped) => Message::DropOn(folder.clone(), dropped),
        None => Message::DropLeave(folder.clone()),
    })
    .on_enter(move |_, _, _| Message::DropHover(enter.clone()))
    .on_leave(move || Message::DropLeave(leave.clone()))
    .into()
}

/// What a drop on the window brings.
#[derive(Clone, Debug)]
pub enum Dropped {
    /// Files, as `text/uri-list`.
    Files(Vec<PathBuf>),
    /// Rows dragged out of an archive window, this one or another, with the bus name and token
    /// of their drag (`drag::read_label`): taken first, so that a drag of the window's own rows
    /// unpacks nothing into the cache only to be added back, and rows of another window are
    /// unpacked by that window, with its questions.
    Archive(Option<(String, u64)>),
}

impl AllowedMimeTypes for Dropped {
    fn allowed() -> Cow<'static, [String]> {
        Cow::Owned(vec![crate::drag::MIME.to_owned(), "text/uri-list".to_owned()])
    }
}

impl TryFrom<(Vec<u8>, String)> for Dropped {
    type Error = Box<dyn std::error::Error>;

    fn try_from((data, mime): (Vec<u8>, String)) -> Result<Self, Self::Error> {
        if mime == crate::drag::MIME {
            return Ok(Dropped::Archive(crate::drag::read_label(&data)));
        }
        let text = std::str::from_utf8(&data)?;
        let mut paths = Vec::new();
        // Comment lines start with `#`; anything but a local file is not something to add.
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
            if let Ok(path) = url::Url::parse(line)?.to_file_path() {
                paths.push(path);
            }
        }
        Ok(Dropped::Files(paths))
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

    #[test]
    fn columns_give_way_to_the_name() {
        use Column::{Modified, Name, Size, Type};
        let usual = [Name, Type, Modified, Size];
        // A window as it opens shows everything, the packed size included; the compositor
        // makes it a little narrower on a small screen.
        assert_eq!(fitting(&Column::ALL, 852.0), Column::ALL);
        assert_eq!(fitting(&Column::ALL, 860.0), Column::ALL);
        assert_eq!(fitting(&usual, 860.0), usual);
        assert_eq!(fitting(&Column::ALL, 800.0), usual);
        assert_eq!(fitting(&usual, 700.0), [Name, Modified, Size]);
        assert_eq!(fitting(&usual, 550.0), [Name, Size]);
        assert_eq!(fitting(&usual, 360.0), [Name]);
        for width in 360..1200u16 {
            let width = f32::from(width);
            let others: f32 = fitting(&Column::ALL, width).iter().map(|c| c.fixed_width()).sum();
            assert!(width - LIST_FRAME - others >= NAME_WIDTH, "{width}");
        }
    }
}

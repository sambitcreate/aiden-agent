//! The Bot side panel's own pieces: the names of its views, its header ([`header`]), and its Library
//! ([`library`], `bot-panel-files.tsx` and `bot-panel-library.ts`): classification, NFD-safe matching,
//! chronological groups, and the files state that stays on screen while it is read again.
//!
//! Which view shows, how the panel opens, closes and comes back, and the live conversation are the
//! app's (`bots/side_panel.rs` and `bots/live.rs`); the views' contents are in `aiden-feature-bots-pages`.

pub mod header;
pub mod library;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use aiden_shared::text_match::{MatchRange, match_item};
use rune::TextEdit;

// ---------------------------------------------------------------------------------------------
// The panel's views
// ---------------------------------------------------------------------------------------------

pub const BOT_PANEL_OPEN_KEY: &str = "aiden-agent.bot-panel.open";
pub const BOT_PANEL_TAB_KEY: &str = "aiden-agent.bot-panel.tab";
pub const BOT_PANEL_TOGGLE_KEY: &str = "bot-panel-toggle";

/// `BOT_PANEL_TABS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BotPanelTab {
    Activity,
    Files,
    Memory,
    Routines,
    Browser,
    Computer,
    Advanced,
}

impl BotPanelTab {
    pub const ALL: [BotPanelTab; 7] =
        [Self::Activity, Self::Files, Self::Memory, Self::Routines, Self::Browser, Self::Computer, Self::Advanced];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::Files => "files",
            Self::Memory => "memory",
            Self::Routines => "routines",
            Self::Browser => "browser",
            Self::Computer => "computer",
            Self::Advanced => "advanced",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tab| tab.as_str() == value)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Activity => "Activity",
            Self::Files => "Library",
            Self::Advanced => "Settings",
            Self::Memory => "Memory",
            Self::Routines => "Routines",
            Self::Browser => "Browser",
            Self::Computer => "Computer",
        }
    }
}

/// `BOT_PANEL_PRIMARY_TABS`.
pub const BOT_PANEL_PRIMARY_TABS: [(BotPanelTab, &str); 3] =
    [(BotPanelTab::Activity, "Activity"), (BotPanelTab::Files, "Library"), (BotPanelTab::Advanced, "Settings")];

pub fn bot_panel_sub_view_title(tab: BotPanelTab) -> Option<&'static str> {
    match tab {
        BotPanelTab::Memory => Some("Memory"),
        BotPanelTab::Routines => Some("Routines"),
        BotPanelTab::Browser => Some("Browser"),
        BotPanelTab::Computer => Some("Computer"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Library classification, text matching and chronological sections
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceFileKind {
    File,
    Directory,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceFileEntry {
    pub path: String,
    pub name: String,
    pub parent_path: String,
    pub kind: WorkspaceFileKind,
    pub modified_at: Option<f64>,
    /// In bytes, when the listing gives it.
    pub size: Option<f64>,
    pub depth: Option<u32>,
}

impl WorkspaceFileEntry {
    pub fn file(path: &str, name: &str, modified_at: Option<f64>) -> Self {
        let parent_path = path.rsplit_once('/').map(|(p, _)| p.to_owned()).unwrap_or_default();
        let depth = if parent_path.is_empty() { 0 } else { parent_path.matches('/').count() as u32 + 1 };
        Self {
            path: path.to_owned(),
            name: name.to_owned(),
            parent_path,
            kind: WorkspaceFileKind::File,
            modified_at,
            size: None,
            depth: Some(depth),
        }
    }

    pub fn in_dir(path: &str, name: &str, parent: &str, depth: u32, modified_at: Option<f64>) -> Self {
        Self {
            path: path.to_owned(),
            name: name.to_owned(),
            parent_path: parent.to_owned(),
            kind: WorkspaceFileKind::File,
            modified_at,
            size: None,
            depth: Some(depth),
        }
    }

    pub fn directory(path: &str, name: &str, parent: &str, depth: u32) -> Self {
        Self {
            path: path.to_owned(),
            name: name.to_owned(),
            parent_path: parent.to_owned(),
            kind: WorkspaceFileKind::Directory,
            modified_at: None,
            size: None,
            depth: Some(depth),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct WorkspaceFileIndex {
    pub entries: Vec<WorkspaceFileEntry>,
    pub truncated: bool,
    pub skipped_directories: usize,
    pub root_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceFileDocument {
    pub path: String,
    pub content: String,
    pub size: Option<f64>,
    pub modified_at: Option<f64>,
    pub version: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceImageDocument {
    pub path: String,
    pub mime_type: String,
    pub data: Vec<u8>,
    pub size: f64,
    pub modified_at: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotLibraryFilter {
    All,
    Media,
    Files,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotLibraryFileKind {
    Media,
    Archive,
    Spreadsheet,
    Code,
    Document,
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BotLibraryBucketId {
    Today,
    ThisWeek,
    Older,
}

impl BotLibraryBucketId {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::ThisWeek => "This week",
            Self::Older => "Older",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotLibraryPreviewMode {
    Text,
    Image,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BotLibraryItem {
    pub entry: WorkspaceFileEntry,
    pub display_name: String,
    pub kind: BotLibraryFileKind,
    pub ranges: Vec<MatchRange>,
    pub show_parent_path: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BotLibrarySection {
    pub id: BotLibraryBucketId,
    pub label: &'static str,
    pub items: Vec<BotLibraryItem>,
}

fn extension_of(filename: &str) -> String {
    match filename.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < filename.len() => filename[dot + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

const MEDIA_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "avif", "svg", "heic", "heif", "bmp", "ico", "tif", "tiff", "mp4", "mov",
    "webm", "mkv", "avi", "m4v", "mp3", "wav", "m4a", "ogg", "flac", "aac",
];
const ARCHIVE_EXTENSIONS: &[&str] = &["zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "dmg"];
const SPREADSHEET_EXTENSIONS: &[&str] = &["csv", "tsv", "xls", "xlsx", "numbers", "ods"];
const CODE_EXTENSIONS: &[&str] = &[
    "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "rb", "go", "rs", "swift", "kt", "java", "c", "h", "cpp", "hpp",
    "cs", "sh", "zsh", "bash", "html", "css", "scss", "json", "yaml", "yml", "toml", "xml", "sql",
];
const DOCUMENT_EXTENSIONS: &[&str] = &["md", "mdx", "txt", "pdf", "doc", "docx", "rtf", "pages", "odt", "log"];
const PREVIEWABLE_IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];
const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "webm", "mkv", "avi", "m4v"];
const AUDIO_EXTENSIONS: &[&str] = &["mp3", "wav", "m4a", "ogg", "flac", "aac"];
const NON_TEXT_BINARY_EXTENSIONS: &[&str] = &[
    "avif", "heic", "heif", "ico", "tif", "tiff", "mp4", "mov", "webm", "mkv", "avi", "m4v", "mp3", "wav", "m4a",
    "ogg", "flac", "aac", "zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "dmg", "xls", "xlsx", "numbers", "ods",
    "pdf", "doc", "docx", "pages", "odt", "exe", "dll", "so", "dylib", "wasm", "bin", "db", "sqlite", "sqlite3", "pkg",
    "deb", "rpm", "appimage", "iso", "woff", "woff2", "ttf", "otf", "eot",
];

pub fn classify_library_file(filename: &str) -> BotLibraryFileKind {
    let ext = extension_of(filename);
    if ext.is_empty() {
        return BotLibraryFileKind::File;
    }
    if MEDIA_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryFileKind::Media
    } else if ARCHIVE_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryFileKind::Archive
    } else if SPREADSHEET_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryFileKind::Spreadsheet
    } else if CODE_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryFileKind::Code
    } else if DOCUMENT_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryFileKind::Document
    } else {
        BotLibraryFileKind::File
    }
}

pub fn is_media_library_file(filename: &str) -> bool {
    classify_library_file(filename) == BotLibraryFileKind::Media
}

pub fn library_file_preview_mode(filename: &str) -> BotLibraryPreviewMode {
    let ext = extension_of(filename);
    if ext.is_empty() {
        return BotLibraryPreviewMode::Text;
    }
    if PREVIEWABLE_IMAGE_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryPreviewMode::Image
    } else if NON_TEXT_BINARY_EXTENSIONS.contains(&ext.as_str()) {
        BotLibraryPreviewMode::Unavailable
    } else {
        BotLibraryPreviewMode::Text
    }
}

pub fn library_unavailable_preview_message(filename: &str) -> String {
    let ext = extension_of(filename);
    if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        "Video preview isn’t available here.".to_owned()
    } else if AUDIO_EXTENSIONS.contains(&ext.as_str()) {
        "Audio preview isn’t available here.".to_owned()
    } else if ARCHIVE_EXTENSIONS.contains(&ext.as_str()) {
        "Archive preview isn’t available here.".to_owned()
    } else {
        "Preview isn’t available for this file type.".to_owned()
    }
}

/// `String.prototype.normalize("NFC")`: macOS leaves filenames decomposed.
pub fn nfc(input: &str) -> String {
    icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(input).into_owned()
}

fn bucket_for(modified_at: Option<f64>, start_of_today: f64, seven_days_ago: f64) -> BotLibraryBucketId {
    match modified_at {
        None => BotLibraryBucketId::Older,
        Some(value) if !value.is_finite() => BotLibraryBucketId::Older,
        Some(value) if value >= start_of_today => BotLibraryBucketId::Today,
        Some(value) if value >= seven_days_ago => BotLibraryBucketId::ThisWeek,
        Some(_) => BotLibraryBucketId::Older,
    }
}

/// `buildLibrarySections`: filter, rank, group into Today / This week / Older. `start_of_today` is
/// when the person's day began, in milliseconds since the epoch.
pub fn build_library_sections(
    entries: &[WorkspaceFileEntry],
    filter: BotLibraryFilter,
    query: &str,
    start_of_today: f64,
) -> Vec<BotLibrarySection> {
    let files: Vec<&WorkspaceFileEntry> =
        entries.iter().filter(|entry| entry.kind == WorkspaceFileKind::File).collect();
    let normalized_names: Vec<String> = files.iter().map(|entry| nfc(&entry.name)).collect();
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for name in &normalized_names {
        *name_counts.entry(name.clone()).or_insert(0) += 1;
    }
    let trimmed_query = query.trim();
    let mut matched: Vec<(BotLibraryItem, u32, usize)> = Vec::new();
    for (index, entry) in files.iter().enumerate() {
        let display_name = normalized_names[index].clone();
        let kind = classify_library_file(&display_name);
        if filter == BotLibraryFilter::Media && kind != BotLibraryFileKind::Media {
            continue;
        }
        if filter == BotLibraryFilter::Files && kind == BotLibraryFileKind::Media {
            continue;
        }
        let show_parent_path =
            !entry.parent_path.is_empty() && name_counts.get(&display_name).copied().unwrap_or(0) > 1;
        if trimmed_query.is_empty() {
            matched.push((
                BotLibraryItem { entry: (*entry).clone(), display_name, kind, ranges: Vec::new(), show_parent_path },
                0,
                index,
            ));
            continue;
        }
        let parent_keyword: Vec<String> =
            if entry.parent_path.is_empty() { Vec::new() } else { vec![nfc(&entry.parent_path)] };
        let Some(result) =
            match_item(&display_name, &parent_keyword.iter().map(String::as_str).collect::<Vec<_>>(), trimmed_query)
        else {
            continue;
        };
        matched.push((
            BotLibraryItem { entry: (*entry).clone(), display_name, kind, ranges: result.ranges, show_parent_path },
            result.score,
            index,
        ));
    }
    if !trimmed_query.is_empty() {
        matched.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    } else {
        matched.sort_by(|a, b| {
            let a_raw = a.0.entry.modified_at;
            let b_raw = b.0.entry.modified_at;
            let a_time = a_raw.filter(|v| v.is_finite());
            let b_time = b_raw.filter(|v| v.is_finite());
            match (a_time, b_time) {
                (Some(at), Some(bt)) if at != bt => bt.partial_cmp(&at).unwrap_or(std::cmp::Ordering::Equal),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                _ => a.2.cmp(&b.2),
            }
        });
    }
    let seven_days_ago = start_of_today - 6.0 * 86_400_000.0;
    let mut grouped: HashMap<BotLibraryBucketId, Vec<BotLibraryItem>> = HashMap::new();
    for (item, _, _) in matched {
        let bucket = bucket_for(item.entry.modified_at, start_of_today, seven_days_ago);
        grouped.entry(bucket).or_default().push(item);
    }
    [BotLibraryBucketId::Today, BotLibraryBucketId::ThisWeek, BotLibraryBucketId::Older]
        .into_iter()
        .filter_map(|id| {
            let items = grouped.remove(&id)?;
            if items.is_empty() { None } else { Some(BotLibrarySection { id, label: id.label(), items }) }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Files state machine (stale-while-refresh, previews, reveal, search, filters)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum FilesReply<T> {
    Ready(Result<T, String>),
    Pending,
}

/// The IPC host for the Library tab (`bots:files:*`).
pub trait BotFilesHost {
    fn files_list(&mut self, bot_id: &str) -> FilesReply<WorkspaceFileIndex>;
    fn files_read(&mut self, bot_id: &str, path: &str) -> FilesReply<WorkspaceFileDocument>;
    fn files_read_image(&mut self, bot_id: &str, path: &str) -> FilesReply<WorkspaceImageDocument>;
    fn files_reveal(&mut self, bot_id: &str, path: &str) -> Result<String, String>;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Load<T> {
    Loading,
    Ready { value: T, refresh_error: Option<String> },
    Failed { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectUrl {
    pub url: String,
    pub mime_type: String,
    pub size: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectUrlRegistry {
    pub next: u32,
    pub created: Vec<ObjectUrl>,
    pub revoked: Vec<String>,
}

impl ObjectUrlRegistry {
    pub fn create(&mut self, mime_type: &str, size: usize) -> String {
        self.next += 1;
        let url = format!("blob:bot-image-{}", self.next);
        self.created.push(ObjectUrl { url: url.clone(), mime_type: mime_type.to_owned(), size });
        url
    }

    pub fn revoke(&mut self, url: &str) {
        if !self.revoked.iter().any(|existing| existing == url) {
            self.revoked.push(url.to_owned());
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImagePreview {
    pub path: String,
    pub url: String,
    pub mime_type: String,
    pub size: f64,
    pub modified_at: f64,
    pub bytes_len: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FileViewerState {
    Loading,
    Text { document: WorkspaceFileDocument, refresh_error: Option<String> },
    Image { preview: ImagePreview, refresh_error: Option<String> },
    Unavailable { path: String, message: String },
    Failed { message: String },
}

impl FileViewerState {
    pub fn text_content(&self) -> Option<&str> {
        match self {
            Self::Text { document, .. } => Some(&document.content),
            _ => None,
        }
    }

    pub fn image_preview(&self) -> Option<&ImagePreview> {
        match self {
            Self::Image { preview, .. } => Some(preview),
            _ => None,
        }
    }

    pub fn unavailable_message(&self) -> Option<&str> {
        match self {
            Self::Unavailable { message, .. } => Some(message),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceFileOpenErrorPresentation {
    pub retryable: bool,
    pub guidance: Option<String>,
}

const PERMANENT_OPEN_ERRORS: &[(&str, &str)] = &[
    (
        "is binary and cannot be edited as text",
        "Aiden edits text files only. Open it in Browser or another app instead.",
    ),
    ("is too large to edit in Aiden", "Open this file in another editor, or ask the agent to work with it."),
    (
        "has too many lines to edit safely in Aiden",
        "Open this file in another editor, or ask the agent to work with it.",
    ),
    ("is not valid UTF-8 text", "Convert the file to UTF-8, or open it in another editor."),
    ("is not a file", "Choose a file from the list instead."),
];

pub fn workspace_file_open_error_presentation(message: &str) -> WorkspaceFileOpenErrorPresentation {
    let trimmed = message.trim().trim_end_matches('.');
    if let Some((_, guidance)) = PERMANENT_OPEN_ERRORS.iter().find(|(needle, _)| {
        if needle.contains("in Aiden") || needle.contains("Aiden") {
            trimmed.contains(needle)
        } else {
            trimmed.ends_with(needle)
        }
    }) {
        return WorkspaceFileOpenErrorPresentation { retryable: false, guidance: Some((*guidance).to_owned()) };
    }
    WorkspaceFileOpenErrorPresentation { retryable: true, guidance: None }
}

fn permanent_image_error(message: &str) -> bool {
    let trimmed = message.trim().trim_end_matches('.');
    [
        "is not a supported image",
        "is empty and cannot be previewed",
        "is too large to preview in Aiden",
        "is not a file",
    ]
    .iter()
    .any(|needle| trimmed.ends_with(needle) || trimmed.contains(needle))
}

fn unavailable_message_for_text_read_error(message: &str) -> Option<String> {
    let presentation = workspace_file_open_error_presentation(message);
    if presentation.retryable {
        return None;
    }
    let trimmed = message.trim().trim_end_matches('.');
    if trimmed.ends_with("is binary and cannot be edited as text") || trimmed.ends_with("is not valid UTF-8 text") {
        return Some("Preview isn’t available for binary files.".to_owned());
    }
    if trimmed.contains("is too large to edit in Aiden") || trimmed.contains("has too many lines") {
        return Some("This file is too large to preview here.".to_owned());
    }
    Some(message.trim().to_owned())
}

pub fn format_file_size(bytes: Option<f64>) -> Option<String> {
    let bytes = bytes.filter(|b| b.is_finite() && *b >= 0.0)?;
    if bytes < 1024.0 {
        Some(format!("{} B", bytes.round() as i64))
    } else if bytes < 1024.0 * 1024.0 {
        let kb = (bytes / 1024.0).round().max(1.0);
        Some(format!("{} KB", kb as i64))
    } else {
        Some(format!("{:.1} MB", bytes / (1024.0 * 1024.0)))
    }
}

/// The rows shown in a Library group before Show more (`INITIAL_ROWS_PER_GROUP` / search limit).
pub fn library_group_limit(has_query: bool) -> usize {
    if has_query { 25 } else { 5 }
}

pub fn library_visible_count(items: usize, expanded: bool, has_query: bool) -> usize {
    if expanded { items } else { items.min(library_group_limit(has_query)) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusSwap {
    Heading,
    Row(String),
}

/// How long typing pauses before the result count is spoken.
const SEARCH_ANNOUNCE_AFTER_MS: f64 = 500.0;

/// `resultCountMessage`.
fn result_count_message(count: usize, query: &str) -> String {
    match count {
        _ if query.trim().is_empty() => String::new(),
        0 => "No results".to_owned(),
        1 => "1 result".to_owned(),
        n => format!("{n} results"),
    }
}

#[derive(PartialEq)]
struct SectionsKey {
    list: u64,
    filter: BotLibraryFilter,
    query: String,
    day: u64,
}

/// The Library's search box, the list it filters, and the open file's heading: where focus goes.
pub const LIBRARY_SEARCH_KEY: &str = "library-search";
pub const LIBRARY_SEARCH_INPUT_KEY: &str = "library-search-input";
pub const LIBRARY_SEARCH_BUTTON_KEY: &str = "library-search-button";
pub const LIBRARY_LIST_KEY: &str = "library-list";
pub const LIBRARY_HEADING_KEY: &str = "library-file-heading";

/// The Library tab's production state machine (`BotPanelFiles`).
pub struct BotFilesState {
    pub bot_id: String,
    pub bot_name: String,
    pub host: Rc<RefCell<dyn BotFilesHost>>,
    pub urls: Rc<RefCell<ObjectUrlRegistry>>,
    pub active: bool,
    pub index: Load<WorkspaceFileIndex>,
    pub path: Option<String>,
    pub viewer: Option<FileViewerState>,
    pub reveal_error: Option<String>,
    pub filter: BotLibraryFilter,
    pub expanded_buckets: HashSet<BotLibraryBucketId>,
    pub search_open: bool,
    pub search_request: u64,
    pub search_query_edit: TextEdit,
    pub file_open: bool,
    pub focus_target: Option<String>,
    pub focus_after_swap: Option<FocusSwap>,
    pub list_attempt: u64,
    pub document_attempt: u64,
    pub last_revealed: Option<String>,
    prev_search_open: bool,
    prev_search_request: u64,
    pending_list_token: Option<u64>,
    pending_read_token: Option<u64>,
    pending_image_token: Option<u64>,
    next_token: u64,
    list_revision: u64,
    kept_sections: RefCell<Option<(SectionsKey, Rc<Vec<BotLibrarySection>>)>>,
    announcement: String,
    next_announcement: Option<(String, f64)>,
}

impl BotFilesState {
    pub fn new(bot_id: &str, bot_name: &str, active: bool, host: Rc<RefCell<dyn BotFilesHost>>) -> Self {
        Self {
            bot_id: bot_id.to_owned(),
            bot_name: bot_name.to_owned(),
            host,
            urls: Rc::new(RefCell::new(ObjectUrlRegistry::default())),
            active,
            index: Load::Loading,
            path: None,
            viewer: None,
            reveal_error: None,
            filter: BotLibraryFilter::All,
            expanded_buckets: HashSet::new(),
            search_open: false,
            search_request: 0,
            search_query_edit: TextEdit::default(),
            file_open: false,
            focus_target: None,
            focus_after_swap: None,
            list_attempt: 0,
            document_attempt: 0,
            last_revealed: None,
            prev_search_open: false,
            prev_search_request: 0,
            pending_list_token: None,
            pending_read_token: None,
            pending_image_token: None,
            next_token: 1,
            list_revision: 0,
            kept_sections: RefCell::new(None),
            announcement: String::new(),
            next_announcement: None,
        }
    }

    pub fn with_urls(mut self, urls: Rc<RefCell<ObjectUrlRegistry>>) -> Self {
        self.urls = urls;
        self
    }

    fn alloc_token(&mut self) -> u64 {
        let token = self.next_token;
        self.next_token += 1;
        token
    }

    pub fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        if !active {
            return;
        }
        if !matches!(self.index, Load::Ready { .. }) {
            self.index = Load::Loading;
        }
        self.start_list();
        if self.path.is_some() {
            self.start_viewer();
        }
    }

    pub fn on_bot_changed(&mut self, bot_id: &str, has_session: bool) {
        if !self.active || bot_id != self.bot_id || !has_session {
            return;
        }
        self.list_attempt += 1;
        self.document_attempt += 1;
        self.start_list();
        if self.path.is_some() {
            self.start_viewer();
        }
    }

    pub fn set_filter(&mut self, filter: BotLibraryFilter) {
        self.filter = filter;
    }

    pub fn set_query(&mut self, query: &str) {
        self.search_query_edit = TextEdit::new(query);
    }

    pub fn toggle_bucket(&mut self, bucket: BotLibraryBucketId) {
        if !self.expanded_buckets.remove(&bucket) {
            self.expanded_buckets.insert(bucket);
        }
    }

    pub fn set_search_open(&mut self, open: bool) {
        if open == self.search_open {
            return;
        }
        self.search_open = open;
        if !open {
            self.search_query_edit = TextEdit::new("");
        }
        self.sync_search_effect();
    }

    pub fn request_search(&mut self) {
        self.search_request += 1;
        self.search_open = true;
        self.sync_search_effect();
    }

    pub fn sync_search(&mut self, search_open: bool, search_request: u64) {
        let opening = search_open && !self.prev_search_open;
        let requested = search_request != self.prev_search_request;
        self.prev_search_open = search_open;
        self.prev_search_request = search_request;
        self.search_open = search_open;
        if opening || (requested && search_open) {
            if self.path.is_some() {
                self.set_path_internal(None, false);
            }
            self.focus_target = Some(LIBRARY_SEARCH_INPUT_KEY.to_owned());
        } else if !search_open {
            self.search_query_edit = TextEdit::new("");
        }
    }

    fn sync_search_effect(&mut self) {
        self.sync_search(self.search_open, self.search_request);
    }

    /// The search box's Escape key: clear the query first, then close search.
    pub fn on_search_escape(&mut self) -> bool {
        if !self.search_open {
            return false;
        }
        if !self.query().is_empty() {
            self.search_query_edit = TextEdit::new("");
            self.focus_target = Some(LIBRARY_SEARCH_INPUT_KEY.to_owned());
        } else {
            self.search_open = false;
            self.focus_target = Some(LIBRARY_SEARCH_BUTTON_KEY.to_owned());
        }
        true
    }

    pub fn open_file(&mut self, path: &str) {
        self.focus_after_swap = Some(FocusSwap::Heading);
        self.path = Some(path.to_owned());
        self.reveal_error = None;
        self.file_open = true;
        if self.active {
            self.start_viewer();
        }
    }

    pub fn show_all_files(&mut self) {
        if let Some(path) = self.path.clone() {
            self.focus_after_swap = Some(FocusSwap::Row(path));
        }
        self.set_path_internal(None, true);
    }

    fn set_path_internal(&mut self, path: Option<String>, swap_focus: bool) {
        if path.is_none() {
            self.revoke_image_url();
            self.viewer = None;
        }
        self.path = path;
        self.reveal_error = None;
        self.file_open = self.path.is_some();
        if !swap_focus {
            self.focus_after_swap = None;
        }
    }

    fn revoke_image_url(&mut self) {
        if let Some(FileViewerState::Image { preview, .. }) = &self.viewer {
            self.urls.borrow_mut().revoke(&preview.url);
        }
    }

    fn start_list(&mut self) {
        let bot_id = self.bot_id.clone();
        let reply = self.host.borrow_mut().files_list(&bot_id);
        self.list_attempt += 1;
        match reply {
            FilesReply::Ready(result) => self.apply_list_result(result),
            FilesReply::Pending => {
                self.pending_list_token = Some(self.alloc_token());
            }
        }
    }

    fn apply_list_result(&mut self, result: Result<WorkspaceFileIndex, String>) {
        self.list_revision += 1;
        match result {
            Ok(value) => {
                self.index = Load::Ready { value, refresh_error: None };
            }
            Err(error) => {
                let message = if error.trim().is_empty() {
                    format!("Aiden couldn’t load {}’s files.", self.bot_name)
                } else {
                    error
                };
                self.index = match std::mem::replace(&mut self.index, Load::Loading) {
                    Load::Ready { value, .. } => Load::Ready { value, refresh_error: Some(message) },
                    _ => Load::Failed { message },
                };
            }
        }
    }

    pub fn pending_list_token(&self) -> Option<u64> {
        self.pending_list_token
    }

    pub fn pending_read_token(&self) -> Option<u64> {
        self.pending_read_token
    }

    pub fn pending_image_token(&self) -> Option<u64> {
        self.pending_image_token
    }

    pub fn resolve_list(&mut self, token: u64, result: Result<WorkspaceFileIndex, String>) -> bool {
        if self.pending_list_token != Some(token) {
            return false;
        }
        self.pending_list_token = None;
        self.apply_list_result(result);
        true
    }

    pub fn resolve_read(&mut self, token: u64, result: Result<WorkspaceFileDocument, String>) -> bool {
        if self.pending_read_token != Some(token) {
            return false;
        }
        self.pending_read_token = None;
        let Some(path) = self.path.clone() else { return false };
        self.apply_text_result(&path, result);
        true
    }

    pub fn resolve_image(&mut self, token: u64, result: Result<WorkspaceImageDocument, String>) -> bool {
        if self.pending_image_token != Some(token) {
            return false;
        }
        self.pending_image_token = None;
        let Some(path) = self.path.clone() else { return false };
        self.apply_image_result(&path, result);
        true
    }

    pub fn retry_list(&mut self) {
        self.focus_target = Some(LIBRARY_LIST_KEY.to_owned());
        self.start_list();
    }

    pub fn retry_document(&mut self) {
        self.focus_target = Some(LIBRARY_HEADING_KEY.to_owned());
        if self.active && self.path.is_some() {
            self.start_viewer();
        }
    }

    pub fn reveal(&mut self, path: &str) {
        let bot_id = self.bot_id.clone();
        match self.host.borrow_mut().files_reveal(&bot_id, path) {
            Ok(resolved) => {
                self.last_revealed = Some(resolved);
                self.reveal_error = None;
            }
            Err(error) => {
                self.reveal_error =
                    Some(if error.is_empty() { "Aiden couldn’t reveal that file.".to_owned() } else { error });
            }
        }
    }

    fn start_viewer(&mut self) {
        // An answer for the file shown before never lands on this one.
        self.pending_read_token = None;
        self.pending_image_token = None;
        let Some(path) = self.path.clone() else {
            self.viewer = None;
            return;
        };
        self.reveal_error = None;
        let file_name = path.rsplit('/').next().unwrap_or(&path);
        let mode = library_file_preview_mode(file_name);
        if mode == BotLibraryPreviewMode::Unavailable {
            let message = library_unavailable_preview_message(file_name);
            self.revoke_image_url();
            self.viewer = Some(FileViewerState::Unavailable { path, message });
            return;
        }
        let bot_id = self.bot_id.clone();
        match mode {
            BotLibraryPreviewMode::Image => {
                let showing = matches!(
                    &self.viewer,
                    Some(FileViewerState::Image { preview, .. }) if preview.path == path
                );
                if !showing {
                    self.viewer = Some(FileViewerState::Loading);
                }
                let reply = self.host.borrow_mut().files_read_image(&bot_id, &path);
                match reply {
                    FilesReply::Ready(result) => self.apply_image_result(&path, result),
                    FilesReply::Pending => {
                        self.pending_image_token = Some(self.alloc_token());
                    }
                }
            }
            _ => {
                let showing = matches!(
                    &self.viewer,
                    Some(FileViewerState::Text { document, .. }) if document.path == path
                );
                self.revoke_image_url();
                if !showing {
                    self.viewer = Some(FileViewerState::Loading);
                }
                let reply = self.host.borrow_mut().files_read(&bot_id, &path);
                match reply {
                    FilesReply::Ready(result) => self.apply_text_result(&path, result),
                    FilesReply::Pending => {
                        self.pending_read_token = Some(self.alloc_token());
                    }
                }
            }
        }
    }

    fn apply_text_result(&mut self, path: &str, result: Result<WorkspaceFileDocument, String>) {
        match result {
            Ok(document) => {
                self.revoke_image_url();
                self.viewer = Some(FileViewerState::Text { document, refresh_error: None });
            }
            Err(error) => {
                let message =
                    if error.trim().is_empty() { "Aiden couldn’t open that file.".to_owned() } else { error };
                if let Some(unavailable) = unavailable_message_for_text_read_error(&message) {
                    self.revoke_image_url();
                    self.viewer = Some(FileViewerState::Unavailable { path: path.to_owned(), message: unavailable });
                    return;
                }
                let showing = matches!(
                    &self.viewer,
                    Some(FileViewerState::Text { document, .. }) if document.path == path
                );
                if showing {
                    if let Some(FileViewerState::Text { refresh_error, .. }) = &mut self.viewer {
                        *refresh_error = Some(message);
                    }
                } else {
                    self.viewer = Some(FileViewerState::Failed { message });
                }
            }
        }
    }

    fn apply_image_result(&mut self, path: &str, result: Result<WorkspaceImageDocument, String>) {
        match result {
            Ok(document) => {
                self.revoke_image_url();
                let url = self.urls.borrow_mut().create(&document.mime_type, document.data.len());
                self.viewer = Some(FileViewerState::Image {
                    preview: ImagePreview {
                        path: document.path,
                        url,
                        mime_type: document.mime_type,
                        size: document.size,
                        modified_at: document.modified_at,
                        bytes_len: document.data.len(),
                    },
                    refresh_error: None,
                });
            }
            Err(error) => {
                let message =
                    if error.trim().is_empty() { "Aiden couldn’t preview that image.".to_owned() } else { error };
                if permanent_image_error(&message) {
                    self.revoke_image_url();
                    self.viewer = Some(FileViewerState::Unavailable { path: path.to_owned(), message });
                    return;
                }
                let showing = matches!(
                    &self.viewer,
                    Some(FileViewerState::Image { preview, .. }) if preview.path == path
                );
                if showing {
                    if let Some(FileViewerState::Image { refresh_error, .. }) = &mut self.viewer {
                        *refresh_error = Some(message);
                    }
                } else {
                    self.viewer = Some(FileViewerState::Failed { message });
                }
            }
        }
    }

    /// All entries currently known (empty unless the list is ready).
    pub fn all_entries(&self) -> &[WorkspaceFileEntry] {
        match &self.index {
            Load::Ready { value, .. } => &value.entries,
            _ => &[],
        }
    }

    /// The files the filter and the search leave, in their groups. Kept until one of them changes.
    pub fn sections(&self, start_of_today: f64) -> Rc<Vec<BotLibrarySection>> {
        let asked = SectionsKey {
            list: self.list_revision,
            filter: self.filter,
            query: self.query().to_owned(),
            day: start_of_today.to_bits(),
        };
        let mut kept = self.kept_sections.borrow_mut();
        if let Some((key, sections)) = kept.as_ref()
            && *key == asked
        {
            return Rc::clone(sections);
        }
        let sections = Rc::new(build_library_sections(self.all_entries(), self.filter, self.query(), start_of_today));
        *kept = Some((asked, Rc::clone(&sections)));
        sections
    }

    /// What the search box holds.
    pub fn query(&self) -> &str {
        &self.search_query_edit.text
    }

    /// The header's Search button: opens or closes the box, or comes back from an open file to the
    /// same search (`handleToggleLibrarySearch`).
    pub fn toggle_search(&mut self) {
        if self.path.is_some() {
            self.request_search();
        } else {
            self.set_search_open(!self.search_open);
        }
    }

    /// The Search button reads as pressed while the box shows over the list.
    pub fn search_pressed(&self) -> bool {
        self.search_open && !self.file_open
    }

    /// Another view took the panel: the search closes, the open file stays.
    pub fn leave_library(&mut self) {
        self.set_active(false);
        self.set_search_open(false);
    }

    /// The open image could not be drawn.
    pub fn image_undecodable(&mut self) {
        if let Some(FileViewerState::Image { preview, .. }) = &self.viewer {
            let path = preview.path.clone();
            self.revoke_image_url();
            self.viewer =
                Some(FileViewerState::Unavailable { path, message: "Aiden couldn’t display this image.".to_owned() });
        }
    }

    /// Brings the spoken result count up to date once typing pauses (`useDebouncedAnnouncement`).
    /// Returns how long to wait before asking again, in milliseconds.
    pub fn settle_announcement(&mut self, now_ms: f64, start_of_today: f64) -> Option<f64> {
        let message = if self.path.is_none() && matches!(self.index, Load::Ready { .. }) {
            let found = self.sections(start_of_today).iter().map(|section| section.items.len()).sum();
            result_count_message(found, self.query())
        } else {
            String::new()
        };
        if message == self.announcement {
            self.next_announcement = None;
            return None;
        }
        let due = match &self.next_announcement {
            Some((next, due)) if *next == message => *due,
            _ => now_ms + SEARCH_ANNOUNCE_AFTER_MS,
        };
        if now_ms < due {
            self.next_announcement = Some((message, due));
            return Some(due - now_ms);
        }
        self.next_announcement = None;
        self.announcement = message;
        None
    }

    /// What a screen reader hears about the search.
    pub fn announcement(&self) -> &str {
        &self.announcement
    }

    pub fn total_files(&self) -> usize {
        self.all_entries().iter().filter(|entry| entry.kind == WorkspaceFileKind::File).count()
    }

    pub fn focus_after_swap_taken(&mut self) -> Option<FocusSwap> {
        self.focus_after_swap.take()
    }

    pub fn is_refreshing_list(&self) -> bool {
        matches!(self.index, Load::Ready { refresh_error: Some(_), .. })
    }
}

/// A host for the chat header's Delete Bot confirmation.
pub trait BotDeleteHost {
    fn delete_bot(&mut self, bot_id: &str) -> Result<(), String>;
}

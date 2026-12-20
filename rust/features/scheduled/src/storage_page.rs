//! Settings → Storage: how much disk Aiden uses and what can be cleaned up
//! (`renderer/components/settings/storage-settings.tsx`).
//!
//! The page is the React component's state machine plus its view. Every main-process call
//! (`storage:report`, `storage:refresh`, `storage:preview`, `storage:cleanup`) is a host request
//! whose answer comes back through [`report_landed`], [`preview_landed`] or [`cleanup_landed`],
//! so the desktop runs the scan and the cleanup off the UI thread and a test can hold an answer
//! back (a slower preview landing after a Cancel).

use aiden_settings_core::SettingsSection;
use aiden_storage_usage::shared::StorageManageSection;
use aiden_storage_usage::{
    DEFAULT_STORAGE_INACTIVE_DAYS, STORAGE_INACTIVE_DAYS, StorageCategoryAction, StorageCategoryUsage,
    StorageCleanupAction, StorageCleanupPreview, StorageCleanupRequest, StorageCleanupResult, StorageInactiveDays,
    StorageProtectionReason, StorageReport, StorageScanState, StorageScanStatus, format_storage_bytes,
    storage_category, storage_protection_copy, storage_share_percent,
};
use aiden_theme::Scheme;
use aiden_theme::generated::{RADII, SETTINGS};
use aiden_theme::statics::Cascade;
use aiden_ui::Motion;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogLayer, DialogState, MenuEntry, MenuHandlers, MenuItem, alert_dialog,
    dialog_footer, info_hint_content, info_hint_trigger, menu,
};
use aiden_ui::components::settings::{Chrome, FieldSetHead, field_set_with};
use aiden_ui::components::text::{BadgeColor, badge, empty_state};
use aiden_ui::layers::LayerStack;
use aiden_ui::pal::{Pal, to_color};
use aiden_ui::typo::{TABULAR, Type};
use rune::{Color, El, Tx, col, el, row, text};
use std::rc::Rc;

use crate::host::ScheduledLook;

/// How many of the largest worktrees and chats the page lists.
pub const LARGEST_ITEM_COUNT: usize = 8;

/// The page root.
pub const PAGE_KEY: &str = "storage-settings-page";
/// "Measure again".
pub const MEASURE_KEY: &str = "storage-measure";
/// The review dialog.
pub const DIALOG_KEY: &str = "storage-review";
/// The review dialog's "Unused for" select.
pub const WINDOW_SELECT_KEY: &str = "storage-review-unused-for";

const PREVIEW_FAILED: &str = "Aiden could not work out what would be removed.";
const CLEANUP_FAILED: &str = "Aiden could not finish cleaning up. The sizes below show what is left.";
const LOAD_FAILED: &str = "Aiden could not measure local storage. Nothing was changed.";

/// `storageApi.report()` or `storageApi.refresh()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageLoadMode {
    Read,
    Refresh,
}

/// What the page is waiting on (`busy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageBusy {
    Refresh,
    Preview,
    Cleanup(StorageCleanupAction),
}

/// The open review: the request it answers, whether it names one item, and the preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPreview {
    pub request: StorageCleanupRequest,
    /// One named item (a row's button) rather than a sweep.
    pub single: bool,
    pub data: StorageCleanupPreview,
}

/// Which preview call an answer belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewTicket {
    /// `openPreview(request, single)`.
    Open { single: bool },
    /// `changeWindow(days)`, numbered so only the newest may land.
    Window { change: u64 },
}

/// A `storage:changed` push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageChangeKind {
    ScanStarted,
    ScanFinished,
}

/// The component's state (`useState`/`useRef`), held by the host.
#[derive(Debug, Clone, Default)]
pub struct StorageSettingsState {
    /// The page is on screen (its effect subscribed and read once).
    pub mounted: bool,
    pub report: Option<StorageReport>,
    pub load_failed: bool,
    pub busy: Option<StorageBusy>,
    pub preview: Option<OpenPreview>,
    /// What the last cleanup did, kept on the page after its toast has gone.
    pub outcome: Option<String>,
    /// `latestLoad`.
    pub latest_load: u64,
    /// `latestWindowChange`.
    pub latest_window_change: u64,
    /// The load whose landing ends a refresh or a cleanup (`finally { setBusy(null) }`).
    pub busy_release_load: Option<u64>,
    /// The open `InfoHint`, by topic.
    pub open_hint: Option<String>,
    /// The review's "Unused for" select is open.
    pub window_select_open: bool,
    pub window_select_highlight: Option<usize>,
    pub dialog: DialogState,
    layers: LayerStack,
}

/// The host: the main-process calls and what the page needs from the app.
pub trait StoragePageHost: 'static {
    fn storage_settings(&self) -> &StorageSettingsState;
    fn storage_settings_mut(&mut self) -> &mut StorageSettingsState;
    /// `localComputerNoun(platform)`: "Mac" or "computer".
    fn storage_computer_noun(&self) -> &'static str;
    /// The window size, for the review dialog.
    fn storage_viewport(&self) -> (f32, f32);
    fn storage_reduced_motion(&self) -> bool {
        false
    }
    /// `toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })`.
    fn storage_format_time(&self, at_ms: i64) -> String;
    /// `storageApi.report()` / `storageApi.refresh()`; answer with [`report_landed`].
    fn storage_request_report(&mut self, mode: StorageLoadMode, request_id: u64);
    /// `storageApi.preview(request)`; answer with [`preview_landed`].
    fn storage_request_preview(&mut self, request: StorageCleanupRequest, ticket: PreviewTicket);
    /// `storageApi.cleanup(request)`; answer with [`cleanup_landed`].
    fn storage_request_cleanup(&mut self, request: StorageCleanupRequest);
    /// `toast.success` / `toast.error`.
    fn storage_toast(&mut self, error: bool, message: &str);
    /// `onOpenSection` is wired and `canOpenSection(section)` is not false.
    fn storage_can_open_section(&self, _section: SettingsSection) -> bool {
        false
    }
    /// `onOpenSection(section)`.
    fn storage_open_section(&mut self, _section: SettingsSection) {}
}

// ── State machine ──────────────────────────────────────────────────────────────────────────────

/// The page mounted: subscribe (the host forwards `storage:changed` to [`storage_changed`]), then
/// read once.
pub fn mount<H: StoragePageHost>(host: &mut H) {
    *host.storage_settings_mut() = StorageSettingsState { mounted: true, ..StorageSettingsState::default() };
    load(host, StorageLoadMode::Read, false);
}

/// The page unmounted: its state goes with it, so answers still in flight land nowhere.
pub fn unmount<H: StoragePageHost>(host: &mut H) {
    *host.storage_settings_mut() = StorageSettingsState::default();
}

/// `storageApi.onChange`: a scan starting or finishing re-reads the report.
pub fn storage_changed<H: StoragePageHost>(host: &mut H, _kind: StorageChangeKind) {
    if host.storage_settings().mounted {
        load(host, StorageLoadMode::Read, false);
    }
}

/// `load(mode)`: reads overlap (a scan starting, then finishing); only the newest may land.
/// With `release_busy`, this load's landing ends the refresh or cleanup that started it
/// (`finally { setBusy(null) }`).
fn load<H: StoragePageHost>(host: &mut H, mode: StorageLoadMode, release_busy: bool) {
    let st = host.storage_settings_mut();
    st.latest_load += 1;
    let id = st.latest_load;
    if release_busy {
        st.busy_release_load = Some(id);
    }
    host.storage_request_report(mode, id);
}

/// A report read answered.
pub fn report_landed<H: StoragePageHost>(host: &mut H, request_id: u64, result: Result<StorageReport, String>) {
    let st = host.storage_settings_mut();
    if !st.mounted {
        return;
    }
    if request_id == st.latest_load {
        match result {
            Ok(report) => {
                st.report = Some(report);
                st.load_failed = false;
            }
            Err(_) => st.load_failed = true,
        }
    }
    if st.busy_release_load == Some(request_id) {
        st.busy_release_load = None;
        st.busy = None;
    }
}

/// "Measure again".
pub fn refresh<H: StoragePageHost>(host: &mut H) {
    if host.storage_settings().busy.is_some() {
        return;
    }
    host.storage_settings_mut().busy = Some(StorageBusy::Refresh);
    load(host, StorageLoadMode::Refresh, true);
}

/// `openPreview(request, single)`.
pub fn open_preview<H: StoragePageHost>(host: &mut H, request: StorageCleanupRequest, single: bool) {
    if host.storage_settings().busy.is_some() {
        return;
    }
    host.storage_settings_mut().busy = Some(StorageBusy::Preview);
    host.storage_request_preview(request, PreviewTicket::Open { single });
}

/// A preview answered.
pub fn preview_landed<H: StoragePageHost>(
    host: &mut H,
    request: StorageCleanupRequest,
    ticket: PreviewTicket,
    result: Result<StorageCleanupPreview, String>,
) {
    if !host.storage_settings().mounted {
        return;
    }
    match ticket {
        PreviewTicket::Open { single } => {
            match result {
                Ok(data) => set_preview(host.storage_settings_mut(), Some(OpenPreview { request, single, data })),
                Err(_) => host.storage_toast(true, PREVIEW_FAILED),
            }
            host.storage_settings_mut().busy = None;
        }
        PreviewTicket::Window { change } => {
            if change != host.storage_settings().latest_window_change {
                return;
            }
            match result {
                Ok(data) => {
                    set_preview(host.storage_settings_mut(), Some(OpenPreview { request, single: false, data }));
                }
                Err(_) => host.storage_toast(true, PREVIEW_FAILED),
            }
            host.storage_settings_mut().busy = None;
        }
    }
}

/// `closePreview`.
pub fn close_preview<H: StoragePageHost>(host: &mut H) {
    let st = host.storage_settings_mut();
    st.latest_window_change += 1;
    set_preview(st, None);
    st.busy = None;
}

/// `onOpenChange(false)`: Cancel or Escape, unless a cleanup is running.
pub fn dismiss_preview<H: StoragePageHost>(host: &mut H) {
    if matches!(host.storage_settings().busy, None | Some(StorageBusy::Preview)) {
        close_preview(host);
    }
}

/// `changeWindow(days)`: holds Confirm off, so what it removes is always the list on screen.
pub fn change_window<H: StoragePageHost>(host: &mut H, inactive_days: StorageInactiveDays) {
    let st = host.storage_settings_mut();
    st.window_select_open = false;
    st.window_select_highlight = None;
    let Some(preview) = &st.preview else {
        return;
    };
    if st.busy.is_some() {
        return;
    }
    st.latest_window_change += 1;
    let change = st.latest_window_change;
    let request = StorageCleanupRequest { inactive_days, ..preview.request.clone() };
    st.busy = Some(StorageBusy::Preview);
    host.storage_request_preview(request, PreviewTicket::Window { change });
}

/// `runCleanup`: removes exactly the reviewed list.
pub fn run_cleanup<H: StoragePageHost>(host: &mut H) {
    let st = host.storage_settings_mut();
    let Some(preview) = &st.preview else {
        return;
    };
    if st.busy.is_some() {
        return;
    }
    if preview.data.items.is_empty() {
        set_preview(st, None);
        return;
    }
    let request = StorageCleanupRequest {
        action: preview.request.action,
        inactive_days: preview.data.inactive_days,
        target_ids: Some(preview.data.items.iter().map(|item| item.id.clone()).collect()),
    };
    st.busy = Some(StorageBusy::Cleanup(preview.request.action));
    st.outcome = None;
    host.storage_request_cleanup(request);
}

/// A cleanup answered (or threw): announce it, close the stale review and measure again.
pub fn cleanup_landed<H: StoragePageHost>(host: &mut H, result: Result<StorageCleanupResult, String>) {
    if !host.storage_settings().mounted {
        return;
    }
    let (error, message) = match result {
        Ok(result) => cleanup_outcome(&result),
        Err(_) => (true, CLEANUP_FAILED.to_owned()),
    };
    host.storage_toast(error, &message);
    let st = host.storage_settings_mut();
    st.outcome = Some(message);
    // Either way the review is out of date: its list may name what has already gone.
    set_preview(st, None);
    load(host, StorageLoadMode::Refresh, true);
}

/// What a finished cleanup says: `(is_error, message)`.
pub fn cleanup_outcome(result: &StorageCleanupResult) -> (bool, String) {
    let freed = if result.freed_bytes > 0 {
        format!("Freed {}.", format_storage_bytes(result.freed_bytes))
    } else {
        "No measurable space was freed.".to_owned()
    };
    // The removal only reports what the review had listed, so everything here is news.
    let not_removed = result.failed.len() + result.skipped.len();
    if result.removed.is_empty() {
        let message = match (result.failed.first(), result.skipped.first()) {
            (Some(failed), _) => failed.reason.clone(),
            (None, Some(kept)) => {
                format!("Aiden kept {}: {}.", kept.label, protection_copy(Some(&kept.reason)).to_lowercase())
            }
            (None, None) => "Nothing was removed.".to_owned(),
        };
        (true, message)
    } else if not_removed > 0 {
        let verb = if not_removed == 1 { " was" } else { "s were" };
        (true, format!("{freed} {not_removed} item{verb} kept or could not be removed."))
    } else {
        (false, freed)
    }
}

fn set_preview(st: &mut StorageSettingsState, preview: Option<OpenPreview>) {
    let open = preview.is_some();
    st.preview = preview;
    if !open {
        st.window_select_open = false;
        st.window_select_highlight = None;
    }
    if open != st.dialog.open {
        let layers = &mut st.layers;
        if open { st.dialog.open(layers, Some(MEASURE_KEY)) } else { st.dialog.close(layers) }
    }
}

fn toggle_hint<H: StoragePageHost>(host: &mut H, topic: &str) {
    let st = host.storage_settings_mut();
    st.open_hint = if st.open_hint.as_deref() == Some(topic) { None } else { Some(topic.to_owned()) };
}

// ── Copy ────────────────────────────────────────────────────────────────────────────────────────

/// `scanCaption(scan)`.
pub fn scan_caption(scan: &StorageScanState, format_time: impl Fn(i64) -> String) -> String {
    match scan.status {
        StorageScanStatus::Failed => {
            scan.error.clone().unwrap_or_else(|| "Aiden could not measure local storage.".to_owned())
        }
        StorageScanStatus::Scanning => "Measuring how much disk Aiden uses…".to_owned(),
        _ => match scan.scanned_at {
            None => "Not measured yet.".to_owned(),
            Some(at) => {
                let when = format_time(at);
                if scan.truncated {
                    format!("Measured at {when}. Aiden stopped early, so some sizes are a minimum.")
                } else {
                    format!("Measured at {when}.")
                }
            }
        },
    }
}

/// `idleCaption(days)`.
pub fn idle_caption(days: Option<u64>) -> String {
    match days {
        None => "No recorded use".to_owned(),
        Some(0) => "Used today".to_owned(),
        Some(1) => "Used yesterday".to_owned(),
        Some(days) => format!("Unused for {days} days"),
    }
}

/// `sizeLabel(bytes, complete)`.
pub fn size_label(bytes: u64, complete: bool) -> String {
    if complete { format_storage_bytes(bytes) } else { format!("At least {}", format_storage_bytes(bytes)) }
}

/// `protectionCopy(reason)`.
pub fn protection_copy(reason: Option<&str>) -> String {
    match reason {
        Some("recent") => "Used recently".to_owned(),
        Some(reason) => {
            parse_reason(reason).map_or_else(|| "Kept".to_owned(), |r| storage_protection_copy(r).to_owned())
        }
        None => "Kept".to_owned(),
    }
}

fn parse_reason(reason: &str) -> Option<StorageProtectionReason> {
    use StorageProtectionReason as R;
    [
        R::UnknownGitState,
        R::Active,
        R::Terminal,
        R::Changing,
        R::Uncommitted,
        R::Unpushed,
        R::Routine,
        R::UnknownRoutines,
        R::Pinned,
        R::Owned,
    ]
    .into_iter()
    .find(|r| r.as_str() == reason)
}

/// Categories with something on disk, largest first; the bar and the list share this order.
pub fn used_categories(report: &StorageReport) -> Vec<StorageCategoryUsage> {
    let mut used: Vec<StorageCategoryUsage> = report.categories.iter().filter(|c| c.bytes > 0).cloned().collect();
    used.sort_by_key(|c| std::cmp::Reverse(c.bytes));
    used
}

fn freed_label(data: &StorageCleanupPreview) -> String {
    let label = size_label(data.total_bytes, data.total_complete);
    match label.strip_prefix("At least") {
        Some(rest) => format!("at least{rest}"),
        None => label,
    }
}

/// `previewTitle`.
pub fn preview_title(preview: &OpenPreview) -> String {
    match preview.request.action {
        StorageCleanupAction::RemoveWorktrees => {
            if preview.single { "Remove this worktree?" } else { "Remove unused worktrees?" }.to_owned()
        }
        StorageCleanupAction::DeleteThreads => "Delete this chat?".to_owned(),
        StorageCleanupAction::ClearLogs => "Clear logs and diagnostics?".to_owned(),
        StorageCleanupAction::ClearBrowserCache => {
            if preview.data.items.is_empty() { "Nothing to clear" } else { "Clear browser cache?" }.to_owned()
        }
    }
}

/// `previewDescription`.
pub fn preview_description(preview: &OpenPreview) -> String {
    let OpenPreview { request, single, data } = preview;
    let freed = freed_label(data);
    if data.items.is_empty() {
        if let (true, Some(kept)) = (*single, data.skipped.first()) {
            return format!("Aiden keeps {}: {}.", kept.label, protection_copy(Some(&kept.reason)).to_lowercase());
        }
        return match request.action {
            StorageCleanupAction::RemoveWorktrees => {
                format!("No worktree has gone unused for {} days.", data.inactive_days)
            }
            StorageCleanupAction::ClearLogs => "There are no logs to clear right now.".to_owned(),
            StorageCleanupAction::ClearBrowserCache => "The browser has no cached pages to clear right now.".to_owned(),
            StorageCleanupAction::DeleteThreads => "There is nothing to remove.".to_owned(),
        };
    }
    let n = data.items.len();
    match request.action {
        StorageCleanupAction::RemoveWorktrees => {
            if *single {
                format!("Removing it frees {freed}.")
            } else {
                let these =
                    if n == 1 { "This worktree hasn’t".to_owned() } else { format!("These {n} worktrees haven’t") };
                let it = if n == 1 { "it" } else { "them" };
                format!("{these} been used in {} days. Removing {it} frees {freed}.", data.inactive_days)
            }
        }
        StorageCleanupAction::DeleteThreads => {
            format!("“{}” and its pictures are deleted for good. This frees {freed}.", data.items[0].label)
        }
        StorageCleanupAction::ClearLogs => {
            format!("{} Chats, settings, credentials and projects stay untouched.", clear_amount(data))
        }
        StorageCleanupAction::ClearBrowserCache => {
            format!("{} You stay signed in to websites, and open tabs keep working.", clear_amount(data))
        }
    }
}

/// A file in use stays through a clear, so its measured size is a ceiling, not a promise.
fn clear_amount(data: &StorageCleanupPreview) -> String {
    if data.total_complete {
        format!("This frees up to {}.", format_storage_bytes(data.total_bytes))
    } else {
        format!(
            "Aiden measured at least {} here, and clears what isn’t in use.",
            format_storage_bytes(data.total_bytes)
        )
    }
}

/// `previewConfirmLabel`.
pub fn preview_confirm_label(preview: &OpenPreview) -> String {
    let data = &preview.data;
    if data.items.is_empty() {
        return "Close".to_owned();
    }
    let freed = freed_label(data);
    match preview.request.action {
        StorageCleanupAction::RemoveWorktrees => format!("Remove {} · {freed}", data.items.len()),
        StorageCleanupAction::DeleteThreads => format!("Delete · {freed}"),
        StorageCleanupAction::ClearLogs => "Clear logs".to_owned(),
        StorageCleanupAction::ClearBrowserCache => "Clear cache".to_owned(),
    }
}

fn manage_section(section: StorageManageSection) -> SettingsSection {
    match section {
        StorageManageSection::Voice => SettingsSection::Voice,
        StorageManageSection::BotComputers => SettingsSection::BotComputers,
    }
}

fn request(action: StorageCleanupAction, target: Option<&str>) -> StorageCleanupRequest {
    StorageCleanupRequest {
        action,
        inactive_days: DEFAULT_STORAGE_INACTIVE_DAYS,
        target_ids: target.map(|id| vec![id.to_owned()]),
    }
}

// ── View ────────────────────────────────────────────────────────────────────────────────────────

/// `var(--chart-N)` for the `index`th used category.
fn segment_color(p: &Pal, index: usize) -> Color {
    let scheme = if p.dark { Scheme::Dark } else { Scheme::Light };
    let name = format!("--chart-{}", (index % 8) + 1);
    Cascade::fallback(scheme).color(&name).map_or(p.text3, to_color)
}

fn hint_key(topic: &str) -> String {
    let slug: String =
        topic.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    format!("storage-hint-{slug}")
}

fn hint_trigger<H: StoragePageHost>(host: &H, topic: &str, p: &Pal) -> El {
    let open = host.storage_settings().open_hint.as_deref() == Some(topic);
    let owned = topic.to_owned();
    info_hint_trigger(&hint_key(topic), topic, open, p).on_press(move |s: &mut H| toggle_hint(s, &owned))
}

/// A settings `Field` whose label may carry more than text (the category dot, a truncating name).
#[allow(clippy::too_many_arguments, reason = "mirrors the React Field props")]
fn item_field(
    key: &str,
    name: &str,
    label: El,
    hint: Option<El>,
    description: Option<String>,
    control: El,
    p: &Pal,
    t: &Type,
) -> El {
    let mut label_row = row().items_center().gap(6.0).min_w(0.0).child(label);
    if let Some(hint) = hint {
        label_row = label_row.child(hint);
    }
    let mut copy = col().min_w(0.0).child(label_row);
    if let Some(d) = description {
        copy = copy.child(text(d).font(t.small).color(p.text2).mt(2.0).wrap());
    }
    row()
        .key(key.to_owned())
        .role("group")
        .label(name.to_owned())
        .w_full()
        .items_center()
        .px(SETTINGS.row_inset)
        .py(12.0)
        .min_h(64.0)
        .gap(SETTINGS.row_gap)
        .child(copy.grow(1.0))
        .child(row().justify_end().child(control))
}

/// Size on the left of a fixed-width action column, so sizes line up down a card.
fn size_and_action(size: &str, action: Option<El>, p: &Pal, t: &Type) -> El {
    let mut slot = row().w(120.0).justify_end();
    if let Some(action) = action {
        slot = slot.child(action);
    }
    row()
        .items_center()
        .justify_end()
        .gap(12.0)
        .child(text(size.to_owned()).font(t.small.features(TABULAR)).color(p.text2))
        .child(slot)
}

#[allow(clippy::too_many_arguments, reason = "mirrors the React ItemRow props")]
fn item_row<H: StoragePageHost>(
    key: &str,
    label: &str,
    caption: String,
    size: &str,
    kept_reason: Option<String>,
    action_label: &str,
    action_disabled: bool,
    on_action: impl Fn(&mut H) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let description = match &kept_reason {
        Some(reason) => format!("{caption} · {reason}"),
        None => caption,
    };
    let control = if kept_reason.is_some() {
        badge("Kept", BadgeColor::Gray, false, p, t)
    } else {
        Button::<H>::new(format!("{key}-action"), action_label)
            .variant(Variant::Filled)
            .size(Size::Small)
            .disabled(action_disabled)
            .aria_label(format!("{} {label}", action_label.replace('…', "")))
            .on_press(move |s: &mut H, _tx: &mut Tx| on_action(s))
            .build(p, t)
    };
    item_field(
        key,
        label,
        text(label.to_owned()).font(t.strong_plain).color(p.text).truncate().min_w(0.0),
        None,
        Some(description),
        size_and_action(size, Some(control), p, t),
        p,
        t,
    )
}

fn storage_bar(report: &StorageReport, p: &Pal) -> Option<El> {
    let used = used_categories(report);
    if report.total_bytes == 0 || used.is_empty() {
        return None;
    }
    let name = used
        .iter()
        .map(|c| format!("{} {}", storage_category(c.id).label, format_storage_bytes(c.bytes)))
        .collect::<Vec<_>>()
        .join(", ");
    let last = used.len() - 1;
    let mut bar = row()
        .key("storage-bar")
        .role("img")
        .label(format!("Disk use by category: {name}"))
        .w_full()
        .h(8.0)
        .gap(2.0)
        .radius(RADII.pill)
        .fill(p.control);
    for (index, category) in used.iter().enumerate() {
        let share = storage_share_percent(category.bytes, report.total_bytes).max(0.8) as f32;
        let left = if index == 0 { RADII.pill } else { 0.0 };
        let right = if index == last { RADII.pill } else { 0.0 };
        bar = bar.child(
            el().key(format!("storage-bar-{}", category.id.as_str()))
                .a11y_hidden()
                .w(0.0)
                .grow(share)
                .h(8.0)
                .corners([left, right, right, left])
                .fill(segment_color(p, index)),
        );
    }
    Some(bar)
}

fn category_action<H: StoragePageHost>(
    host: &H,
    category: &StorageCategoryUsage,
    report: &StorageReport,
    actions_disabled: bool,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let action = storage_category(category.id).action?;
    let key = format!("storage-category-{}-action", category.id.as_str());
    let filled = |label: &str, disabled: bool, action: StorageCleanupAction| {
        Button::<H>::new(key.clone(), label)
            .variant(Variant::Filled)
            .size(Size::Small)
            .disabled(disabled)
            .on_press(move |s: &mut H, _tx: &mut Tx| open_preview(s, request(action, None), false))
            .build(p, t)
    };
    Some(match action {
        StorageCategoryAction::ReviewWorktrees => {
            filled("Review…", actions_disabled || report.worktrees.is_empty(), StorageCleanupAction::RemoveWorktrees)
        }
        StorageCategoryAction::ClearBrowserCache => filled(
            "Clear cache…",
            actions_disabled || report.browser_cache_bytes == 0,
            StorageCleanupAction::ClearBrowserCache,
        ),
        StorageCategoryAction::ClearLogs => filled("Clear…", actions_disabled, StorageCleanupAction::ClearLogs),
        StorageCategoryAction::Manage { section } => {
            let section = manage_section(section);
            if !host.storage_can_open_section(section) {
                return None;
            }
            Button::<H>::new(key.clone(), "Manage")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .trailing_icon(&aiden_icons::lucide::CHEVRON_RIGHT)
                .on_press(move |s: &mut H, _tx: &mut Tx| s.storage_open_section(section))
                .build(p, t)
        }
    })
}

/// The page.
pub fn page<H: StoragePageHost>(host: &H, look: &ScheduledLook) -> El {
    page_inner(host, look, true)
}

/// The Storage page body without its modal confirmation overlay, for hosts that mount
/// [`overlays`] at the window/Settings-shell root so dialogs center on the full viewport.
pub fn page_without_overlays<H: StoragePageHost>(host: &H, look: &ScheduledLook) -> El {
    page_inner(host, look, false)
}

fn page_inner<H: StoragePageHost>(host: &H, look: &ScheduledLook, include_overlays: bool) -> El {
    let (p, t) = (&look.p, &look.t);
    let m = Motion::new(host.storage_reduced_motion());
    let st = host.storage_settings();
    let report = st.report.as_ref();
    let scanning = report.is_some_and(|r| r.scan.status == StorageScanStatus::Scanning);
    let total = report.map_or(0, |r| r.total_bytes);
    // A first measurement still running or failed knows no total, which is not the same as zero.
    let total_known = report.is_some_and(|r| total > 0 || r.scan.status == StorageScanStatus::Ready);
    let actions_disabled =
        st.busy.is_some() || scanning || report.is_none_or(|r| r.scan.status != StorageScanStatus::Ready);

    let mut root = col().key(PAGE_KEY).w_full().min_w(0.0);

    // ── On this Mac ──
    let measuring = st.busy == Some(StorageBusy::Refresh) || scanning;
    let measure = Button::<H>::new(MEASURE_KEY, if scanning { "Measuring…" } else { "Measure again" })
        .variant(Variant::Filled)
        .size(Size::Small)
        .icon(if measuring { &aiden_icons::lucide::LOADER_CIRCLE } else { &aiden_icons::lucide::REFRESH_CW })
        .disabled(st.busy.is_some() || scanning)
        .on_press(|s: &mut H, _tx: &mut Tx| refresh(s))
        .build(p, t);
    let mut summary = col().key("storage-summary").padding(16.0).child(
        row()
            .items_end()
            .gap(12.0)
            .child(
                text(if total_known { format_storage_bytes(total) } else { "—".to_owned() })
                    .key("storage-total")
                    .font(t.heading1.features(TABULAR))
                    .color(p.text),
            )
            .child(text("used by Aiden").font(t.small).color(p.text2)),
    );
    if report.is_some() || !st.load_failed {
        let caption = match report {
            Some(r) => scan_caption(&r.scan, |at| host.storage_format_time(at)),
            None => "Checking how much disk Aiden uses…".to_owned(),
        };
        summary = summary.child(text(caption).key("storage-scan-caption").font(t.small).color(p.text2).mt(2.0).wrap());
    }
    if let Some(bar) = report.filter(|_| total > 0).and_then(|r| storage_bar(r, p)) {
        summary = summary.child(col().mt(16.0).child(bar));
    }
    if let Some(outcome) = &st.outcome {
        summary = summary.child(
            text(outcome.clone()).key("storage-outcome").role("status").font(t.small).color(p.text2).mt(12.0).wrap(),
        );
    }
    if st.load_failed {
        summary = summary
            .child(text(LOAD_FAILED).key("storage-load-failed").role("status").font(t.small).color(p.text2).mt(12.0));
    }
    root = root.child(field_set_with(
        "storage-overview",
        &format!("On this {}", host.storage_computer_noun()),
        FieldSetHead { hint: None, action: Some(measure) },
        None,
        vec![summary],
        Chrome::Settings,
        p,
        t,
    ));

    let mut hints: Vec<(String, String)> = Vec::new();

    // ── What's using space ──
    if let Some(report) = report.filter(|_| total > 0) {
        let rows: Vec<El> = used_categories(report)
            .iter()
            .enumerate()
            .map(|(index, category)| {
                let definition = storage_category(category.id);
                hints.push((definition.label.to_owned(), definition.description.to_owned()));
                let label = row()
                    .items_center()
                    .gap(12.0)
                    .min_w(0.0)
                    .child(el().a11y_hidden().size(10.0, 10.0).radius(RADII.pill).fill(segment_color(p, index)))
                    .child(text(definition.label.to_owned()).font(t.strong_plain).color(p.text));
                let size = size_label(category.bytes, category.complete != Some(false));
                let action = category_action(host, category, report, actions_disabled, p, t);
                item_field(
                    &format!("storage-category-{}", category.id.as_str()),
                    definition.label,
                    label,
                    Some(hint_trigger(host, definition.label, p)),
                    None,
                    size_and_action(&size, action, p, t),
                    p,
                    t,
                )
            })
            .collect();
        root = root.child(field_set_with(
            "storage-categories",
            "What’s using space",
            FieldSetHead::default(),
            None,
            rows,
            Chrome::Settings,
            p,
            t,
        ));
    }

    let worktrees: &[_] = report.map_or(&[], |r| &r.worktrees[..r.worktrees.len().min(LARGEST_ITEM_COUNT)]);
    let threads: &[_] = report.map_or(&[], |r| &r.threads[..r.threads.len().min(LARGEST_ITEM_COUNT)]);

    // ── Largest worktrees ──
    if !worktrees.is_empty() {
        const TOPIC: &str = "worktree removal";
        const BODY: &str =
            "Aiden only removes worktrees it created, and never one with work that isn’t saved and pushed.";
        hints.push((TOPIC.to_owned(), BODY.to_owned()));
        let rows = worktrees
            .iter()
            .map(|worktree| {
                let id = worktree.workspace_id.clone();
                item_row::<H>(
                    &format!("storage-worktree-{}", worktree.workspace_id),
                    &worktree.name,
                    format!("{} · {}", worktree.branch, idle_caption(worktree.idle_days)),
                    &size_label(worktree.bytes, worktree.bytes_complete),
                    worktree.protected.then(|| protection_copy(worktree.protection_reason.map(|r| r.as_str()))),
                    "Remove…",
                    actions_disabled,
                    move |s| open_preview(s, request(StorageCleanupAction::RemoveWorktrees, Some(&id)), true),
                    p,
                    t,
                )
            })
            .collect();
        root = root.child(field_set_with(
            "storage-worktrees",
            "Largest worktrees",
            FieldSetHead { hint: Some(hint_trigger(host, TOPIC, p)), action: None },
            None,
            rows,
            Chrome::Settings,
            p,
            t,
        ));
    }

    // ── Largest chats ──
    if !threads.is_empty() {
        const TOPIC: &str = "chat deletion";
        const BODY: &str = "Chats are deleted one at a time, and only when you ask.";
        hints.push((TOPIC.to_owned(), BODY.to_owned()));
        let rows = threads
            .iter()
            .map(|thread| {
                let id = thread.chat_id.clone();
                let idle = idle_caption(Some(thread.idle_days));
                let caption = if thread.image_count > 0 {
                    let s = if thread.image_count == 1 { "" } else { "s" };
                    format!("{idle} · {} picture{s}", thread.image_count)
                } else {
                    idle
                };
                item_row::<H>(
                    &format!("storage-chat-{}", thread.chat_id),
                    &thread.title,
                    caption,
                    &size_label(thread.bytes, thread.bytes_complete),
                    thread.protected.then(|| protection_copy(thread.protection_reason.map(|r| r.as_str()))),
                    "Delete…",
                    actions_disabled,
                    move |s| open_preview(s, request(StorageCleanupAction::DeleteThreads, Some(&id)), true),
                    p,
                    t,
                )
            })
            .collect();
        root = root.child(field_set_with(
            "storage-chats",
            "Largest chats",
            FieldSetHead { hint: Some(hint_trigger(host, TOPIC, p)), action: None },
            None,
            rows,
            Chrome::Settings,
            p,
            t,
        ));
    }

    if report.is_some_and(|r| r.scan.status == StorageScanStatus::Ready) && worktrees.is_empty() && threads.is_empty() {
        root = root.child(
            empty_state(
                "Nothing to list yet",
                Some("Worktrees and chats appear here once Aiden has some, largest first.".to_owned()),
                None,
                true,
                p,
                t,
            )
            .key("storage-empty"),
        );
    }

    if let Some(topic) = st.open_hint.as_deref()
        && let Some((_, body)) = hints.iter().find(|(name, _)| name == topic)
    {
        root = root.child(info_hint_content(&format!("{}-content", hint_key(topic)), &hint_key(topic), body, &m, p, t));
    }

    if include_overlays && let Some(preview) = &st.preview {
        root = root.child(review_dialog(host, preview, &m, p, t));
    }
    root
}

/// Modal confirmation overlays for the Storage settings page (`Remove unused worktrees?`, etc.),
/// intended to be mounted at the window or Settings-shell root.
pub fn overlays<H: StoragePageHost>(host: &H, look: &ScheduledLook) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let m = Motion::new(host.storage_reduced_motion());
    let st = host.storage_settings();
    match &st.preview {
        Some(preview) => vec![review_dialog(host, preview, &m, p, t)],
        None => Vec::new(),
    }
}

fn review_dialog<H: StoragePageHost>(host: &H, preview: &OpenPreview, m: &Motion, p: &Pal, t: &Type) -> El {
    let st = host.storage_settings();
    let cleaning = st.busy == Some(StorageBusy::Cleanup(preview.request.action));
    let mut state = st.dialog.clone();
    state.busy = cleaning;
    let title = preview_title(preview);
    let description = preview_description(preview);
    let confirm = if cleaning { "Removing…".to_owned() } else { preview_confirm_label(preview) };
    let destructive =
        matches!(preview.request.action, StorageCleanupAction::RemoveWorktrees | StorageCleanupAction::DeleteThreads);
    let footer = dialog_footer(
        DialogActions {
            key: DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(&confirm),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: destructive,
            on_cancel: Box::new(|s: &mut H, _tx: &mut Tx| dismiss_preview(s)),
            on_confirm: Box::new(|s: &mut H, _tx: &mut Tx| run_cleanup(s)),
        },
        &state,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key: DIALOG_KEY,
            title: &title,
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport: host.storage_viewport(),
        },
        &state,
        preview_body(host, preview, m, p, t),
        footer,
        |s: &mut H, _tx: &mut Tx| dismiss_preview(s),
        m,
        p,
        t,
    )
}

/// `PreviewBody`: only a worktree review has a body.
fn preview_body<H: StoragePageHost>(host: &H, preview: &OpenPreview, m: &Motion, p: &Pal, t: &Type) -> Option<El> {
    let OpenPreview { request, single, data } = preview;
    if request.action != StorageCleanupAction::RemoveWorktrees {
        return None;
    }
    let st = host.storage_settings();
    let mut body = col().min_w(0.0).gap(12.0);
    if !single {
        let current = format!("{} days", data.inactive_days);
        let open = st.window_select_open;
        let trigger = select_trigger(
            WINDOW_SELECT_KEY,
            "Unused for",
            &current,
            open,
            (SelectSize::Small, false),
            |s: &mut H| {
                let st = s.storage_settings_mut();
                st.window_select_open = !st.window_select_open;
                st.window_select_highlight = None;
            },
            p,
            t,
        )
        .w(160.0);
        let mut control = row().justify_end().child(trigger);
        if open {
            let entries: Vec<MenuEntry> = STORAGE_INACTIVE_DAYS
                .iter()
                .map(|days| MenuEntry::item(MenuItem::new(&days.to_string(), &format!("{days} days"))))
                .collect();
            control = control.child(menu(
                &format!("{WINDOW_SELECT_KEY}-menu"),
                WINDOW_SELECT_KEY,
                &entries,
                st.window_select_highlight,
                MenuHandlers {
                    select: Rc::new(|s: &mut H, id: &str, _tx: &mut Tx| {
                        if let Ok(days) = id.parse::<StorageInactiveDays>() {
                            change_window(s, days);
                        }
                    }),
                    highlight: Rc::new(|s: &mut H, row: Option<usize>| {
                        s.storage_settings_mut().window_select_highlight = row;
                    }),
                    dismiss: Box::new(|s: &mut H, _tx: &mut Tx| {
                        let st = s.storage_settings_mut();
                        st.window_select_open = false;
                        st.window_select_highlight = None;
                    }),
                },
                m,
                p,
                t,
            ));
        }
        body = body.child(
            row()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(text("Unused for").font(t.small).color(p.text2))
                .child(control),
        );
    }
    // Every item, however many: nothing may go that the person was not shown.
    if !data.items.is_empty() {
        let mut list = col()
            .key("storage-review-items")
            .role("list")
            .label("Worktrees to remove")
            .focusable(true)
            .min_w(0.0)
            .max_h(224.0)
            .gap(8.0)
            .radius(RADII.card)
            .fill(p.control)
            .padding(12.0)
            .scroll(rune::ScrollSpec::default());
        for item in &data.items {
            let mut name =
                col().min_w(0.0).grow(1.0).child(text(item.label.clone()).font(t.small).color(p.text).truncate());
            if let Some(detail) = &item.detail {
                name = name.child(text(detail.clone()).font(t.small).color(p.text3).truncate());
            }
            list = list.child(
                row()
                    .key(format!("storage-review-item-{}", item.id))
                    .role("listitem")
                    .label(item.label.clone())
                    .min_w(0.0)
                    .items_start()
                    .gap(12.0)
                    .child(name)
                    .child(
                        text(size_label(item.bytes, item.bytes_complete != Some(false)))
                            .font(t.small.features(TABULAR))
                            .color(p.text2),
                    ),
            );
        }
        body = body.child(list).child(
            text(
                "If nothing was ever committed on a worktree’s branch, Aiden deletes that branch too. \
                 Branches with commits stay in your repository.",
            )
            .font(t.small)
            .color(p.text2)
            .wrap(),
        );
    }
    if !data.skipped.is_empty() && !(*single && data.items.is_empty()) {
        let mut kept = col()
            .key("storage-review-kept")
            .min_w(0.0)
            .gap(4.0)
            .pt(4.0)
            .child(text(format!("Kept ({})", data.skipped.len())).font(t.small_strong).color(p.text2));
        for entry in data.skipped.iter().take(20) {
            kept = kept.child(
                row()
                    .min_w(0.0)
                    .items_start()
                    .gap(12.0)
                    .child(text(entry.label.clone()).font(t.small).color(p.text2).truncate().grow(1.0).min_w(0.0))
                    .child(text(protection_copy(Some(&entry.reason))).font(t.small).color(p.text3)),
            );
        }
        if data.skipped.len() > 20 {
            kept = kept.child(text(format!("and {} more", data.skipped.len() - 20)).font(t.small).color(p.text3));
        }
        body = body.child(kept);
    }
    Some(body)
}

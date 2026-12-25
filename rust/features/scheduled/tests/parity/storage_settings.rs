//! port-of: renderer/components/settings/storage-settings.test.ts

use aiden_feature_scheduled::host::ScheduledLook;
use aiden_feature_scheduled::storage_page::{
    PreviewTicket, StorageChangeKind, StorageLoadMode, StoragePageHost, StorageSettingsState, cleanup_landed, mount,
    page, preview_landed, report_landed, storage_changed,
};
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use aiden_storage_usage::{
    StorageCategoryId, StorageCategoryUsage, StorageCleanupAction, StorageCleanupPreview, StorageCleanupRequest,
    StorageCleanupResult, StorageCleanupSkipped, StorageItem, StorageItemKind, StorageReport, StorageReportInput,
    StorageScanState, StorageScanStatus, StorageThreadFacts, StorageWorktreeFacts, assemble_storage_report,
    classify_thread, classify_worktree, empty_storage_report,
};
use aiden_ui::{Pal, Type};
use rune::runtime::ElementInfo;

const NOW: i64 = 1_800_000_000_000;
const DAY: i64 = 24 * 60 * 60 * 1_000;

fn worktree() -> StorageWorktreeFacts {
    StorageWorktreeFacts {
        workspace_id: "ws-idle".into(),
        name: "idle-worktree".into(),
        branch: "feature".into(),
        bytes: 3_000_000_000,
        bytes_complete: true,
        last_used_at: Some(NOW - 40 * DAY),
        uncommitted: 0,
        unpushed: 0,
        active: false,
        terminal_open: false,
        changing: false,
        git_state_known: true,
        git_state_skipped: false,
        routine_count: Some(0),
    }
}

fn usage(id: StorageCategoryId, bytes: u64, item_count: usize, complete: Option<bool>) -> StorageCategoryUsage {
    StorageCategoryUsage { id, bytes, item_count, complete }
}

fn report_with(truncated: bool, idle_complete: bool) -> StorageReport {
    // A scan that stopped early leaves the worktrees and logs walks partial.
    let complete = Some(!truncated);
    assemble_storage_report(StorageReportInput {
        categories: vec![
            usage(StorageCategoryId::Worktrees, 4_000_000_000, 3, complete),
            usage(StorageCategoryId::Threads, 1_000_000_000, 12, None),
            usage(StorageCategoryId::Browser, 600_000_000, 2, None),
            usage(StorageCategoryId::Models, 2_000_000_000, 1, None),
            usage(StorageCategoryId::Logs, 500_000, 6, complete),
            usage(StorageCategoryId::BotComputers, 0, 0, None),
        ],
        worktrees: vec![
            classify_worktree(&StorageWorktreeFacts { bytes_complete: idle_complete, ..worktree() }, NOW),
            classify_worktree(
                &StorageWorktreeFacts {
                    workspace_id: "ws-dirty".into(),
                    name: "dirty-worktree".into(),
                    branch: "wip".into(),
                    bytes: 700_000_000,
                    uncommitted: 2,
                    ..worktree()
                },
                NOW,
            ),
            classify_worktree(
                &StorageWorktreeFacts {
                    workspace_id: "ws-routine".into(),
                    name: "nightly-worktree".into(),
                    branch: "nightly".into(),
                    bytes: 300_000_000,
                    routine_count: Some(1),
                    ..worktree()
                },
                NOW,
            ),
        ],
        threads: vec![
            classify_thread(
                &StorageThreadFacts {
                    chat_id: "chat-old".into(),
                    title: "Old chat".into(),
                    bytes: 900_000_000,
                    bytes_complete: true,
                    image_count: 3,
                    last_used_at: NOW - 200 * DAY,
                    active: false,
                    pinned: false,
                    owned: false,
                },
                NOW,
            ),
            classify_thread(
                &StorageThreadFacts {
                    chat_id: "chat-pinned".into(),
                    title: "Pinned chat".into(),
                    bytes: 100_000_000,
                    bytes_complete: true,
                    image_count: 0,
                    last_used_at: NOW - 5 * DAY,
                    active: false,
                    pinned: true,
                    owned: false,
                },
                NOW,
            ),
        ],
        browser_cache_bytes: 450_000_000,
        scan: StorageScanState { status: StorageScanStatus::Ready, scanned_at: Some(NOW), error: None, truncated },
    })
}

fn report() -> StorageReport {
    report_with(false, true)
}

fn item(id: &str, kind: StorageItemKind, label: &str, detail: Option<&str>, bytes: u64) -> StorageItem {
    StorageItem {
        id: id.into(),
        kind,
        label: label.into(),
        detail: detail.map(str::to_owned),
        bytes,
        bytes_complete: None,
    }
}

fn skipped(id: &str, label: &str, reason: &str, bytes: u64) -> StorageCleanupSkipped {
    StorageCleanupSkipped { id: id.into(), label: label.into(), reason: reason.into(), bytes }
}

/// What the main process would preview for each request the page sends.
fn preview_for(request: &StorageCleanupRequest) -> StorageCleanupPreview {
    let base = |items: Vec<StorageItem>, skipped: Vec<StorageCleanupSkipped>, total_bytes: u64| StorageCleanupPreview {
        action: request.action,
        inactive_days: request.inactive_days,
        items,
        skipped,
        total_bytes,
        total_complete: true,
    };
    let idle = || item("ws-idle", StorageItemKind::Worktree, "idle-worktree", Some("feature"), 3_000_000_000);
    match request.action {
        StorageCleanupAction::RemoveWorktrees => {
            if request.target_ids.is_some() {
                return base(vec![idle()], vec![], 3_000_000_000);
            }
            base(
                vec![idle()],
                vec![
                    skipped("ws-dirty", "dirty-worktree", "uncommitted", 700_000_000),
                    skipped("ws-routine", "nightly-worktree", "routine", 300_000_000),
                ],
                3_000_000_000,
            )
        }
        StorageCleanupAction::DeleteThreads => {
            base(vec![item("chat-old", StorageItemKind::Thread, "Old chat", None, 900_000_000)], vec![], 900_000_000)
        }
        StorageCleanupAction::ClearBrowserCache => base(
            vec![item("browser-cache", StorageItemKind::BrowserCache, "Browser cache", None, 450_000_000)],
            vec![],
            450_000_000,
        ),
        StorageCleanupAction::ClearLogs => {
            base(vec![item("logs", StorageItemKind::Logs, "Logs", None, 500_000)], vec![], 500_000)
        }
    }
}

type PreviewAnswer = Box<dyn Fn(&StorageCleanupRequest) -> Option<Result<StorageCleanupPreview, String>>>;
type CleanupAnswer = Box<dyn Fn(&StorageCleanupRequest) -> Result<StorageCleanupResult, String>>;

/// The `installBotTestIpc` handlers plus the page's props, answering at once unless held.
struct Mock {
    st: StorageSettingsState,
    report: Result<StorageReport, String>,
    preview: PreviewAnswer,
    cleanup: CleanupAnswer,
    /// `canOpenSection`; `None` when no `onOpenSection` is wired.
    can_open: Option<fn(SettingsSection) -> bool>,
    opened: Vec<SettingsSection>,
    calls: Vec<(&'static str, Option<StorageCleanupRequest>)>,
    held: Vec<(StorageCleanupRequest, PreviewTicket)>,
    toasts: Vec<(bool, String)>,
}

impl Mock {
    fn new() -> Self {
        Self {
            st: StorageSettingsState::default(),
            report: Ok(report()),
            preview: Box::new(|request| Some(Ok(preview_for(request)))),
            cleanup: Box::new(|request| {
                let n = request.target_ids.as_ref().map_or(0, Vec::len) as u64;
                Ok(StorageCleanupResult { removed: vec![], skipped: vec![], failed: vec![], freed_bytes: n })
            }),
            can_open: None,
            opened: Vec::new(),
            calls: Vec::new(),
            held: Vec::new(),
            toasts: Vec::new(),
        }
    }

    fn with_report(mut self, report: StorageReport) -> Self {
        self.report = Ok(report);
        self
    }

    fn cleanup_call(&self) -> Option<StorageCleanupRequest> {
        self.calls.iter().find(|(channel, _)| *channel == "storage:cleanup").and_then(|(_, r)| r.clone())
    }

    fn count(&self, channel: &str) -> usize {
        self.calls.iter().filter(|(c, _)| *c == channel).count()
    }
}

impl StoragePageHost for Mock {
    fn storage_settings(&self) -> &StorageSettingsState {
        &self.st
    }
    fn storage_settings_mut(&mut self) -> &mut StorageSettingsState {
        &mut self.st
    }
    fn storage_computer_noun(&self) -> &'static str {
        "Mac"
    }
    fn storage_viewport(&self) -> (f32, f32) {
        VIEWPORT
    }
    fn storage_format_time(&self, _at_ms: i64) -> String {
        "3:00 PM".to_owned()
    }
    fn storage_request_report(&mut self, mode: StorageLoadMode, request_id: u64) {
        self.calls.push((if mode == StorageLoadMode::Refresh { "storage:refresh" } else { "storage:report" }, None));
        let answer = self.report.clone();
        report_landed(self, request_id, answer);
    }
    fn storage_request_preview(&mut self, request: StorageCleanupRequest, ticket: PreviewTicket) {
        self.calls.push(("storage:preview", Some(request.clone())));
        match (self.preview)(&request) {
            Some(answer) => preview_landed(self, request, ticket, answer),
            None => self.held.push((request, ticket)),
        }
    }
    fn storage_request_cleanup(&mut self, request: StorageCleanupRequest) {
        self.calls.push(("storage:cleanup", Some(request.clone())));
        let answer = (self.cleanup)(&request);
        cleanup_landed(self, answer);
    }
    fn storage_toast(&mut self, error: bool, message: &str) {
        self.toasts.push((error, message.to_owned()));
    }
    fn storage_can_open_section(&self, section: SettingsSection) -> bool {
        self.can_open.is_some_and(|can| can(section))
    }
    fn storage_open_section(&mut self, section: SettingsSection) {
        self.opened.push(section);
    }
}

const VIEWPORT: (f32, f32) = (900.0, 1800.0);

fn look() -> ScheduledLook {
    ScheduledLook::new(Pal::fallback(aiden_theme::Scheme::Light), Type::at(14.0, 13.0))
}

fn render(mock: Mock) -> Harness<Mock> {
    let mut h = Harness::mount(mock, |s, _cx| page(s, &look()), VIEWPORT, false);
    h.update(|s, _| mount(s));
    h.settle();
    h
}

fn texts(h: &Harness<Mock>) -> Vec<String> {
    h.elements().into_iter().filter(|e| !e.inert).filter_map(|e| e.text).collect()
}

fn has_text(h: &Harness<Mock>, needle: &str) -> bool {
    texts(h).iter().any(|t| t.contains(needle))
}

fn exact_text(h: &Harness<Mock>, needle: &str) -> bool {
    texts(h).iter().any(|t| t == needle)
}

/// `within(node)`: the node's descendants.
fn within(h: &Harness<Mock>, node: &aiden_rune_test::Node) -> Vec<ElementInfo> {
    let prefix = format!("{}/", node.info.path);
    h.elements().into_iter().filter(|e| !e.inert && e.path.starts_with(&prefix)).collect()
}

fn name_of(e: &ElementInfo) -> Option<&str> {
    e.label.as_deref().or(e.text.as_deref())
}

fn group(h: &Harness<Mock>, name: &str) -> Option<aiden_rune_test::Node> {
    h.by_role("group", name)
}

fn button_in(h: &Harness<Mock>, scope: &aiden_rune_test::Node, name: &str) -> Option<ElementInfo> {
    within(h, scope).into_iter().find(|e| e.role == "button" && name_of(e) == Some(name))
}

fn text_in(h: &Harness<Mock>, scope: &aiden_rune_test::Node, needle: &str) -> bool {
    within(h, scope).iter().any(|e| e.text.as_deref() == Some(needle))
}

/// A row's own actions, leaving out the hint that explains it.
fn row_actions(h: &Harness<Mock>, row: &aiden_rune_test::Node) -> usize {
    within(h, row).iter().filter(|e| e.role == "button" && !name_of(e).is_some_and(|n| n.starts_with("About "))).count()
}

fn button(h: &Harness<Mock>, name: &str) -> Option<aiden_rune_test::Node> {
    h.by_role("button", name)
}

fn is_disabled(h: &Harness<Mock>, key: &str) -> bool {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
        .and_then(|n| n.get("states").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .any(|s| s.as_str() == Some("disabled"))
}

fn click(h: &mut Harness<Mock>, node: &aiden_rune_test::Node) {
    h.click_node(node);
    h.settle();
}

fn click_info(h: &mut Harness<Mock>, info: ElementInfo) {
    click(h, &aiden_rune_test::Node { info });
}

fn dialog(h: &Harness<Mock>) -> Option<aiden_rune_test::Node> {
    h.all_by_role("alertdialog").into_iter().find(|n| !n.info.exiting)
}

fn dialog_text(h: &Harness<Mock>) -> String {
    let Some(d) = dialog(h) else {
        return String::new();
    };
    let mut parts: Vec<String> = d.info.label.clone().into_iter().collect();
    parts.extend(within(h, &d).into_iter().filter_map(|e| e.text));
    parts.join("\n")
}

fn dialog_button(h: &Harness<Mock>, name: &str) -> ElementInfo {
    let d = dialog(h).expect("the review dialog is open");
    button_in(h, &d, name).unwrap_or_else(|| panic!("dialog button {name}"))
}

fn open_category(h: &mut Harness<Mock>, category: &str, action: &str) {
    let row = group(h, category).unwrap_or_else(|| panic!("group {category}"));
    let b = button_in(h, &row, action).unwrap_or_else(|| panic!("{category} {action}"));
    click_info(h, b);
}

fn request(action: StorageCleanupAction, days: u32, targets: &[&str]) -> StorageCleanupRequest {
    StorageCleanupRequest {
        action,
        inactive_days: days,
        target_ids: Some(targets.iter().map(|t| (*t).to_owned()).collect()),
    }
}

/// ts: the page shows the total and what is using space, with an action on each row
#[test]
fn the_page_shows_the_total_and_what_is_using_space_with_an_action_on_each_row() {
    let h = render(Mock { can_open: Some(|_| true), ..Mock::new() });
    assert!(exact_text(&h, "idle-worktree"));
    // The total is the sum of every category.
    assert!(exact_text(&h, "7.60 GB"));
    assert!(exact_text(&h, "used by Aiden"));
    assert!(
        h.all_by_role("img").iter().any(|n| n.name().is_some_and(|n| n.starts_with("Disk use by category"))),
        "the stacked bar is an image named by its categories"
    );

    let worktrees = group(&h, "Worktrees").expect("Worktrees row");
    assert!(text_in(&h, &worktrees, "4.00 GB"));
    assert!(button_in(&h, &worktrees, "Review…").is_some());
    assert!(button_in(&h, &group(&h, "Browser data").unwrap(), "Clear cache…").is_some());
    assert!(button_in(&h, &group(&h, "Logs and diagnostics").unwrap(), "Clear…").is_some());
    let models = group(&h, "Voice and helper models").unwrap();
    assert!(within(&h, &models).iter().any(|e| e.role == "button" && name_of(e).is_some_and(|n| n.contains("Manage"))));
    // Chats are deleted one at a time from their own rows, so the category has no sweep.
    assert_eq!(row_actions(&h, &group(&h, "Chats").unwrap()), 0);
    assert!(button(&h, "About Browser data").is_some(), "what a category holds is one hint away");
    // A category with nothing on disk is not listed.
    assert!(group(&h, "Bot computers").is_none());
}

/// ts: kept worktrees and chats say why and offer no remove button
#[test]
fn kept_worktrees_and_chats_say_why_and_offer_no_remove_button() {
    let h = render(Mock::new());
    assert!(exact_text(&h, "idle-worktree"));
    assert!(has_text(&h, "Has changes not committed to Git"));
    assert!(has_text(&h, "A scheduled task runs here"));
    assert!(has_text(&h, "Pinned in your Inbox"));
    assert!(button(&h, "Remove dirty-worktree").is_none());
    assert!(button(&h, "Remove nightly-worktree").is_none());
    assert!(button(&h, "Delete Pinned chat").is_none());
    assert!(button(&h, "Remove idle-worktree").is_some());
    assert!(button(&h, "Delete Old chat").is_some());
    assert!(has_text(&h, "3 pictures"), "a chat row counts its pictures");
}

/// ts: reviewing worktrees lists what goes, what stays and why, then removes only the listed ids
#[test]
fn reviewing_worktrees_lists_what_goes_what_stays_and_why_then_removes_only_the_listed_ids() {
    let mut h = render(Mock::new());
    open_category(&mut h, "Worktrees", "Review…");
    assert!(dialog(&h).is_some());
    let text = dialog_text(&h);
    assert!(text.contains("Remove unused worktrees?"));
    assert!(text.contains("frees 3.00 GB"));
    assert!(text.contains("idle-worktree"));
    assert!(text.contains("Kept (2)"));
    assert!(text.contains("Has changes not committed to Git"));
    assert!(text.contains("A scheduled task runs here"));
    assert!(text.contains("Branches with commits stay in your repository"));
    let d = dialog(&h).unwrap();
    assert!(within(&h, &d).iter().any(|e| e.role == "combobox" && e.label.as_deref() == Some("Unused for")));

    let confirm = dialog_button(&h, "Remove 1 · 3.00 GB");
    click_info(&mut h, confirm);
    assert_eq!(h.state().cleanup_call(), Some(request(StorageCleanupAction::RemoveWorktrees, 14, &["ws-idle"])));
}

/// ts: a worktree row's Remove asks first, then removes exactly that worktree
#[test]
fn a_worktree_rows_remove_asks_first_then_removes_exactly_that_worktree() {
    let mut h = render(Mock::new());
    let remove = button(&h, "Remove idle-worktree").unwrap();
    click(&mut h, &remove);
    assert!(dialog_text(&h).contains("Remove this worktree?"));
    let d = dialog(&h).unwrap();
    assert!(
        !within(&h, &d).iter().any(|e| e.role == "combobox" && e.label.as_deref() == Some("Unused for")),
        "a single item has no time window"
    );
    assert_eq!(h.state().count("storage:cleanup"), 0, "nothing is removed before the person confirms");
    let confirm = dialog_button(&h, "Remove 1 · 3.00 GB");
    click_info(&mut h, confirm);
    assert_eq!(h.state().cleanup_call(), Some(request(StorageCleanupAction::RemoveWorktrees, 14, &["ws-idle"])));
}

/// ts: a chat is deleted only from its own row, one at a time
#[test]
fn a_chat_is_deleted_only_from_its_own_row_one_at_a_time() {
    let mut h = render(Mock::new());
    let delete = button(&h, "Delete Old chat").unwrap();
    click(&mut h, &delete);
    let text = dialog_text(&h);
    assert!(text.contains("Delete this chat?"));
    assert!(text.contains("“Old chat” and its pictures are deleted for good"));
    let confirm = dialog_button(&h, "Delete · 900 MB");
    click_info(&mut h, confirm);
    assert_eq!(h.state().cleanup_call(), Some(request(StorageCleanupAction::DeleteThreads, 14, &["chat-old"])));
}

/// ts: clearing the browser cache says sign-ins are kept
#[test]
fn clearing_the_browser_cache_says_sign_ins_are_kept() {
    let mut h = render(Mock::new());
    open_category(&mut h, "Browser data", "Clear cache…");
    let text = dialog_text(&h);
    assert!(text.contains("Clear browser cache?"));
    assert!(text.contains("You stay signed in to websites"));
    assert!(text.contains("frees up to 450 MB"), "a file in use stays, so the size is a ceiling");
    let confirm = dialog_button(&h, "Clear cache");
    click_info(&mut h, confirm);
    assert_eq!(h.state().cleanup_call().map(|r| r.action), Some(StorageCleanupAction::ClearBrowserCache));
}

/// ts: a cleanup amount that was only partly measured is promised as a minimum
#[test]
fn a_cleanup_amount_that_was_only_partly_measured_is_promised_as_a_minimum() {
    let partial = || Mock {
        preview: Box::new(|request| Some(Ok(StorageCleanupPreview { total_complete: false, ..preview_for(request) }))),
        ..Mock::new()
    };
    let mut h = render(partial());
    open_category(&mut h, "Logs and diagnostics", "Clear…");
    assert!(dialog(&h).is_some());
    assert!(dialog_text(&h).contains("at least 500 KB"));

    let mut h = render(partial());
    let remove = button(&h, "Remove idle-worktree").unwrap();
    click(&mut h, &remove);
    assert!(dialog(&h).is_some());
    let d = dialog(&h).unwrap();
    assert!(
        button_in(&h, &d, "Remove 1 · at least 3.00 GB").is_some(),
        "the button that deletes must not promise more than the description"
    );
}

/// ts: Clear cache is off when the browser has nothing cached
#[test]
fn clear_cache_is_off_when_the_browser_has_nothing_cached() {
    let h = render(Mock::new().with_report(StorageReport { browser_cache_bytes: 0, ..report() }));
    let row = group(&h, "Browser data").unwrap();
    let clear = button_in(&h, &row, "Clear cache…").expect("Clear cache…");
    assert!(is_disabled(&h, clear.key.as_deref().unwrap()));
}

/// ts: Manage opens the settings page that owns the data, and is hidden when that page is not available
#[test]
fn manage_opens_the_settings_page_that_owns_the_data_and_is_hidden_when_that_page_is_not_available() {
    let mut h = render(Mock { can_open: Some(|section| section == SettingsSection::Voice), ..Mock::new() });
    let row = group(&h, "Voice and helper models").unwrap();
    let manage = within(&h, &row)
        .into_iter()
        .find(|e| e.role == "button" && name_of(e).is_some_and(|n| n.contains("Manage")))
        .expect("Manage");
    click_info(&mut h, manage);
    assert_eq!(h.state().opened, vec![SettingsSection::Voice]);

    let h = render(Mock { can_open: Some(|_| false), ..Mock::new() });
    let hidden = group(&h, "Voice and helper models").unwrap();
    assert_eq!(row_actions(&h, &hidden), 0);
}

/// ts: a scan that is still running says so and keeps cleanup off
#[test]
fn a_scan_that_is_still_running_says_so_and_keeps_cleanup_off() {
    let h = render(Mock::new().with_report(empty_storage_report(StorageScanState {
        status: StorageScanStatus::Scanning,
        scanned_at: None,
        error: None,
        truncated: false,
    })));
    assert!(has_text(&h, "Measuring how much disk Aiden uses"));
    let measuring = h
        .all_by_role("button")
        .into_iter()
        .find(|n| n.name().is_some_and(|n| n.contains("Measuring")))
        .expect("Measuring…");
    assert!(is_disabled(&h, measuring.key()));
    assert!(!exact_text(&h, "0 KB"), "nothing measured yet is not the same as nothing used");
}

/// ts: a scan that stopped early says sizes are a minimum
#[test]
fn a_scan_that_stopped_early_says_sizes_are_a_minimum() {
    let h = render(Mock::new().with_report(report_with(true, false)));
    assert!(has_text(&h, "some sizes are a minimum"));
    // Every partly measured category and worktree reads "At least"; a fully measured one does not.
    assert!(text_in(&h, &group(&h, "Worktrees").unwrap(), "At least 4.00 GB"));
    assert!(text_in(&h, &group(&h, "Logs and diagnostics").unwrap(), "At least 500 KB"));
    assert!(text_in(&h, &group(&h, "Chats").unwrap(), "1.00 GB"));
    assert!(exact_text(&h, "At least 3.00 GB"));
}

/// ts: a scan that failed explains itself and offers no cleanup
#[test]
fn a_scan_that_failed_explains_itself_and_offers_no_cleanup() {
    let h = render(Mock::new().with_report(empty_storage_report(StorageScanState {
        status: StorageScanStatus::Failed,
        scanned_at: Some(NOW),
        error: Some("Aiden could not finish measuring local storage. Try again.".into()),
        truncated: false,
    })));
    assert!(exact_text(&h, "Aiden could not finish measuring local storage. Try again."));
    assert!(!exact_text(&h, "0 KB"), "a failed measurement knows no total");
    // A failed measurement must not offer cleanup as if the numbers were known.
    for name in ["Review…", "Clear cache…", "Clear…"] {
        assert!(button(&h, name).is_none(), "{name}");
    }
    let measure = h
        .all_by_role("button")
        .into_iter()
        .find(|n| n.name().is_some_and(|n| n.contains("Measure again")))
        .expect("Measure again");
    assert!(!is_disabled(&h, measure.key()));
}

/// ts: a read that throws says the files are unchanged
#[test]
fn a_read_that_throws_says_the_files_are_unchanged() {
    let h = render(Mock { report: Err("unreachable".into()), ..Mock::new() });
    assert_eq!(texts(&h).iter().filter(|t| t.contains("Nothing was changed")).count(), 1);
    assert!(!has_text(&h, "Checking how much disk"), "the page has stopped checking");
}

/// ts: a scan that starts behind the page turns cleanup off straight away
#[test]
fn a_scan_that_starts_behind_the_page_turns_cleanup_off_straight_away() {
    let mut h = render(Mock::new());
    let remove = button(&h, "Remove idle-worktree").expect("Remove idle-worktree");
    assert!(!is_disabled(&h, remove.key()));

    h.update(|s, _| {
        let mut scanning = report();
        scanning.scan.status = StorageScanStatus::Scanning;
        s.report = Ok(scanning);
        storage_changed(s, StorageChangeKind::ScanStarted);
    });
    h.settle();
    assert!(h.all_by_role("button").iter().any(|n| n.name().is_some_and(|n| n.contains("Measuring"))));
    let remove = button(&h, "Remove idle-worktree").expect("Remove idle-worktree");
    assert!(is_disabled(&h, remove.key()));
}

/// ts: every worktree a review will remove is on the list, however long it is
#[test]
fn every_worktree_a_review_will_remove_is_on_the_list_however_long_it_is() {
    let items: Vec<StorageItem> = (0..60)
        .map(|index| item(&format!("ws-{index}"), StorageItemKind::Worktree, &format!("worktree-{index}"), None, 1_000))
        .collect();
    let mut h = render(Mock {
        preview: Box::new(move |request| {
            Some(Ok(StorageCleanupPreview {
                items: items.clone(),
                skipped: vec![],
                total_bytes: 60_000,
                ..preview_for(request)
            }))
        }),
        cleanup: Box::new(|_| {
            Ok(StorageCleanupResult { removed: vec![], skipped: vec![], failed: vec![], freed_bytes: 0 })
        }),
        ..Mock::new()
    });
    open_category(&mut h, "Worktrees", "Review…");
    let d = dialog(&h).expect("review");
    let list = within(&h, &d)
        .into_iter()
        .find(|e| e.role == "list" && e.label.as_deref() == Some("Worktrees to remove"))
        .expect("Worktrees to remove");
    let listed = within(&h, &aiden_rune_test::Node { info: list }).iter().filter(|e| e.role == "listitem").count();
    assert_eq!(listed, 60);

    let confirm = within(&h, &d)
        .into_iter()
        .find(|e| e.role == "button" && name_of(e).is_some_and(|n| n.starts_with("Remove 60")))
        .expect("Remove 60");
    click_info(&mut h, confirm);
    let sent = h.state().cleanup_call().expect("storage:cleanup");
    assert_eq!(sent.target_ids.map(|ids| ids.len()), Some(listed), "nothing goes that the person was not shown");
}

/// Opens the worktree review and answers cleanup with `result`.
fn review_and_confirm(result: Result<StorageCleanupResult, String>) -> Harness<Mock> {
    let mut h = render(Mock { cleanup: Box::new(move |_| result.clone()), ..Mock::new() });
    open_category(&mut h, "Worktrees", "Review…");
    let confirm = dialog_button(&h, "Remove 1 · 3.00 GB");
    click_info(&mut h, confirm);
    h
}

/// ts: an item kept at the last moment is reported, even when the review already kept others
#[test]
fn an_item_kept_at_the_last_moment_is_reported_even_when_the_review_already_kept_others() {
    // The review kept two; the removal kept one more it had listed.
    let h = review_and_confirm(Ok(StorageCleanupResult {
        removed: vec![item("ws-idle", StorageItemKind::Worktree, "idle-worktree", None, 0)],
        skipped: vec![skipped("ws-other", "other-worktree", "active", 1)],
        failed: vec![],
        freed_bytes: 3_000_000_000,
    }));
    let errors: Vec<&String> = h.state().toasts.iter().filter(|(e, _)| *e).map(|(_, m)| m).collect();
    let successes = h.state().toasts.iter().filter(|(e, _)| !*e).count();
    assert_eq!(errors.len(), 1);
    assert_eq!(successes, 0);
    assert!(errors[0].contains("Freed 3.00 GB. 1 item was kept"), "{}", errors[0]);
    assert!(!h.all_by_role("status").is_empty(), "the outcome stays on the page after the toast fades");
}

/// ts: a clear that freed nothing measurable does not claim a number
#[test]
fn a_clear_that_freed_nothing_measurable_does_not_claim_a_number() {
    let mut h = render(Mock {
        cleanup: Box::new(|_| {
            Ok(StorageCleanupResult {
                removed: vec![item("logs", StorageItemKind::Logs, "Logs", None, 0)],
                skipped: vec![],
                failed: vec![],
                freed_bytes: 0,
            })
        }),
        ..Mock::new()
    });
    open_category(&mut h, "Logs and diagnostics", "Clear…");
    let confirm = dialog_button(&h, "Clear logs");
    click_info(&mut h, confirm);
    let successes: Vec<&String> = h.state().toasts.iter().filter(|(e, _)| !*e).map(|(_, m)| m).collect();
    assert_eq!(successes.len(), 1);
    assert!(!successes[0].contains("Freed"));
}

/// ts: a cleanup that fails closes the stale review and measures again
#[test]
fn a_cleanup_that_fails_closes_the_stale_review_and_measures_again() {
    let h = review_and_confirm(Err("Aiden is quitting.".into()));
    assert_eq!(h.state().toasts.iter().filter(|(e, _)| *e).count(), 1);
    assert!(dialog(&h).is_none(), "its list may name what is already gone");
    assert!(h.state().count("storage:refresh") > 0);
    let status = h.all_by_role("status");
    assert!(status.iter().any(|n| n.name().is_some_and(|n| n.contains("could not finish"))));
}

/// ts: a review someone cancelled does not come back when a slower preview lands
#[test]
fn a_review_someone_cancelled_does_not_come_back_when_a_slower_preview_lands() {
    let mut h = render(Mock {
        preview: Box::new(|request| (request.inactive_days == 14).then(|| Ok(preview_for(request)))),
        ..Mock::new()
    });
    open_category(&mut h, "Worktrees", "Review…");
    assert!(dialog(&h).is_some());

    let d = dialog(&h).unwrap();
    let select = within(&h, &d)
        .into_iter()
        .find(|e| e.role == "combobox" && e.label.as_deref() == Some("Unused for"))
        .expect("Unused for");
    click_info(&mut h, select);
    let option = h
        .elements()
        .into_iter()
        .find(|e| {
            !e.inert && matches!(e.role, "option" | "menuitem" | "menuitemradio") && name_of(e) == Some("30 days")
        })
        .expect("30 days option");
    click_info(&mut h, option);
    assert_eq!(h.state().count("storage:preview"), 2);

    let cancel = dialog_button(&h, "Cancel");
    click_info(&mut h, cancel);
    assert!(dialog(&h).is_none());
    h.update(|s, _| {
        let (request, ticket) = s.held.pop().expect("the slow preview");
        let answer = preview_for(&StorageCleanupRequest { target_ids: None, ..request.clone() });
        preview_landed(s, request, ticket, Ok(answer));
    });
    h.settle();
    assert!(dialog(&h).is_none());
}

/// ts: removed worktree snapshots are presented as local archival copies without promising in-app restore
#[test]
fn removed_worktree_snapshots_are_presented_as_local_archival_copies_without_promising_in_app_restore() {
    let mut h = render(Mock::new().with_report(assemble_storage_report(StorageReportInput {
        categories: vec![usage(StorageCategoryId::Snapshots, 25_000_000, 4, None)],
        worktrees: vec![],
        threads: vec![],
        browser_cache_bytes: 0,
        scan: StorageScanState {
            status: StorageScanStatus::Ready,
            scanned_at: Some(NOW),
            error: None,
            truncated: false,
        },
    })));
    let row = group(&h, "Removed worktree snapshots").expect("snapshots row");
    assert_eq!(row_actions(&h, &row), 0);
    let about = button_in(&h, &row, "About Removed worktree snapshots").expect("hint");
    click_info(&mut h, about);
    let hint = texts(&h).into_iter().find(|t| t.to_lowercase().contains("manual recovery only")).expect("hint text");
    assert!(hint.to_lowercase().contains("no in-app restore"));
}

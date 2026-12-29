//! Desktop host wiring for Settings → Approvals → Rules (`aiden_approvals::rules_page` +
//! `aiden_approvals::rules_host`).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_approvals::approval_mode::{MacGrantClass, parse_approval_mode};
use aiden_approvals::approval_rules::{
    ApprovalRuleAddInput, ApprovalRuleChangeInput, ApprovalRuleDecision, ApprovalRuleRowRef, ApprovalRuleTarget,
};
use aiden_approvals::rules::ToolApprovalRuleBook;
use aiden_approvals::rules_host::CHANGED_CHANNEL;
use aiden_approvals::rules_page::{
    ApprovalRuleBook, ApprovalRulePickerOption, ApprovalRuleRow, ApprovalRulesPage, ApprovalRulesPageBot,
    ApprovalRulesPagePorts, ApprovalRulesPageWorkspace, BotAllowedEntry, BotAllowedPort, BotAllowedTarget,
    BotApprovalRuleView, BotRuleChange, BotRulesPort, BotRulesView, ComputerUseEverywherePort, ExactRulePort,
    file_approval_rule_store,
};
use aiden_bots::rules::store::BotRuleStore;
use aiden_bots::rules::types::{BotRuleBehavior, BotRuleChange as StoredBotRuleChange, bot_rule_refusal_text};
use aiden_core::Clock;
use aiden_json::Value;
use aiden_shared::tool_approval_scope::BotApprovalRuleTarget;

use crate::app::App;
use crate::bots::DesktopBots;

/// Cached state for the Settings → Approvals rules page, backed by `approval-rules.json`.
pub struct ApprovalRulesState {
    pub book: Arc<ApprovalRuleBook>,
    pub rows: Vec<ApprovalRuleRow>,
    pub unreadable: bool,
    pub error: Option<String>,
    pub picker: Vec<ApprovalRulePickerOption>,
    /// A rule or allowance changed since `rows` was read.
    changed: Arc<AtomicBool>,
    bot_allowed: Arc<BotAllowedRead>,
}

impl ApprovalRulesState {
    pub fn open(user_data: PathBuf, clock: Arc<dyn Clock>) -> Self {
        let store = Arc::new(file_approval_rule_store(move || user_data.clone(), move || clock.now_ms()));
        let book = Arc::new(ApprovalRuleBook::new(store));
        Self {
            book,
            rows: Vec::new(),
            unreadable: false,
            error: None,
            picker: Vec::new(),
            changed: Arc::default(),
            bot_allowed: Arc::default(),
        }
    }
}

struct ExactRulesAdapter {
    store: Arc<ToolApprovalRuleBook>,
}

impl ExactRulePort for ExactRulesAdapter {
    fn list(&self) -> Vec<aiden_approvals::rules::ToolApprovalRuleView> {
        self.store.list().unwrap_or_default()
    }
    fn revoke(&self, id: &str) -> bool {
        self.store.revoke(id).unwrap_or(false)
    }
}

/// What the Bots are allowed, as last read. Naming their folders asks every connector for its tools,
/// which can take as long as one needs to start, so it is read off the window's thread.
#[derive(Default)]
struct BotAllowedRead(Mutex<BotAllowedState>);

#[derive(Default)]
struct BotAllowedState {
    entries: Vec<BotAllowedEntry>,
    /// Counts the requests: an answer to an older one is read again.
    asked: u64,
    reading: bool,
    /// The entries changed since the page was drawn from them.
    arrived: bool,
}

impl BotAllowedRead {
    fn state(&self) -> MutexGuard<'_, BotAllowedState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the entries again in the background; [`poll`] draws them when they differ.
    fn request(self: &Arc<Self>, bots: &Arc<DesktopBots>, wake: crate::app::WakeSlot) {
        {
            let mut state = self.state();
            state.asked += 1;
            if std::mem::replace(&mut state.reading, true) {
                return;
            }
        }
        let (read, bots) = (Arc::clone(self), Arc::clone(bots));
        let work = move || {
            loop {
                let asked = read.state().asked;
                let entries = read_bot_allowances(&bots);
                let mut state = read.state();
                if state.asked != asked {
                    continue;
                }
                state.reading = false;
                if state.entries == entries {
                    return;
                }
                state.entries = entries;
                state.arrived = true;
                drop(state);
                wake.wake();
                return;
            }
        };
        if let Err(error) = std::thread::Builder::new().name("aiden-bot-allowances".to_owned()).spawn(work) {
            self.state().reading = false;
            eprintln!("aiden-desktop: what the Bots are allowed could not be read: {error}");
        }
    }

    /// Takes a removed entry away at once, and any answer read before that with it.
    fn removed(&self, bot_id: &str, entry_id: &str) {
        let mut state = self.state();
        state.asked += 1;
        state.entries.retain(|entry| entry.bot_id != bot_id || entry.id != entry_id);
    }
}

fn read_bot_allowances(bots: &DesktopBots) -> Vec<BotAllowedEntry> {
    match bots.allowances() {
        Ok(entries) => entries
            .into_iter()
            .map(|entry| BotAllowedEntry {
                folder: entry.kind == "folder",
                id: entry.id,
                bot_id: entry.bot_id,
                what: entry.what,
                created_at: entry.created_at,
            })
            .collect(),
        Err(error) => {
            eprintln!("aiden-desktop: what the Bots are allowed could not be read: {error}");
            Vec::new()
        }
    }
}

/// What the Bots are allowed: remembered tools, sites and folders.
struct BotAllowances {
    bots: Arc<DesktopBots>,
    rules: Arc<ToolApprovalRuleBook>,
    read: Arc<BotAllowedRead>,
}

impl BotAllowedPort for BotAllowances {
    fn list(&self) -> Vec<BotAllowedEntry> {
        self.read.state().entries.clone()
    }

    fn remove(&self, bot_id: &str, entry_id: &str) -> Result<bool, String> {
        let removed = self.bots.remove_allowance(bot_id, entry_id)?;
        self.read.removed(bot_id, entry_id);
        Ok(removed)
    }

    fn targets(&self, bot_id: &str) -> Vec<BotAllowedTarget> {
        self.rules
            .list_bot(Some(bot_id))
            .unwrap_or_default()
            .into_iter()
            .map(|rule| BotAllowedTarget {
                id: rule.id,
                target: match rule.target {
                    BotApprovalRuleTarget::Connection { server_id, tool } => {
                        ApprovalRuleTarget::ConnectorTool { server_id, tool }
                    }
                    BotApprovalRuleTarget::Site { host, .. } => ApprovalRuleTarget::Site { host },
                },
            })
            .collect()
    }
}

struct BotRulesAdapter(Arc<BotRuleStore>);

impl BotRulesPort for BotRulesAdapter {
    fn get(&self, bot_id: &str) -> Result<BotRulesView, String> {
        let view = self.0.get(bot_id).map_err(|error| error.to_string())?;
        Ok(BotRulesView {
            revision: u64::try_from(view.revision).unwrap_or_default(),
            unreadable: view.unreadable == Some(true),
            rules: view
                .rules
                .into_iter()
                .map(|rule| BotApprovalRuleView {
                    id: rule.id,
                    action_class: rule.action_class.map(|class| class.as_str().to_owned()),
                    behavior: rule.behavior.as_str().to_owned(),
                    text: rule.text,
                    locked: rule.locked,
                })
                .collect(),
        })
    }

    fn update(&self, bot_id: &str, revision: u64, change: &BotRuleChange) -> Result<(), String> {
        let behavior_of =
            |name: &str| BotRuleBehavior::parse(name).ok_or_else(|| "This rule can’t be changed here.".to_owned());
        let change = match change {
            BotRuleChange::SetBehavior { rule_id, behavior } => {
                StoredBotRuleChange::SetBehavior { rule_id: rule_id.clone(), behavior: behavior_of(behavior)? }
            }
            BotRuleChange::EditCustom { rule_id, behavior } => StoredBotRuleChange::EditCustom {
                rule_id: rule_id.clone(),
                text: None,
                behavior: Some(behavior_of(behavior)?),
            },
            BotRuleChange::RemoveCustom { rule_id } => StoredBotRuleChange::RemoveCustom { rule_id: rule_id.clone() },
        };
        let revision = i64::try_from(revision).map_err(|error| error.to_string())?;
        let result = self.0.update(bot_id, revision, &change).map_err(|error| error.to_string())?;
        match result.reason {
            _ if result.ok => Ok(()),
            Some(reason) => Err(bot_rule_refusal_text(reason)),
            None => Err("This rule can’t be changed here.".to_owned()),
        }
    }
}

fn builtin_picker_options() -> Vec<ApprovalRulePickerOption> {
    vec![
        ApprovalRulePickerOption {
            target: ApprovalRuleTarget::Tool { tool: "run_command".into() },
            label: "Run commands".into(),
            group: "Aiden".into(),
            description: Some("Shell commands in a workspace".into()),
        },
        ApprovalRulePickerOption {
            target: ApprovalRuleTarget::Tool { tool: "write_file".into() },
            label: "Create or replace files".into(),
            group: "Aiden".into(),
            description: None,
        },
        ApprovalRulePickerOption {
            target: ApprovalRuleTarget::Tool { tool: "edit_file".into() },
            label: "Edit files".into(),
            group: "Aiden".into(),
            description: None,
        },
        ApprovalRulePickerOption {
            target: ApprovalRuleTarget::Tool { tool: "web_fetch".into() },
            label: "Read web pages".into(),
            group: "Aiden".into(),
            description: None,
        },
        ApprovalRulePickerOption {
            target: ApprovalRuleTarget::Tool { tool: "share_image".into() },
            label: "Share an image in chat".into(),
            group: "Aiden".into(),
            description: None,
        },
    ]
}

fn build_page(app: &App) -> ApprovalRulesPage {
    let book = app.approval_rules.book.clone();
    let exact = Arc::new(ExactRulesAdapter { store: app.services.rules.clone() });
    let workspaces_snapshot: Vec<ApprovalRulesPageWorkspace> = app
        .services
        .stores
        .local
        .load()
        .ok()
        .and_then(|v| v.get("workspaces").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|ws| {
            let id = ws.get("id")?.as_str()?.to_owned();
            let name = ws.get("name").and_then(Value::as_str).unwrap_or("Workspace").to_owned();
            let permission = ws.get("permission").and_then(Value::as_str).unwrap_or("ask").to_owned();
            let approval_mode = parse_approval_mode(ws.get("approvalMode"));
            let mut mac_grants = BTreeSet::new();
            if let Some(obj) = ws.get("macGrants").and_then(Value::as_object) {
                for grant in aiden_approvals::approval_mode::MAC_GRANT_CLASSES {
                    if obj.get(grant.as_str()).and_then(Value::as_bool) == Some(true) {
                        mac_grants.insert(grant);
                    }
                }
            }
            Some(ApprovalRulesPageWorkspace { id, name, permission, approval_mode, mac_grants })
        })
        .collect();
    let workspaces = Arc::clone(&app.workspace_changes.service);
    let revoke_workspace_mac = Arc::new(move |workspace_id: &str, grant: MacGrantClass| {
        let patch = aiden_json::json!({ "revokeMacGrant": grant.as_str() });
        if let Err(error) = workspaces.update(workspace_id, &patch, Default::default()) {
            eprintln!("aiden: could not turn off a workspace's Mac permission: {error}");
        }
    });
    let mut picker_options = builtin_picker_options();
    for srv in app.services.mcp.configured_servers() {
        picker_options.push(ApprovalRulePickerOption {
            target: ApprovalRuleTarget::Connector { server_id: srv.id.clone() },
            label: srv.name.clone(),
            group: "Connected apps".into(),
            description: None,
        });
    }
    struct DesktopComputerUseEverywhere {
        stores: Arc<aiden_config::PortableConfigStores>,
        computer_use: Arc<crate::computer_use::DesktopComputerUse>,
    }

    impl ComputerUseEverywherePort for DesktopComputerUseEverywhere {
        fn get(&self) -> bool {
            self.stores.settings.load().ok().and_then(|doc| {
                doc.get("settings").and_then(|s| s.get("computerUseAlwaysAllow")).and_then(Value::as_bool)
            }) == Some(true)
        }

        fn turn_off(&self) {
            let computer_use = &self.computer_use;
            drop(computer_use.reset_chat_grants(&|| computer_use.clear_always_allow()));
        }
    }

    let computer_use_everywhere: Option<Arc<dyn ComputerUseEverywherePort>> =
        Some(Arc::new(DesktopComputerUseEverywhere {
            stores: Arc::clone(&app.services.stores),
            computer_use: Arc::clone(&app.services.computer_use),
        }));

    let bots = &app.services.bots;
    let has_bots = bots.capabilities.bots;
    ApprovalRulesPage::new(ApprovalRulesPagePorts {
        book,
        workspace_exact: exact,
        bot_allowed: has_bots.then(|| {
            Arc::new(BotAllowances {
                bots: Arc::clone(bots),
                rules: Arc::clone(&app.services.rules),
                read: Arc::clone(&app.approval_rules.bot_allowed),
            }) as Arc<dyn BotAllowedPort>
        }),
        bot_rules: has_bots
            .then(|| Arc::new(BotRulesAdapter(Arc::clone(&bots.runtime.rule_store))) as Arc<dyn BotRulesPort>),
        bot_chat_mac: None,
        computer_use_everywhere,
        bots: {
            let bots = Arc::clone(bots);
            Arc::new(move || {
                bots.list_bots()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|bot| ApprovalRulesPageBot { id: bot.id, name: bot.name })
                    .collect()
            })
        },
        workspaces: Arc::new(move || workspaces_snapshot.clone()),
        revoke_workspace_mac,
        picker: Arc::new(move || picker_options.clone()),
        log: Some(Arc::new(|message, error| eprintln!("aiden-desktop: {message} {error}"))),
    })
}

/// Reads the page again after any of its sources changes, for instance Always on a card.
pub fn follow(app: &App) {
    let notice = || {
        let (changed, wake) = (Arc::clone(&app.approval_rules.changed), app.services.wake.clone());
        move || {
            changed.store(true, Ordering::Release);
            wake.wake();
        }
    };
    app.approval_rules.book.on_change(notice());
    drop(app.services.rules.on_change(notice()));
    if app.services.bots.capabilities.bots {
        let bot_changed = notice();
        drop(app.services.bots.runtime.allow_list.on_change(move |_| bot_changed()));
    }
}

/// Lands those changes on the page. Returns whether it was read again.
pub fn poll(app: &mut App) -> bool {
    let changed = app.approval_rules.changed.swap(false, Ordering::AcqRel);
    let arrived = std::mem::take(&mut app.approval_rules.bot_allowed.state().arrived);
    if changed {
        refresh_cache(app);
    } else if arrived {
        read_page(app);
    }
    if changed || arrived {
        app.sync();
    }
    changed || arrived
}

/// Reloads the cached rows and picker options from disk. What the Bots are allowed follows when it
/// has been read ([`poll`]).
pub fn refresh_cache(app: &mut App) {
    let bots = &app.services.bots;
    if bots.capabilities.bots {
        app.approval_rules.bot_allowed.request(bots, app.services.wake.clone());
    }
    read_page(app);
    app.approval_rules.error = None;
}

fn read_page(app: &mut App) {
    let page = build_page(app);
    let view = page.list();
    app.approval_rules.rows = view.rows;
    app.approval_rules.unreadable = view.unreadable;
    app.approval_rules.picker = page.picker();
}

/// Shows what a change left, tells every window, and keeps why one was refused.
fn land<T>(app: &mut App, result: Result<T, aiden_approvals::rules_page::RuleBookError>) -> Result<T, String> {
    refresh_cache(app);
    if result.is_ok() {
        app.broadcast_notification(CHANGED_CHANNEL, &Value::Null);
        app.sync();
    }
    result.map_err(|error| error.message())
}

/// `approvalRulesPage().change(input)`: false when the rule is no longer there.
pub fn change(app: &mut App, input: &ApprovalRuleChangeInput) -> Result<bool, String> {
    let result = build_page(app).change(input);
    land(app, result).map(|change| change.changed)
}

/// `approvalRulesPage().remove(ref)`: false when the rule is no longer there.
pub fn remove_ref(app: &mut App, row: &ApprovalRuleRowRef) -> Result<bool, String> {
    let result = build_page(app).remove(row);
    if result.is_ok() {
        app.reload_workspaces();
    }
    land(app, result).map(|removal| removal.removed)
}

/// `approvalRulesPage().list()` and `.picker()` as a paired phone reads them.
pub fn view(app: &App) -> Value {
    build_page(app).list().to_value()
}

/// Add rule's searchable options.
pub fn picker_options(app: &App) -> Vec<Value> {
    build_page(app).picker().iter().map(ApprovalRulePickerOption::to_value).collect()
}

fn show_refusal(app: &mut App, result: Result<bool, String>) {
    if let Err(message) = result {
        app.approval_rules.error = Some(message);
    }
}

pub fn decide(app: &mut App, row: &ApprovalRuleRow, decision: ApprovalRuleDecision) {
    let input = ApprovalRuleChangeInput { row_ref: row.row_ref.clone(), decision: Some(decision), hand_off: None };
    let result = change(app, &input);
    show_refusal(app, result);
}

pub fn hand_off(app: &mut App, row: &ApprovalRuleRow, on: bool) {
    let input = ApprovalRuleChangeInput { row_ref: row.row_ref.clone(), decision: None, hand_off: Some(on) };
    let result = change(app, &input);
    show_refusal(app, result);
}

pub fn remove(app: &mut App, row: &ApprovalRuleRow) {
    let result = remove_ref(app, &row.row_ref);
    show_refusal(app, result);
}

pub fn add(app: &mut App, input: ApprovalRuleAddInput) -> Result<(), String> {
    let result = build_page(app).add(&input);
    land(app, result).map(drop)
}

pub fn refresh_file(app: &mut App) {
    let page = build_page(app);
    match page.refresh() {
        Ok(view) => {
            app.approval_rules.rows = view.rows;
            app.approval_rules.unreadable = view.unreadable;
            app.approval_rules.error = None;
            app.sync();
        }
        Err(err) => {
            app.approval_rules.error = Some(err.message());
        }
    }
}

pub fn set_aside(app: &mut App) {
    let page = build_page(app);
    match page.set_aside() {
        Ok(view) => {
            app.approval_rules.rows = view.rows;
            app.approval_rules.unreadable = view.unreadable;
            app.approval_rules.error = None;
            app.broadcast_notification(CHANGED_CHANNEL, &Value::Null);
            app.sync();
        }
        Err(err) => {
            app.approval_rules.error = Some(err.message());
        }
    }
}

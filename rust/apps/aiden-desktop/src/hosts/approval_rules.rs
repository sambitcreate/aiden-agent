//! Desktop host wiring for Settings → Approvals → Rules (`aiden_approvals::rules_page` +
//! `aiden_approvals::rules_host`).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use aiden_approvals::approval_mode::{MacGrantClass, parse_approval_mode};
use aiden_approvals::approval_rules::{
    ApprovalRuleAddInput, ApprovalRuleChangeInput, ApprovalRuleDecision, ApprovalRuleTarget,
};
use aiden_approvals::rules::ToolApprovalRuleBook;
use aiden_approvals::rules_host::CHANGED_CHANNEL;
use aiden_approvals::rules_page::{
    ApprovalRuleBook, ApprovalRulePickerOption, ApprovalRuleRow, ApprovalRulesPage, ApprovalRulesPagePorts,
    ApprovalRulesPageWorkspace, ComputerUseEverywherePort, ExactRulePort, file_approval_rule_store,
};
use aiden_core::Clock;
use aiden_json::Value;

use crate::app::App;

/// Cached state for the Settings → Approvals rules page, backed by `approval-rules.json`.
pub struct ApprovalRulesState {
    pub book: Arc<ApprovalRuleBook>,
    pub rows: Vec<ApprovalRuleRow>,
    pub unreadable: bool,
    pub error: Option<String>,
    pub picker: Vec<ApprovalRulePickerOption>,
}

impl ApprovalRulesState {
    pub fn open(user_data: PathBuf, clock: Arc<dyn Clock>) -> Self {
        let store = Arc::new(file_approval_rule_store(move || user_data.clone(), move || clock.now_ms()));
        let book = Arc::new(ApprovalRuleBook::new(store));
        Self { book, rows: Vec::new(), unreadable: false, error: None, picker: Vec::new() }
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
    let stores_for_revoke = app.services.stores.clone();
    let revoke_workspace_mac = Arc::new(move |workspace_id: &str, grant: MacGrantClass| {
        if let Ok(Some(Value::Object(mut ws))) = stores_for_revoke.get_workspace(workspace_id)
            && let Some(Value::Object(mut grants)) = ws.get("macGrants").cloned()
        {
            grants.remove(grant.as_str());
            if grants.is_empty() {
                ws.remove("macGrants");
            } else {
                ws.insert("macGrants", Value::Object(grants));
            }
            drop(stores_for_revoke.save_workspace(&Value::Object(ws), None));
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

    ApprovalRulesPage::new(ApprovalRulesPagePorts {
        book,
        workspace_exact: exact,
        bot_allowed: None,
        bot_rules: None,
        bot_chat_mac: None,
        computer_use_everywhere,
        bots: Arc::new(Vec::new),
        workspaces: Arc::new(move || workspaces_snapshot.clone()),
        revoke_workspace_mac,
        picker: Arc::new(move || picker_options.clone()),
        log: None,
    })
}

/// Reloads the cached rows and picker options from disk.
pub fn refresh_cache(app: &mut App) {
    let page = build_page(app);
    let view = page.list();
    app.approval_rules.rows = view.rows;
    app.approval_rules.unreadable = view.unreadable;
    app.approval_rules.picker = page.picker();
    app.approval_rules.error = None;
}

pub fn decide(app: &mut App, row: &ApprovalRuleRow, decision: ApprovalRuleDecision) {
    let page = build_page(app);
    let input = ApprovalRuleChangeInput { row_ref: row.row_ref.clone(), decision: Some(decision), hand_off: None };
    match page.change(&input) {
        Ok(_) => {
            refresh_cache(app);
            app.broadcast_notification(CHANGED_CHANNEL, &Value::Null);
            app.sync();
        }
        Err(err) => {
            refresh_cache(app);
            app.approval_rules.error = Some(err.message());
        }
    }
}

pub fn hand_off(app: &mut App, row: &ApprovalRuleRow, on: bool) {
    let page = build_page(app);
    let input = ApprovalRuleChangeInput { row_ref: row.row_ref.clone(), decision: None, hand_off: Some(on) };
    match page.change(&input) {
        Ok(_) => {
            refresh_cache(app);
            app.broadcast_notification(CHANGED_CHANNEL, &Value::Null);
            app.sync();
        }
        Err(err) => {
            refresh_cache(app);
            app.approval_rules.error = Some(err.message());
        }
    }
}

pub fn remove(app: &mut App, row: &ApprovalRuleRow) {
    let page = build_page(app);
    match page.remove(&row.row_ref) {
        Ok(_) => {
            app.reload_workspaces();
            refresh_cache(app);
            app.broadcast_notification(CHANGED_CHANNEL, &Value::Null);
            app.sync();
        }
        Err(err) => {
            refresh_cache(app);
            app.approval_rules.error = Some(err.message());
        }
    }
}

pub fn add(app: &mut App, input: ApprovalRuleAddInput) -> Result<(), String> {
    let page = build_page(app);
    page.add(&input).map_err(|err| err.message())?;
    refresh_cache(app);
    app.broadcast_notification(CHANGED_CHANNEL, &Value::Null);
    app.sync();
    Ok(())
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

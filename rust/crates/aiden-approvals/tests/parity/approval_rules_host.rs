//! port-of: main/handlers/approval-rules.test.ts
//!
//! Register-and-invoke: the rules page's list, change and remove over the host seam, with the real
//! stores behind them (plan §3.5, §7). Every legacy grant is listed where it was stored, answers
//! only for its owner, and goes away through its own store, so a removed allow-list entry is never
//! restored.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass};
use aiden_approvals::rules_host::{
    ADD_CHANNEL, ApprovalRulesHost, CHANGE_CHANNEL, CHANGED_CHANNEL, LIST_CHANNEL, REMOVE_CHANNEL,
};
use aiden_approvals::rules_page::{
    ApprovalRuleBook, ApprovalRulePickerOption, ApprovalRulesPage, ApprovalRulesPagePorts, ApprovalRulesPageWorkspace,
    BotAllowedEntry, ComputerUseEverywherePort, ExactRulePort, MemoryApprovalRuleStore,
};
use aiden_json::json;

struct NoExact;

impl ExactRulePort for NoExact {
    fn list(&self) -> Vec<aiden_approvals::rules::ToolApprovalRuleView> {
        Vec::new()
    }
    fn revoke(&self, _id: &str) -> bool {
        false
    }
}

struct Everywhere {
    on: Mutex<bool>,
}

impl Everywhere {
    fn new(on: bool) -> Self {
        Self { on: Mutex::new(on) }
    }
}

impl ComputerUseEverywherePort for Everywhere {
    fn get(&self) -> bool {
        *self.on.lock().unwrap()
    }
    fn turn_off(&self) {
        *self.on.lock().unwrap() = false;
    }
}

struct Allowance {
    removed: Arc<AtomicUsize>,
}

impl aiden_approvals::rules_page::BotAllowedPort for Allowance {
    fn list(&self) -> Vec<BotAllowedEntry> {
        vec![BotAllowedEntry {
            id: "ada-entry".into(),
            bot_id: "bot:ada".into(),
            folder: false,
            what: "Calendar · Create event".into(),
            created_at: "2026-11-03T00:00:00.000Z".into(),
        }]
    }
    fn remove(&self, _bot_id: &str, _entry_id: &str) -> bool {
        self.removed.fetch_add(1, Ordering::SeqCst);
        true
    }
    fn targets(&self, _bot_id: &str) -> Vec<aiden_approvals::rules_page::BotAllowedTarget> {
        Vec::new()
    }
}

struct Fixture {
    host: ApprovalRulesHost,
    book: Arc<ApprovalRuleBook>,
    broadcasts: Arc<Mutex<Vec<&'static str>>>,
    revoked_mac: Arc<Mutex<Vec<(String, MacGrantClass)>>>,
    everywhere: Arc<Everywhere>,
    bot_removals: Arc<AtomicUsize>,
}

fn setup() -> Fixture {
    let book = Arc::new(ApprovalRuleBook::new(Arc::new(MemoryApprovalRuleStore::default())));
    let broadcasts: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let revoked_mac: Arc<Mutex<Vec<(String, MacGrantClass)>>> = Arc::new(Mutex::new(Vec::new()));
    let everywhere = Arc::new(Everywhere::new(true));
    let bot_removals = Arc::new(AtomicUsize::new(0));
    let page = Arc::new(ApprovalRulesPage::new(ApprovalRulesPagePorts {
        book: book.clone(),
        workspace_exact: Arc::new(NoExact),
        bot_allowed: Some(Arc::new(Allowance { removed: bot_removals.clone() })),
        bot_rules: None,
        bot_chat_mac: None,
        computer_use_everywhere: Some(everywhere.clone()),
        bots: Arc::new(Vec::new),
        workspaces: Arc::new(|| {
            vec![ApprovalRulesPageWorkspace {
                id: "w-ask".into(),
                name: "Site".into(),
                permission: "ask".into(),
                approval_mode: Some(ApprovalMode::Ask),
                mac_grants: BTreeSet::from([MacGrantClass::Shell]),
            }]
        }),
        revoke_workspace_mac: {
            let revoked_mac = revoked_mac.clone();
            Arc::new(move |workspace_id: &str, grant| {
                revoked_mac.lock().unwrap().push((workspace_id.to_owned(), grant));
            })
        },
        picker: Arc::new(|| {
            vec![ApprovalRulePickerOption {
                target: aiden_approvals::approval_rules::ApprovalRuleTarget::Tool { tool: "browser_click".into() },
                label: "Click on a web page".into(),
                group: "Aiden".into(),
                description: None,
            }]
        }),
        log: None,
    }));
    let subscribe_book = book.clone();
    let broadcast_for_change = broadcasts.clone();
    let host = ApprovalRulesHost::register(
        page,
        move |listener| {
            let book = subscribe_book.clone();
            let id = book.on_change(move || listener());
            Box::new(move || book.off_change(id))
        },
        Arc::new(move |channel| broadcast_for_change.lock().unwrap().push(channel)),
    );
    Fixture { host, book, broadcasts, revoked_mac, everywhere, bot_removals }
}

/// ts: malformed or forged requests are refused before any store is touched
#[test]
fn malformed_or_forged_requests_are_refused_before_any_store_is_touched() {
    let f = setup();
    let cases = [
        (REMOVE_CHANNEL, json!({"ref": {"source": "bot-allow", "botId": "bot:ada"}})),
        (REMOVE_CHANNEL, json!({"ref": {"source": "rule", "id": "../x"}})),
        (REMOVE_CHANNEL, json!({"ref": {"source": "computer-use-everywhere"}, "everything": true})),
        (
            CHANGE_CHANNEL,
            json!({"ref": {"source": "workspace-mac", "workspaceId": "w-ask", "grant": "shell"}, "decision": "allow"}),
        ),
        (
            ADD_CHANNEL,
            json!({"target": {"kind": "connector", "serverId": "gmail"}, "decision": "allow", "owner": {"kind": "bot", "botId": "bot:ada"}}),
        ),
        (ADD_CHANNEL, json!({"target": {"kind": "site", "host": "localhost"}, "decision": "allow"})),
    ];
    for (channel, input) in cases {
        assert!(f.host.invoke(channel, input.clone()).is_err(), "{input:?}");
    }
    assert_eq!(f.bot_removals.load(Ordering::SeqCst), 0, "the Bot's allowance was untouched");
    assert_eq!(f.book.list().expect("list"), vec![]);
    assert_eq!(f.revoked_mac.lock().unwrap().len(), 0);
    assert!(f.everywhere.get());
}

#[test]
fn the_host_answers_every_channel_and_broadcasts_on_a_change() {
    let f = setup();
    let channels = f.host.channels();
    assert!(channels.contains(&LIST_CHANNEL));
    assert!(channels.contains(&ADD_CHANNEL));
    assert!(channels.contains(&CHANGE_CHANNEL));
    assert!(channels.contains(&REMOVE_CHANNEL));
    let view = f.host.invoke(LIST_CHANNEL, json!({})).expect("list");
    assert!(view.get("rows").is_some());
    assert_eq!(f.host.broadcasts(), &[CHANGED_CHANNEL]);

    let added = f
        .host
        .invoke(ADD_CHANNEL, json!({"target": {"kind": "site", "host": "bank.example"}, "decision": "block"}))
        .expect("add");
    let id = added.get("id").and_then(aiden_json::Value::as_str).expect("id").to_owned();
    assert_eq!(f.book.list().expect("list").len(), 1);
    assert_eq!(
        f.host.invoke(REMOVE_CHANNEL, json!({"ref": {"source": "rule", "id": id}})).expect("remove"),
        json!({"removed": true})
    );
    assert_eq!(
        f.host.invoke(REMOVE_CHANNEL, json!({"ref": {"source": "computer-use-everywhere"}})).expect("remove"),
        json!({"removed": true})
    );
    assert!(!f.everywhere.get());
    let broadcasts = f.broadcasts.lock().unwrap();
    assert!(broadcasts.len() >= 2 && broadcasts.iter().all(|channel| *channel == CHANGED_CHANNEL));
}

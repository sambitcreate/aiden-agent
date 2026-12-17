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
    fn remove(&self, _bot_id: &str, _entry_id: &str) -> Result<bool, String> {
        self.removed.fetch_add(1, Ordering::SeqCst);
        Ok(true)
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

// -----------------------------------------------------------------------------
// v0.5 Bot grant/rule cases (main/handlers/approval-rules.test.ts)

mod bot_rules_host {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use aiden_approvals::approval_mode::{ApprovalMode, MacGrantClass};
    use aiden_approvals::approval_rules::{ApprovalRuleDecision, ApprovalRuleOwner, ApprovalRuleTarget};
    use aiden_approvals::rules::{
        MemoryRulesStore, RuleMatch, ToolApprovalRuleBook, ToolApprovalRuleTarget, WorkspaceApprovalIdentity,
        empty_tool_approval_rules_document,
    };
    use aiden_approvals::rules_host::{
        ADD_CHANNEL, ApprovalRulesHost, CHANGE_CHANNEL, CHANGED_CHANNEL, LIST_CHANNEL, REMOVE_CHANNEL,
    };
    use aiden_approvals::rules_page::{
        ApprovalRuleBook, ApprovalRulePickerOption, ApprovalRulesPage, ApprovalRulesPageBot, ApprovalRulesPagePorts,
        ApprovalRulesPageWorkspace, BotAllowedEntry, BotAllowedPort, BotAllowedTarget, BotApprovalRuleView,
        BotRuleChange, BotRulesPort, BotRulesView, ComputerUseEverywherePort, ExactRulePort, MemoryApprovalRuleStore,
        file_approval_rule_store,
    };
    use aiden_bot_runtime::bot_allow_list::{BotAllowList, BotAllowListDeps, create_bot_allow_list, folder_entry};
    use aiden_bot_runtime::bot_approval_tallies::create_bot_approval_tallies;
    use aiden_bot_runtime::bot_approvals::{BotApprovalsOptions, create_bot_approvals};
    use aiden_bots::rules::store::{BotRuleStore, BotRuleStoreOptions};
    use aiden_bots::rules::types::{BotRuleBehavior, BotRuleChange as StoreBotRuleChange};
    use aiden_json::{Value, json};
    use aiden_shared::tool_approval_scope::{BotApprovalRuleTarget, BotApprovalSiteAction};

    fn cal_target() -> BotApprovalRuleTarget {
        BotApprovalRuleTarget::Connection { server_id: "calendar".into(), tool: "create_event".into() }
    }

    fn ws_identity() -> WorkspaceApprovalIdentity {
        WorkspaceApprovalIdentity {
            lexical: "/workspace".into(),
            canonical: "/workspace".into(),
            device: "1".into(),
            inode: "2".into(),
            birthtime: "3".into(),
        }
    }

    struct LegacyExactPort(Arc<ToolApprovalRuleBook>);
    impl ExactRulePort for LegacyExactPort {
        fn list(&self) -> Vec<aiden_approvals::rules::ToolApprovalRuleView> {
            self.0.list().unwrap_or_default()
        }
        fn revoke(&self, id: &str) -> bool {
            self.0.revoke(id).unwrap_or(false)
        }
    }

    /// The page's port onto the real `BotAllowList`, which owns the folder routing and the change signal.
    struct BotAllowPortImpl {
        allowed: BotAllowList,
        legacy: Arc<ToolApprovalRuleBook>,
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(future)
    }

    impl BotAllowedPort for BotAllowPortImpl {
        fn list(&self) -> Vec<BotAllowedEntry> {
            let entries = block_on(self.allowed.list(None)).unwrap();
            entries
                .into_iter()
                .map(|entry| BotAllowedEntry {
                    folder: entry.kind == "folder",
                    id: entry.id,
                    bot_id: entry.bot_id,
                    what: entry.what,
                    created_at: entry.created_at,
                })
                .collect()
        }

        fn remove(&self, bot_id: &str, entry_id: &str) -> Result<bool, String> {
            block_on(self.allowed.remove(bot_id, entry_id)).map_err(|error| error.to_string())
        }

        fn targets(&self, bot_id: &str) -> Vec<BotAllowedTarget> {
            self.legacy
                .list_bot(Some(bot_id))
                .unwrap()
                .into_iter()
                .map(|rule| {
                    let target = match rule.target {
                        BotApprovalRuleTarget::Connection { server_id, tool } => {
                            ApprovalRuleTarget::ConnectorTool { server_id, tool }
                        }
                        BotApprovalRuleTarget::Site { host, .. } => ApprovalRuleTarget::Site { host },
                    };
                    BotAllowedTarget { id: rule.id, target }
                })
                .collect()
        }
    }

    struct BotRulesPortImpl(Arc<BotRuleStore>);
    impl BotRulesPort for BotRulesPortImpl {
        fn get(&self, bot_id: &str) -> Result<BotRulesView, String> {
            let view = self.0.get(bot_id).map_err(|e| e.to_string())?;
            Ok(BotRulesView {
                revision: view.revision as u64,
                unreadable: view.unreadable.unwrap_or(false),
                rules: view
                    .rules
                    .into_iter()
                    .map(|rule| BotApprovalRuleView {
                        id: rule.id,
                        action_class: rule.action_class.map(|c| c.as_str().to_owned()),
                        behavior: rule.behavior.as_str().to_owned(),
                        text: rule.text,
                        locked: rule.locked,
                    })
                    .collect(),
            })
        }

        fn update(&self, bot_id: &str, revision: u64, change: &BotRuleChange) -> Result<(), String> {
            let store_change = match change {
                BotRuleChange::SetBehavior { rule_id, behavior } => StoreBotRuleChange::SetBehavior {
                    rule_id: rule_id.clone(),
                    behavior: if behavior == "hand_off" { BotRuleBehavior::HandOff } else { BotRuleBehavior::Ask },
                },
                BotRuleChange::EditCustom { rule_id, behavior } => StoreBotRuleChange::EditCustom {
                    rule_id: rule_id.clone(),
                    behavior: Some(if behavior == "hand_off" {
                        BotRuleBehavior::HandOff
                    } else {
                        BotRuleBehavior::Ask
                    }),
                    text: None,
                },
                BotRuleChange::RemoveCustom { rule_id } => {
                    StoreBotRuleChange::RemoveCustom { rule_id: rule_id.clone() }
                }
            };
            let res = self.0.update(bot_id, revision as i64, &store_change).map_err(|e| e.to_string())?;
            if res.ok { Ok(()) } else { Err(format!("{:?}", res.reason)) }
        }
    }

    struct Everywhere(Mutex<bool>);
    impl ComputerUseEverywherePort for Everywhere {
        fn get(&self) -> bool {
            *self.0.lock().unwrap()
        }
        fn turn_off(&self) {
            *self.0.lock().unwrap() = false;
        }
    }

    struct FullFixture {
        _dir: tempfile::TempDir,
        dir_path: PathBuf,
        legacy: Arc<ToolApprovalRuleBook>,
        bot_rules: Arc<BotRuleStore>,
        book: Arc<ApprovalRuleBook>,
        host: ApprovalRulesHost,
        broadcasts: Arc<Mutex<Vec<&'static str>>>,
        revoked_mac: Arc<Mutex<Vec<(String, MacGrantClass)>>>,
        revoked_folders: Arc<Mutex<Vec<String>>>,
        everywhere: Arc<Everywhere>,
    }

    impl FullFixture {
        fn setup(file_book: bool) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let dir_path = dir.path().to_path_buf();
            let bots = Arc::new(BTreeMap::from([
                ("bot:ada".to_owned(), "Ada".to_owned()),
                ("bot:jo".to_owned(), "Jo".to_owned()),
            ]));
            let id_counter = Arc::new(AtomicUsize::new(0));
            let bots_known = Arc::clone(&bots);
            let legacy = Arc::new(ToolApprovalRuleBook::new(
                Arc::new(MemoryRulesStore::new(empty_tool_approval_rules_document())),
                Some(Arc::new(|| 1_793_793_600_000)),
                Some(Arc::new(move || format!("rule_{}", id_counter.fetch_add(1, Ordering::SeqCst) + 1))),
                Some(Arc::new(move |bot_id| bots_known.contains_key(bot_id))),
            ));
            let bots_for_rules = Arc::clone(&bots);
            let bot_rules = Arc::new(BotRuleStore::new(BotRuleStoreOptions {
                profile_dir: dir_path.clone(),
                known_bot: Arc::new(move |bot_id| bots_for_rules.contains_key(bot_id)),
                ids: None,
            }));
            let book = if file_book {
                let p = dir_path.clone();
                Arc::new(ApprovalRuleBook::new(Arc::new(file_approval_rule_store(
                    move || p.clone(),
                    || 1_794_484_800_000,
                ))))
            } else {
                Arc::new(ApprovalRuleBook::new(Arc::new(MemoryApprovalRuleStore::default())))
            };
            let revoked_folders: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let names = Arc::clone(&bots);
            let revoked = Arc::clone(&revoked_folders);
            let tallies_dir = dir_path.clone();
            let allowed = create_bot_allow_list(BotAllowListDeps {
                rules: Arc::clone(&legacy),
                folder_entries: Arc::new(|bot_id| {
                    let folder = folder_entry("bot:ada", "folder_projects", "~/Projects", "2026-11-03T00:00:00.000Z");
                    let rows = if bot_id.is_none_or(|id| id == folder.bot_id) { vec![folder] } else { vec![] };
                    Box::pin(async move { Ok(rows) })
                }),
                revoke_folder: Arc::new(move |bot_id, source_id| {
                    revoked.lock().unwrap().push(format!("{bot_id}/{source_id}"));
                    Box::pin(async { Ok(true) })
                }),
                tallies: create_bot_approval_tallies(move || tallies_dir.clone(), None),
                approvals: Arc::new(create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())))),
                bot_name: Arc::new(move |bot_id| {
                    let name = names.get(bot_id).cloned();
                    Box::pin(async move { Ok(name) })
                }),
                connection_name: Arc::new(|_| Box::pin(async { Ok(None) })),
                log: None,
            });
            let bot_allowed = Arc::new(BotAllowPortImpl { allowed: allowed.clone(), legacy: Arc::clone(&legacy) });
            let revoked_mac: Arc<Mutex<Vec<(String, MacGrantClass)>>> = Arc::new(Mutex::new(Vec::new()));
            let everywhere = Arc::new(Everywhere(Mutex::new(true)));
            let bots_for_page = Arc::clone(&bots);
            let page = Arc::new(ApprovalRulesPage::new(ApprovalRulesPagePorts {
                book: Arc::clone(&book),
                workspace_exact: Arc::new(LegacyExactPort(Arc::clone(&legacy))),
                bot_allowed: Some(bot_allowed),
                bot_rules: Some(Arc::new(BotRulesPortImpl(Arc::clone(&bot_rules)))),
                bot_chat_mac: None,
                computer_use_everywhere: Some(Arc::clone(&everywhere) as Arc<dyn ComputerUseEverywherePort>),
                bots: Arc::new(move || {
                    bots_for_page
                        .iter()
                        .map(|(id, name)| ApprovalRulesPageBot { id: id.clone(), name: name.clone() })
                        .collect()
                }),
                workspaces: Arc::new(|| {
                    vec![
                        ApprovalRulesPageWorkspace {
                            id: "w-full".into(),
                            name: "Old project".into(),
                            permission: "full".into(),
                            approval_mode: None,
                            mac_grants: BTreeSet::new(),
                        },
                        ApprovalRulesPageWorkspace {
                            id: "w-ask".into(),
                            name: "Site".into(),
                            permission: "ask".into(),
                            approval_mode: Some(ApprovalMode::Ask),
                            mac_grants: BTreeSet::from([MacGrantClass::Shell]),
                        },
                        ApprovalRulesPageWorkspace {
                            id: "w-chat".into(),
                            name: "Notes".into(),
                            permission: "none".into(),
                            approval_mode: None,
                            mac_grants: BTreeSet::from([MacGrantClass::Files]),
                        },
                    ]
                }),
                revoke_workspace_mac: {
                    let revoked_mac = Arc::clone(&revoked_mac);
                    Arc::new(move |ws_id: &str, grant| {
                        revoked_mac.lock().unwrap().push((ws_id.to_owned(), grant));
                    })
                },
                picker: Arc::new(|| {
                    vec![ApprovalRulePickerOption {
                        target: ApprovalRuleTarget::Tool { tool: "browser_click".into() },
                        label: "Click on a web page".into(),
                        group: "Aiden".into(),
                        description: None,
                    }]
                }),
                log: None,
            }));
            let broadcasts: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
            let subscribe_book = Arc::clone(&book);
            let subscribe_legacy = Arc::clone(&legacy);
            let broadcast_cb = Arc::clone(&broadcasts);
            let host = ApprovalRulesHost::register(
                page,
                move |listener| {
                    let listener = Arc::new(listener);
                    let l1 = Arc::clone(&listener);
                    let l2 = Arc::clone(&listener);
                    let l3 = Arc::clone(&listener);
                    let id1 = subscribe_book.on_change(move || l1());
                    let off2 = subscribe_legacy.on_change(move || l2());
                    let off3 = allowed.on_change(move |_| l3());
                    let b = Arc::clone(&subscribe_book);
                    Box::new(move || {
                        b.off_change(id1);
                        off2.call();
                        off3.call();
                    })
                },
                Arc::new(move |channel| broadcast_cb.lock().unwrap().push(channel)),
            );
            Self {
                _dir: dir,
                dir_path,
                legacy,
                bot_rules,
                book,
                host,
                broadcasts,
                revoked_mac,
                revoked_folders,
                everywhere,
            }
        }

        fn reopen(&self) -> ApprovalRuleBook {
            let p = self.dir_path.clone();
            ApprovalRuleBook::new(Arc::new(file_approval_rule_store(move || p.clone(), || 1_794_484_800_000)))
        }

        fn list_rows(&self) -> Vec<Value> {
            self.host
                .invoke(LIST_CHANNEL, json!({}))
                .expect("list")
                .get("rows")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        }
    }

    fn brief(row: &Value) -> Value {
        json!([
            row.get("group").and_then(Value::as_str).unwrap_or(""),
            row.get("kind").and_then(Value::as_str).unwrap_or(""),
            row.get("title").and_then(Value::as_str).unwrap_or(""),
            row.get("scope").and_then(|s| s.get("kind")).and_then(Value::as_str).unwrap_or(""),
            row.get("scope").and_then(|s| s.get("label")).and_then(Value::as_str).unwrap_or(""),
            row.get("legacy").and_then(Value::as_bool) == Some(true),
        ])
    }

    /// ts: list shows every legacy grant in place, scoped to its owner, with the page's own rules
    #[test]
    fn list_shows_every_legacy_grant_in_place_scoped_to_its_owner_with_the_pages_own_rules() {
        let f = FullFixture::setup(false);
        f.legacy
            .grant(
                RuleMatch::Always,
                "chat-1",
                &ToolApprovalRuleTarget {
                    tool_name: "run_command".into(),
                    pattern: "npm test".into(),
                    workspace_id: "w-ask".into(),
                    workspace_identity: ws_identity(),
                },
                Some("Site"),
            )
            .unwrap();
        f.legacy.grant_bot("bot:ada", &cal_target(), "Calendar · Create event", "ada-decision", None).unwrap();
        let view = f.bot_rules.get("bot:ada").unwrap();
        f.bot_rules
            .update(
                "bot:ada",
                view.revision,
                &StoreBotRuleChange::AddCustom { text: "book a flight".into(), behavior: BotRuleBehavior::Ask },
            )
            .unwrap();
        let next = f.bot_rules.get("bot:ada").unwrap();
        f.bot_rules
            .update(
                "bot:ada",
                next.revision,
                &StoreBotRuleChange::SetBehavior {
                    rule_id: "default.purchase".into(),
                    behavior: BotRuleBehavior::HandOff,
                },
            )
            .unwrap();
        f.host
            .invoke(ADD_CHANNEL, json!({"target": {"kind": "site", "host": "bank.example"}, "decision": "block"}))
            .unwrap();

        let mut rows: Vec<Value> = f.list_rows().iter().map(brief).collect();
        rows.sort_by_key(aiden_json::to_string);
        aiden_testkit::assert_json_eq(
            &Value::Array(rows),
            &json!([
                ["allow", "Command", "Run exactly: npm test", "workspace", "Site", true],
                ["allow", "Tool", "Calendar · Create event", "bot", "Ada", true],
                ["ask", "Built-in", "Make a purchase or booking", "bot", "Ada", true],
                ["ask", "When a Bot wants to", "Book a flight", "bot", "Ada", true],
                ["block", "Site", "bank.example", "mac", "", false],
                ["mac", "Commands", "Run commands", "workspace", "Old project", true],
                ["mac", "Commands", "Run commands", "workspace", "Site", false],
                ["mac", "Computer Use", "Use your Mac with Computer Use", "mac", "Every chat", true],
                ["mac", "Files", "Change files", "workspace", "Old project", true],
                ["mac", "Folder", "~/Projects", "bot", "Ada", true],
            ]),
        );
        let hand_off = f
            .list_rows()
            .into_iter()
            .find(|row| row.get("title").and_then(Value::as_str) == Some("Make a purchase or booking"))
            .unwrap();
        aiden_testkit::assert_json_eq(hand_off.get("handOff").unwrap(), &json!({"on": true}));
        aiden_testkit::assert_json_eq(hand_off.get("decisions").unwrap(), &json!(["ask"]));
    }

    /// ts: Allow → Block on a Bot's allowance removes it for good and blocks it for that Bot only
    #[test]
    fn allow_to_block_on_a_bots_allowance_removes_it_for_good_and_blocks_it_for_that_bot_only() {
        let f = FullFixture::setup(false);
        f.legacy.grant_bot("bot:ada", &cal_target(), "Calendar · Create event", "ada-decision", None).unwrap();
        f.legacy.grant_bot("bot:jo", &cal_target(), "Calendar · Create event", "jo-decision", None).unwrap();
        let ada = f
            .list_rows()
            .into_iter()
            .find(|row| {
                row.get("ref").and_then(|r| r.get("source")).and_then(Value::as_str) == Some("bot-allow")
                    && row.get("scope").and_then(|s| s.get("label")).and_then(Value::as_str) == Some("Ada")
            })
            .unwrap();
        assert_eq!(
            f.host.invoke(CHANGE_CHANNEL, json!({"ref": ada.get("ref").unwrap(), "decision": "block"})).unwrap(),
            json!({"changed": true})
        );

        assert!(f.legacy.match_bot("bot:ada", &cal_target()).unwrap().is_none());
        assert!(f.legacy.match_bot("bot:jo", &cal_target()).unwrap().is_some(), "Jo's own allowance is untouched");
        assert_eq!(
            f.legacy
                .grant_bot("bot:ada", &cal_target(), "Calendar · Create event", "ada-decision", None)
                .unwrap()
                .status(),
            "revoked"
        );
        assert!(f.legacy.match_bot("bot:ada", &cal_target()).unwrap().is_none());

        let rules = f.book.list().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].decision, ApprovalRuleDecision::Block);
        assert_eq!(rules[0].owner, ApprovalRuleOwner::Bot { bot_id: "bot:ada".into() });
        assert_eq!(
            rules[0].target,
            ApprovalRuleTarget::ConnectorTool { server_id: "calendar".into(), tool: "create_event".into() }
        );
        let blocked =
            f.list_rows().into_iter().find(|row| row.get("group").and_then(Value::as_str) == Some("block")).unwrap();
        aiden_testkit::assert_json_eq(blocked.get("scope").unwrap(), &json!({"kind": "bot", "label": "Ada"}));
        assert_eq!(blocked.get("legacy").and_then(Value::as_bool), Some(true));
    }

    /// ts: Remove reaches each grant's own store, and Ask drops an allowance without widening anything
    #[test]
    fn remove_reaches_each_grants_own_store_and_ask_drops_an_allowance_without_widening_anything() {
        let f = FullFixture::setup(false);
        f.legacy
            .grant(
                RuleMatch::Always,
                "chat-1",
                &ToolApprovalRuleTarget {
                    tool_name: "edit_file".into(),
                    pattern: "src/a.ts".into(),
                    workspace_id: "w-ask".into(),
                    workspace_identity: ws_identity(),
                },
                Some("Site"),
            )
            .unwrap();
        f.legacy.grant_bot("bot:ada", &cal_target(), "Calendar · Create event", "ada-decision", None).unwrap();
        let view = f.bot_rules.get("bot:ada").unwrap();
        f.bot_rules
            .update(
                "bot:ada",
                view.revision,
                &StoreBotRuleChange::SetBehavior {
                    rule_id: "default.delete".into(),
                    behavior: BotRuleBehavior::HandOff,
                },
            )
            .unwrap();

        let rows = f.list_rows();
        let exact = rows
            .iter()
            .find(|row| row.get("ref").and_then(|r| r.get("source")).and_then(Value::as_str) == Some("workspace-exact"))
            .unwrap();
        assert_eq!(
            f.host.invoke(CHANGE_CHANNEL, json!({"ref": exact.get("ref").unwrap(), "decision": "ask"})).unwrap(),
            json!({"changed": true})
        );
        assert_eq!(f.legacy.list().unwrap().len(), 0);
        assert!(
            f.host
                .invoke(
                    CHANGE_CHANNEL,
                    json!({"ref": {"source": "workspace-exact", "id": "rule_9"}, "decision": "block"})
                )
                .is_err()
        );

        let allow = rows
            .iter()
            .find(|row| row.get("ref").and_then(|r| r.get("source")).and_then(Value::as_str) == Some("bot-allow"))
            .unwrap();
        assert_eq!(
            f.host.invoke(REMOVE_CHANNEL, json!({"ref": allow.get("ref").unwrap()})).unwrap(),
            json!({"removed": true})
        );
        assert_eq!(
            f.legacy
                .grant_bot("bot:ada", &cal_target(), "Calendar · Create event", "ada-decision", None)
                .unwrap()
                .status(),
            "revoked"
        );

        let built_in = rows
            .iter()
            .find(|row| row.get("ref").and_then(|r| r.get("source")).and_then(Value::as_str) == Some("bot-rule"))
            .unwrap();
        assert_eq!(
            f.host.invoke(REMOVE_CHANNEL, json!({"ref": built_in.get("ref").unwrap()})).unwrap(),
            json!({"removed": true})
        );
        let after_built_in = f.bot_rules.get("bot:ada").unwrap();
        assert_eq!(
            after_built_in.rules.iter().find(|r| r.id == "default.delete").map(|r| r.behavior),
            Some(BotRuleBehavior::Ask),
            "back to the built-in default"
        );

        let folder = rows
            .iter()
            .find(|row| row.get("ref").and_then(|r| r.get("source")).and_then(Value::as_str) == Some("bot-folder"))
            .unwrap();
        f.host.invoke(REMOVE_CHANNEL, json!({"ref": folder.get("ref").unwrap()})).unwrap();
        assert_eq!(*f.revoked_folders.lock().unwrap(), vec!["bot:ada/projects".to_owned()]);

        let mac = rows
            .iter()
            .find(|row| {
                row.get("ref").and_then(|r| r.get("source")).and_then(Value::as_str) == Some("workspace-mac")
                    && row.get("scope").and_then(|s| s.get("label")).and_then(Value::as_str) == Some("Site")
            })
            .unwrap();
        f.host.invoke(REMOVE_CHANNEL, json!({"ref": mac.get("ref").unwrap()})).unwrap();
        assert_eq!(*f.revoked_mac.lock().unwrap(), vec![("w-ask".to_owned(), MacGrantClass::Shell)]);

        f.host.invoke(REMOVE_CHANNEL, json!({"ref": {"source": "computer-use-everywhere"}})).unwrap();
        assert!(!f.everywhere.get());
        let broadcasts = f.broadcasts.lock().unwrap();
        assert!(broadcasts.len() >= 3 && broadcasts.iter().all(|c| *c == CHANGED_CHANNEL));
    }

    /// ts: Do it myself turns a Bot's rule in words into a hand-off and back; words never allow
    #[test]
    fn do_it_myself_turns_a_bots_rule_in_words_into_a_hand_off_and_back_words_never_allow() {
        let f = FullFixture::setup(false);
        let view = f.bot_rules.get("bot:jo").unwrap();
        f.bot_rules
            .update(
                "bot:jo",
                view.revision,
                &StoreBotRuleChange::AddCustom { text: "post on social media".into(), behavior: BotRuleBehavior::Ask },
            )
            .unwrap();
        let row = f
            .list_rows()
            .into_iter()
            .find(|e| e.get("ref").and_then(|r| r.get("source")).and_then(Value::as_str) == Some("bot-rule"))
            .unwrap();
        aiden_testkit::assert_json_eq(row.get("handOff").unwrap(), &json!({"on": false}));
        f.host.invoke(CHANGE_CHANNEL, json!({"ref": row.get("ref").unwrap(), "handOff": true})).unwrap();
        assert_eq!(
            f.bot_rules
                .get("bot:jo")
                .unwrap()
                .rules
                .iter()
                .find(|r| r.text.as_deref() == Some("post on social media"))
                .map(|r| r.behavior),
            Some(BotRuleBehavior::HandOff)
        );
        let allow_err =
            f.host.invoke(CHANGE_CHANNEL, json!({"ref": row.get("ref").unwrap(), "decision": "allow"})).unwrap_err();
        assert!(allow_err.contains("only ask or block"), "{allow_err}");
        f.host.invoke(CHANGE_CHANNEL, json!({"ref": row.get("ref").unwrap(), "decision": "block"})).unwrap();
        assert!(
            !f.bot_rules.get("bot:jo").unwrap().rules.iter().any(|r| r.text.as_deref() == Some("post on social media"))
        );
        let rules = f.book.list().unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].decision, ApprovalRuleDecision::Block);
        assert_eq!(rules[0].owner, ApprovalRuleOwner::Bot { bot_id: "bot:jo".into() });
        assert_eq!(rules[0].target, ApprovalRuleTarget::Text { text: "post on social media".into() });

        let added = f
            .host
            .invoke(
                ADD_CHANNEL,
                json!({"target": {"kind": "text", "text": "Book a flight."}, "decision": "ask", "handOff": true}),
            )
            .unwrap();
        let added_id = added.get("id").and_then(Value::as_str).unwrap();
        let mine = f
            .list_rows()
            .into_iter()
            .find(|e| {
                e.get("ref").and_then(|r| r.get("source")).and_then(Value::as_str) == Some("rule")
                    && e.get("ref").and_then(|r| r.get("id")).and_then(Value::as_str) == Some(added_id)
            })
            .unwrap();
        assert_eq!(mine.get("title").and_then(Value::as_str), Some("Book a flight"));
        aiden_testkit::assert_json_eq(mine.get("scope").unwrap(), &json!({"kind": "mac"}));
        aiden_testkit::assert_json_eq(mine.get("handOff").unwrap(), &json!({"on": true}));
    }

    /// ts: Block on a Bot's rule in words keeps every character, emoji included, and survives the next launch
    #[test]
    fn block_on_a_bots_rule_in_words_keeps_every_character_emoji_included_and_survives_the_next_launch() {
        let f = FullFixture::setup(true);
        let view = f.bot_rules.get("bot:ada").unwrap();
        let words = "message my family 👩‍👧";
        f.bot_rules
            .update(
                "bot:ada",
                view.revision,
                &StoreBotRuleChange::AddCustom { text: words.into(), behavior: BotRuleBehavior::Ask },
            )
            .unwrap();
        let row = f
            .list_rows()
            .into_iter()
            .find(|e| e.get("ref").and_then(|r| r.get("source")).and_then(Value::as_str) == Some("bot-rule"))
            .unwrap();
        assert_eq!(
            f.host.invoke(CHANGE_CHANNEL, json!({"ref": row.get("ref").unwrap(), "decision": "block"})).unwrap(),
            json!({"changed": true})
        );

        let after = f.reopen().list().unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].decision, ApprovalRuleDecision::Block);
        assert_eq!(after[0].owner, ApprovalRuleOwner::Bot { bot_id: "bot:ada".into() });
        assert_eq!(after[0].target, ApprovalRuleTarget::Text { text: words.into() });
        assert!(!f.bot_rules.get("bot:ada").unwrap().rules.iter().any(|r| r.text.as_deref() == Some(words)));
    }

    /// ts: a Block the rules page can't hold is refused, and the Bot's rule or allowance stays as it was
    #[test]
    fn a_block_the_rules_page_cant_hold_is_refused_and_the_bots_rule_or_allowance_stays_as_it_was() {
        let f = FullFixture::setup(true);
        let words = "send money to \u{202E}emoh";
        let view = f.bot_rules.get("bot:ada").unwrap();
        f.bot_rules
            .update(
                "bot:ada",
                view.revision,
                &StoreBotRuleChange::AddCustom { text: words.into(), behavior: BotRuleBehavior::Ask },
            )
            .unwrap();
        let site_local = BotApprovalRuleTarget::Site { host: "localhost".into(), action: BotApprovalSiteAction::Click };
        let odd_tool = BotApprovalRuleTarget::Connection { server_id: "calendar".into(), tool: "create event".into() };
        f.legacy.grant_bot("bot:ada", &site_local, "localhost · Click", "ada-local", None).unwrap();
        f.legacy.grant_bot("bot:jo", &odd_tool, "Calendar · create event", "jo-odd", None).unwrap();

        let rows: Vec<Value> = f
            .list_rows()
            .into_iter()
            .filter(|e| {
                e.get("ref").and_then(|r| r.get("source")).and_then(Value::as_str) == Some("bot-allow")
                    || e.get("kind").and_then(Value::as_str) == Some("When a Bot wants to")
            })
            .collect();
        assert_eq!(rows.len(), 3);
        for row in &rows {
            let err = f
                .host
                .invoke(CHANGE_CHANNEL, json!({"ref": row.get("ref").unwrap(), "decision": "block"}))
                .unwrap_err();
            assert!(err.contains("can’t be saved"), "{:?}: {err}", row.get("title").unwrap());
        }

        assert!(
            f.bot_rules.get("bot:ada").unwrap().rules.iter().any(|r| r.text.as_deref() == Some(words)),
            "the Bot's rule still asks"
        );
        assert!(f.legacy.match_bot("bot:ada", &site_local).unwrap().is_some(), "the site allowance stays");
        assert!(f.legacy.match_bot("bot:jo", &odd_tool).unwrap().is_some(), "the tool allowance stays");
        assert_eq!(f.reopen().list().unwrap(), vec![]);
    }
}

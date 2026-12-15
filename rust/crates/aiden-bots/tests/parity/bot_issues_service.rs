//! port-of: main/services/bot-issues/service.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use aiden_bots::issues::service::{
    BOT_ISSUE_REMIND_AFTER_MS, BotAccessRequestStaleError, BotIssueActResult, BotIssueAllowFolderError,
    BotIssueAllowFolderRequest, BotIssueDeliveryFunnel, BotIssueDeliveryInput, BotIssueRaise, BotIssueResumeResult,
    BotIssueService, BotIssueServiceActions, BotIssueServiceDeps, resolve_deleted_routine_issues,
};
use aiden_bots::issues::store::{
    BOT_ISSUE_ENTRY_KIND, BOT_ISSUE_STATUS_ENTRY_KIND, BotAccessAuthorization, BotAccessIdentity, BotIssue,
    BotIssueAccess, BotIssueAction, BotIssueKind, BotIssueResolution, BotIssueStatusEntryData, BotIssueStore,
    StoredBotIssue, bot_issue_status_of,
};
use serde_json::Value;
use tempfile::tempdir;

const BOT_ID: &str = "bot:ada";

fn base_issue() -> BotIssueRaise {
    BotIssueRaise {
        bot_id: BOT_ID.into(),
        kind: BotIssueKind::RoutineFailed,
        dedupe_key: "routine:r1:failed".into(),
        title: "Ada couldn’t finish your morning briefing".into(),
        body: "The model was unavailable, so nothing ran.".into(),
        routine_id: Some("r1".into()),
        access: None,
        actions: vec![BotIssueAction::ResumeRoutine { routine_id: "r1".into() }, BotIssueAction::StopRun],
        quiet: false,
    }
}

fn access_issue() -> BotIssueRaise {
    BotIssueRaise {
        bot_id: BOT_ID.into(),
        kind: BotIssueKind::AccessNeeded,
        dedupe_key: "access:folder:/Taxes".into(),
        title: "Needs Taxes".into(),
        body: "Prepare a return".into(),
        routine_id: None,
        access: Some(BotIssueAccess {
            label: "Taxes".into(),
            folder_path: Some("/Taxes".into()),
            root_id: None,
            authorization: BotAccessAuthorization {
                policy_revision: "original-rev".into(),
                request_ids: vec!["routine:r1:1".into()],
                target: "folder".into(),
                root: "/Taxes".into(),
                identity: Some(BotAccessIdentity { device: "1".into(), inode: "2".into() }),
                root_id: None,
                choices: vec!["not_now".into(), "always".into(), "once".into()],
                inventory_revision: None,
            },
        }),
        actions: vec![BotIssueAction::DismissAccess, BotIssueAction::AllowFolder],
        quiet: false,
    }
}

#[derive(Clone)]
struct Appended {
    bot_id: String,
    kind: String,
    data: Value,
}

struct MockFunnel {
    deliveries: Arc<Mutex<Vec<BotIssueDeliveryInput>>>,
    failures: Arc<AtomicUsize>,
}

impl BotIssueDeliveryFunnel for MockFunnel {
    fn deliver(&self, input: BotIssueDeliveryInput) -> Result<String, String> {
        let mut cur = self.failures.load(Ordering::SeqCst);
        while cur > 0 {
            if self.failures.compare_exchange(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                return Err("the funnel could not reach the person".into());
            }
            cur = self.failures.load(Ordering::SeqCst);
        }
        self.deliveries.lock().unwrap().push(input);
        Ok("sent".into())
    }
}

struct Gate {
    flag: Mutex<bool>,
    cvar: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self { flag: Mutex::new(false), cvar: Condvar::new() })
    }
    fn open(&self) {
        *self.flag.lock().unwrap() = true;
        self.cvar.notify_all();
    }
    fn wait(&self) {
        let mut g = self.flag.lock().unwrap();
        while !*g {
            g = self.cvar.wait(g).unwrap();
        }
    }
}

#[derive(Default)]
struct SetupOpts {
    append_failures: usize,
    delivery_failures: usize,
    resume_missing: bool,
    hold_appends: bool,
    allow_folder: Option<
        Arc<dyn Fn(&str, BotIssueAllowFolderRequest, &str) -> Result<String, BotIssueAllowFolderError> + Send + Sync>,
    >,
}

struct Harness {
    _dir: tempfile::TempDir,
    profile: std::path::PathBuf,
    store: BotIssueStore,
    issues: BotIssueService,
    appends: Arc<Mutex<Vec<Appended>>>,
    deliveries: Arc<Mutex<Vec<BotIssueDeliveryInput>>>,
    calls: Arc<Mutex<Vec<String>>>,
    clock: Arc<AtomicI64>,
    delivery_failures: Arc<AtomicUsize>,
    appending: Arc<Gate>,
    release_appends: Arc<Gate>,
}

impl Harness {
    fn new(opts: SetupOpts) -> Self {
        let dir = tempdir().unwrap();
        let profile = dir.path().to_path_buf();
        let p_c = profile.clone();
        let store = BotIssueStore::new(Arc::new(move || p_c.clone()));
        let appends = Arc::new(Mutex::new(Vec::new()));
        let deliveries = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(AtomicI64::new(1_000));
        let append_failures = Arc::new(AtomicUsize::new(opts.append_failures));
        let delivery_failures = Arc::new(AtomicUsize::new(opts.delivery_failures));
        let appending = Gate::new();
        let release_appends = Gate::new();
        if !opts.hold_appends {
            release_appends.open();
        }

        let ap_c = appends.clone();
        let af_c = append_failures.clone();
        let hold = opts.hold_appends;
        let ing_c = appending.clone();
        let rel_c = release_appends.clone();
        let c1 = calls.clone();
        let c2 = calls.clone();
        let c3 = calls.clone();
        let c4 = calls.clone();
        let res_missing = opts.resume_missing;
        let clk = clock.clone();

        let issues = BotIssueService::new(BotIssueServiceDeps {
            store: store.clone(),
            append_entry: Arc::new(move |bot_id, kind, data| {
                let mut cur = af_c.load(Ordering::SeqCst);
                while cur > 0 {
                    if af_c.compare_exchange(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                        return Err("the conversation could not be written".into());
                    }
                    cur = af_c.load(Ordering::SeqCst);
                }
                if hold {
                    ing_c.open();
                    rel_c.wait();
                }
                ap_c.lock().unwrap().push(Appended { bot_id: bot_id.to_owned(), kind: kind.to_owned(), data });
                Ok(())
            }),
            funnel: Arc::new(MockFunnel { deliveries: deliveries.clone(), failures: delivery_failures.clone() }),
            actions: BotIssueServiceActions {
                allow_folder: opts.allow_folder,
                resume_routine: Arc::new(move |bot_id, id| {
                    c1.lock().unwrap().push(format!("resume:{bot_id}:{id}"));
                    Ok(if res_missing { BotIssueResumeResult::Missing } else { BotIssueResumeResult::Resumed })
                }),
                stop_run: Arc::new(move |bot_id| {
                    c2.lock().unwrap().push(format!("stop:{bot_id}"));
                    Ok(())
                }),
                snooze_stall: Arc::new(move |bot_id| {
                    c3.lock().unwrap().push(format!("snooze:{bot_id}"));
                }),
                open_settings: Arc::new(move |bot_id, section| {
                    c4.lock().unwrap().push(format!("settings:{bot_id}:{section}"));
                }),
            },
            now: Arc::new(move || clk.load(Ordering::SeqCst)),
            on_error: None,
        });

        Self {
            _dir: dir,
            profile,
            store,
            issues,
            appends,
            deliveries,
            calls,
            clock,
            delivery_failures,
            appending,
            release_appends,
        }
    }

    fn tick(&self, by: i64) -> i64 {
        self.clock.fetch_add(by, Ordering::SeqCst) + by
    }

    fn status_entries(&self) -> Vec<(String, String, BotIssueStatusEntryData)> {
        self.appends
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.kind == BOT_ISSUE_STATUS_ENTRY_KIND)
            .map(|e| (e.bot_id.clone(), e.kind.clone(), bot_issue_status_of(&e.data).unwrap()))
            .collect()
    }
}

/// ts: allow_folder claims the saved authorization once, keeps the card open until committed and strips private data
#[test]
fn allow_folder_claims_the_saved_authorization_once_keeps_the_card_open_until_committed_and_strips_private_data() {
    let entered = Gate::new();
    let release = Gate::new();
    let calls: Arc<Mutex<Vec<(String, BotIssueAllowFolderRequest, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let en = entered.clone();
    let re = release.clone();
    let ca = calls.clone();
    let app = Harness::new(SetupOpts {
        allow_folder: Some(Arc::new(move |bot_id, req, op_id| {
            ca.lock().unwrap().push((bot_id.to_owned(), req, op_id.to_owned()));
            en.open();
            re.wait();
            Ok("added".into())
        })),
        ..Default::default()
    });
    let issue = app.issues.raise(&access_issue()).unwrap();
    assert!(issue.access.is_none());
    let appends_json =
        serde_json::to_string(&app.appends.lock().unwrap().iter().map(|a| &a.data).collect::<Vec<_>>()).unwrap();
    assert!(!appends_json.contains("authorization"));

    let svc = app.issues.clone();
    let iid = issue.id.clone();
    let first = std::thread::spawn(move || svc.act(BOT_ID, &iid, &BotIssueAction::AllowFolder).unwrap());
    entered.wait();
    assert_eq!(app.issues.list(BOT_ID, true).unwrap().len(), 1);
    assert_eq!(app.issues.act(BOT_ID, &issue.id, &BotIssueAction::AllowFolder).unwrap(), BotIssueActResult::NotOpen);
    release.open();
    assert_eq!(first.join().unwrap(), BotIssueActResult::Done);
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert_eq!(calls.lock().unwrap()[0].2, issue.id);
    assert_eq!(app.issues.list(BOT_ID, false).unwrap()[0].resolution, Some(BotIssueResolution::Fixed));
    assert_eq!(app.issues.act(BOT_ID, &issue.id, &BotIssueAction::AllowFolder).unwrap(), BotIssueActResult::NotOpen);
    assert_eq!(
        app.store.read(BOT_ID).unwrap()[0].issue.access.as_ref().unwrap().authorization.policy_revision,
        "original-rev"
    );
    assert!(!serde_json::to_string(&app.issues.list(BOT_ID, false).unwrap()).unwrap().contains("authorization"));
}

/// ts: a failed folder grant leaves the issue open and retry uses the same operation id
#[test]
fn a_failed_folder_grant_leaves_the_issue_open_and_retry_uses_the_same_operation_id() {
    let count = Arc::new(AtomicUsize::new(0));
    let ops: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let cnt = count.clone();
    let op_c = ops.clone();
    let app = Harness::new(SetupOpts {
        allow_folder: Some(Arc::new(move |_, req, op_id| {
            op_c.lock().unwrap().push(op_id.to_owned());
            assert_eq!(req.authorization.policy_revision, "original-rev");
            if cnt.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(BotIssueAllowFolderError::Other("saved policy changed".into()));
            }
            Ok("already_allowed".into())
        })),
        ..Default::default()
    });
    let issue = app.issues.raise(&access_issue()).unwrap();
    assert!(
        app.issues
            .act(BOT_ID, &issue.id, &BotIssueAction::AllowFolder)
            .unwrap_err()
            .to_string()
            .contains("saved policy changed")
    );
    assert_eq!(app.issues.list(BOT_ID, true).unwrap().len(), 1);
    assert_eq!(app.issues.act(BOT_ID, &issue.id, &BotIssueAction::AllowFolder).unwrap(), BotIssueActResult::Done);
    assert_eq!(*ops.lock().unwrap(), vec![issue.id.clone(), issue.id]);
}

/// ts: Whole Mac issues offer settings only and cannot run allow_folder
#[test]
fn whole_mac_issues_offer_settings_only_and_cannot_run_allow_folder() {
    let app = Harness::new(SetupOpts {
        allow_folder: Some(Arc::new(|_, _, _| Err(BotIssueAllowFolderError::Other("must never grant".into())))),
        ..Default::default()
    });
    let mut wm = access_issue();
    wm.actions = vec![BotIssueAction::OpenSettings { section: "access".into() }];
    wm.access = Some(BotIssueAccess {
        label: "your whole Mac".into(),
        folder_path: None,
        root_id: None,
        authorization: BotAccessAuthorization {
            policy_revision: "rev1".into(),
            request_ids: vec!["routine:r1:1".into()],
            target: "whole_mac".into(),
            root: "/".into(),
            identity: None,
            root_id: None,
            choices: vec!["not_now".into(), "once".into()],
            inventory_revision: None,
        },
    });
    let issue = app.issues.raise(&wm).unwrap();
    assert_eq!(app.issues.act(BOT_ID, &issue.id, &BotIssueAction::AllowFolder).unwrap(), BotIssueActResult::Invalid);
    let mut bad = access_issue();
    bad.dedupe_key = "bad-access".into();
    bad.access.as_mut().unwrap().folder_path = None;
    assert!(app.issues.raise(&bad).unwrap_err().contains("persistable folder"));
    assert_eq!(app.issues.list(BOT_ID, true).unwrap().len(), 1);
}

/// ts: raise dedupes by key and appends one chat entry
#[test]
fn raise_dedupes_by_key_and_appends_one_chat_entry() {
    let h = Harness::new(SetupOpts::default());
    let first = h.issues.raise(&base_issue()).unwrap();
    let again = h.issues.raise(&base_issue()).unwrap();
    assert_eq!(again, first);
    assert_eq!(h.appends.lock().unwrap().len(), 1);
    assert_eq!(h.appends.lock().unwrap()[0].bot_id, BOT_ID);
    assert_eq!(h.appends.lock().unwrap()[0].kind, BOT_ISSUE_ENTRY_KIND);
    assert_eq!(serde_json::from_value::<BotIssue>(h.appends.lock().unwrap()[0].data.clone()).unwrap(), first);
    assert!(first.resolved_at.is_none());
    assert!(first.resolution.is_none());
    assert_eq!(h.issues.list(BOT_ID, true).unwrap(), vec![first]);
}

/// ts: resolve appends a status entry and frees the key for a new issue
#[test]
fn resolve_appends_a_status_entry_and_frees_the_key_for_a_new_issue() {
    let h = Harness::new(SetupOpts::default());
    let first = h.issues.raise(&base_issue()).unwrap();
    let resolved_at = h.tick(5);
    assert!(h.issues.resolve(BOT_ID, &base_issue().dedupe_key, BotIssueResolution::Fixed).unwrap());
    assert_eq!(
        h.status_entries(),
        vec![(
            BOT_ID.into(),
            BOT_ISSUE_STATUS_ENTRY_KIND.into(),
            BotIssueStatusEntryData {
                issue_id: first.id.clone(),
                resolution: BotIssueResolution::Fixed,
                resolved_at: Some(resolved_at),
            }
        )]
    );
    assert!(h.issues.list(BOT_ID, true).unwrap().is_empty());
    h.tick(5);
    let next = h.issues.raise(&base_issue()).unwrap();
    assert_ne!(next.id, first.id);
    assert_eq!(h.issues.list(BOT_ID, false).unwrap().len(), 2);
    assert_eq!(h.issues.list(BOT_ID, true).unwrap().len(), 1);
    assert!(!h.issues.resolve(BOT_ID, "routine:other:failed", BotIssueResolution::Dismissed).unwrap());
}

/// ts: act resume_routine resumes then resolves as fixed
#[test]
fn act_resume_routine_resumes_then_resolves_as_fixed() {
    let h = Harness::new(SetupOpts::default());
    let issue = h.issues.raise(&base_issue()).unwrap();
    let resolved_at = h.tick(3);
    assert_eq!(
        h.issues.act(BOT_ID, &issue.id, &BotIssueAction::ResumeRoutine { routine_id: "r1".into() }).unwrap(),
        BotIssueActResult::Done
    );
    assert_eq!(*h.calls.lock().unwrap(), vec![format!("resume:{BOT_ID}:r1")]);
    assert_eq!(
        h.status_entries(),
        vec![(
            BOT_ID.into(),
            BOT_ISSUE_STATUS_ENTRY_KIND.into(),
            BotIssueStatusEntryData {
                issue_id: issue.id,
                resolution: BotIssueResolution::Fixed,
                resolved_at: Some(resolved_at),
            }
        )]
    );
    assert!(h.issues.list(BOT_ID, true).unwrap().is_empty());
}

/// ts: act on a resolved issue returns not_open and does nothing
#[test]
fn act_on_a_resolved_issue_returns_not_open_and_does_nothing() {
    let h = Harness::new(SetupOpts::default());
    let issue = h.issues.raise(&base_issue()).unwrap();
    h.issues.resolve(BOT_ID, &base_issue().dedupe_key, BotIssueResolution::Dismissed).unwrap();
    let before = h.appends.lock().unwrap().len();
    h.calls.lock().unwrap().clear();
    assert_eq!(h.issues.act(BOT_ID, &issue.id, &BotIssueAction::StopRun).unwrap(), BotIssueActResult::NotOpen);
    assert!(h.calls.lock().unwrap().is_empty());
    assert_eq!(h.appends.lock().unwrap().len(), before);
}

/// ts: act refuses an action the issue does not offer
#[test]
fn act_refuses_an_action_the_issue_does_not_offer() {
    let h = Harness::new(SetupOpts::default());
    let issue = h.issues.raise(&base_issue()).unwrap();
    let before = h.appends.lock().unwrap().len();
    assert_eq!(
        h.issues.act(BOT_ID, &issue.id, &BotIssueAction::ResumeRoutine { routine_id: "r2".into() }).unwrap(),
        BotIssueActResult::Invalid
    );
    assert_eq!(h.issues.act(BOT_ID, &issue.id, &BotIssueAction::OpenChat).unwrap(), BotIssueActResult::Invalid);
    assert!(h.calls.lock().unwrap().is_empty());
    assert_eq!(h.appends.lock().unwrap().len(), before);
    assert_eq!(h.issues.list(BOT_ID, true).unwrap().len(), 1);
}

/// ts: keep waiting snoozes the stall and settles the issue as dismissed
#[test]
fn keep_waiting_snoozes_the_stall_and_settles_the_issue_as_dismissed() {
    let h = Harness::new(SetupOpts::default());
    let mut inp = base_issue();
    inp.kind = BotIssueKind::RunStalled;
    inp.actions = vec![BotIssueAction::KeepWaiting];
    let issue = h.issues.raise(&inp).unwrap();
    let resolved_at = h.tick(2);
    assert_eq!(h.issues.act(BOT_ID, &issue.id, &BotIssueAction::KeepWaiting).unwrap(), BotIssueActResult::Done);
    assert_eq!(*h.calls.lock().unwrap(), vec![format!("snooze:{BOT_ID}")]);
    assert_eq!(
        h.status_entries(),
        vec![(
            BOT_ID.into(),
            BOT_ISSUE_STATUS_ENTRY_KIND.into(),
            BotIssueStatusEntryData {
                issue_id: issue.id,
                resolution: BotIssueResolution::Dismissed,
                resolved_at: Some(resolved_at),
            }
        )]
    );
}

/// ts: raising past 8 open supersedes the oldest
#[test]
fn raising_past_8_open_supersedes_the_oldest() {
    let h = Harness::new(SetupOpts::default());
    let repaired = Gate::new();
    let r_c = repaired.clone();
    let _unsub = h.issues.on_change(move |_| {
        // Triggered on both raise and background status repair
        r_c.open();
    });
    let mut raised = Vec::new();
    for i in 0..9 {
        h.tick(1);
        let mut inp = base_issue();
        inp.dedupe_key = format!("routine:r{i}:failed");
        raised.push(h.issues.raise(&inp).unwrap());
    }
    // Wait briefly for background status repair to complete (poll via store read)
    for _ in 0..200 {
        if !h.status_entries().is_empty() {
            break;
        }
        std::thread::yield_now();
    }
    let open = h.issues.list(BOT_ID, true).unwrap();
    assert_eq!(open.len(), 8);
    assert!(!open.iter().any(|i| i.id == raised[0].id));
    let expected_keys: Vec<String> = raised[1..].iter().rev().map(|i| i.dedupe_key.clone()).collect();
    assert_eq!(open.iter().map(|i| i.dedupe_key.clone()).collect::<Vec<_>>(), expected_keys);
    let settled = h.issues.list(BOT_ID, false).unwrap().into_iter().find(|i| i.id == raised[0].id).unwrap();
    assert_eq!(settled.resolution, Some(BotIssueResolution::Superseded));
    assert_eq!(settled.resolved_at, Some(raised[8].created_at));
}

/// ts: raise delivers once through the funnel with class issue
#[test]
fn raise_delivers_once_through_the_funnel_with_class_issue() {
    let h = Harness::new(SetupOpts::default());
    let issue = h.issues.raise(&base_issue()).unwrap();
    h.issues.raise(&base_issue()).unwrap();
    assert_eq!(
        *h.deliveries.lock().unwrap(),
        vec![BotIssueDeliveryInput {
            bot_id: BOT_ID.into(),
            class: "issue".into(),
            required_capability: None,
            dedupe_key: format!("issue:{}", issue.id),
            title: base_issue().title,
            body: base_issue().body,
            status: "info".into(),
            quiet: None,
        }]
    );
}

/// ts: a heads-up is logged quiet: it alerts nobody, never leaves the chat's list and is never reminded
#[test]
fn a_heads_up_is_logged_quiet_it_alerts_nobody_never_leaves_the_chats_list_and_is_never_reminded() {
    let h = Harness::new(SetupOpts::default());
    let mut inp = base_issue();
    inp.dedupe_key = "execution:claim-1".into();
    inp.quiet = true;
    let issue = h.issues.raise(&inp).unwrap();
    assert_eq!(h.deliveries.lock().unwrap().len(), 1);
    assert_eq!(h.deliveries.lock().unwrap()[0].quiet, Some(true));
    assert_eq!(h.issues.list(BOT_ID, true).unwrap().into_iter().map(|i| i.id).collect::<Vec<_>>(), vec![issue.id]);
    h.tick(BOT_ISSUE_REMIND_AFTER_MS + 1);
    assert_eq!(h.issues.remind(BOT_ID).unwrap(), 0);
    assert_eq!(h.deliveries.lock().unwrap().len(), 1);
}

/// ts: an ask still open after four hours is reminded once; a newer or settled one is not
#[test]
fn an_ask_still_open_after_four_hours_is_reminded_once_a_newer_or_settled_one_is_not() {
    let h = Harness::new(SetupOpts::default());
    let waiting = h.issues.raise(&base_issue()).unwrap();
    let mut s_inp = base_issue();
    s_inp.dedupe_key = "routine:r2:failed".into();
    s_inp.routine_id = Some("r2".into());
    s_inp.actions = vec![];
    let settled = h.issues.raise(&s_inp).unwrap();
    h.issues.resolve(BOT_ID, &settled.dedupe_key, BotIssueResolution::Fixed).unwrap();

    h.tick(BOT_ISSUE_REMIND_AFTER_MS - 1);
    let mut f_inp = base_issue();
    f_inp.dedupe_key = "routine:r3:failed".into();
    f_inp.routine_id = Some("r3".into());
    f_inp.actions = vec![];
    let fresh = h.issues.raise(&f_inp).unwrap();
    assert_eq!(h.issues.remind(BOT_ID).unwrap(), 0);

    h.tick(1);
    assert_eq!(h.issues.remind(BOT_ID).unwrap(), 1);
    {
        let dels = h.deliveries.lock().unwrap();
        let rem = dels.last().unwrap();
        assert_eq!(rem.class, "issue");
        assert_eq!(rem.title, format!("Reminder: {}", base_issue().title));
        assert_ne!(rem.dedupe_key, format!("issue:{}", waiting.id));
        assert!(rem.quiet.is_none());
    }
    h.tick(BOT_ISSUE_REMIND_AFTER_MS);
    assert_eq!(h.issues.remind(BOT_ID).unwrap(), 1);
    assert_eq!(h.deliveries.lock().unwrap().last().unwrap().title, format!("Reminder: {}", fresh.title));
    assert_eq!(h.issues.remind(BOT_ID).unwrap(), 0);
    assert_eq!(h.issues.list(BOT_ID, true).unwrap().len(), 2);
}

/// ts: a heads-up saved before quiet existed is not reminded, while an older routine block still is
#[test]
fn a_heads_up_saved_before_quiet_existed_is_not_reminded_while_an_older_routine_block_still_is() {
    let h = Harness::new(SetupOpts::default());
    let mut a = base_issue();
    a.kind = BotIssueKind::PreflightFailed;
    a.dedupe_key = "execution:claim-1".into();
    a.routine_id = None;
    a.title = "Review this run before resuming".into();
    a.actions = vec![BotIssueAction::OpenChat];
    h.issues.raise(&a).unwrap();

    let mut b = base_issue();
    b.kind = BotIssueKind::RunStalled;
    b.dedupe_key = "stall:run-1".into();
    b.routine_id = None;
    b.title = "Still working?".into();
    b.actions = vec![BotIssueAction::KeepWaiting, BotIssueAction::StopRun];
    h.issues.raise(&b).unwrap();

    let mut c = base_issue();
    c.kind = BotIssueKind::PreflightFailed;
    c.dedupe_key = "execution:claim-2".into();
    c.title = "Review this run before resuming".into();
    c.actions = vec![BotIssueAction::OpenChat];
    h.issues.raise(&c).unwrap();

    h.tick(BOT_ISSUE_REMIND_AFTER_MS);
    assert_eq!(h.issues.remind(BOT_ID).unwrap(), 1);
    let dels = h.deliveries.lock().unwrap();
    assert_eq!(dels.last().unwrap().title, "Reminder: Review this run before resuming");
    assert_eq!(dels.iter().filter(|d| d.dedupe_key.starts_with("issue-reminder:")).count(), 1);
}

/// ts: an ask settled before its reminder goes out is never reminded; a failed reminder is tried again
#[test]
fn an_ask_settled_before_its_reminder_goes_out_is_never_reminded_a_failed_reminder_is_tried_again() {
    let h = Harness::new(SetupOpts::default());
    let answered = h.issues.raise(&base_issue()).unwrap();
    h.tick(BOT_ISSUE_REMIND_AFTER_MS);
    h.issues.resolve(BOT_ID, &answered.dedupe_key, BotIssueResolution::Fixed).unwrap();
    assert_eq!(h.issues.remind(BOT_ID).unwrap(), 0);

    let failing = Harness::new(SetupOpts::default());
    failing.issues.raise(&base_issue()).unwrap();
    failing.tick(BOT_ISSUE_REMIND_AFTER_MS);
    failing.delivery_failures.fetch_add(1, Ordering::SeqCst);
    assert!(failing.issues.remind(BOT_ID).is_err());
    assert_eq!(failing.issues.remind(BOT_ID).unwrap(), 1);
}

/// ts: a reminder whose bookkeeping never landed is offered again under the same key
#[test]
fn a_reminder_whose_bookkeeping_never_landed_is_offered_again_under_the_same_key() {
    let h = Harness::new(SetupOpts::default());
    let issue = h.issues.raise(&base_issue()).unwrap();
    h.tick(BOT_ISSUE_REMIND_AFTER_MS);
    assert_eq!(h.issues.remind(BOT_ID).unwrap(), 1);
    h.store
        .change(BOT_ID, |rows| {
            Ok((
                rows.iter()
                    .map(|r| {
                        let mut c = r.clone();
                        c.reminded = Some(false);
                        c
                    })
                    .collect(),
                (),
            ))
        })
        .unwrap();
    assert_eq!(h.issues.remind(BOT_ID).unwrap(), 1);
    let keys: HashSet<String> = h
        .deliveries
        .lock()
        .unwrap()
        .iter()
        .filter(|d| d.dedupe_key.starts_with("issue-reminder:"))
        .map(|d| d.dedupe_key.clone())
        .collect();
    assert_eq!(keys, HashSet::from([format!("issue-reminder:{}", issue.id)]));
}

/// ts: an access ask's reminder keeps the access audience gate
#[test]
fn an_access_asks_reminder_keeps_the_access_audience_gate() {
    let h = Harness::new(SetupOpts::default());
    h.issues.raise(&access_issue()).unwrap();
    h.tick(BOT_ISSUE_REMIND_AFTER_MS);
    assert_eq!(h.issues.remind(BOT_ID).unwrap(), 1);
    assert_eq!(
        h.deliveries.lock().unwrap().last().unwrap().required_capability.as_deref(),
        Some("bot:access-requests")
    );
}

/// ts: a removed Bot leaves no issues behind
#[test]
fn a_removed_bot_leaves_no_issues_behind() {
    let h = Harness::new(SetupOpts::default());
    h.issues.raise(&base_issue()).unwrap();
    h.issues.forget_bot(BOT_ID).unwrap();
    assert!(h.issues.list(BOT_ID, false).unwrap().is_empty());
}

/// ts: raise keeps the title and body within the card's limits
#[test]
fn raise_keeps_the_title_and_body_within_the_cards_limits() {
    let h = Harness::new(SetupOpts::default());
    let mut inp = base_issue();
    inp.title = format!("  {}  ", "t".repeat(100));
    inp.body = "b".repeat(400);
    let issue = h.issues.raise(&inp).unwrap();
    assert_eq!(issue.title.chars().count(), 80);
    assert!(issue.title.ends_with('…'));
    assert_eq!(issue.body.chars().count(), 280);
    assert_eq!(h.deliveries.lock().unwrap()[0].title, issue.title);
    assert_eq!(h.deliveries.lock().unwrap()[0].body, issue.body);
}

/// ts: raise refuses an issue it could not read back, and stores nothing
#[test]
fn raise_refuses_an_issue_it_could_not_read_back_and_stores_nothing() {
    let h = Harness::new(SetupOpts::default());
    let mut bad1 = base_issue();
    bad1.dedupe_key = "k".repeat(401);
    let mut bad2 = base_issue();
    bad2.routine_id = Some("r/1".into());
    let mut bad3 = base_issue();
    bad3.actions = vec![BotIssueAction::ResumeRoutine { routine_id: "r/1".into() }];
    for bad in [bad1, bad2, bad3] {
        assert!(h.issues.raise(&bad).unwrap_err().contains("can’t be stored"));
    }
    assert!(h.issues.list(BOT_ID, false).unwrap().is_empty());
    assert!(h.appends.lock().unwrap().is_empty());
    assert!(h.deliveries.lock().unwrap().is_empty());
    let issue = h.issues.raise(&base_issue()).unwrap();
    assert_eq!(issue.dedupe_key, base_issue().dedupe_key);
}

/// ts: a raise repairs the chat entry and banner a failed attempt left unwritten
#[test]
fn a_raise_repairs_the_chat_entry_and_banner_a_failed_attempt_left_unwritten() {
    let h = Harness::new(SetupOpts { append_failures: 1, ..Default::default() });
    assert!(h.issues.raise(&base_issue()).is_err());
    assert!(h.appends.lock().unwrap().is_empty());
    assert!(h.deliveries.lock().unwrap().is_empty());
    let issue = h.issues.raise(&base_issue()).unwrap();
    assert_eq!(h.appends.lock().unwrap().len(), 1);
    assert_eq!(h.deliveries.lock().unwrap()[0].dedupe_key, format!("issue:{}", issue.id));
    h.issues.raise(&base_issue()).unwrap();
    assert_eq!(h.appends.lock().unwrap().len(), 1);
    assert_eq!(h.deliveries.lock().unwrap().len(), 1);
}

/// ts: a raise retries delivery the funnel never took
#[test]
fn a_raise_retries_delivery_the_funnel_never_took() {
    let h = Harness::new(SetupOpts { delivery_failures: 1, ..Default::default() });
    assert!(h.issues.raise(&base_issue()).is_err());
    assert_eq!(h.appends.lock().unwrap().len(), 1);
    assert_eq!(h.deliveries.lock().unwrap().len(), 0);
    let issue = h.issues.raise(&base_issue()).unwrap();
    assert_eq!(h.appends.lock().unwrap().len(), 1);
    assert_eq!(h.deliveries.lock().unwrap()[0].dedupe_key, format!("issue:{}", issue.id));
    h.issues.raise(&base_issue()).unwrap();
    assert_eq!(h.deliveries.lock().unwrap().len(), 1);
}

/// ts: two raises of the same key in flight write one card and one banner
#[test]
fn two_raises_of_the_same_key_in_flight_write_one_card_and_one_banner() {
    let h = Harness::new(SetupOpts { hold_appends: true, ..Default::default() });
    let s1 = h.issues.clone();
    let t1 = std::thread::spawn(move || s1.raise(&base_issue()).unwrap());
    h.appending.wait();
    let s2 = h.issues.clone();
    let t2 = std::thread::spawn(move || s2.raise(&base_issue()).unwrap());
    h.release_appends.open();
    let opened = t1.join().unwrap();
    let again = t2.join().unwrap();
    assert_eq!(again, opened);
    assert_eq!(h.appends.lock().unwrap().len(), 1);
    assert_eq!(h.deliveries.lock().unwrap().len(), 1);
    assert_eq!(h.issues.list(BOT_ID, true).unwrap(), vec![opened]);
    h.issues.raise(&base_issue()).unwrap();
    assert_eq!(h.appends.lock().unwrap().len(), 1);
    assert_eq!(h.deliveries.lock().unwrap().len(), 1);
}

/// ts: two concurrent answers run the host action once
#[test]
fn two_concurrent_answers_run_the_host_action_once() {
    let h = Harness::new(SetupOpts::default());
    let issue = h.issues.raise(&base_issue()).unwrap();
    let s1 = h.issues.clone();
    let s2 = h.issues.clone();
    let id1 = issue.id.clone();
    let id2 = issue.id.clone();
    let t1 = std::thread::spawn(move || {
        s1.act(BOT_ID, &id1, &BotIssueAction::ResumeRoutine { routine_id: "r1".into() }).unwrap()
    });
    let t2 = std::thread::spawn(move || s2.act(BOT_ID, &id2, &BotIssueAction::StopRun).unwrap());
    let mut answers = vec![t1.join().unwrap(), t2.join().unwrap()];
    answers.sort_by_key(|a| format!("{a:?}"));
    assert_eq!(answers, vec![BotIssueActResult::Done, BotIssueActResult::NotOpen]);
    assert_eq!(h.calls.lock().unwrap().len(), 1);
    assert_eq!(h.status_entries().len(), 1);
    assert!(h.issues.list(BOT_ID, true).unwrap().is_empty());
}

/// ts: resume settles as dismissed when the routine no longer exists
#[test]
fn resume_settles_as_dismissed_when_the_routine_no_longer_exists() {
    let h = Harness::new(SetupOpts { resume_missing: true, ..Default::default() });
    let issue = h.issues.raise(&base_issue()).unwrap();
    let resolved_at = h.tick(4);
    assert_eq!(
        h.issues.act(BOT_ID, &issue.id, &BotIssueAction::ResumeRoutine { routine_id: "r1".into() }).unwrap(),
        BotIssueActResult::Done
    );
    assert_eq!(
        h.status_entries(),
        vec![(
            BOT_ID.into(),
            BOT_ISSUE_STATUS_ENTRY_KIND.into(),
            BotIssueStatusEntryData {
                issue_id: issue.id,
                resolution: BotIssueResolution::Dismissed,
                resolved_at: Some(resolved_at),
            }
        )]
    );
    assert!(h.issues.list(BOT_ID, true).unwrap().is_empty());
}

/// ts: deleting a routine settles the issues that asked about it
#[test]
fn deleting_a_routine_settles_the_issues_that_asked_about_it() {
    let h = Harness::new(SetupOpts::default());
    let mut p = base_issue();
    p.kind = BotIssueKind::RoutinePaused;
    p.dedupe_key = "routine:r1:paused".into();
    p.actions = vec![];
    let paused = h.issues.raise(&p).unwrap();
    let mut r2 = base_issue();
    r2.dedupe_key = "routine:r2:failed".into();
    r2.routine_id = Some("r2".into());
    h.issues.raise(&r2).unwrap();

    assert_eq!(resolve_deleted_routine_issues(&h.issues, BOT_ID, "r1").unwrap(), 1);
    let open = h.issues.list(BOT_ID, true).unwrap();
    assert_eq!(open.iter().map(|i| i.dedupe_key.as_str()).collect::<Vec<_>>(), vec!["routine:r2:failed"]);
    let settled = h.issues.list(BOT_ID, false).unwrap().into_iter().find(|i| i.id == paused.id).unwrap();
    assert_eq!(settled.resolution, Some(BotIssueResolution::Dismissed));
}

/// ts: an access issue's delivery obligation carries its durable audience gate without authorization
#[test]
fn an_access_issues_delivery_obligation_carries_its_durable_audience_gate_without_authorization() {
    let h = Harness::new(SetupOpts::default());
    h.issues.raise(&access_issue()).unwrap();
    assert_eq!(h.deliveries.lock().unwrap().len(), 1);
    assert_eq!(h.deliveries.lock().unwrap()[0].required_capability.as_deref(), Some("bot:access-requests"));
    assert!(!h.deliveries.lock().unwrap()[0].body.contains("/Taxes"));
    h.issues.raise(&base_issue()).unwrap();
    assert!(h.deliveries.lock().unwrap()[1].required_capability.is_none());
}

/// ts: access Not now dismisses with status and notification, without grant, stop or snooze
#[test]
fn access_not_now_dismisses_with_status_and_notification_without_grant_stop_or_snooze() {
    let h = Harness::new(SetupOpts {
        allow_folder: Some(Arc::new(|_, _, _| Err(BotIssueAllowFolderError::Other("must not grant".into())))),
        ..Default::default()
    });
    let mut inp = access_issue();
    inp.actions = vec![BotIssueAction::DismissAccess, BotIssueAction::OpenSettings { section: "access".into() }];
    inp.access = Some(BotIssueAccess {
        label: "your whole Mac".into(),
        folder_path: None,
        root_id: None,
        authorization: BotAccessAuthorization {
            policy_revision: "rev1".into(),
            request_ids: vec!["routine:r1:1".into()],
            target: "whole_mac".into(),
            root: "/".into(),
            identity: None,
            root_id: None,
            choices: vec!["not_now".into(), "once".into()],
            inventory_revision: None,
        },
    });
    let issue = h.issues.raise(&inp).unwrap();
    let changes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let ch = changes.clone();
    let _unsub = h.issues.on_change(move |id| ch.lock().unwrap().push(id.to_owned()));
    assert_eq!(h.issues.act(BOT_ID, &issue.id, &BotIssueAction::DismissAccess).unwrap(), BotIssueActResult::Done);
    assert!(h.issues.list(BOT_ID, true).unwrap().is_empty());
    assert!(h.calls.lock().unwrap().is_empty());
    assert!(changes.lock().unwrap().iter().any(|id| id == BOT_ID));
}

/// ts: a changed authorization creates a new immutable issue; a new run alone dedupes
#[test]
fn a_changed_authorization_creates_a_new_immutable_issue_a_new_run_alone_dedupes() {
    let ops: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let op_c = ops.clone();
    let h = Harness::new(SetupOpts {
        allow_folder: Some(Arc::new(move |_, _, op_id| {
            op_c.lock().unwrap().push(op_id.to_owned());
            Ok("added".into())
        })),
        ..Default::default()
    });
    let old = h.issues.raise(&access_issue()).unwrap();
    let mut another_run = access_issue();
    another_run.access.as_mut().unwrap().authorization.request_ids = vec!["routine:r2:1".into()];
    assert_eq!(h.issues.raise(&another_run).unwrap().id, old.id);
    let mut fresh_inp = another_run;
    fresh_inp.access.as_mut().unwrap().authorization.policy_revision = "fresh-rev".into();
    let fresh = h.issues.raise(&fresh_inp).unwrap();
    assert_ne!(fresh.id, old.id);
    assert_eq!(
        h.store
            .read(BOT_ID)
            .unwrap()
            .iter()
            .find(|r| r.issue.id == old.id)
            .unwrap()
            .issue
            .access
            .as_ref()
            .unwrap()
            .authorization
            .policy_revision,
        "original-rev"
    );
    assert_eq!(h.issues.act(BOT_ID, &old.id, &BotIssueAction::AllowFolder).unwrap(), BotIssueActResult::NotOpen);
    assert_eq!(h.issues.act(BOT_ID, &fresh.id, &BotIssueAction::AllowFolder).unwrap(), BotIssueActResult::Done);
    assert_eq!(*ops.lock().unwrap(), vec![fresh.id]);
}

/// ts: authoritative dismissal wins against later allow; in-flight allow cannot be dismissed mid-publication
#[test]
fn authoritative_dismissal_wins_against_later_allow_in_flight_allow_cannot_be_dismissed_mid_publication() {
    let started = Gate::new();
    let gate = Gate::new();
    let grants = Arc::new(AtomicUsize::new(0));
    let st = started.clone();
    let gt = gate.clone();
    let gr = grants.clone();
    let h = Harness::new(SetupOpts {
        allow_folder: Some(Arc::new(move |_, _, _| {
            st.open();
            gt.wait();
            gr.fetch_add(1, Ordering::SeqCst);
            Ok("added".into())
        })),
        ..Default::default()
    });
    let first = h.issues.raise(&access_issue()).unwrap();
    h.issues.act(BOT_ID, &first.id, &BotIssueAction::DismissAccess).unwrap();
    assert_eq!(h.issues.act(BOT_ID, &first.id, &BotIssueAction::AllowFolder).unwrap(), BotIssueActResult::NotOpen);
    assert_eq!(grants.load(Ordering::SeqCst), 0);
    let next = h.issues.raise(&access_issue()).unwrap();
    let svc = h.issues.clone();
    let nid = next.id.clone();
    let allowing = std::thread::spawn(move || svc.act(BOT_ID, &nid, &BotIssueAction::AllowFolder).unwrap());
    started.wait();
    assert_eq!(h.issues.act(BOT_ID, &next.id, &BotIssueAction::DismissAccess).unwrap(), BotIssueActResult::NotOpen);
    gate.open();
    allowing.join().unwrap();
    assert_eq!(
        h.issues.list(BOT_ID, false).unwrap().into_iter().find(|i| i.id == next.id).unwrap().resolution,
        Some(BotIssueResolution::Fixed)
    );
}

/// ts: issue reads and unrelated raises survive a failed settlement status append
#[test]
fn issue_reads_and_unrelated_raises_survive_a_failed_settlement_status_append() {
    let app = Harness::new(SetupOpts::default());
    let old = app.issues.raise(&access_issue()).unwrap();
    app.store
        .change(BOT_ID, |rows| {
            Ok((
                rows.iter()
                    .map(|r| {
                        let mut c = r.clone();
                        if c.issue.id == old.id {
                            c.issue.resolved_at = Some(2_000);
                            c.issue.resolution = Some(BotIssueResolution::Superseded);
                            c.status_appended = Some(false);
                        }
                        c
                    })
                    .collect(),
                (),
            ))
        })
        .unwrap();
    let ap_c = app.appends.clone();
    let restarted = BotIssueService::new(BotIssueServiceDeps {
        store: app.store.clone(),
        append_entry: Arc::new(move |bot_id, kind, data| {
            if kind == BOT_ISSUE_STATUS_ENTRY_KIND {
                return Err("status disk busy".into());
            }
            ap_c.lock().unwrap().push(Appended { bot_id: bot_id.to_owned(), kind: kind.to_owned(), data });
            Ok(())
        }),
        funnel: Arc::new(MockFunnel {
            deliveries: Arc::new(Mutex::new(Vec::new())),
            failures: Arc::new(AtomicUsize::new(0)),
        }),
        actions: BotIssueServiceActions {
            allow_folder: None,
            resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Missing)),
            stop_run: Arc::new(|_| Ok(())),
            snooze_stall: Arc::new(|_| {}),
            open_settings: Arc::new(|_, _| {}),
        },
        now: Arc::new(|| 3_000),
        on_error: None,
    });
    assert!(restarted.list(BOT_ID, true).unwrap().is_empty());
    let ordinary = restarted.raise(&base_issue()).unwrap();
    assert_eq!(
        restarted.list(BOT_ID, true).unwrap().into_iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![ordinary.id.clone()]
    );
    assert_eq!(
        app.store.read(BOT_ID).unwrap().iter().find(|r| r.issue.id == old.id).unwrap().status_appended,
        Some(false)
    );
    assert!(app.appends.lock().unwrap().iter().any(|e| e.kind == BOT_ISSUE_ENTRY_KIND && e.data["id"] == ordinary.id));
}

/// ts: restart repairs supersession status without withholding replacement and never mutates old private authority
#[test]
fn restart_repairs_supersession_status_without_withholding_replacement_and_never_mutates_old_private_authority() {
    let app = Harness::new(SetupOpts::default());
    let old = app.issues.raise(&access_issue()).unwrap();
    let fail_status = Arc::new(AtomicBool::new(true));
    let failed = Gate::new();
    let make_svc = || {
        let fs = fail_status.clone();
        let ap_c = app.appends.clone();
        let fl = failed.clone();
        BotIssueService::new(BotIssueServiceDeps {
            store: app.store.clone(),
            append_entry: Arc::new(move |bot_id, kind, data| {
                if kind == BOT_ISSUE_STATUS_ENTRY_KIND && fs.load(Ordering::SeqCst) {
                    return Err("status disk busy".into());
                }
                ap_c.lock().unwrap().push(Appended { bot_id: bot_id.to_owned(), kind: kind.to_owned(), data });
                Ok(())
            }),
            funnel: Arc::new(MockFunnel {
                deliveries: Arc::new(Mutex::new(Vec::new())),
                failures: Arc::new(AtomicUsize::new(0)),
            }),
            actions: BotIssueServiceActions {
                allow_folder: None,
                resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Missing)),
                stop_run: Arc::new(|_| Ok(())),
                snooze_stall: Arc::new(|_| {}),
                open_settings: Arc::new(|_, _| {}),
            },
            now: Arc::new(|| 2_000),
            on_error: Some(Arc::new(move |_| fl.open())),
        })
    };
    let mut next_inp = access_issue();
    next_inp.access.as_mut().unwrap().authorization.policy_revision = "rev2".into();
    let first = make_svc();
    let replacement = first.raise(&next_inp).unwrap();
    assert_ne!(replacement.id, old.id);
    failed.wait();
    fail_status.store(false, Ordering::SeqCst);
    let restarted = make_svc();
    let repaired = Gate::new();
    let rp = repaired.clone();
    let _u = restarted.on_change(move |_| rp.open());
    let open = restarted.list(BOT_ID, true).unwrap();
    repaired.wait();
    assert_eq!(open.len(), 1);
    assert_ne!(open[0].id, old.id);
    assert!(app.status_entries().iter().any(|(_, _, s)| s.issue_id == old.id));
    let fresh = restarted.raise(&next_inp).unwrap();
    assert_eq!(fresh.id, open[0].id);
    assert_eq!(
        app.store
            .read(BOT_ID)
            .unwrap()
            .iter()
            .find(|r| r.issue.id == old.id)
            .unwrap()
            .issue
            .access
            .as_ref()
            .unwrap()
            .authorization
            .policy_revision,
        "original-rev"
    );
}

/// ts: listing issues does not wait for a held transcript status write
#[test]
fn listing_issues_does_not_wait_for_a_held_transcript_status_write() {
    let app = Harness::new(SetupOpts::default());
    let issue = app.issues.raise(&base_issue()).unwrap();
    app.store
        .change(BOT_ID, |rows| {
            Ok((
                rows.iter()
                    .map(|r| {
                        let mut c = r.clone();
                        c.issue.resolved_at = Some(2_000);
                        c.issue.resolution = Some(BotIssueResolution::Fixed);
                        c.status_appended = Some(false);
                        c
                    })
                    .collect(),
                (),
            ))
        })
        .unwrap();
    let writing = Gate::new();
    let held = Gate::new();
    let wr = writing.clone();
    let hd = held.clone();
    let restarted = BotIssueService::new(BotIssueServiceDeps {
        store: app.store.clone(),
        append_entry: Arc::new(move |_, _, _| {
            wr.open();
            hd.wait();
            Ok(())
        }),
        funnel: Arc::new(MockFunnel {
            deliveries: Arc::new(Mutex::new(Vec::new())),
            failures: Arc::new(AtomicUsize::new(0)),
        }),
        actions: BotIssueServiceActions {
            allow_folder: None,
            resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Missing)),
            stop_run: Arc::new(|_| Ok(())),
            snooze_stall: Arc::new(|_| {}),
            open_settings: Arc::new(|_, _| {}),
        },
        now: Arc::new(|| 3_000),
        on_error: None,
    });
    let repaired = Gate::new();
    let rp = repaired.clone();
    let _u = restarted.on_change(move |_| rp.open());
    let listed = restarted.list(BOT_ID, true).unwrap();
    writing.wait();
    assert!(listed.is_empty());
    assert_eq!(
        app.store.read(BOT_ID).unwrap().iter().find(|r| r.issue.id == issue.id).unwrap().status_appended,
        Some(false)
    );
    held.open();
    repaired.wait();
    assert_eq!(
        app.store.read(BOT_ID).unwrap().iter().find(|r| r.issue.id == issue.id).unwrap().status_appended,
        Some(true)
    );
}

/// ts: pending settlement survives retention and restart until its transcript status is repaired
#[test]
fn pending_settlement_survives_retention_and_restart_until_its_transcript_status_is_repaired() {
    let app = Harness::new(SetupOpts::default());
    let mk_row = |id: &str, created: i64, status_app: bool| StoredBotIssue {
        issue: BotIssue {
            id: id.into(),
            bot_id: BOT_ID.into(),
            kind: BotIssueKind::AccessNeeded,
            dedupe_key: "access:folder:/Taxes".into(),
            title: "Needs Taxes".into(),
            body: "Prepare a return".into(),
            routine_id: None,
            access: access_issue().access,
            actions: vec![BotIssueAction::DismissAccess, BotIssueAction::AllowFolder],
            created_at: created,
            resolved_at: Some(2_000),
            resolution: Some(BotIssueResolution::Superseded),
        },
        entry_appended: Some(true),
        delivered: Some(true),
        status_appended: Some(status_app),
        quiet: None,
        reminded: None,
    };
    let mut rows: Vec<StoredBotIssue> = (0..55).map(|i| mk_row(&format!("settled-{i}"), 1_000 - i, true)).collect();
    rows.push(mk_row("pending-status", 1, false));
    app.store.change(BOT_ID, |_| Ok((rows, ()))).unwrap();

    let p = app.profile.clone();
    let reopened = BotIssueStore::new(Arc::new(move || p.clone()));
    assert!(
        reopened
            .read(BOT_ID)
            .unwrap()
            .iter()
            .any(|r| r.issue.id == "pending-status" && r.status_appended == Some(false))
    );
    let statuses: Arc<Mutex<Vec<BotIssueStatusEntryData>>> = Arc::new(Mutex::new(Vec::new()));
    let st_c = statuses.clone();
    let restarted = BotIssueService::new(BotIssueServiceDeps {
        store: reopened.clone(),
        append_entry: Arc::new(move |_, kind, data| {
            if kind == BOT_ISSUE_STATUS_ENTRY_KIND {
                st_c.lock().unwrap().push(bot_issue_status_of(&data).unwrap());
            }
            Ok(())
        }),
        funnel: Arc::new(MockFunnel {
            deliveries: Arc::new(Mutex::new(Vec::new())),
            failures: Arc::new(AtomicUsize::new(0)),
        }),
        actions: BotIssueServiceActions {
            allow_folder: None,
            resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Missing)),
            stop_run: Arc::new(|_| Ok(())),
            snooze_stall: Arc::new(|_| {}),
            open_settings: Arc::new(|_, _| {}),
        },
        now: Arc::new(|| 3_000),
        on_error: None,
    });
    let repaired = Gate::new();
    let rp = repaired.clone();
    let _u = restarted.on_change(move |_| rp.open());
    restarted.list(BOT_ID, false).unwrap();
    repaired.wait();
    assert_eq!(
        *statuses.lock().unwrap(),
        vec![BotIssueStatusEntryData {
            issue_id: "pending-status".into(),
            resolution: BotIssueResolution::Superseded,
            resolved_at: Some(2_000),
        }]
    );
    assert_eq!(reopened.read(BOT_ID).unwrap().len(), 50);
}

/// ts: known stale folder action supersedes only its old issue while a fresh authorization remains answerable
#[test]
fn known_stale_folder_action_supersedes_only_its_old_issue_while_a_fresh_authorization_remains_answerable() {
    let started = Gate::new();
    let gate = Gate::new();
    let st = started.clone();
    let gt = gate.clone();
    let app = Harness::new(SetupOpts {
        allow_folder: Some(Arc::new(move |_, req, _| {
            if req.authorization.policy_revision == "original-rev" {
                st.open();
                gt.wait();
                return Err(BotIssueAllowFolderError::Stale(BotAccessRequestStaleError("policy changed".into())));
            }
            Ok("added".into())
        })),
        ..Default::default()
    });
    let old = app.issues.raise(&access_issue()).unwrap();
    let svc = app.issues.clone();
    let oid = old.id.clone();
    let act_t = std::thread::spawn(move || svc.act(BOT_ID, &oid, &BotIssueAction::AllowFolder));
    started.wait();
    let mut fresh_inp = access_issue();
    fresh_inp.access.as_mut().unwrap().authorization.policy_revision = "fresh-rev".into();
    let fresh = app.issues.raise(&fresh_inp).unwrap();
    gate.open();
    assert!(matches!(act_t.join().unwrap(), Err(BotIssueAllowFolderError::Stale(_))));
    assert_eq!(
        app.issues.list(BOT_ID, true).unwrap().into_iter().map(|i| i.id).collect::<Vec<_>>(),
        vec![fresh.id.clone()]
    );
    assert_eq!(app.issues.act(BOT_ID, &fresh.id, &BotIssueAction::AllowFolder).unwrap(), BotIssueActResult::Done);
}

fn run_settles_despite_unrelated_failure(action: BotIssueAction, own_status_fails: bool) {
    let app = Harness::new(SetupOpts::default());
    let current = app.issues.raise(&access_issue()).unwrap();
    let mut other_inp = base_issue();
    other_inp.dedupe_key = "other-pending".into();
    let other = app.issues.raise(&other_inp).unwrap();
    app.store
        .change(BOT_ID, |rows| {
            Ok((
                rows.iter()
                    .map(|r| {
                        let mut c = r.clone();
                        if c.issue.id == other.id {
                            c.issue.resolved_at = Some(2_000);
                            c.issue.resolution = Some(BotIssueResolution::Fixed);
                            c.status_appended = Some(false);
                        }
                        c
                    })
                    .collect(),
                (),
            ))
        })
        .unwrap();
    let storage_recovered = Arc::new(AtomicBool::new(false));
    let grants = Arc::new(AtomicUsize::new(0));
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let err_cvar = Arc::new((Mutex::new(0usize), Condvar::new()));

    let sr = storage_recovered.clone();
    let oid = other.id.clone();
    let ap_c = app.appends.clone();
    let er_c = errors.clone();
    let ec_c = err_cvar.clone();
    let gr_c = grants.clone();

    let service = BotIssueService::new(BotIssueServiceDeps {
        store: app.store.clone(),
        append_entry: Arc::new(move |bot_id, entry_kind, data| {
            let id = data.get("issueId").and_then(Value::as_str).unwrap_or("");
            if !sr.load(Ordering::SeqCst)
                && entry_kind == BOT_ISSUE_STATUS_ENTRY_KIND
                && (id == oid || own_status_fails)
            {
                return Err("status disk busy".into());
            }
            ap_c.lock().unwrap().push(Appended { bot_id: bot_id.to_owned(), kind: entry_kind.to_owned(), data });
            Ok(())
        }),
        funnel: Arc::new(MockFunnel {
            deliveries: Arc::new(Mutex::new(Vec::new())),
            failures: Arc::new(AtomicUsize::new(0)),
        }),
        actions: BotIssueServiceActions {
            allow_folder: Some(Arc::new(move |_, _, _| {
                gr_c.fetch_add(1, Ordering::SeqCst);
                Ok("added".into())
            })),
            resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Missing)),
            stop_run: Arc::new(|_| Err("must not stop".into())),
            snooze_stall: Arc::new(|_| {}),
            open_settings: Arc::new(|_, _| {}),
        },
        now: Arc::new(|| 3_000),
        on_error: Some(Arc::new(move |e| {
            er_c.lock().unwrap().push(e);
            let mut g = ec_c.0.lock().unwrap();
            *g += 1;
            ec_c.1.notify_all();
        })),
    });

    let wait_errors = |target: usize| {
        let mut g = err_cvar.0.lock().unwrap();
        while *g < target {
            g = err_cvar.1.wait(g).unwrap();
        }
    };

    let changes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let ch = changes.clone();
    let _u = service.on_change(move |id| ch.lock().unwrap().push(id.to_owned()));

    if own_status_fails {
        assert!(service.act(BOT_ID, &current.id, &action).unwrap_err().to_string().contains("status disk busy"));
    } else {
        assert_eq!(service.act(BOT_ID, &current.id, &action).unwrap(), BotIssueActResult::Done);
    }
    wait_errors(1);
    let rows = app.store.read(BOT_ID).unwrap();
    let settled = rows.iter().find(|r| r.issue.id == current.id).unwrap();
    let expected_res = if matches!(action, BotIssueAction::DismissAccess) {
        BotIssueResolution::Dismissed
    } else {
        BotIssueResolution::Fixed
    };
    assert_eq!(settled.issue.resolution, Some(expected_res));
    assert_eq!(settled.issue.resolved_at, Some(3_000));
    assert_eq!(settled.status_appended, Some(!own_status_fails));
    assert_eq!(rows.iter().find(|r| r.issue.id == other.id).unwrap().status_appended, Some(false));
    assert!(changes.lock().unwrap().iter().any(|id| id == BOT_ID));
    assert_eq!(grants.load(Ordering::SeqCst), usize::from(matches!(action, BotIssueAction::AllowFolder)));

    assert!(service.list(BOT_ID, true).unwrap().is_empty());
    wait_errors(2);
    assert_eq!(service.act(BOT_ID, &current.id, &action).unwrap(), BotIssueActResult::NotOpen);
    wait_errors(3);
    assert_eq!(grants.load(Ordering::SeqCst), usize::from(matches!(action, BotIssueAction::AllowFolder)));
    assert_eq!(errors.lock().unwrap().len(), 3);

    storage_recovered.store(true, Ordering::SeqCst);
    let remaining = Arc::new(AtomicUsize::new(if own_status_fails { 2 } else { 1 }));
    let done = Gate::new();
    let rem_c = remaining.clone();
    let d_c = done.clone();
    let _u2 = service.on_change(move |_| {
        if rem_c.fetch_sub(1, Ordering::SeqCst) == 1 {
            d_c.open();
        }
    });
    service.list(BOT_ID, false).unwrap();
    done.wait();
    assert!(app.store.read(BOT_ID).unwrap().iter().all(|r| r.status_appended == Some(true)));
    assert_eq!(app.status_entries().iter().filter(|(_, _, s)| s.issue_id == current.id).count(), 1);
}

/// ts: ${kind} settles despite unrelated pending status failure; own status failure ${ownStatusFails}
#[test]
fn dismiss_access_settles_despite_unrelated_pending_status_failure_own_status_failure_false() {
    run_settles_despite_unrelated_failure(BotIssueAction::DismissAccess, false);
}

/// ts: ${kind} settles despite unrelated pending status failure; own status failure ${ownStatusFails}
#[test]
fn dismiss_access_settles_despite_unrelated_pending_status_failure_own_status_failure_true() {
    run_settles_despite_unrelated_failure(BotIssueAction::DismissAccess, true);
}

/// ts: ${kind} settles despite unrelated pending status failure; own status failure ${ownStatusFails}
#[test]
fn allow_folder_settles_despite_unrelated_pending_status_failure_own_status_failure_false() {
    run_settles_despite_unrelated_failure(BotIssueAction::AllowFolder, false);
}

/// ts: ${kind} settles despite unrelated pending status failure; own status failure ${ownStatusFails}
#[test]
fn allow_folder_settles_despite_unrelated_pending_status_failure_own_status_failure_true() {
    run_settles_despite_unrelated_failure(BotIssueAction::AllowFolder, true);
}

fn run_claims_during_held_unrelated_repair(action: BotIssueAction) {
    let app = Harness::new(SetupOpts::default());
    let current = app.issues.raise(&access_issue()).unwrap();
    let other = app.issues.raise(&base_issue()).unwrap();
    app.store
        .change(BOT_ID, |rows| {
            Ok((
                rows.iter()
                    .map(|r| {
                        let mut c = r.clone();
                        if c.issue.id == other.id {
                            c.issue.resolved_at = Some(2_000);
                            c.issue.resolution = Some(BotIssueResolution::Fixed);
                            c.status_appended = Some(false);
                        }
                        c
                    })
                    .collect(),
                (),
            ))
        })
        .unwrap();

    let started = Gate::new();
    let held = Gate::new();
    let changed = Gate::new();
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let grants = Arc::new(AtomicUsize::new(0));

    let st = started.clone();
    let hd = held.clone();
    let ac = active.clone();
    let ma = max_active.clone();
    let oid = other.id.clone();
    let ap_c = app.appends.clone();
    let gr = grants.clone();

    let service = BotIssueService::new(BotIssueServiceDeps {
        store: app.store.clone(),
        append_entry: Arc::new(move |bot_id, entry_kind, data| {
            let now_a = ac.fetch_add(1, Ordering::SeqCst) + 1;
            ma.fetch_max(now_a, Ordering::SeqCst);
            let id = data.get("issueId").and_then(Value::as_str).unwrap_or("");
            let res = if id == oid {
                st.open();
                hd.wait();
                Err("unrelated status failed".into())
            } else {
                ap_c.lock().unwrap().push(Appended { bot_id: bot_id.to_owned(), kind: entry_kind.to_owned(), data });
                Ok(())
            };
            ac.fetch_sub(1, Ordering::SeqCst);
            res
        }),
        funnel: Arc::new(MockFunnel {
            deliveries: Arc::new(Mutex::new(Vec::new())),
            failures: Arc::new(AtomicUsize::new(0)),
        }),
        actions: BotIssueServiceActions {
            allow_folder: Some(Arc::new(move |_, _, _| {
                gr.fetch_add(1, Ordering::SeqCst);
                Ok("added".into())
            })),
            resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Missing)),
            stop_run: Arc::new(|_| Ok(())),
            snooze_stall: Arc::new(|_| {}),
            open_settings: Arc::new(|_, _| {}),
        },
        now: Arc::new(|| 3_000),
        on_error: None,
    });
    let ch = changed.clone();
    let _u = service.on_change(move |_| ch.open());
    // Start the held unrelated repair on `other` first, matching TS ordering.
    let _ = service.list(BOT_ID, true).unwrap();
    started.wait();
    let svc = service.clone();
    let cid = current.id.clone();
    let act_c = action.clone();
    let acting = std::thread::spawn(move || svc.act(BOT_ID, &cid, &act_c).unwrap());
    changed.wait();
    assert_eq!(
        app.store.read(BOT_ID).unwrap().iter().find(|r| r.issue.id == current.id).unwrap().issue.resolved_at,
        Some(3_000)
    );
    assert!(app.status_entries().is_empty());
    held.open();
    assert_eq!(acting.join().unwrap(), BotIssueActResult::Done);
    assert_eq!(max_active.load(Ordering::SeqCst), 1);
    assert_eq!(grants.load(Ordering::SeqCst), usize::from(matches!(action, BotIssueAction::AllowFolder)));
    assert_eq!(
        app.store.read(BOT_ID).unwrap().iter().find(|r| r.issue.id == current.id).unwrap().status_appended,
        Some(true)
    );
    assert_eq!(
        app.store.read(BOT_ID).unwrap().iter().find(|r| r.issue.id == other.id).unwrap().status_appended,
        Some(false)
    );
}

/// ts: ${kind} claims during a held unrelated repair and writes its own status after that repair fails
#[test]
fn dismiss_access_claims_during_a_held_unrelated_repair_and_writes_its_own_status_after_that_repair_fails() {
    run_claims_during_held_unrelated_repair(BotIssueAction::DismissAccess);
}

/// ts: ${kind} claims during a held unrelated repair and writes its own status after that repair fails
#[test]
fn allow_folder_claims_during_a_held_unrelated_repair_and_writes_its_own_status_after_that_repair_fails() {
    run_claims_during_held_unrelated_repair(BotIssueAction::AllowFolder);
}

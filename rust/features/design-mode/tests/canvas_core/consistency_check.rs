//! port-of: renderer/design/consistency-check.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};

use aiden_design_core::app_scan_messages::{AppScanReply, AppTokensReply};
use aiden_design_core::consistency::SkippedReason;
use aiden_design_core::design_tokens::{
    AppCssVar, DesignMdTokenWire, ScanExample, ScanGroup, ScanProperty, TokenSource,
};
use aiden_design_core::schema::{
    DesignCanvas, DesignColorScheme, DesignFrame, DesignFrameKind, DesignRect, empty_design_canvas,
};
use aiden_feature_design_mode::canvas_core::consistency_check::{
    ConsistencyApi, ConsistencyBridgeCommand, ConsistencyBridgeReply, ConsistencyCheckStore, ConsistencyFrameRequester,
    ConsistencyFrameScope, DesignSystemReply,
};
use pretty_assertions::assert_eq;

fn app(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::App, id, "page-1");
    f.w = 320.0;
    f.h = 200.0;
    f.app_root = Some("web".into());
    f.route = Some(format!("/{id}"));
    f
}

fn canvas(frames: Vec<DesignFrame>) -> DesignCanvas {
    let mut doc = empty_design_canvas();
    doc.revision = 1;
    doc.frames = frames;
    doc
}

fn design_md_reply() -> DesignSystemReply {
    DesignSystemReply::Ok {
        app_root: "web".into(),
        path: "web/DESIGN.md".into(),
        hash: "h1".into(),
        tokens: vec![
            DesignMdTokenWire {
                path: "colors.primary".into(),
                kind: "color".into(),
                value: "#1A1C1E".into(),
                parts: None,
            },
            DesignMdTokenWire {
                path: "spacing.md".into(),
                kind: "dimension".into(),
                value: "16px".into(),
                parts: None,
            },
        ],
    }
}

fn no_design_md() -> DesignSystemReply {
    DesignSystemReply::Error("unavailable".into())
}

fn default_example() -> ScanExample {
    ScanExample {
        selector: ".odd".into(),
        tag: "div".into(),
        text: "Odd".into(),
        rect: DesignRect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 },
    }
}

fn default_group() -> ScanGroup {
    ScanGroup { property: ScanProperty::Padding, value: "13px".into(), count: 2, examples: vec![default_example()] }
}

struct FakeApi {
    reply: DesignSystemReply,
    design_calls: Mutex<Vec<String>>,
    checked: Mutex<Vec<usize>>,
}

impl FakeApi {
    fn new(reply: DesignSystemReply) -> Self {
        Self { reply, design_calls: Mutex::new(Vec::new()), checked: Mutex::new(Vec::new()) }
    }
}

impl ConsistencyApi for FakeApi {
    fn design_system(&self, _chat_id: &str, app_root: &str) -> DesignSystemReply {
        self.design_calls.lock().unwrap().push(app_root.to_owned());
        self.reply.clone()
    }

    fn drift_checked(&self, _chat_id: &str, count: usize) {
        self.checked.lock().unwrap().push(count);
    }
}

type VarsFn = Box<dyn Fn(&str) -> Vec<AppCssVar> + Send + Sync>;
type GroupsFn = Box<dyn Fn(&str) -> Vec<ScanGroup> + Send + Sync>;

struct FakeRequester {
    sync_first_n: Option<(usize, Arc<Barrier>)>,
    scan_started: AtomicUsize,
    silent: HashSet<String>,
    vars_fn: VarsFn,
    groups_fn: GroupsFn,
    asked: Mutex<Vec<(String, &'static str)>>,
    in_flight: AtomicUsize,
    most: AtomicUsize,
    gate: Option<(Arc<Barrier>, Arc<Barrier>)>,
}

impl FakeRequester {
    fn new() -> Self {
        Self {
            sync_first_n: None,
            scan_started: AtomicUsize::new(0),
            silent: HashSet::new(),
            vars_fn: Box::new(|_| vec![AppCssVar { name: "--color-primary".into(), value: "#1b1c1e".into() }]),
            groups_fn: Box::new(|_| vec![default_group()]),
            asked: Mutex::new(Vec::new()),
            in_flight: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
            gate: None,
        }
    }

    fn scans(&self) -> Vec<String> {
        self.asked.lock().unwrap().iter().filter(|(_, ty)| *ty == "scan").map(|(id, _)| id.clone()).collect()
    }

    fn most(&self) -> usize {
        self.most.load(Ordering::SeqCst)
    }
}

impl ConsistencyFrameRequester for FakeRequester {
    fn request(
        &self,
        frame_id: &str,
        command: ConsistencyBridgeCommand,
        _timeout_ms: u64,
    ) -> Option<ConsistencyBridgeReply> {
        let (ty, req_id) = match &command {
            ConsistencyBridgeCommand::TokensRead { request_id } => ("tokens-read", request_id.clone()),
            ConsistencyBridgeCommand::Scan { request_id } => ("scan", request_id.clone()),
        };
        self.asked.lock().unwrap().push((frame_id.to_owned(), ty));
        if self.silent.contains(frame_id) {
            return None;
        }
        let is_scan = ty == "scan";
        if is_scan {
            let cur = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = self.most.fetch_max(cur, Ordering::SeqCst);
        }
        if is_scan && let Some((ref entered, ref release)) = self.gate {
            entered.wait();
            release.wait();
        } else if is_scan
            && let Some((n, ref barrier)) = self.sync_first_n
            && self.scan_started.fetch_add(1, Ordering::SeqCst) < n
        {
            barrier.wait();
        }
        if is_scan {
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
        }
        match command {
            ConsistencyBridgeCommand::TokensRead { .. } => Some(ConsistencyBridgeReply::Tokens(AppTokensReply {
                request_id: req_id,
                root_font_size: 16.0,
                vars: (self.vars_fn)(frame_id),
                truncated: false,
            })),
            ConsistencyBridgeCommand::Scan { .. } => Some(ConsistencyBridgeReply::Scanned(AppScanReply {
                request_id: req_id,
                groups: (self.groups_fn)(frame_id),
                elements: 4,
                truncated: false,
            })),
        }
    }
}

/// ts: a page check scans only live app frames, at most 4 at a time and 12 in all, and lists the rest with reasons
#[test]
fn a_page_check_scans_only_live_app_frames_at_most_4_at_a_time_and_12_in_all() {
    let store = ConsistencyCheckStore::new();
    let mut frames: Vec<DesignFrame> = (0..15)
        .map(|i| {
            let mut f = app(&format!("a{i:02}"));
            f.y = (i * 10) as f64;
            f
        })
        .collect();
    let mut zoomed = app("zoomed");
    zoomed.y = 500.0;
    let mut hidden = app("hidden");
    hidden.hidden = Some(true);
    let mut other_page = app("other-page");
    other_page.page_id = "page-2".into();
    let mut file = DesignFrame::new("file-1", DesignFrameKind::File, "Hero", "page-1");
    file.w = 10.0;
    file.h = 10.0;
    file.path = Some("hero.html".into());

    let mut all = frames.clone();
    all.extend([zoomed, hidden, other_page, file]);
    let doc = canvas(all);

    let api = FakeApi::new(design_md_reply());
    let mut fake = FakeRequester::new();
    fake.sync_first_n = Some((4, Arc::new(Barrier::new(4))));

    let ticket = store.ticket("chat-1", "workspace-1", "page-1");
    let results = store
        .run(
            &ticket,
            &doc,
            ConsistencyFrameScope::Page,
            |f| (f.id == "zoomed").then_some(SkippedReason::ZoomedOut),
            &api,
            &fake,
            false,
            1000,
        )
        .expect("results");

    let mut scanned = fake.scans();
    scanned.sort();
    let expected_scanned: Vec<String> = frames.drain(..12).map(|f| f.id).collect();
    assert_eq!(scanned, expected_scanned);
    assert!(fake.most() <= 4 && fake.most() >= 2, "concurrent scans: {}", fake.most());
    assert_eq!(results.checked, 12);
    let skipped_pairs: Vec<(&str, SkippedReason)> =
        results.skipped.iter().map(|s| (s.frame_id.as_str(), s.reason)).collect();
    assert_eq!(
        skipped_pairs,
        vec![
            ("a12", SkippedReason::OverLimit),
            ("a13", SkippedReason::OverLimit),
            ("a14", SkippedReason::OverLimit),
            ("zoomed", SkippedReason::ZoomedOut),
        ]
    );
    assert_eq!(*api.design_calls.lock().unwrap(), vec!["web"]);
    assert_eq!(store.results_for("chat-1", "page-1", None), Some(results));
}

/// ts: a check overtaken by a newer check, a page change, a workspace change or design mode off resolves null and reports nothing
#[test]
fn a_check_overtaken_by_newer_check_page_change_workspace_change_or_design_mode_off_resolves_null() {
    type Invalidator = (&'static str, fn(&ConsistencyCheckStore));
    let invalidators: [Invalidator; 3] = [
        ("newer-ticket", |s| {
            let _ = s.ticket("chat-1", "workspace-1", "page-1");
        }),
        ("invalidate", |s| s.invalidate("chat-1")),
        ("clear", |s| s.clear("chat-1")),
    ];

    for (name, make_stale) in invalidators {
        let store = ConsistencyCheckStore::new();
        let api = Arc::new(FakeApi::new(design_md_reply()));
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let mut fake = FakeRequester::new();
        fake.gate = Some((Arc::clone(&entered), Arc::clone(&release)));
        let fake = Arc::new(fake);

        let ticket = store.ticket("chat-1", "workspace-1", "page-1");
        let doc = canvas(vec![app("a")]);
        let store_bg = store.clone();
        let api_bg = Arc::clone(&api);
        let fake_bg = Arc::clone(&fake);

        let handle = std::thread::spawn(move || {
            store_bg.run(
                &ticket,
                &doc,
                ConsistencyFrameScope::Page,
                |_| None,
                api_bg.as_ref(),
                fake_bg.as_ref(),
                true,
                1000,
            )
        });

        entered.wait();
        make_stale(&store);
        release.wait();

        let res = handle.join().unwrap();
        assert_eq!(res, None, "{name}");
        assert!(api.checked.lock().unwrap().is_empty(), "{name}: no event");
        assert_eq!(store.results_for("chat-1", "page-1", None), None, "{name}: no results");
    }
}

/// ts: the ticket is taken before the first await
#[test]
fn the_ticket_is_taken_before_the_first_await() {
    let store = ConsistencyCheckStore::new();
    let api = FakeApi::new(design_md_reply());
    let fake = FakeRequester::new();
    let ticket = store.ticket("chat-1", "workspace-1", "page-1");
    // Synchronously invalidated right after the ticket is issued.
    store.invalidate("chat-1");
    let res =
        store.run(&ticket, &canvas(vec![app("a")]), ConsistencyFrameScope::Page, |_| None, &api, &fake, true, 1000);
    assert_eq!(res, None);
    assert!(api.checked.lock().unwrap().is_empty());
}

/// ts: a completed person check calls driftChecked once with the count; one Aiden or the inspector started doesn't
#[test]
fn a_completed_person_check_calls_drift_checked_once_with_count_aiden_check_doesnt() {
    let store = ConsistencyCheckStore::new();
    let api = FakeApi::new(design_md_reply());
    let fake = FakeRequester::new();
    let mut b = app("b");
    b.x = 400.0;
    let doc = canvas(vec![app("a"), b]);

    let ticket = store.ticket("chat-1", "w", "page-1");
    let results =
        store.run(&ticket, &doc, ConsistencyFrameScope::Page, |_| None, &api, &fake, true, 1000).expect("results");
    assert_eq!(results.groups.len(), 1);
    assert_eq!(results.groups[0].count, 4);
    let drift_tuples: Vec<(&str, &str, &str)> =
        results.drifts.iter().map(|d| (d.token.as_str(), d.css_var.as_str(), d.design_md_path.as_str())).collect();
    assert_eq!(drift_tuples, vec![("colors.primary", "--color-primary", "web/DESIGN.md")]);
    assert_eq!(*api.checked.lock().unwrap(), vec![2]);

    let ticket2 = store.ticket("chat-1", "w", "page-1");
    let _ = store.run(&ticket2, &doc, ConsistencyFrameScope::Ids(&["a"]), |_| None, &api, &fake, false, 1000);
    assert_eq!(*api.checked.lock().unwrap(), vec![2]);
}

/// ts: a frame that doesn't answer scan within 3 s is listed as no reply
#[test]
fn a_frame_that_doesnt_answer_scan_within_3_s_is_listed_as_no_reply() {
    let store = ConsistencyCheckStore::new();
    let api = FakeApi::new(design_md_reply());
    let mut fake = FakeRequester::new();
    fake.silent.insert("quiet".into());
    let mut quiet = app("quiet");
    quiet.x = 400.0;
    let doc = canvas(vec![app("a"), quiet]);

    let ticket = store.ticket("chat-1", "w", "page-1");
    let results =
        store.run(&ticket, &doc, ConsistencyFrameScope::Page, |_| None, &api, &fake, false, 1000).expect("results");
    assert_eq!(results.checked, 1);
    assert_eq!(results.skipped.len(), 1);
    assert_eq!(results.skipped[0].frame_id, "quiet");
    assert_eq!(results.skipped[0].title, "quiet");
    assert_eq!(results.skipped[0].reason, SkippedReason::NoReply);
}

/// ts: frames, app roots and routes come from the document even when the page reports others
#[test]
fn frames_app_roots_and_routes_come_from_the_document_even_when_the_page_reports_others() {
    let store = ConsistencyCheckStore::new();
    let api = FakeApi::new(design_md_reply());
    let fake = FakeRequester::new();
    let mut a = app("a");
    a.route = Some("/pricing".into());
    let doc = canvas(vec![a]);

    let ticket = store.ticket("chat-1", "w", "page-1");
    let results = store
        .run(&ticket, &doc, ConsistencyFrameScope::Ids(&["a"]), |_| None, &api, &fake, false, 1000)
        .expect("results");
    let group = &results.groups[0];
    assert_eq!(group.app_root, "web");
    let examples: Vec<(&str, &str)> = group.examples.iter().map(|e| (e.frame_id.as_str(), e.route.as_str())).collect();
    assert_eq!(examples, vec![("a", "/pricing")]);
}

/// ts: a frame whose page has no CSS variables doesn't hide another frame's: the variables still make the scale
#[test]
fn a_frame_whose_page_has_no_css_variables_doesnt_hide_another_frames() {
    let store = ConsistencyCheckStore::new();
    let mut home = app("home");
    home.y = 0.0;
    let mut tokens = app("tokens");
    tokens.y = 400.0;
    let doc = canvas(vec![home, tokens]);

    let api = FakeApi::new(no_design_md());
    let mut fake = FakeRequester::new();
    fake.vars_fn = Box::new(|frame_id| {
        if frame_id == "tokens" {
            vec![AppCssVar { name: "--spacing-md".into(), value: "16px".into() }]
        } else {
            vec![]
        }
    });
    fake.groups_fn = Box::new(|_| {
        vec![ScanGroup {
            property: ScanProperty::Padding,
            value: "13px".into(),
            count: 3,
            examples: vec![default_example()],
        }]
    });

    let ticket = store.ticket("chat-1", "workspace-1", "page-1");
    let results =
        store.run(&ticket, &doc, ConsistencyFrameScope::Page, |_| None, &api, &fake, false, 1000).expect("results");
    let padding = results
        .groups
        .iter()
        .find(|g| g.property == ScanProperty::Padding && g.value == "13px")
        .expect("padding group");
    assert_eq!(padding.source, TokenSource::CssVars);
    assert_eq!(padding.nearest.as_ref().map(|n| n.name.as_str()), Some("--spacing-md"));
    assert_eq!(padding.count, 6);
}

/// ts: a light and a dark frame of one app are each judged against their own scheme's variables
#[test]
fn a_light_and_a_dark_frame_of_one_app_are_each_judged_against_their_own_schemes_variables() {
    let store = ConsistencyCheckStore::new();
    let mut light = app("light");
    light.y = 0.0;
    let mut dark = app("dark");
    dark.y = 400.0;
    dark.color_scheme = Some(DesignColorScheme::Dark);
    let doc = canvas(vec![light, dark]);

    let api = FakeApi::new(no_design_md());
    let mut fake = FakeRequester::new();
    fake.vars_fn = Box::new(|frame_id| {
        let ink = if frame_id == "dark" { "#f5f5f5" } else { "#1b1c1e" };
        vec![AppCssVar { name: "--color-primary".into(), value: ink.into() }]
    });
    fake.groups_fn = Box::new(|frame_id| {
        let ink = if frame_id == "dark" { "#f5f5f5" } else { "#1b1c1e" };
        vec![ScanGroup {
            property: ScanProperty::Color,
            value: ink.into(),
            count: 4,
            examples: vec![default_example()],
        }]
    });

    let ticket = store.ticket("chat-1", "workspace-1", "page-1");
    let results =
        store.run(&ticket, &doc, ConsistencyFrameScope::Page, |_| None, &api, &fake, false, 1000).expect("results");
    assert!(results.groups.is_empty());
}

/// ts: a route whose page has no variables doesn't count DESIGN.md's tokens as unused when another route uses them
#[test]
fn a_route_whose_page_has_no_variables_doesnt_count_design_md_tokens_as_unused() {
    let store = ConsistencyCheckStore::new();
    let mut home = app("home");
    home.y = 0.0;
    let mut tokens = app("tokens");
    tokens.y = 400.0;
    let doc = canvas(vec![home, tokens]);

    let api = FakeApi::new(design_md_reply());
    let mut fake = FakeRequester::new();
    fake.vars_fn = Box::new(|frame_id| {
        if frame_id == "tokens" {
            vec![
                AppCssVar { name: "--color-primary".into(), value: "#1a1c1e".into() },
                AppCssVar { name: "--spacing-md".into(), value: "16px".into() },
            ]
        } else {
            vec![]
        }
    });

    let ticket = store.ticket("chat-1", "workspace-1", "page-1");
    let results =
        store.run(&ticket, &doc, ConsistencyFrameScope::Page, |_| None, &api, &fake, false, 1000).expect("results");
    assert_eq!(results.not_as_variables, 0);
    assert!(results.drifts.is_empty());
}

/// ts: 5a (S282): tokens used as variables on different routes are all used; only a token no route defines counts as not a variable
#[test]
fn tokens_used_as_variables_on_different_routes_are_all_used() {
    let store = ConsistencyCheckStore::new();
    let mut home = app("home");
    home.y = 0.0;
    let mut tokens = app("tokens");
    tokens.y = 400.0;
    let doc = canvas(vec![home, tokens]);

    let mut reply = design_md_reply();
    if let DesignSystemReply::Ok { ref mut tokens, .. } = reply {
        tokens.push(DesignMdTokenWire {
            path: "colors.secondary".into(),
            kind: "color".into(),
            value: "#6C7278".into(),
            parts: None,
        });
    }
    let api = FakeApi::new(reply);
    let mut fake = FakeRequester::new();
    fake.vars_fn = Box::new(|frame_id| {
        if frame_id == "home" {
            vec![AppCssVar { name: "--color-primary".into(), value: "#1a1c1e".into() }]
        } else {
            vec![AppCssVar { name: "--spacing-md".into(), value: "16px".into() }]
        }
    });

    let ticket = store.ticket("chat-1", "workspace-1", "page-1");
    let results =
        store.run(&ticket, &doc, ConsistencyFrameScope::Page, |_| None, &api, &fake, false, 1000).expect("results");
    assert_eq!(results.not_as_variables, 1);
}

/// ts: results belong to the workspace they were checked in: another workspace's page of the same id never shows them, and a move forgets them
#[test]
fn results_belong_to_the_workspace_they_were_checked_in() {
    let store = ConsistencyCheckStore::new();
    let api = FakeApi::new(design_md_reply());
    let fake = FakeRequester::new();

    let _ = store.note_workspace("chat-1", "workspace-1");
    let ticket = store.ticket("chat-1", "workspace-1", "page-1");
    let results = store
        .run(&ticket, &canvas(vec![app("a")]), ConsistencyFrameScope::Page, |_| None, &api, &fake, false, 1000)
        .expect("results");
    assert_eq!(store.results_for("chat-1", "page-1", Some("workspace-1")), Some(results.clone()));
    assert_eq!(store.results_for("chat-1", "page-1", Some("workspace-2")), None);

    let _ = store.note_workspace("chat-1", "workspace-1");
    assert_eq!(store.results_for("chat-1", "page-1", Some("workspace-1")), Some(results));

    assert!(store.note_workspace("chat-1", "workspace-2"));
    assert_eq!(store.results_for("chat-1", "page-1", None), None);
}

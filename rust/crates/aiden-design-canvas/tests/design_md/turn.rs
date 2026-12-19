//! port-of: main/services/design-canvas/design-md/turn.test.ts

use std::fs;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_design_canvas::design_md::lint_client::{
    DesignMdWorkerRequest, DesignMdWorkerResponse, LintFailureStatus, LintOutcome, RunDesignMdWorkerOptions,
};
use aiden_design_canvas::design_md::linter::{DesignMdExportFormat, DesignMdLintResult, DesignMdSummary};
use aiden_design_canvas::design_md::locate::{DesignAppRootsFn, DesignAppRootsResult, DesignMdSource, LocatedDesignMd};
use aiden_design_canvas::design_md::offers::DesignMdOffers;
use aiden_design_canvas::design_md::reader::{
    DesignMdContentState, DesignMdExportState, DesignMdReadOptions, DesignMdReader, DesignMdReaderDeps, DesignMdState,
    ReaderRunFn,
};
use aiden_design_canvas::design_md::status::design_md_offer_sentence;
use aiden_design_canvas::design_md::support::{
    AbortError, CancellationToken, DesignPromptMode, OfferLogOptions, design_mode_prompt_section,
};
use aiden_design_canvas::design_md::tool::{DesignSystemReader, DraftForFn};
use aiden_design_canvas::design_md::turn::{
    DESIGN_MODE_SECTION, DesignMdDraftedEvent, DesignMdOfferStore, DesignMdTurn, DesignMdTurnDeps, DraftReportFn,
    PlaceStylesFn, TurnLogFn, create_design_md_turn, with_design_mode_section,
};
use serde_json::{Value, json};
use tempfile::TempDir;

fn counting_run() -> ReaderRunFn {
    Arc::new(|req: DesignMdWorkerRequest, _opts: RunDesignMdWorkerOptions| {
        Box::pin(async move {
            let content = match req {
                DesignMdWorkerRequest::Lint { content } => content,
                DesignMdWorkerRequest::Export { content, .. } => content,
            };
            let warnings = content.lines().filter(|line| line.starts_with("warn")).count();
            let errors = content.lines().filter(|line| line.starts_with("error")).count();
            Ok(LintOutcome::Ok(DesignMdWorkerResponse::Lint(DesignMdLintResult {
                summary: DesignMdSummary { errors, warnings, infos: 0 },
                findings: Vec::new(),
                sections: vec!["Overview".to_owned()],
                omitted: Vec::new(),
                symbols: Vec::new(),
                components: Vec::new(),
                tailwind_config: Value::Null,
            })))
        })
    })
}

fn two_apps() -> DesignAppRootsFn {
    Arc::new(|_ws, _cfg, _sig| {
        Box::pin(async {
            Ok(DesignAppRootsResult { roots: vec!["apps/web".to_owned(), "apps/admin".to_owned()], more: 0 })
        })
    })
}

struct Setup {
    _ws_guard: TempDir,
    _ud_guard: TempDir,
    workspace: std::path::PathBuf,
    user_data: std::path::PathBuf,
}

fn monorepo() -> Setup {
    let ws_guard = TempDir::new().expect("ws tempdir");
    let ud_guard = TempDir::new().expect("ud tempdir");
    let workspace = ws_guard.path().to_path_buf();
    let user_data = ud_guard.path().to_path_buf();
    for app in ["apps/web", "apps/admin"] {
        fs::create_dir_all(workspace.join(app)).expect("mkdir");
    }
    fs::write(workspace.join("apps/web/DESIGN.md"), "---\nname: Web\n---\nwarn one\nwarn two\n")
        .expect("write DESIGN.md");
    Setup { _ws_guard: ws_guard, _ud_guard: ud_guard, workspace, user_data }
}

fn three_apps() -> (Setup, DesignAppRootsFn) {
    let setup = monorepo();
    fs::create_dir_all(setup.workspace.join("apps/docs")).expect("mkdir docs");
    let roots: DesignAppRootsFn = Arc::new(|_ws, _cfg, _sig| {
        Box::pin(async {
            Ok(DesignAppRootsResult {
                roots: vec!["apps/web".to_owned(), "apps/admin".to_owned(), "apps/docs".to_owned()],
                more: 0,
            })
        })
    });
    (setup, roots)
}

fn offers_for(user_data: &Path) -> Arc<DesignMdOffers> {
    let path = user_data.join("design-md-offers.json");
    Arc::new(DesignMdOffers::new(OfferLogOptions::for_file(&path)))
}

#[derive(Default)]
struct TurnOpts {
    offerable: Option<bool>,
    ask_offered: Option<bool>,
    reader_run: Option<ReaderRunFn>,
    report: Option<DraftReportFn>,
    log: Option<TurnLogFn>,
    offers: Option<Arc<DesignMdOffers>>,
    app_roots: Option<DesignAppRootsFn>,
    budget_ms: Option<u64>,
    place_styles: Option<PlaceStylesFn>,
}

fn turn_for(setup: &Setup, opts: TurnOpts) -> (Arc<DesignMdOffers>, DesignMdTurn) {
    let offers = opts.offers.unwrap_or_else(|| offers_for(&setup.user_data));
    let reader = Arc::new(DesignMdReader::new(DesignMdReaderDeps {
        run: Some(opts.reader_run.unwrap_or_else(counting_run)),
        ..Default::default()
    }));
    let draft_for: DraftForFn = Arc::new(|_ws, _app_root, _sig, _live| {
        Box::pin(async { Ok("---\nname: Draft\n---\n## Overview\n".to_owned()) })
    });
    let turn = create_design_md_turn(DesignMdTurnDeps {
        workspace_root: setup.workspace.clone(),
        reader,
        offers: Arc::clone(&offers) as Arc<dyn DesignMdOfferStore>,
        app_roots: opts.app_roots.unwrap_or_else(two_apps),
        config: None,
        still_available: None,
        offerable: opts.offerable.unwrap_or(true),
        ask_offered: opts.ask_offered.unwrap_or(true),
        report: opts.report,
        log: opts.log,
        draft_for: Some(draft_for),
        live_tokens: None,
        place_styles: opts.place_styles,
        budget_ms: opts.budget_ms,
    });
    (offers, turn)
}

async fn call_tool(turn: &DesignMdTurn, args: Value) -> Value {
    let out = turn.tool.execute("call-1", &args, None).await.expect("tool execute");
    let first_line = out.content[0].text.lines().next().expect("non-empty text");
    serde_json::from_str(first_line).expect("json first line")
}

fn write_draft(workspace: &Path, app_root: &str) {
    fs::write(workspace.join(app_root).join("DESIGN.md"), "---\nname: Drafted\n---\n").expect("write drafted");
}

fn section_of(messages: &[Value]) -> Option<&str> {
    messages.last()?.get("sections")?.get(DESIGN_MODE_SECTION)?.as_str()
}

/// ts: the status sentence describes each root, and offers a draft for the first missing one
#[tokio::test]
async fn status_sentence_describes_roots_and_offers_first_missing() {
    let setup = monorepo();
    let (offers, turn) = turn_for(&setup, TurnOpts::default());
    let sentence = turn.status_sentence(None).await;
    assert!(
        sentence
            .starts_with("DESIGN.md: \"apps/web/DESIGN.md\" (0 errors, 2 warnings); No DESIGN.md for \"apps/admin\"."),
        "got: {sentence}"
    );
    assert!(
        sentence.ends_with(&design_md_offer_sentence("apps/admin")),
        "the offer names the first app without one: {sentence}"
    );
    let (_offers2, later) = turn_for(&setup, TurnOpts { offers: Some(offers), ..Default::default() });
    assert!(
        !later.status_sentence(None).await.contains("ask_user_question"),
        "an offer claimed this run isn't made twice"
    );
}

/// ts: the sentence is there but the offer isn't when the chat can't write
#[tokio::test]
async fn sentence_without_offer_when_not_offerable() {
    let setup = monorepo();
    let (_offers, turn) = turn_for(&setup, TurnOpts { offerable: Some(false), ..Default::default() });
    assert_eq!(
        turn.status_sentence(None).await,
        "DESIGN.md: \"apps/web/DESIGN.md\" (0 errors, 2 warnings); No DESIGN.md for \"apps/admin\"."
    );
}

/// ts: the offer isn't made when ask_user_question isn't offered
#[tokio::test]
async fn offer_omitted_when_ask_not_offered() {
    let setup = monorepo();
    let (offers, turn) = turn_for(&setup, TurnOpts { ask_offered: Some(false), ..Default::default() });
    assert!(!turn.status_sentence(None).await.contains("ask_user_question"));
    let offered = offers.offer_for(&setup.workspace, "apps/admin").await;
    assert_eq!(offered.map(|o| o.sentence), Some(design_md_offer_sentence("apps/admin")), "nothing was claimed");
}

/// ts: settle(true) logs the offer; settle(false) leaves it for a later turn
#[tokio::test]
async fn settle_logs_or_releases_offer() {
    let setup = monorepo();
    let offers = offers_for(&setup.user_data);
    let (_, first) = turn_for(&setup, TurnOpts { offers: Some(Arc::clone(&offers)), ..Default::default() });
    assert!(first.status_sentence(None).await.contains("ask_user_question"));
    first.settle(false).await;

    let (_, second) = turn_for(&setup, TurnOpts { offers: Some(offers), ..Default::default() });
    assert!(second.status_sentence(None).await.contains("ask_user_question"), "a failed turn's offer comes back");
    second.settle(true).await;

    let restarted = offers_for(&setup.user_data);
    let (_, third) = turn_for(&setup, TurnOpts { offers: Some(restarted), ..Default::default() });
    assert!(!third.status_sentence(None).await.contains("ask_user_question"), "logged across a restart");
}

/// ts: a draft whose target exists at a delivered turn's end sends design_md_drafted once
#[tokio::test]
async fn delivered_draft_sends_analytics_once() {
    let setup = monorepo();
    let events: Arc<Mutex<Vec<(String, DesignMdDraftedEvent)>>> = Arc::new(Mutex::new(Vec::new()));
    let ev_ref = Arc::clone(&events);
    let report: DraftReportFn = Arc::new(move |event, props| {
        ev_ref.lock().expect("lock").push((event.to_owned(), props));
    });

    let (_, turn) = turn_for(&setup, TurnOpts { report: Some(Arc::clone(&report)), ..Default::default() });
    let res = call_tool(&turn, json!({ "action": "draft", "appRoot": "apps/admin" })).await;
    assert_eq!(res["status"], "drafted");
    fs::write(setup.workspace.join("apps/admin/DESIGN.md"), "---\nname: Admin\n---\n").expect("write");
    turn.settle(true).await;
    turn.settle(true).await;
    assert_eq!(
        *events.lock().expect("lock"),
        vec![("design_md_drafted".to_owned(), DesignMdDraftedEvent { source: "app" })]
    );

    let unwritten = monorepo();
    let (_, missing) = turn_for(&unwritten, TurnOpts { report: Some(Arc::clone(&report)), ..Default::default() });
    call_tool(&missing, json!({ "action": "draft", "appRoot": "apps/admin" })).await;
    missing.settle(true).await;
    assert_eq!(events.lock().expect("lock").len(), 1, "a draft that was never written sends nothing");

    let stopped = monorepo();
    let (_, failed) = turn_for(&stopped, TurnOpts { report: Some(report), ..Default::default() });
    call_tool(&failed, json!({ "action": "draft", "appRoot": "apps/admin" })).await;
    fs::write(stopped.workspace.join("apps/admin/DESIGN.md"), "---\nname: Admin\n---\n").expect("write");
    failed.settle(false).await;
    assert_eq!(events.lock().expect("lock").len(), 1, "an undelivered turn sends nothing");
}

/// ts: a delivered turn whose draft target now exists places one Styles frame for its app root
#[tokio::test]
async fn delivered_draft_places_one_styles_frame() {
    let (setup, roots) = three_apps();
    let placed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let placed_ref = Arc::clone(&placed);
    let place_styles: PlaceStylesFn = Arc::new(move |app_root| {
        let placed_ref = Arc::clone(&placed_ref);
        Box::pin(async move {
            placed_ref.lock().expect("lock").push(app_root);
            Ok(())
        })
    });
    let (_, turn) =
        turn_for(&setup, TurnOpts { app_roots: Some(roots), place_styles: Some(place_styles), ..Default::default() });
    assert_eq!(call_tool(&turn, json!({ "action": "draft", "appRoot": "apps/admin" })).await["status"], "drafted");
    assert!(placed.lock().expect("lock").is_empty(), "nothing is placed while the turn runs");
    write_draft(&setup.workspace, "apps/admin");
    turn.settle(true).await;
    assert_eq!(*placed.lock().expect("lock"), vec!["apps/admin".to_owned()]);
    turn.settle(true).await;
    assert_eq!(*placed.lock().expect("lock"), vec!["apps/admin".to_owned()], "a second settle places nothing more");
}

/// ts: two written drafts in one turn place one frame
#[tokio::test]
async fn two_written_drafts_place_one_frame() {
    let (setup, roots) = three_apps();
    let placed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let p = Arc::clone(&placed);
    let e = Arc::clone(&events);
    let (_, turn) = turn_for(
        &setup,
        TurnOpts {
            app_roots: Some(roots),
            report: Some(Arc::new(move |event, _| e.lock().expect("lock").push(event.to_owned()))),
            place_styles: Some(Arc::new(move |app_root| {
                let p = Arc::clone(&p);
                Box::pin(async move {
                    p.lock().expect("lock").push(app_root);
                    Ok(())
                })
            })),
            ..Default::default()
        },
    );
    call_tool(&turn, json!({ "action": "draft", "appRoot": "apps/admin" })).await;
    call_tool(&turn, json!({ "action": "draft", "appRoot": "apps/docs" })).await;
    write_draft(&setup.workspace, "apps/admin");
    write_draft(&setup.workspace, "apps/docs");
    turn.settle(true).await;
    assert_eq!(*placed.lock().expect("lock"), vec!["apps/admin".to_owned()], "the first written target's app");
    assert_eq!(
        *events.lock().expect("lock"),
        vec!["design_md_drafted".to_owned(), "design_md_drafted".to_owned()],
        "both drafts are still counted"
    );
}

/// ts: a first draft that wasn't written and a second that was place the second's frame
#[tokio::test]
async fn second_written_draft_places_second_frame() {
    let (setup, roots) = three_apps();
    let placed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let p = Arc::clone(&placed);
    let (_, turn) = turn_for(
        &setup,
        TurnOpts {
            app_roots: Some(roots),
            place_styles: Some(Arc::new(move |app_root| {
                let p = Arc::clone(&p);
                Box::pin(async move {
                    p.lock().expect("lock").push(app_root);
                    Ok(())
                })
            })),
            ..Default::default()
        },
    );
    call_tool(&turn, json!({ "action": "draft", "appRoot": "apps/admin" })).await;
    call_tool(&turn, json!({ "action": "draft", "appRoot": "apps/docs" })).await;
    write_draft(&setup.workspace, "apps/docs");
    turn.settle(true).await;
    assert_eq!(*placed.lock().expect("lock"), vec!["apps/docs".to_owned()]);
}

/// ts: an undelivered turn, a target that wasn't written, or no placeStyles dependency places nothing
#[tokio::test]
async fn undelivered_unwritten_or_missing_place_styles_places_nothing() {
    let placed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let p = Arc::clone(&placed);
    let place_styles: PlaceStylesFn = Arc::new(move |app_root| {
        let p = Arc::clone(&p);
        Box::pin(async move {
            p.lock().expect("lock").push(app_root);
            Ok(())
        })
    });

    let (stopped, roots) = three_apps();
    let (_, failed) = turn_for(
        &stopped,
        TurnOpts { app_roots: Some(roots), place_styles: Some(Arc::clone(&place_styles)), ..Default::default() },
    );
    call_tool(&failed, json!({ "action": "draft", "appRoot": "apps/admin" })).await;
    write_draft(&stopped.workspace, "apps/admin");
    failed.settle(false).await;
    assert!(placed.lock().expect("lock").is_empty(), "an undelivered turn");

    let (unwritten, roots) = three_apps();
    let (_, missing) = turn_for(
        &unwritten,
        TurnOpts { app_roots: Some(roots), place_styles: Some(place_styles), ..Default::default() },
    );
    call_tool(&missing, json!({ "action": "draft", "appRoot": "apps/admin" })).await;
    missing.settle(true).await;
    assert!(placed.lock().expect("lock").is_empty(), "a draft that was never written");

    let (bare, roots) = three_apps();
    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let e = Arc::clone(&events);
    let (_, without) = turn_for(
        &bare,
        TurnOpts {
            app_roots: Some(roots),
            report: Some(Arc::new(move |event, _| e.lock().expect("lock").push(event.to_owned()))),
            ..Default::default()
        },
    );
    call_tool(&without, json!({ "action": "draft", "appRoot": "apps/admin" })).await;
    write_draft(&bare.workspace, "apps/admin");
    without.settle(true).await;
    assert!(placed.lock().expect("lock").is_empty());
    assert_eq!(
        *events.lock().expect("lock"),
        vec!["design_md_drafted".to_owned()],
        "without placeStyles the draft is still counted"
    );
}

/// ts: a placement that throws leaves the drafted file, still reports design_md_drafted for every written target, and still settles the offers
#[tokio::test]
async fn throwing_placement_keeps_file_reports_and_settles_offers() {
    let (setup, roots) = three_apps();
    let offers = offers_for(&setup.user_data);
    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let logged: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let tried: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let e = Arc::clone(&events);
    let l = Arc::clone(&logged);
    let t = Arc::clone(&tried);
    let (_, turn) = turn_for(
        &setup,
        TurnOpts {
            offers: Some(offers),
            app_roots: Some(roots),
            report: Some(Arc::new(move |event, _| e.lock().expect("lock").push(event.to_owned()))),
            log: Some(Arc::new(move |msg, _| l.lock().expect("lock").push(msg.to_owned()))),
            place_styles: Some(Arc::new(move |app_root| {
                let t = Arc::clone(&t);
                Box::pin(async move {
                    t.lock().expect("lock").push(app_root);
                    Err("canvas gone".to_owned())
                })
            })),
            ..Default::default()
        },
    );
    assert!(
        turn.status_sentence(None).await.ends_with(&design_md_offer_sentence("apps/admin")),
        "the turn made an offer"
    );
    call_tool(&turn, json!({ "action": "draft", "appRoot": "apps/admin" })).await;
    call_tool(&turn, json!({ "action": "draft", "appRoot": "apps/docs" })).await;
    write_draft(&setup.workspace, "apps/admin");
    write_draft(&setup.workspace, "apps/docs");
    turn.settle(true).await;

    assert_eq!(
        *tried.lock().expect("lock"),
        vec!["apps/admin".to_owned()],
        "one attempt, for the first written target"
    );
    assert_eq!(*events.lock().expect("lock"), vec!["design_md_drafted".to_owned(), "design_md_drafted".to_owned()]);
    assert_eq!(logged.lock().expect("lock").len(), 1, "the failure is logged");
    let content = fs::read_to_string(setup.workspace.join("apps/admin/DESIGN.md")).expect("read");
    assert!(content.contains("Drafted"), "the drafted file stays");
    let restarted = offers_for(&setup.user_data);
    assert!(restarted.offer_for(&setup.workspace, "apps/admin").await.is_none(), "the delivered offer was logged");
}

/// ts: two chats in one workspace settle only their own offers
#[tokio::test]
async fn two_chats_settle_only_their_own_offers() {
    let setup = monorepo();
    fs::create_dir_all(setup.workspace.join("apps/docs")).expect("mkdir docs");
    let offers = offers_for(&setup.user_data);
    let roots: DesignAppRootsFn = Arc::new(|_ws, _cfg, _sig| {
        Box::pin(async {
            Ok(DesignAppRootsResult {
                roots: vec!["apps/web".to_owned(), "apps/admin".to_owned(), "apps/docs".to_owned()],
                more: 0,
            })
        })
    });
    let (_, first) = turn_for(
        &setup,
        TurnOpts { offers: Some(Arc::clone(&offers)), app_roots: Some(Arc::clone(&roots)), ..Default::default() },
    );
    let (_, second) = turn_for(
        &setup,
        TurnOpts { offers: Some(Arc::clone(&offers)), app_roots: Some(Arc::clone(&roots)), ..Default::default() },
    );
    assert!(first.status_sentence(None).await.ends_with(&design_md_offer_sentence("apps/admin")));
    assert!(
        second.status_sentence(None).await.ends_with(&design_md_offer_sentence("apps/docs")),
        "the next missing app is offered"
    );
    second.settle(true).await;
    first.settle(false).await;

    let (_, later) = turn_for(&setup, TurnOpts { offers: Some(offers), app_roots: Some(roots), ..Default::default() });
    assert!(
        later.status_sentence(None).await.ends_with(&design_md_offer_sentence("apps/admin")),
        "the failed chat's offer comes back"
    );
    later.settle(false).await;

    let restarted = offers_for(&setup.user_data);
    assert!(restarted.offer_for(&setup.workspace, "apps/docs").await.is_none(), "the delivered offer was logged");
}

/// ts: with no offer left for the first missing app, the next missing one is offered
#[tokio::test]
async fn next_missing_app_offered_when_first_spent() {
    let setup = monorepo();
    fs::create_dir_all(setup.workspace.join("apps/docs")).expect("mkdir docs");
    let offers = offers_for(&setup.user_data);
    let made = offers.offer_for(&setup.workspace, "apps/admin").await.expect("offer");
    offers.settle(&made.key, true).await;
    let roots: DesignAppRootsFn = Arc::new(|_ws, _cfg, _sig| {
        Box::pin(async {
            Ok(DesignAppRootsResult {
                roots: vec!["apps/admin".to_owned(), "apps/web".to_owned(), "apps/docs".to_owned()],
                more: 0,
            })
        })
    });
    let (_, turn) = turn_for(&setup, TurnOpts { offers: Some(offers), app_roots: Some(roots), ..Default::default() });
    let sentence = turn.status_sentence(None).await;
    assert!(sentence.ends_with(&design_md_offer_sentence("apps/docs")), "got: {sentence}");
}

struct StuckReader {
    aborted: Arc<AtomicBool>,
}

impl DesignSystemReader for StuckReader {
    fn read<'a>(
        &'a self,
        _workspace_root: &'a Path,
        _located: &'a LocatedDesignMd,
        options: DesignMdReadOptions,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdState, AbortError>> + Send + 'a>> {
        let aborted = Arc::clone(&self.aborted);
        Box::pin(async move {
            if let Some(sig) = options.signal {
                sig.cancelled().await;
                aborted.store(true, Ordering::SeqCst);
                return Err(AbortError::new("stopped"));
            }
            std::future::pending().await
        })
    }

    fn lint_content<'a>(
        &'a self,
        _content: &'a str,
        _signal: Option<CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdContentState, AbortError>> + Send + 'a>> {
        Box::pin(async { Ok(DesignMdContentState::Failed { status: LintFailureStatus::Busy }) })
    }

    fn export<'a>(
        &'a self,
        _workspace_root: &'a Path,
        _located: &'a LocatedDesignMd,
        _format: DesignMdExportFormat,
        _signal: Option<&'a CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdExportState, AbortError>> + Send + 'a>> {
        Box::pin(async {
            Ok(DesignMdExportState::Failed {
                path: "x".to_owned(),
                source: DesignMdSource::App,
                status: LintFailureStatus::Busy,
            })
        })
    }
}

/// ts: roots are read together, and a sentence that takes over its budget is empty
#[tokio::test]
async fn roots_read_together_and_over_budget_is_empty() {
    let setup = monorepo();
    let in_flight = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let logged: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let inf = Arc::clone(&in_flight);
    let m = Arc::clone(&most);
    let base_run = counting_run();
    let slow_run: ReaderRunFn = Arc::new(move |req, opts| {
        let inf = Arc::clone(&inf);
        let m = Arc::clone(&m);
        let base_run = Arc::clone(&base_run);
        Box::pin(async move {
            let cur = inf.fetch_add(1, Ordering::SeqCst) + 1;
            m.fetch_max(cur, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(40)).await;
            inf.fetch_sub(1, Ordering::SeqCst);
            base_run(req, opts).await
        })
    });

    fs::write(setup.workspace.join("apps/admin/DESIGN.md"), "---\nname: Admin\n---\n").expect("write");
    let (_, quick) = turn_for(&setup, TurnOpts { reader_run: Some(slow_run), ..Default::default() });
    assert!(quick.status_sentence(None).await.contains("\"apps/admin/DESIGN.md\""));
    assert_eq!(most.load(Ordering::SeqCst), 2, "both roots were linted at once");

    let aborted = Arc::new(AtomicBool::new(false));
    let l = Arc::clone(&logged);
    let stuck = create_design_md_turn(DesignMdTurnDeps {
        workspace_root: setup.workspace.clone(),
        reader: Arc::new(StuckReader { aborted: Arc::clone(&aborted) }),
        offers: offers_for(&setup.user_data),
        app_roots: two_apps(),
        config: None,
        still_available: None,
        offerable: true,
        ask_offered: true,
        report: None,
        log: Some(Arc::new(move |msg, _| l.lock().expect("lock").push(msg.to_owned()))),
        draft_for: None,
        live_tokens: None,
        place_styles: None,
        budget_ms: Some(50),
    });
    let res = tokio::time::timeout(Duration::from_secs(1), stuck.status_sentence(None))
        .await
        .expect("should finish well under 1s");
    assert_eq!(res, "");
    tokio::task::yield_now().await;
    assert!(aborted.load(Ordering::SeqCst), "the reads were stopped");
    assert_eq!(logged.lock().expect("lock").len(), 1);
}

/// ts: the canvas_read line is one sentence with the quoted path and counts
#[tokio::test]
async fn canvas_read_line_formats_quoted_path_and_counts() {
    let setup = monorepo();
    let (_, turn) = turn_for(&setup, TurnOpts::default());
    assert_eq!(
        turn.canvas_read_line(None).await,
        "DESIGN.md: \"apps/web/DESIGN.md\" (0 errors, 2 warnings); No DESIGN.md for \"apps/admin\"."
    );
}

struct FailingReader;

impl DesignSystemReader for FailingReader {
    fn read<'a>(
        &'a self,
        _workspace_root: &'a Path,
        _located: &'a LocatedDesignMd,
        _options: DesignMdReadOptions,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdState, AbortError>> + Send + 'a>> {
        Box::pin(async { Err(AbortError::new("disk gone")) })
    }

    fn lint_content<'a>(
        &'a self,
        _content: &'a str,
        _signal: Option<CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdContentState, AbortError>> + Send + 'a>> {
        Box::pin(async { Ok(DesignMdContentState::Failed { status: LintFailureStatus::Busy }) })
    }

    fn export<'a>(
        &'a self,
        _workspace_root: &'a Path,
        _located: &'a LocatedDesignMd,
        _format: DesignMdExportFormat,
        _signal: Option<&'a CancellationToken>,
    ) -> Pin<Box<dyn Future<Output = Result<DesignMdExportState, AbortError>> + Send + 'a>> {
        Box::pin(async {
            Ok(DesignMdExportState::Failed {
                path: "x".to_owned(),
                source: DesignMdSource::App,
                status: LintFailureStatus::Busy,
            })
        })
    }
}

/// ts: a reader failure leaves the sentence empty and is logged
#[tokio::test]
async fn reader_failure_leaves_sentence_empty_and_logged() {
    let setup = monorepo();
    let logged: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let l = Arc::clone(&logged);
    let turn = create_design_md_turn(DesignMdTurnDeps {
        workspace_root: setup.workspace.clone(),
        reader: Arc::new(FailingReader),
        offers: offers_for(&setup.user_data),
        app_roots: two_apps(),
        config: None,
        still_available: None,
        offerable: true,
        ask_offered: true,
        report: None,
        log: Some(Arc::new(move |msg, _| l.lock().expect("lock").push(msg.to_owned()))),
        draft_for: None,
        live_tokens: None,
        place_styles: None,
        budget_ms: None,
    });
    assert_eq!(turn.status_sentence(None).await, "");
    assert_eq!(turn.canvas_read_line(None).await, "");
    assert_eq!(logged.lock().expect("lock").len(), 2);
}

/// ts: withDesignModeSection appends when absent, keeps the exact array on match, and patches a change
#[test]
fn with_design_mode_section_appends_keeps_and_patches() {
    let user = json!({ "role": "user", "content": "hi", "timestamp": 1 });
    let (added, changed) = with_design_mode_section(&[user], "limited text", 2);
    assert!(changed);
    assert_eq!(added.len(), 2);
    assert_eq!(section_of(&added), Some("limited text"));

    let (same, changed_same) = with_design_mode_section(&added, "limited text", 3);
    assert!(!changed_same, "an unchanged section preserves the prompt cache");
    assert_eq!(same, added);

    let (patched, changed_patch) = with_design_mode_section(&added, "live text", 4);
    assert!(changed_patch);
    assert_eq!(patched.len(), 3, "a changed section appends the new text");
    assert_eq!(section_of(&patched), Some("live text"));

    let (same2, changed_same2) = with_design_mode_section(&patched, "live text", 5);
    assert!(!changed_same2, "the latest section counts");
    assert_eq!(same2, patched);
}

/// ts: a stored pre-launch v1 section upgrades once to limited or live, then stays unchanged
#[test]
fn stored_v1_section_upgrades_once_then_stays_unchanged() {
    let v1_text = "## Design mode is on\n- Screens and pages you design are workspace HTML files under design/.";
    let user = json!({ "role": "user", "content": "hi", "timestamp": 1 });
    let (stored_v1, _) = with_design_mode_section(&[user], v1_text, 2);
    for next_text in [
        design_mode_prompt_section(false, DesignPromptMode::Limited),
        design_mode_prompt_section(true, DesignPromptMode::Live),
    ] {
        let (upgraded, changed) = with_design_mode_section(&stored_v1, &next_text, 3);
        assert!(changed);
        assert_eq!(upgraded.len(), 3);
        assert_eq!(section_of(&upgraded), Some(next_text.as_str()));
        let (again, changed_again) = with_design_mode_section(&upgraded, &next_text, 4);
        assert!(!changed_again, "subsequent matching turns keep the same array");
        assert_eq!(again, upgraded);
    }
}

/// ts: withDesignModeSection transitions cleanly between limited, live, and + DESIGN.md bullet
#[test]
fn with_design_mode_section_transitions_cleanly() {
    let user = json!({ "role": "user", "content": "hi", "timestamp": 1 });
    let limited_text = design_mode_prompt_section(false, DesignPromptMode::Limited);
    let live_text = design_mode_prompt_section(false, DesignPromptMode::Live);
    let live_md_text = design_mode_prompt_section(true, DesignPromptMode::Live);

    let (limited, _) = with_design_mode_section(&[user], &limited_text, 2);
    let (live, _) = with_design_mode_section(&limited, &live_text, 3);
    assert_eq!(section_of(&live), Some(live_text.as_str()));

    let (live_with_md, _) = with_design_mode_section(&live, &live_md_text, 4);
    assert_eq!(section_of(&live_with_md), Some(live_md_text.as_str()));
    assert!(section_of(&live_with_md).expect("sec").contains("design_system"));

    let (back_to_limited, _) = with_design_mode_section(&live_with_md, &limited_text, 5);
    assert_eq!(section_of(&back_to_limited), Some(limited_text.as_str()));
    let back_sec = section_of(&back_to_limited).expect("sec");
    assert!(!back_sec.contains("design_app") && !back_sec.contains("design_system"));

    let (still_limited, changed) = with_design_mode_section(&back_to_limited, &limited_text, 6);
    assert!(!changed);
    assert_eq!(still_limited, back_to_limited);
}

#[tokio::test]
async fn d12_timeout_after_offer_claim_settles_offer_false_so_next_turn_can_claim() {
    let setup = monorepo();
    drop(std::fs::remove_file(setup.workspace.join("apps/web/DESIGN.md")));
    drop(std::fs::remove_file(setup.workspace.join("DESIGN.md")));
    let real_offers = offers_for(&setup.user_data);

    // Wrap real offers with a delay inside offer_for so the budget expires right while/after claiming!
    struct DelayedOfferStore {
        inner: Arc<DesignMdOffers>,
        delay_ms: u64,
    }
    impl aiden_design_canvas::design_md::turn::DesignMdOfferStore for DelayedOfferStore {
        fn offer_for<'a>(
            &'a self,
            workspace_root: &'a Path,
            app_root: &'a str,
        ) -> Pin<Box<dyn Future<Output = Option<aiden_design_canvas::design_md::offers::DesignMdOffer>> + Send + 'a>>
        {
            let inner = Arc::clone(&self.inner);
            let ws = workspace_root.to_path_buf();
            let app = app_root.to_owned();
            let delay = self.delay_ms;
            Box::pin(async move {
                let claimed = inner.offer_for(&ws, &app).await;
                tokio::time::sleep(Duration::from_millis(delay)).await;
                claimed
            })
        }

        fn settle<'a>(&'a self, key: &'a str, delivered: bool) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            let inner = Arc::clone(&self.inner);
            let k = key.to_owned();
            Box::pin(async move {
                inner.settle(&k, delivered).await;
            })
        }
    }

    let delayed = Arc::new(DelayedOfferStore { inner: Arc::clone(&real_offers), delay_ms: 80 });
    let turn1 = create_design_md_turn(DesignMdTurnDeps {
        workspace_root: setup.workspace.clone(),
        reader: Arc::new(DesignMdReader::default()),
        offers: delayed,
        app_roots: Arc::new(|_, _, _| {
            Box::pin(async { Ok(DesignAppRootsResult { roots: vec!["apps/web".to_owned()], more: 0 }) })
        }),
        config: None,
        still_available: None,
        offerable: true,
        ask_offered: true,
        report: None,
        log: None,
        draft_for: None,
        live_tokens: None,
        place_styles: None,
        budget_ms: Some(25),
    });

    // Budget expires before delayed offer_for returns, leaving compose finishing in the spawned task.
    let s1 = turn1.status_sentence(None).await;
    assert_eq!(s1, "");

    // Wait for the spawned task to finish and settle the late claimed key `false`.
    tokio::time::sleep(Duration::from_millis(120)).await;

    // A subsequent turn must still be able to claim the offer (not leaked!).
    let next = real_offers.offer_for(&setup.workspace, "apps/web").await;
    assert!(next.is_some(), "late claimed offer key must have been settled false after timeout");
}

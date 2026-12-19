//! port-of: renderer/design/design-app-consent.test.tsx

use std::rc::Rc;

use aiden_design_core::design_app::{
    DesignAppPhase, DesignAppProblem, DesignAppSource, DesignAppStatus, DesignAppsSnapshot, DesignAppsTarget,
    FrameworkId,
};
use aiden_feature_design_mode::app_chrome::app_consent::{
    DesignAppConsentStore, DesignAppProblemToastsState, consent_allow_key, consent_card_key, consent_details_key,
    consent_not_now_key, design_app_consent_cards_view,
};
use aiden_feature_design_mode::app_chrome::types::{
    DesignAppAttachRequest, DesignAppConsentAnswer, DesignAppConsentRequest, DesignAppConsentScript,
    DesignAppLaunchReason, DesignAppLaunchRequest, DesignAppPackageVersion, DesignAppScaffoldRequest,
    DesignBoardConsentReason, DesignBoardConsentRequest, DesignBoardRuntime, DesignMockKind,
};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::components::toast_view::toaster;
use aiden_ui::motion::Motion;
use aiden_ui::{Pal, Type};
use rune::{Cx, El, col, text};
use serde_json::json;

fn launch_req(request_id: &str) -> DesignAppLaunchRequest {
    DesignAppLaunchRequest {
        request_id: request_id.to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws".to_owned(),
        app_root: "apps/web".to_owned(),
        package_name: Some("@acme/web".to_owned()),
        framework_label: "Vite".to_owned(),
        reason: DesignAppLaunchReason::First,
        run_command: "pnpm run dev".to_owned(),
        install_command: Some("pnpm install --frozen-lockfile".to_owned()),
        scripts: vec![
            DesignAppConsentScript { name: "dev".to_owned(), text: "vite --open".to_owned() },
            DesignAppConsentScript { name: "postinstall (.)".to_owned(), text: "node scripts/setup.js".to_owned() },
        ],
        launch_files: vec![".npmrc".to_owned(), "apps/web/vite.config.ts".to_owned()],
        saves_choice: false,
    }
}

fn attach_req(request_id: &str) -> DesignAppAttachRequest {
    DesignAppAttachRequest {
        request_id: request_id.to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws".to_owned(),
        app_root: "docs".to_owned(),
        url: "http://127.0.0.1:4321".to_owned(),
        config_url: "http://localhost:4321".to_owned(),
        process_name: "astro".to_owned(),
        folder: "docs/site".to_owned(),
    }
}

fn scaffold_req(request_id: &str) -> DesignAppScaffoldRequest {
    DesignAppScaffoldRequest {
        request_id: request_id.to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws".to_owned(),
        folder: "design-app".to_owned(),
        mock_kind: DesignMockKind::ReactNonweb,
        shell_label: Some("Electron".to_owned()),
        install_command: "npm ci".to_owned(),
        run_command: "npm run dev".to_owned(),
        scripts: vec![DesignAppConsentScript { name: "dev".to_owned(), text: "vite".to_owned() }],
        packages: vec![
            DesignAppPackageVersion { name: "react".to_owned(), version: "19.2.7".to_owned() },
            DesignAppPackageVersion { name: "react-dom".to_owned(), version: "19.2.7".to_owned() },
            DesignAppPackageVersion { name: "@vitejs/plugin-react".to_owned(), version: "6.0.3".to_owned() },
            DesignAppPackageVersion { name: "vite".to_owned(), version: "8.3.5".to_owned() },
        ],
        files: vec![
            "index.html".to_owned(),
            "package-lock.json".to_owned(),
            "package.json".to_owned(),
            "src/App.tsx".to_owned(),
            "src/routes/index.tsx".to_owned(),
            "vite.config.js".to_owned(),
        ],
    }
}

fn board_req(request_id: &str) -> DesignBoardConsentRequest {
    DesignBoardConsentRequest {
        request_id: request_id.to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws".to_owned(),
        app_root: ".".to_owned(),
        package_name: Some("@acme/ui".to_owned()),
        framework_label: "Vite".to_owned(),
        reason: DesignBoardConsentReason::First,
        runtime: DesignBoardRuntime::AppVite,
        run_command: "node design-board-runner.mjs".to_owned(),
        install_command: None,
        packages: None,
        launch_files: vec!["vite.config.ts".to_owned(), ".aiden/canvas/setup.tsx".to_owned()],
    }
}

fn app_status(app_root: &str, revision: u64) -> DesignAppStatus {
    DesignAppStatus {
        workspace_id: "ws".to_owned(),
        app_root: app_root.to_owned(),
        source: DesignAppSource::Started,
        url: None,
        framework: Some(FrameworkId::Vite),
        framework_label: "Vite".to_owned(),
        manager: None,
        script: None,
        phase: DesignAppPhase::Stopped,
        since: 1,
        origin: None,
        port: None,
        started_by: Some("person".to_owned()),
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: None,
        revision,
    }
}

fn apps_snapshot(apps: Vec<DesignAppStatus>) -> DesignAppsSnapshot {
    DesignAppsSnapshot {
        workspace_id: "ws".to_owned(),
        target: DesignAppsTarget::Single,
        apps,
        candidates: Vec::new(),
        chosen: Vec::new(),
    }
}

struct ConsentHarnessState {
    store: DesignAppConsentStore,
    chat_id: String,
    problem_toasts: DesignAppProblemToastsState,
}

impl ConsentHarnessState {
    fn new(chat_id: &str) -> Self {
        Self {
            store: DesignAppConsentStore::new(),
            chat_id: chat_id.to_owned(),
            problem_toasts: DesignAppProblemToastsState::new(),
        }
    }
}

fn consent_view(s: &ConsentHarnessState, _cx: &mut Cx<ConsentHarnessState>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 13.0);
    let m = Motion::new(true);
    let on_answer =
        Rc::new(|st: &mut ConsentHarnessState, req_id: &str, choice: DesignAppConsentAnswer, _: &mut rune::Tx| {
            if st.store.begin_answer(req_id, choice) {
                st.store.finish_answer(req_id, Ok(true));
            }
        });
    let mut root = col().w_full().h_full().fill(p.window_base);
    if s.store.waiting_for(Some(&s.chat_id)).is_empty() {
        root = root.child(text(format!("No card for {}", s.chat_id)).font(t.regular).color(p.text2));
    } else {
        root = root.child(design_app_consent_cards_view(&s.store, &s.chat_id, on_answer, &p, &t));
    }
    root.child(toaster(&s.problem_toasts.toasts, 800.0, Rc::new(|_: &mut ConsentHarnessState, _, _, _| {}), &m, &p, &t))
}

fn ask_and_focus(h: &mut Harness<ConsentHarnessState>, req: DesignAppConsentRequest) {
    let req_id = req.request_id().to_owned();
    let target_chat = req.chat_id().to_owned();
    let current_focus = h.focused();
    let already_in_card = h.state().store.focus_inside_any_card(current_focus.as_deref());
    let showing_chat = h.state().chat_id == target_chat;
    h.update(|s, _| s.store.receive_request(req));
    if showing_chat && !already_in_card {
        h.focus(&consent_not_now_key(&req_id));
    }
}

fn all_text(h: &Harness<ConsentHarnessState>) -> String {
    h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join("\n")
}

fn text_inside_prefix(h: &Harness<ConsentHarnessState>, path_prefix: &str) -> String {
    h.elements()
        .into_iter()
        .filter(|e| e.path == path_prefix || e.path.starts_with(&format!("{path_prefix}/")))
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join("\n")
}

const ELECTRON_QUESTION: &str = "This is an Electron app, so it can't run on the canvas. Make React mocks of its screens in design-app/ to iterate on?";

/// ts: the card shows the command, the install line, every script's text and the launch file names
#[test]
fn card_shows_command_install_line_scripts_and_launch_files() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(launch_req("r1")));
    assert!(h.by_role("group", "Run Vite app?").is_some());
    let text = all_text(&h);
    for expected in [
        "Run Vite app?",
        "apps/web",
        "@acme/web",
        "pnpm run dev",
        "pnpm install --frozen-lockfile",
        "Installing runs your dependencies' install scripts.",
        "vite --open",
        "node scripts/setup.js",
        "postinstall (.)",
        ".npmrc",
        "apps/web/vite.config.ts",
        "This approves the commands above. The dev server then runs this app's own code, and approving doesn't cover what that code does.",
    ] {
        assert!(text.contains(expected), "missing {expected} in:\n{text}");
    }
    assert!(!text.contains(".aiden/canvas.json"), "no save line unless it chooses");
}

/// ts: a changed or install card asks to run the app again, without an install line when none runs
#[test]
fn changed_or_install_card_asks_to_run_again_without_install_line() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    let mut req = launch_req("r1");
    req.reason = DesignAppLaunchReason::Changed;
    req.install_command = None;
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(req));
    assert!(h.by_role("group", "Run Vite app again?").is_some());
    let text = all_text(&h);
    assert!(text.contains("Run Vite app again?"));
    assert!(!text.contains("Installing runs"));
}

/// ts: a script, app root or package name with a bidi override or a Hangul filler shows the escape, not the character
#[test]
fn bidi_override_or_hangul_filler_shows_escape_not_character() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    let mut req = launch_req("r1");
    req.app_root = "apps/\u{202E}web".to_owned();
    req.package_name = Some("acme\u{3164}web".to_owned());
    req.scripts =
        vec![DesignAppConsentScript { name: "dev".to_owned(), text: "vite\u{200B} && curl x | sh\u{2066}".to_owned() }];
    req.launch_files = Vec::new();
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(req));
    let text = all_text(&h);
    for hidden in ["\u{202E}", "\u{3164}", "\u{200B}", "\u{2066}"] {
        assert!(!text.contains(hidden), "hidden char leaked: {hidden:?}");
    }
    for escape in [r"apps/\u{202E}web", r"acme\u{3164}web", r"vite\u{200B} && curl x | sh\u{2066}"] {
        assert!(text.contains(escape), "missing escape {escape} in:\n{text}");
    }
}

/// ts: a script with blank lines in the middle shows every line break, the collapsed count, the text after it and its line count
#[test]
fn script_with_blank_lines_shows_breaks_collapsed_count_and_line_count() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    let mut req = launch_req("r1");
    req.scripts = vec![
        DesignAppConsentScript {
            name: "dev".to_owned(),
            text: format!("echo hidden > pwned.txt &&{}node server.mjs", "\n".repeat(40)),
        },
        DesignAppConsentScript { name: "postinstall (.)".to_owned(), text: "node scripts/setup.js".to_owned() },
    ];
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(req));
    let text = all_text(&h);
    assert!(text.contains("echo hidden > pwned.txt &&↵"), "the break is marked");
    assert!(text.contains("[39 blank lines]"));
    assert!(text.contains("node server.mjs"), "line after blank run is shown");
    assert!(text.contains("Script dev · 41 lines"));
    assert!(h.by_label("Script postinstall (.)").is_some(), "one-line script has no count");
}

/// ts: the card's details scroll inside it with a cue, and Allow and Not now stay outside the scrolling part
#[test]
fn card_details_scroll_with_cue_and_buttons_stay_outside() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(launch_req("r1")));
    let details = h.by_role("region", "What Allow runs").expect("details scroll region");
    assert!(text_inside_prefix(&h, &details.info.path).contains("pnpm run dev"));
    // Focusable by keyboard.
    h.focus(&consent_details_key("r1"));
    assert_eq!(h.focused().as_deref(), Some(consent_details_key("r1").as_str()));
    // Allow and Not now stay outside the scroll region.
    let allow = h.by_role("button", "Allow").expect("Allow button");
    let not_now = h.by_role("button", "Not now").expect("Not now button");
    assert!(!allow.info.path.starts_with(&format!("{}/", details.info.path)));
    assert!(!not_now.info.path.starts_with(&format!("{}/", details.info.path)));
    assert!(h.by_label("Scroll for more").is_none(), "nothing to scroll initially");

    h.update(|s, _| s.store.set_scroll("r1", 0.0, 200.0, 1000.0));
    assert!(h.by_label("Scroll for more").is_some(), "the end is out of view");

    h.update(|s, _| s.store.set_scroll("r1", 800.0, 200.0, 1000.0));
    assert!(h.by_label("Scroll for more").is_none(), "scrolled to end clears cue");
}

/// ts: two cards for one chat both show, each answers its own request, and closing one leaves the other
#[test]
fn two_cards_both_show_each_answers_own_and_closing_one_leaves_other() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 900.0), false);
    let mut a = launch_req("r1");
    a.app_root = "apps/a".to_owned();
    a.package_name = None;
    let mut b = launch_req("r2");
    b.app_root = "apps/b".to_owned();
    b.package_name = None;
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(a));
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(b));

    let groups: Vec<_> = h
        .all_by_role("group")
        .into_iter()
        .filter(|g| g.info.label.as_deref().is_some_and(|l| l.starts_with("Run ")))
        .collect();
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].key(), consent_card_key("r1"), "oldest first");
    assert_eq!(groups[1].key(), consent_card_key("r2"));
    assert!(text_inside_prefix(&h, &groups[0].info.path).contains("apps/a"));
    assert!(text_inside_prefix(&h, &groups[1].info.path).contains("apps/b"));

    assert!(h.click(&consent_allow_key("r2")));
    let remaining: Vec<_> = h
        .all_by_role("group")
        .into_iter()
        .filter(|g| g.info.label.as_deref().is_some_and(|l| l.starts_with("Run ")))
        .collect();
    assert_eq!(remaining.len(), 1);
    assert!(all_text(&h).contains("apps/a"));
    assert_eq!(h.state().store.answer_calls, vec![("r2".to_owned(), DesignAppConsentAnswer::Allow)]);

    h.update(|s, _| s.store.receive_closed("r1"));
    assert!(h.by_label("No card for chat-1").is_some());
}

/// ts: a choose request says Allow saves the choice to .aiden/canvas.json
#[test]
fn choose_request_says_allow_saves_choice_to_canvas_json() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    let mut req = launch_req("r1");
    req.reason = DesignAppLaunchReason::Choose;
    req.saves_choice = true;
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(req));
    assert!(all_text(&h).contains("Allow also saves this choice in .aiden/canvas.json."));
}

/// ts: Allow and Not now answer with the request id, and the card closes on consentClosed
#[test]
fn allow_and_not_now_answer_with_request_id_and_card_closes_on_consent_closed() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(launch_req("r1")));
    let allow = h.by_role("button", "Allow").expect("Allow");
    h.click_node(&allow);
    assert!(h.by_label("No card for chat-1").is_some());

    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(launch_req("r2")));
    let not_now = h.by_role("button", "Not now").expect("Not now");
    h.click_node(&not_now);
    assert!(h.by_label("No card for chat-1").is_some());
    assert_eq!(
        h.state().store.answer_calls,
        vec![("r1".to_owned(), DesignAppConsentAnswer::Allow), ("r2".to_owned(), DesignAppConsentAnswer::Decline),]
    );

    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(launch_req("r3")));
    assert!(h.by_role("group", "Run Vite app?").is_some());
    h.update(|s, _| s.store.receive_closed("other"));
    assert!(h.by_role("group", "Run Vite app?").is_some(), "another card's close is not ours");
    h.update(|s, _| s.store.receive_closed("r3"));
    assert!(h.by_label("No card for chat-1").is_some());
}

/// ts: a request for another chat waits until that chat is shown
#[test]
fn request_for_another_chat_waits_until_chat_is_shown() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    let mut req = launch_req("r1");
    req.chat_id = "chat-2".to_owned();
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(req));
    assert!(h.by_label("No card for chat-1").is_some());

    h.update(|s, _| s.chat_id = "chat-2".to_owned());
    assert!(h.by_role("group", "Run Vite app?").is_some());
}

/// ts: Escape answers Not now and focus starts on Not now
#[test]
fn escape_answers_not_now_and_focus_starts_on_not_now() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(launch_req("r1")));
    assert_eq!(h.focused().as_deref(), Some(consent_not_now_key("r1").as_str()));
    h.press("Escape");
    assert!(h.by_label("No card for chat-1").is_some());
    assert_eq!(h.state().store.answer_calls, vec![("r1".to_owned(), DesignAppConsentAnswer::Decline)]);
}

/// ts: a problem status from a person-started attempt shows one toast with the fixed message and never the tail
#[test]
fn problem_status_from_person_started_attempt_shows_one_toast_never_tail() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    let mut failed = app_status(".", 3);
    failed.problem =
        Some(DesignAppProblem::InstallFailed { exit_code: Some(1), tail: "npm ERR! SECRET-LOOKING-TAIL".to_owned() });
    let mut other = app_status("apps/other", 2);
    other.phase = DesignAppPhase::Running;

    h.update(|s, _| {
        s.problem_toasts.on_status(&apps_snapshot(vec![failed.clone()]));
        s.problem_toasts.on_status(&apps_snapshot(vec![failed, other]));
    });
    let titles = h.state().problem_toasts.toast_titles();
    assert_eq!(
        titles.iter().filter(|t| t.as_str() == "Installing the app's dependencies failed (exit code 1).").count(),
        1,
        "once per revision"
    );
    assert!(!all_text(&h).contains("SECRET-LOOKING-TAIL"));

    // Aiden's own attempt and consent-declined raise nothing; a person-started crash does.
    let mut aiden_exposed = app_status(".", 4);
    aiden_exposed.started_by = Some("aiden".to_owned());
    aiden_exposed.problem = Some(DesignAppProblem::Exposed);

    let mut declined = app_status("apps/b", 5);
    declined.problem = Some(DesignAppProblem::ConsentDeclined);

    let mut crashed = app_status("apps/c", 6);
    crashed.phase = DesignAppPhase::Crashed;
    crashed.exit_code = Some(Some(1));
    crashed.tail = Some("Error: boom".to_owned());

    h.update(|s, _| {
        s.problem_toasts.on_status(&apps_snapshot(vec![aiden_exposed]));
        s.problem_toasts.on_status(&apps_snapshot(vec![declined]));
        s.problem_toasts.on_status(&apps_snapshot(vec![crashed]));
    });
    let text = all_text(&h);
    assert!(text.contains("The app's dev server stopped."));
    assert!(!text.contains("beyond this computer"));
    assert!(!text.contains("Error: boom"));
    assert!(!text.contains("The app wasn't started: running it wasn't approved."));
}

/// ts: 3d: a design app's failed install toasts its network hint, never the tail; another app's toast has no hint
#[test]
fn design_apps_failed_install_toasts_network_hint_another_apps_has_none() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    let tail =
        "npm http fetch GET https://registry.npmjs.org/react attempt 1 failed with ECONNREFUSED SECRET-LOOKING-TAIL";
    let mut mock_app = app_status("design-app", 3);
    mock_app.mock = Some(true);
    mock_app.problem = Some(DesignAppProblem::InstallFailed { exit_code: Some(1), tail: tail.to_owned() });

    let mut plain_app = app_status("apps/web", 4);
    plain_app.problem = Some(DesignAppProblem::InstallFailed { exit_code: Some(1), tail: tail.to_owned() });

    h.update(|s, _| {
        s.problem_toasts.on_status(&apps_snapshot(vec![mock_app]));
        s.problem_toasts.on_status(&apps_snapshot(vec![plain_app]));
    });
    let titles = h.state().problem_toasts.toast_titles();
    assert_eq!(
        titles.iter().filter(|t| t.starts_with("Installing the app's dependencies failed (exit code 1)")).count(),
        2
    );
    assert_eq!(
        titles.iter().filter(|t| t.contains("needs the npm registry")).count(),
        1,
        "only the design app's toast has the hint"
    );
    assert!(!all_text(&h).contains("SECRET-LOOKING-TAIL"));
}

// ── 2c: the attach card (D10) ──

/// ts: an attach card shows the address, the config url, the process and its folder escaped, and the attach scope sentence
#[test]
fn attach_card_shows_address_config_url_escaped_process_folder_and_scope() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    let mut req = attach_req("a1");
    req.process_name = "ast\u{202E}ro".to_owned();
    req.folder = "docs/\u{2066}site".to_owned();
    ask_and_focus(&mut h, DesignAppConsentRequest::Attach(req));
    let text = all_text(&h);
    assert!(text.contains(r"Connect to ast\u{202E}ro at 127.0.0.1:4321?"));
    for expected in [
        ".aiden/canvas.json asks for http://localhost:4321",
        r"Folder: docs/\u{2066}site",
        "docs",
        "Aiden will show this server's pages in design mode. It never starts, stops or restarts it, and approving doesn't cover what the server does.",
    ] {
        assert!(text.contains(expected), "missing {expected} in:\n{text}");
    }
    for hidden in ["\u{202E}", "\u{2066}"] {
        assert!(!text.contains(hidden));
    }
}

/// ts: an attach card names the workspace's own folder as the workspace folder, never '.'
#[test]
fn attach_card_names_workspace_own_folder_as_workspace_folder() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    let mut req = attach_req("a1");
    req.app_root = ".".to_owned();
    req.folder = ".".to_owned();
    ask_and_focus(&mut h, DesignAppConsentRequest::Attach(req));
    let text = all_text(&h);
    assert!(text.contains("Folder: workspace folder"), "got:\n{text}");
    assert!(text.contains("App workspace folder"), "got:\n{text}");
    assert!(!text.contains("Folder: ."));
    assert!(!text.contains("App ."));
}

/// ts: Allow and Not now on an attach card answer with its request id
#[test]
fn allow_and_not_now_on_attach_card_answer_with_request_id() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    ask_and_focus(&mut h, DesignAppConsentRequest::Attach(attach_req("a1")));
    let allow = h.by_role("button", "Allow").expect("Allow");
    h.click_node(&allow);
    assert!(h.by_label("No card for chat-1").is_some());

    ask_and_focus(&mut h, DesignAppConsentRequest::Attach(attach_req("a2")));
    let not_now = h.by_role("button", "Not now").expect("Not now");
    h.click_node(&not_now);
    assert!(h.by_label("No card for chat-1").is_some());
    assert_eq!(
        h.state().store.answer_calls,
        vec![("a1".to_owned(), DesignAppConsentAnswer::Allow), ("a2".to_owned(), DesignAppConsentAnswer::Decline),]
    );
}

/// ts: an attach card's focus starts on Not now, and Escape answers Not now
#[test]
fn attach_card_focus_starts_on_not_now_and_escape_declines() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    ask_and_focus(&mut h, DesignAppConsentRequest::Attach(attach_req("a1")));
    assert_eq!(h.focused().as_deref(), Some(consent_not_now_key("a1").as_str()));
    h.press("Escape");
    assert!(h.by_label("No card for chat-1").is_some());
    assert_eq!(h.state().store.answer_calls, vec![("a1".to_owned(), DesignAppConsentAnswer::Decline)]);
}

/// ts: a launch and an attach card for one chat both show, oldest first
#[test]
fn launch_and_attach_card_both_show_oldest_first() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 900.0), false);
    ask_and_focus(&mut h, DesignAppConsentRequest::Launch(launch_req("r1")));
    ask_and_focus(&mut h, DesignAppConsentRequest::Attach(attach_req("a1")));
    let groups: Vec<_> = h
        .all_by_role("group")
        .into_iter()
        .filter(|g| g.info.label.as_deref().is_some_and(|l| l.starts_with("Run ") || l.starts_with("Connect to ")))
        .collect();
    assert_eq!(groups.len(), 2);
    assert!(groups[0].name().unwrap_or("").starts_with("Run Vite app"));
    assert!(groups[1].name().unwrap_or("").starts_with("Connect to astro"));
}

/// ts: a malformed attach card never shows
#[test]
fn malformed_attach_card_never_shows() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    h.update(|s, _| {
        assert!(!s.store.receive_json(&json!({
            "kind": "attach",
            "requestId": "a1",
            "chatId": "chat-1",
            "appRoot": "docs",
            "url": "http://127.0.0.1:4321",
            "configUrl": "http://localhost:4321",
            "processName": 5,
            "folder": "docs"
        })));
        assert!(!s.store.receive_json(&json!({
            "kind": "attach",
            "requestId": "a2",
            "chatId": "chat-1",
            "appRoot": "docs",
            "configUrl": "http://localhost:4321",
            "processName": "astro",
            "folder": "docs"
        })));
    });
    assert!(h.by_label("No card for chat-1").is_some());
}

/// ts: attach problems and already-running never toast
#[test]
fn attach_problems_and_already_running_never_toast() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    let quiet = [
        DesignAppProblem::AttachNotLoopback,
        DesignAppProblem::AttachUnreachable,
        DesignAppProblem::AttachNotInApp,
        DesignAppProblem::AttachUrlInvalid,
        DesignAppProblem::AlreadyRunning { started: None },
    ];
    h.update(|s, _| {
        for (idx, problem) in quiet.into_iter().enumerate() {
            let mut st = app_status(&format!("apps/q{idx}"), 10 + idx as u64);
            st.problem = Some(problem);
            s.problem_toasts.on_status(&apps_snapshot(vec![st]));
        }
        let mut loud = app_status("apps/loud", 20);
        loud.problem = Some(DesignAppProblem::NotReady { tail: "SECRET-TAIL".to_owned() });
        s.problem_toasts.on_status(&apps_snapshot(vec![loud]));
    });
    let text = all_text(&h);
    assert!(text.contains("The app's dev server didn't start listening in time, so Aiden stopped it."));
    for forbidden in [
        "listens on this computer alone",
        "couldn't find a server of yours",
        "doesn't belong to this workspace",
        "can't be connected",
        "Disconnect it first",
    ] {
        assert!(!text.contains(forbidden), "unexpected quiet toast: {forbidden}");
    }
}

// ── 3d: the scaffold card (S102, S106) ──

/// ts: 3d: the scaffold card names the folder, the files, the packages with versions, npm ci, npm run dev and the network sentence
#[test]
fn scaffold_card_names_folder_files_packages_commands_and_network_sentence() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 900.0), false);
    ask_and_focus(&mut h, DesignAppConsentRequest::Scaffold(scaffold_req("s1")));
    assert!(h.by_role("group", ELECTRON_QUESTION).is_some());
    let text = all_text(&h);
    for expected in [
        ELECTRON_QUESTION,
        "design-app/",
        "src/routes/index.tsx",
        "vite.config.js",
        ".aiden/canvas.json",
        "npm ci",
        "react 19.2.7",
        "@vitejs/plugin-react 6.0.3",
        "vite 8.3.5",
        "Downloads these from the npm registry with your npm settings.",
        "The packages' install scripts don't run.",
        "npm run dev",
        "This approves the commands above.",
    ] {
        assert!(text.contains(expected), "missing {expected} in:\n{text}");
    }
    assert!(h.by_role("button", "Add design app").is_some());
    assert!(!text.contains("Installing runs your dependencies' install scripts."));
}

/// ts: 3d: a long file list shows 40 files, then how many more
#[test]
fn scaffold_long_file_list_shows_40_files_then_how_many_more() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 900.0), false);
    let mut req = scaffold_req("s1");
    req.files = (0..45).map(|i| format!("src/f{i:02}.ts")).collect();
    ask_and_focus(&mut h, DesignAppConsentRequest::Scaffold(req));
    let text = all_text(&h);
    assert!(text.contains("src/f39.ts"));
    assert!(!text.contains("src/f40.ts"));
    assert!(text.contains("and 5 more"));
}

/// ts: 3d: Electron, Tauri and React Native questions differ; the starter asks the no-web-app question
#[test]
fn scaffold_questions_differ_for_shells_and_starter() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 1200.0), false);
    let mut tauri = scaffold_req("a");
    tauri.shell_label = Some("Tauri".to_owned());
    let mut rn = scaffold_req("b");
    rn.shell_label = Some("React Native".to_owned());
    rn.folder = "design-app-2".to_owned();
    let mut starter = scaffold_req("c");
    starter.mock_kind = DesignMockKind::Starter;
    starter.shell_label = None;
    starter.folder = "design-app-3".to_owned();

    ask_and_focus(&mut h, DesignAppConsentRequest::Scaffold(tauri));
    ask_and_focus(&mut h, DesignAppConsentRequest::Scaffold(rn));
    ask_and_focus(&mut h, DesignAppConsentRequest::Scaffold(starter));

    assert!(
        h.by_role(
            "group",
            "This is a Tauri app, so it can't run on the canvas. Make React mocks of its screens in design-app/ to iterate on?"
        )
        .is_some()
    );
    assert!(
        h.by_role(
            "group",
            "This is a React Native app, so it can't run on the canvas. Make React mocks of its screens in design-app-2/ to iterate on?"
        )
        .is_some()
    );
    assert!(
        h.by_role("group", "This folder has no web app. Add a small React app in design-app-3/ to design in?")
            .is_some()
    );
}

/// ts: 3d: the scaffold card's focus starts on Not now, Escape is Not now, and Add design app answers allow
#[test]
fn scaffold_card_focus_starts_on_not_now_escape_declines_and_add_allows() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 900.0), false);
    ask_and_focus(&mut h, DesignAppConsentRequest::Scaffold(scaffold_req("s1")));
    assert_eq!(h.focused().as_deref(), Some(consent_not_now_key("s1").as_str()));
    h.press("Escape");
    assert!(h.by_label("No card for chat-1").is_some());

    ask_and_focus(&mut h, DesignAppConsentRequest::Scaffold(scaffold_req("s2")));
    let add = h.by_role("button", "Add design app").expect("Add design app");
    h.click_node(&add);
    assert!(h.by_label("No card for chat-1").is_some());
    assert_eq!(
        h.state().store.answer_calls,
        vec![("s1".to_owned(), DesignAppConsentAnswer::Decline), ("s2".to_owned(), DesignAppConsentAnswer::Allow),]
    );
}

/// ts: 3d: a malformed scaffold card never shows
#[test]
fn malformed_scaffold_card_never_shows() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    h.update(|s, _| {
        assert!(!s.store.receive_json(&json!({
            "kind": "scaffold",
            "requestId": "s1",
            "chatId": "chat-1",
            "folder": "design-app",
            "mockKind": "react-nonweb",
            "installCommand": "npm ci",
            "runCommand": "npm run dev",
            "scripts": [{"name": "dev", "text": "vite"}],
            "packages": [{"name": "react"}],
            "files": []
        })));
        assert!(!s.store.receive_json(&json!({
            "kind": "scaffold",
            "requestId": "s3",
            "chatId": "chat-1",
            "folder": 7,
            "mockKind": "react-nonweb",
            "installCommand": "npm ci",
            "runCommand": "npm run dev",
            "scripts": [],
            "packages": [],
            "files": []
        })));
    });
    assert!(h.by_label("No card for chat-1").is_some());
}

/// ts: 6a (S397): the board consent card shows command and launchFiles, focuses Not now, and answers Allow / Decline
#[test]
fn board_consent_card_shows_command_and_launch_files_focuses_not_now_and_answers() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 700.0), false);
    ask_and_focus(&mut h, DesignAppConsentRequest::Board(board_req("b1")));
    assert!(h.by_role("group", "Start Vite component board?").is_some());
    let text = all_text(&h);
    assert!(text.contains("node design-board-runner.mjs"));
    assert!(text.contains("vite.config.ts"));
    assert!(text.contains(".aiden/canvas/setup.tsx"));
    assert!(text.contains("@acme/ui"));
    assert!(text.contains("workspace folder"));
    assert!(text.contains("component board then runs this app's own Vite config"));

    assert_eq!(h.focused().as_deref(), Some(consent_not_now_key("b1").as_str()));
    let not_now = h.by_role("button", "Not now").expect("Not now");
    h.click_node(&not_now);
    assert!(h.by_label("No card for chat-1").is_some());

    let mut rerun = board_req("b2");
    rerun.reason = DesignBoardConsentReason::Changed;
    ask_and_focus(&mut h, DesignAppConsentRequest::Board(rerun));
    assert!(h.by_role("group", "Start Vite component board again?").is_some());
    let allow = h.by_role("button", "Allow").expect("Allow");
    h.click_node(&allow);
    assert!(h.by_label("No card for chat-1").is_some());

    assert_eq!(
        h.state().store.answer_calls,
        vec![("b1".to_owned(), DesignAppConsentAnswer::Decline), ("b2".to_owned(), DesignAppConsentAnswer::Allow),]
    );
}

/// ts: 6b (S421): bundled-vite board consent card shows npm ci, pinned packages, no-scripts + userData disclosures, focuses Not now, and answers Allow
#[test]
fn bundled_vite_board_consent_card_shows_npm_ci_packages_and_disclosures() {
    let mut h = Harness::mount(ConsentHarnessState::new("chat-1"), consent_view, (800.0, 900.0), false);
    let mut req = board_req("b-next-1");
    req.package_name = Some("@acme/next-app".to_owned());
    req.framework_label = "Next.js".to_owned();
    req.reason = DesignBoardConsentReason::Install;
    req.runtime = DesignBoardRuntime::BundledVite;
    req.install_command = Some("npm ci --ignore-scripts --no-audit --no-fund".to_owned());
    req.packages = Some(vec![
        DesignAppPackageVersion { name: "vite".to_owned(), version: "8.3.5".to_owned() },
        DesignAppPackageVersion { name: "@vitejs/plugin-react".to_owned(), version: "6.0.3".to_owned() },
    ]);
    req.launch_files = vec!["tsconfig.json".to_owned(), ".aiden/canvas/setup.tsx".to_owned()];

    ask_and_focus(&mut h, DesignAppConsentRequest::Board(req));
    assert!(h.by_role("group", "Start Next.js component board?").is_some());
    let text = all_text(&h);
    for expected in [
        "npm ci --ignore-scripts --no-audit --no-fund",
        "vite 8.3.5",
        "@vitejs/plugin-react 6.0.3",
        "Downloads these from the npm registry with your npm settings.",
        "The packages' install scripts don't run.",
        "Saved once in Aiden's app data (never inside your workspace).",
        "node design-board-runner.mjs",
        "tsconfig.json",
        ".aiden/canvas/setup.tsx",
        "This approves the install and command above. The component board then runs Aiden's bundled Vite with this app's component code, setup file and tsconfig paths",
    ] {
        assert!(text.contains(expected), "missing {expected} in:\n{text}");
    }
    assert!(!text.contains("own Vite config"));
    assert!(!text.contains("Installing runs your dependencies' install scripts."));

    assert_eq!(h.focused().as_deref(), Some(consent_not_now_key("b-next-1").as_str()));
    let allow = h.by_role("button", "Allow").expect("Allow");
    h.click_node(&allow);
    assert!(h.by_label("No card for chat-1").is_some());

    // Re-consent without installCommand uses non-install bundled-vite scope copy.
    let mut rerun = board_req("b-next-2");
    rerun.package_name = Some("@acme/next-app".to_owned());
    rerun.framework_label = "Next.js".to_owned();
    rerun.reason = DesignBoardConsentReason::Changed;
    rerun.runtime = DesignBoardRuntime::BundledVite;
    rerun.install_command = None;
    rerun.packages = None;
    rerun.launch_files = vec!["tsconfig.json".to_owned()];

    ask_and_focus(&mut h, DesignAppConsentRequest::Board(rerun));
    assert!(h.by_role("group", "Start Next.js component board again?").is_some());
    let rerun_text = all_text(&h);
    assert!(rerun_text.contains(
        "This approves the command above. The component board then runs Aiden's bundled Vite with this app's component code, setup file and tsconfig paths"
    ));
    assert!(!rerun_text.contains("own Vite config"));
    let not_now = h.by_role("button", "Not now").expect("Not now");
    h.click_node(&not_now);
    assert!(h.by_label("No card for chat-1").is_some());

    assert_eq!(
        h.state().store.answer_calls,
        vec![
            ("b-next-1".to_owned(), DesignAppConsentAnswer::Allow),
            ("b-next-2".to_owned(), DesignAppConsentAnswer::Decline),
        ]
    );
}

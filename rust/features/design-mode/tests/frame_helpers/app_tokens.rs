//! port-of: renderer/design/app-tokens.test.ts

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use aiden_design_core::app_bridge_messages::{AppBridgeCommand, AppBridgeMessage};
use aiden_design_core::app_scan_messages::{AppScanReply, AppTokensReply};
use aiden_design_core::design_tokens::{
    AppCssVar, DesignMdTokenWire, ScanExample, ScanGroup, ScanProperty, TokenSource,
};
use aiden_design_core::schema::{DesignAuthor, DesignFrame, DesignFrameKind, DesignRect};
use aiden_feature_design_mode::frame_helpers::app_tokens::{
    AppTokensTiming, DesignSystemReply, FrameTokenCache, FrameTokenConfig, FrameTokenController,
    FrameTokenDesignSystemRequest, FrameTokenReady, FrameTokenState, TokenScheme,
};
use aiden_feature_design_mode::frame_helpers::frame_probe::{
    FrameCommand, FrameEvent, FrameProbe, FrameProbeKind, FrameProbeRegistry, FrameReply,
};

fn app_frame() -> DesignFrame {
    let mut f = DesignFrame::new("app-1", DesignFrameKind::App, "Tokens", "page-1");
    f.w = 320.0;
    f.h = 200.0;
    f.app_root = Some("web".to_owned());
    f.route = Some("/tokens".to_owned());
    f.created_by = DesignAuthor::Person;
    f
}

fn design_md_reply() -> DesignSystemReply {
    DesignSystemReply::Ok {
        app_root: "web".to_owned(),
        path: "web/DESIGN.md".to_owned(),
        hash: "h1".to_owned(),
        tokens: vec![DesignMdTokenWire {
            path: "spacing.md".to_owned(),
            kind: "dimension".to_owned(),
            value: "16px".to_owned(),
            parts: None,
        }],
    }
}

struct FakePage {
    posted: Rc<RefCell<Vec<AppBridgeCommand>>>,
    held: Rc<RefCell<Vec<(String, String, bool)>>>,
    dark: Rc<Cell<bool>>,
    vars_fn: Rc<dyn Fn(bool) -> Vec<AppCssVar>>,
}

impl FakePage {
    fn register(
        probes: &mut FrameProbeRegistry,
        hold: bool,
        vars_fn: impl Fn(bool) -> Vec<AppCssVar> + 'static,
    ) -> Self {
        let posted = Rc::new(RefCell::new(Vec::new()));
        let held = Rc::new(RefCell::new(Vec::new()));
        let dark = Rc::new(Cell::new(false));
        let vars_rc: Rc<dyn Fn(bool) -> Vec<AppCssVar>> = Rc::new(vars_fn);

        let posted_cb = Rc::clone(&posted);
        let held_cb = Rc::clone(&held);
        let probe = FrameProbe::new("app-1", FrameProbeKind::App, "p1", move |cmd| {
            if let FrameCommand::App(app_cmd) = cmd {
                let pending = match &app_cmd {
                    AppBridgeCommand::TokensRead { request_id } => Some((request_id.clone(), "tokens".to_owned())),
                    AppBridgeCommand::Scan { request_id } => Some((request_id.clone(), "scan".to_owned())),
                    _ => None,
                };
                posted_cb.borrow_mut().push(app_cmd);
                if let Some((req_id, kind)) = pending {
                    held_cb.borrow_mut().push((req_id, kind, hold));
                }
            }
        });
        let _ = probes.register_frame_probe(probe);
        Self { posted, held, dark, vars_fn: vars_rc }
    }

    fn count(&self, kind: &str) -> usize {
        self.posted
            .borrow()
            .iter()
            .filter(|cmd| {
                matches!(
                    (kind, cmd),
                    ("tokens-read", AppBridgeCommand::TokensRead { .. }) | ("scan", AppBridgeCommand::Scan { .. })
                )
            })
            .count()
    }

    fn flush_ready(&self, probes: &mut FrameProbeRegistry, page_key: &str) {
        let items: Vec<_> = self.held.borrow_mut().drain(..).collect();
        let mut keep = Vec::new();
        for (req_id, kind, hold) in items {
            if hold {
                keep.push((req_id, kind, true));
                continue;
            }
            self.answer_one(probes, page_key, &req_id, &kind);
        }
        self.held.borrow_mut().extend(keep);
    }

    fn release_all(&self, probes: &mut FrameProbeRegistry, page_key: &str) {
        let items: Vec<_> = self.held.borrow_mut().drain(..).collect();
        for (req_id, kind, _) in items {
            self.answer_one(probes, page_key, &req_id, &kind);
        }
    }

    fn answer_one(&self, probes: &mut FrameProbeRegistry, page_key: &str, req_id: &str, kind: &str) {
        let is_dark = self.dark.get();
        if kind == "tokens" {
            let reply = AppTokensReply {
                request_id: req_id.to_owned(),
                root_font_size: 16.0,
                vars: (self.vars_fn)(is_dark),
                truncated: false,
            };
            probes.deliver_frame_reply("app-1", page_key, FrameReply::App(AppBridgeMessage::Tokens(reply)));
        } else if kind == "scan" {
            let example = ScanExample {
                selector: "div".to_owned(),
                tag: "div".to_owned(),
                text: String::new(),
                rect: DesignRect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 },
            };
            let reply = AppScanReply {
                request_id: req_id.to_owned(),
                groups: vec![
                    ScanGroup {
                        property: ScanProperty::Padding,
                        value: "13px".to_owned(),
                        count: 5,
                        examples: vec![example.clone()],
                    },
                    ScanGroup {
                        property: ScanProperty::Color,
                        value: if is_dark { "#f5f5f5" } else { "#111111" }.to_owned(),
                        count: 5,
                        examples: vec![example],
                    },
                ],
                elements: 5,
                truncated: false,
            };
            probes.deliver_frame_reply("app-1", page_key, FrameReply::App(AppBridgeMessage::Scanned(reply)));
        }
    }

    fn set_dark(
        &self,
        dark: bool,
        ctrl: &mut FrameTokenController,
        probes: &mut FrameProbeRegistry,
        cache: &mut FrameTokenCache,
    ) {
        self.dark.set(dark);
        let event = FrameEvent::Scheme { dark };
        probes.deliver_frame_event("app-1", event.clone());
        ctrl.on_frame_event("app-1", &event, probes, cache);
    }
}

fn default_vars(dark: bool) -> Vec<AppCssVar> {
    vec![AppCssVar { name: "--color-primary".to_owned(), value: if dark { "#f5f5f5" } else { "#1b1c1e" }.to_owned() }]
}

fn expect_ready(state: &FrameTokenState) -> &FrameTokenReady {
    match state {
        FrameTokenState::Ready(r) => r,
        other => panic!("expected Ready, got {other:?}"),
    }
}

fn resolve_req(
    ctrl: &mut FrameTokenController,
    req: Option<FrameTokenDesignSystemRequest>,
    probes: &mut FrameProbeRegistry,
    cache: &mut FrameTokenCache,
    mut api: impl FnMut(&str, &str) -> DesignSystemReply,
) {
    if let Some(req) = req {
        let reply = api(&req.chat_id, &req.app_root);
        ctrl.resolve_design_system(req.ticket, Ok(reply), probes, cache);
    }
}

/// ts: a live app frame reads DESIGN.md and tokens-read once, and builds the set
#[test]
fn live_app_frame_reads_design_md_and_tokens_once_and_builds_set() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let page = FakePage::register(&mut probes, false, default_vars);
    let mut calls = Vec::new();

    let (mut ctrl, req) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(app_frame()),
            enabled: true,
            live: true,
            with_frequency: false,
        },
        &mut probes,
        &mut cache,
    );
    assert_eq!(ctrl.state(), &FrameTokenState::Loading);

    resolve_req(&mut ctrl, req, &mut probes, &mut cache, |chat_id, app_root| {
        calls.push((chat_id.to_owned(), app_root.to_owned()));
        design_md_reply()
    });
    page.flush_ready(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);
    let state = expect_ready(ctrl.state());
    assert_eq!(calls, vec![("chat-1".to_owned(), "web".to_owned())]);
    assert_eq!(page.count("tokens-read"), 1);
    assert_eq!(page.count("scan"), 0, "no scan without withFrequency");
    assert_eq!(state.set.scales.spacing.source, TokenSource::DesignMd);
    assert_eq!(state.set.scales.color.source, TokenSource::CssVars);
    assert_eq!(state.page_key, "p1");
}

/// ts: UI M2: a live component card frame also reads DESIGN.md and tokens-read for Tokens & Drift
#[test]
fn live_component_card_frame_reads_design_md_and_tokens() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let page = FakePage::register(&mut probes, false, default_vars);
    let mut calls = Vec::new();

    let mut comp = app_frame();
    comp.kind = DesignFrameKind::Component;
    comp.route = None;
    comp.component_file = Some("src/Button.canvas.tsx".to_owned());
    comp.export_name = Some("Primary".to_owned());

    let (mut ctrl, req) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(comp),
            enabled: true,
            live: true,
            with_frequency: false,
        },
        &mut probes,
        &mut cache,
    );
    resolve_req(&mut ctrl, req, &mut probes, &mut cache, |chat_id, app_root| {
        calls.push((chat_id.to_owned(), app_root.to_owned()));
        design_md_reply()
    });
    page.flush_ready(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);

    let state = expect_ready(ctrl.state());
    assert_eq!(calls, vec![("chat-1".to_owned(), "web".to_owned())]);
    assert_eq!(page.count("tokens-read"), 1);
    assert_eq!(state.set.scales.spacing.source, TokenSource::DesignMd);
    assert_eq!(state.set.scales.color.source, TokenSource::CssVars);
}

/// ts: an hmr re-reads tokens 250 ms later; a ready re-reads at once; a scroll doesn't
#[test]
fn hmr_rereads_after_250ms_ready_at_once_scroll_never() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let page = FakePage::register(&mut probes, false, default_vars);
    let mut calls = 0usize;

    let (mut ctrl, req) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(app_frame()),
            enabled: true,
            live: true,
            with_frequency: false,
        },
        &mut probes,
        &mut cache,
    );
    resolve_req(&mut ctrl, req, &mut probes, &mut cache, |_, _| {
        calls += 1;
        design_md_reply()
    });
    page.flush_ready(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);
    assert!(matches!(ctrl.state(), FrameTokenState::Ready(_)));

    ctrl.on_frame_event("app-1", &FrameEvent::Scroll { x: 0.0, y: 40.0 }, &mut probes, &mut cache);
    ctrl.on_frame_event("app-1", &FrameEvent::Hmr, &mut probes, &mut cache);
    assert_eq!(page.count("tokens-read"), 1, "nothing at once for a scroll or an hmr");

    ctrl.tick(300, &mut probes, &mut cache);
    assert_eq!(page.count("tokens-read"), 2, "the hmr's read, 250 ms later");
    page.flush_ready(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);

    probes.set_probe_page_key("app-1", "p2");
    let ready_ev = FrameEvent::Ready { page_key: "p2".to_owned() };
    probes.deliver_frame_event("app-1", ready_ev.clone());
    ctrl.on_frame_event("app-1", &ready_ev, &mut probes, &mut cache);
    assert_eq!(page.count("tokens-read"), 3, "a new page load reads at once");
    page.flush_ready(&mut probes, "p2");
    ctrl.poll(&mut probes, &mut cache);

    assert_eq!(expect_ready(ctrl.state()).page_key, "p2");
    assert_eq!(calls, 1, "DESIGN.md is asked once per activation (S233)");
}

/// ts: a scheme event re-reads the tokens, and light and dark sets are cached apart
#[test]
fn scheme_event_rereads_tokens_and_caches_light_and_dark_apart() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let page = FakePage::register(&mut probes, false, default_vars);

    let (mut ctrl, req) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(app_frame()),
            enabled: true,
            live: true,
            with_frequency: false,
        },
        &mut probes,
        &mut cache,
    );
    resolve_req(&mut ctrl, req, &mut probes, &mut cache, |_, _| design_md_reply());
    page.flush_ready(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);
    assert_eq!(expect_ready(ctrl.state()).scheme, TokenScheme::Light);

    page.set_dark(true, &mut ctrl, &mut probes, &mut cache);
    page.flush_ready(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);
    assert_eq!(expect_ready(ctrl.state()).scheme, TokenScheme::Dark);
    assert_eq!(
        expect_ready(ctrl.state()).vars,
        Some(vec![AppCssVar { name: "--color-primary".to_owned(), value: "#f5f5f5".to_owned() }])
    );
    assert_eq!(page.count("tokens-read"), 2);

    // Back to light: cached light set shows immediately before the page answers again.
    page.set_dark(false, &mut ctrl, &mut probes, &mut cache);
    assert_eq!(expect_ready(ctrl.state()).scheme, TokenScheme::Light);
    assert_eq!(
        expect_ready(ctrl.state()).vars,
        Some(vec![AppCssVar { name: "--color-primary".to_owned(), value: "#1b1c1e".to_owned() }])
    );
    assert_eq!(page.count("tokens-read"), 3, "and it reads again");
}

/// ts: a reply for an older page key is dropped
#[test]
fn reply_for_older_page_key_is_dropped() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let page = FakePage::register(&mut probes, true, default_vars);

    let (mut ctrl, req) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(app_frame()),
            enabled: true,
            live: true,
            with_frequency: false,
        },
        &mut probes,
        &mut cache,
    );
    resolve_req(&mut ctrl, req, &mut probes, &mut cache, |_, _| design_md_reply());
    // Page reloaded while read was out, with no ready event seen yet.
    probes.set_probe_page_key("app-1", "p2");
    page.release_all(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);
    assert_eq!(ctrl.state(), &FrameTokenState::Loading, "p1's answer isn't p2's set");
}

/// ts: withFrequency adds one lazy scan per page key and scheme
#[test]
fn with_frequency_adds_one_lazy_scan_per_page_key_and_scheme() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let page = FakePage::register(&mut probes, false, |_| Vec::new());

    let (mut ctrl, req) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(app_frame()),
            enabled: true,
            live: true,
            with_frequency: true,
        },
        &mut probes,
        &mut cache,
    );
    resolve_req(&mut ctrl, req, &mut probes, &mut cache, |_, _| DesignSystemReply::Missing {
        app_root: "web".to_owned(),
    });
    page.flush_ready(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);
    assert_eq!(expect_ready(ctrl.state()).set.scales.spacing.source, TokenSource::Frequency);
    assert_eq!(
        expect_ready(ctrl.state()).set.scales.color.tokens.iter().filter_map(|t| t.hex.as_deref()).collect::<Vec<_>>(),
        vec!["#111111"]
    );
    assert_eq!(page.count("scan"), 1);

    // Dark mode draws other colours: scans dark separately.
    page.set_dark(true, &mut ctrl, &mut probes, &mut cache);
    page.flush_ready(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);
    assert_eq!(expect_ready(ctrl.state()).scheme, TokenScheme::Dark);
    assert_eq!(
        expect_ready(ctrl.state()).set.scales.color.tokens.iter().filter_map(|t| t.hex.as_deref()).collect::<Vec<_>>(),
        vec!["#f5f5f5"]
    );
    assert_eq!(page.count("scan"), 2);

    // Back to light: cached scan reused, not scanned twice.
    page.set_dark(false, &mut ctrl, &mut probes, &mut cache);
    page.flush_ready(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);
    assert_eq!(expect_ready(ctrl.state()).scheme, TokenScheme::Light);
    assert_eq!(
        expect_ready(ctrl.state()).set.scales.color.tokens.iter().filter_map(|t| t.hex.as_deref()).collect::<Vec<_>>(),
        vec!["#111111"]
    );
    assert_eq!(page.count("scan"), 2, "the same page load and scheme isn't scanned twice");

    // New page load scans again.
    probes.set_probe_page_key("app-1", "p2");
    let ready_ev = FrameEvent::Ready { page_key: "p2".to_owned() };
    probes.deliver_frame_event("app-1", ready_ev.clone());
    ctrl.on_frame_event("app-1", &ready_ev, &mut probes, &mut cache);
    page.flush_ready(&mut probes, "p2");
    ctrl.poll(&mut probes, &mut cache);
    assert_eq!(expect_ready(ctrl.state()).page_key, "p2");
    assert_eq!(page.count("scan"), 3, "a new page load is");
}

/// ts: a frame that isn't live or isn't an app frame is unavailable and asks nothing
#[test]
fn non_live_or_non_app_frame_is_unavailable_and_asks_nothing() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let page = FakePage::register(&mut probes, false, default_vars);

    let mut file_frame = app_frame();
    file_frame.kind = DesignFrameKind::File;
    file_frame.path = Some("page.html".to_owned());
    file_frame.app_root = None;

    for (frame, live) in [(Some(app_frame()), false), (Some(file_frame), true), (None, true)] {
        let (ctrl, req) = FrameTokenController::mount(
            FrameTokenConfig { chat_id: "chat-1".to_owned(), frame, enabled: true, live, with_frequency: true },
            &mut probes,
            &mut cache,
        );
        assert!(req.is_none());
        assert_eq!(ctrl.state(), &FrameTokenState::Unavailable);
    }
    assert!(page.posted.borrow().is_empty());
}

/// ts: a DESIGN.md that isn't ok still builds a set from CSS variables
#[test]
fn non_ok_design_md_still_builds_set_from_css_variables() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let page = FakePage::register(&mut probes, false, |_| {
        vec![AppCssVar { name: "--spacing-md".to_owned(), value: "16px".to_owned() }]
    });

    let (mut ctrl, req) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(app_frame()),
            enabled: true,
            live: true,
            with_frequency: false,
        },
        &mut probes,
        &mut cache,
    );
    resolve_req(&mut ctrl, req, &mut probes, &mut cache, |_, _| DesignSystemReply::Invalid {
        app_root: "web".to_owned(),
        path: Some("web/DESIGN.md".to_owned()),
        tokens: vec![DesignMdTokenWire {
            path: "spacing.md".to_owned(),
            kind: "dimension".to_owned(),
            value: "12px".to_owned(),
            parts: None,
        }],
    });
    page.flush_ready(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);

    let spacing = &expect_ready(ctrl.state()).set.scales.spacing;
    assert_eq!(spacing.source, TokenSource::CssVars);
    assert_eq!(spacing.tokens.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["--spacing-md"]);
}

/// ts: flag off: unavailable, nothing asked
#[test]
fn flag_off_is_unavailable_and_asks_nothing() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let page = FakePage::register(&mut probes, false, default_vars);

    let (ctrl, req) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(app_frame()),
            enabled: false,
            live: true,
            with_frequency: true,
        },
        &mut probes,
        &mut cache,
    );
    assert!(req.is_none());
    assert_eq!(ctrl.state(), &FrameTokenState::Unavailable);
    assert!(page.posted.borrow().is_empty());
}

/// ts: a tokens-read timeout leaves the DESIGN.md set and no CSS-variable scale
#[test]
fn tokens_read_timeout_leaves_design_md_set_without_css_var_scale() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let _page = FakePage::register(&mut probes, true, default_vars);

    let (mut ctrl, req) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(app_frame()),
            enabled: true,
            live: true,
            with_frequency: false,
        },
        &mut probes,
        &mut cache,
    );
    resolve_req(&mut ctrl, req, &mut probes, &mut cache, |_, _| design_md_reply());
    // Real elapsed timeout on the probe registry drives `tokens-read` settling to None.
    probes.tick(AppTokensTiming::TOKENS_MS);
    ctrl.poll(&mut probes, &mut cache);

    let state = expect_ready(ctrl.state());
    assert_eq!(state.vars, None);
    assert_eq!(state.set.scales.spacing.source, TokenSource::DesignMd);
    assert_eq!(state.set.scales.color.source, TokenSource::None);
}

/// ts: after invalidateDesignSystemReads(appRoot), a mounted useFrameTokenSet for that root asks designSystem again and its set carries the new tokens; one for another root asks nothing
#[test]
fn invalidate_design_system_reads_refreshes_matching_root_only() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let page = FakePage::register(&mut probes, false, default_vars);

    let saved = DesignSystemReply::Ok {
        app_root: "web".to_owned(),
        path: "web/DESIGN.md".to_owned(),
        hash: "h2".to_owned(),
        tokens: vec![DesignMdTokenWire {
            path: "spacing.md".to_owned(),
            kind: "dimension".to_owned(),
            value: "24px".to_owned(),
            parts: None,
        }],
    };
    let mut web_calls = 0usize;
    let mut admin_calls = 0usize;

    let (mut web_ctrl, web_req1) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(app_frame()),
            enabled: true,
            live: true,
            with_frequency: false,
        },
        &mut probes,
        &mut cache,
    );
    let mut admin_frame = app_frame();
    admin_frame.app_root = Some("admin".to_owned());
    let (mut admin_ctrl, admin_req1) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(admin_frame),
            enabled: true,
            live: true,
            with_frequency: false,
        },
        &mut probes,
        &mut cache,
    );
    resolve_req(&mut web_ctrl, web_req1, &mut probes, &mut cache, |_, _| {
        web_calls += 1;
        design_md_reply()
    });
    resolve_req(&mut admin_ctrl, admin_req1, &mut probes, &mut cache, |_, _| {
        admin_calls += 1;
        DesignSystemReply::Ok {
            app_root: "admin".to_owned(),
            path: "web/DESIGN.md".to_owned(),
            hash: "h1".to_owned(),
            tokens: vec![DesignMdTokenWire {
                path: "spacing.md".to_owned(),
                kind: "dimension".to_owned(),
                value: "16px".to_owned(),
                parts: None,
            }],
        }
    });
    page.flush_ready(&mut probes, "p1");
    web_ctrl.poll(&mut probes, &mut cache);
    admin_ctrl.poll(&mut probes, &mut cache);

    assert_eq!(
        expect_ready(web_ctrl.state()).set.scales.spacing.tokens.iter().filter_map(|t| t.px).collect::<Vec<_>>(),
        vec![16.0]
    );

    cache.invalidate_design_system_reads("web");
    let web_req2 = web_ctrl.sync_invalidation(&mut probes, &mut cache);
    let admin_req2 = admin_ctrl.sync_invalidation(&mut probes, &mut cache);
    assert!(admin_req2.is_none(), "admin asked nothing");
    resolve_req(&mut web_ctrl, web_req2, &mut probes, &mut cache, |_, _| {
        web_calls += 1;
        saved.clone()
    });
    page.flush_ready(&mut probes, "p1");
    web_ctrl.poll(&mut probes, &mut cache);
    admin_ctrl.poll(&mut probes, &mut cache);

    assert_eq!(expect_ready(web_ctrl.state()).design_md.hash(), Some("h2"));
    assert_eq!(
        expect_ready(web_ctrl.state()).set.scales.spacing.tokens.iter().filter_map(|t| t.px).collect::<Vec<_>>(),
        vec![24.0]
    );
    assert_eq!(web_calls, 2, "web asked DESIGN.md again");
    assert_eq!(admin_calls, 1, "admin asked nothing");
}

/// ts: a cached ready set for that root isn't served after the invalidation, including one whose reply was unavailable
#[test]
fn cached_ready_set_not_served_after_invalidation_including_unavailable_reply() {
    for first in [design_md_reply(), DesignSystemReply::Error("unavailable".to_owned())] {
        let mut probes = FrameProbeRegistry::new();
        let mut cache = FrameTokenCache::new();
        let page = FakePage::register(&mut probes, true, default_vars);

        let (mut before, req1) = FrameTokenController::mount(
            FrameTokenConfig {
                chat_id: "chat-1".to_owned(),
                frame: Some(app_frame()),
                enabled: true,
                live: true,
                with_frequency: false,
            },
            &mut probes,
            &mut cache,
        );
        resolve_req(&mut before, req1, &mut probes, &mut cache, |_, _| first.clone());
        page.release_all(&mut probes, "p1");
        before.poll(&mut probes, &mut cache);
        assert!(matches!(before.state(), FrameTokenState::Ready(_)));

        // Control: cached set shows immediately on remount.
        let (mut cached, _req2) = FrameTokenController::mount(
            FrameTokenConfig {
                chat_id: "chat-1".to_owned(),
                frame: Some(app_frame()),
                enabled: true,
                live: true,
                with_frequency: false,
            },
            &mut probes,
            &mut cache,
        );
        assert!(matches!(cached.state(), FrameTokenState::Ready(_)), "cached before invalidation");
        cached.unmount(&mut probes);

        cache.invalidate_design_system_reads("web");
        let (mut after, _req3) = FrameTokenController::mount(
            FrameTokenConfig {
                chat_id: "chat-1".to_owned(),
                frame: Some(app_frame()),
                enabled: true,
                live: true,
                with_frequency: false,
            },
            &mut probes,
            &mut cache,
        );
        assert_eq!(
            after.state(),
            &FrameTokenState::Loading,
            "an {} reply's set isn't served",
            if first.is_error() { "unavailable" } else { "ok" }
        );
        after.unmount(&mut probes);
    }
}

#[test]
fn async_design_system_err_maps_to_unavailable_and_superseded_reads_abandon_probe_tokens() {
    let mut probes = FrameProbeRegistry::new();
    let mut cache = FrameTokenCache::new();
    let page = FakePage::register(&mut probes, true, default_vars);

    let (mut ctrl, req1) = FrameTokenController::mount(
        FrameTokenConfig {
            chat_id: "chat-1".to_owned(),
            frame: Some(app_frame()),
            enabled: true,
            live: true,
            with_frequency: false,
        },
        &mut probes,
        &mut cache,
    );
    let ticket1 = req1.expect("initial DESIGN.md request").ticket;

    // Supersede the in-flight probe read with a scheme flip before it resolves.
    page.set_dark(true, &mut ctrl, &mut probes, &mut cache);
    // Reject the async DESIGN.md read -> mapped to Error("unavailable") matching TS `.catch`.
    ctrl.resolve_design_system(ticket1, Err("ipc channel closed".to_owned()), &mut probes, &mut cache);
    page.release_all(&mut probes, "p1");
    ctrl.poll(&mut probes, &mut cache);

    let ready = expect_ready(ctrl.state());
    assert_eq!(ready.design_md, DesignSystemReply::Error("unavailable".to_owned()));
    assert_eq!(ready.scheme, TokenScheme::Dark);
    // Superseded probe token must have been abandoned cleanly.
    probes.tick(AppTokensTiming::TOKENS_MS);
    assert_eq!(probes.resolution_count(), 0, "superseded reads must not leak probe resolutions");
}

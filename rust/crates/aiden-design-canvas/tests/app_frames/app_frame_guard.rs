//! port-of: main/services/design-canvas/app-frames/app-frame-guard.test.ts

use std::collections::HashSet;
use std::sync::Arc;

use aiden_core::FakeClock;
use aiden_design_canvas::app_frames::app_frame_guard::{
    BlockedLoadVerdict, ERR_BLOCKED_BY_CSP, GuardContext, GuardNavigation, RedirectAction, decide_blocked_load,
    decide_frame_navigation, decide_redirect,
};
use aiden_design_canvas::app_frames::app_frame_ref::{FrameLike, app_frame_ref};
use aiden_design_canvas::app_frames::app_frame_registry::{
    APP_FRAME_RECORD_TTL_MS, APP_FRAME_REGISTRY_CAP, AdmitFrameInfo, AdmitInitiator, AdmitNavigation, AppFrameRegistry,
    AppFrameRegistryOptions,
};
use aiden_design_canvas::canvas_tools::frame_navigation::DesignFrameNavigationGuard;
use aiden_design_core::app_frame::app_frame_name;

const RENDERER: &str = "http://localhost:5173";
const APP_ORIGIN: &str = "http://127.0.0.1:4173";
const OTHER_LOOPBACK: &str = "http://127.0.0.1:4174";
const MAIN_ID: i64 = 1;

struct StubFrame {
    id: i64,
    parent: Option<Arc<dyn FrameLike>>,
    url: String,
    origin: String,
    name: String,
}

impl StubFrame {
    fn main_frame() -> Arc<Self> {
        Arc::new(Self {
            id: MAIN_ID,
            parent: None,
            url: format!("{RENDERER}/"),
            origin: RENDERER.to_owned(),
            name: String::new(),
        })
    }

    fn child(id: i64, name: &str, url: &str, parent: Arc<dyn FrameLike>) -> Arc<Self> {
        let origin = url::Url::parse(url).map(|u| u.origin().ascii_serialization()).unwrap_or_default();
        Arc::new(Self { id, parent: Some(parent), url: url.to_owned(), origin, name: name.to_owned() })
    }
}

impl FrameLike for StubFrame {
    fn frame_tree_node_id(&self) -> Result<i64, String> {
        Ok(self.id)
    }

    fn parent(&self) -> Result<Option<Arc<dyn FrameLike>>, String> {
        Ok(self.parent.clone())
    }

    fn url(&self) -> Result<String, String> {
        Ok(self.url.clone())
    }

    fn origin(&self) -> Result<String, String> {
        Ok(self.origin.clone())
    }

    fn name(&self) -> Result<String, String> {
        Ok(self.name.clone())
    }

    fn detached(&self) -> Result<bool, String> {
        Ok(false)
    }
}

fn make_registry(clock: Arc<FakeClock>) -> Arc<AppFrameRegistry> {
    Arc::new(AppFrameRegistry::new(AppFrameRegistryOptions {
        clock: Some(clock),
        ..AppFrameRegistryOptions::default()
    }))
}

fn make_ctx<'a>(
    design_live: bool,
    registry: Option<&'a AppFrameRegistry>,
    v1: &'a DesignFrameNavigationGuard,
    own_ports: &'a HashSet<u16>,
) -> GuardContext<'a> {
    GuardContext { design_live, registry, v1, renderer_origin: RENDERER, own_ports }
}

/// ts: G1–G6: an app frame stays on loopback, redirects inside the app proceed
#[test]
fn g1_to_g6_app_frame_stays_on_loopback_and_redirects() {
    let clock = Arc::new(FakeClock::new(1000));
    let reg = make_registry(clock);
    let v1 = DesignFrameNavigationGuard::new();
    let own = HashSet::from([5173u16]);
    let ctx = make_ctx(true, Some(&reg), &v1, &own);

    let name = app_frame_name("f1", "tok-0000000000000001").expect("valid frame name");
    reg.expect_placement("f1", "tok-0000000000000001", APP_ORIGIN);
    let main = StubFrame::main_frame();
    let frame_raw = StubFrame::child(10, &name, "about:blank", main);
    let frame = app_frame_ref(frame_raw, Some(MAIN_ID));

    // G1: Admitted initial load
    let v = decide_frame_navigation(
        &GuardNavigation {
            url: &format!("{APP_ORIGIN}/"),
            is_main_frame: false,
            frame: Some(frame.as_ref()),
            initiator: AdmitInitiator::MainFrame,
        },
        &ctx,
    );
    assert!(v.allow);
    assert!(v.admitted);

    // G2: Later in-app navigation on loopback
    let v2 = decide_frame_navigation(
        &GuardNavigation {
            url: &format!("{APP_ORIGIN}/pricing"),
            is_main_frame: false,
            frame: Some(frame.as_ref()),
            initiator: AdmitInitiator::Other,
        },
        &ctx,
    );
    assert!(v2.allow);

    // G3: Redirect inside loopback proceeds
    let r1 = decide_redirect(&format!("{OTHER_LOOPBACK}/auth"), false, Some(frame.as_ref()), &ctx);
    assert_eq!(r1.action, RedirectAction::Proceed);

    // G4: External redirect prevented and reports blocked host + refused_url
    let r2 = decide_redirect("https://example.com/", false, Some(frame.as_ref()), &ctx);
    assert_eq!(r2.action, RedirectAction::Prevent);
    assert_eq!(r2.blocked.as_deref(), Some("example.com"));
    assert_eq!(r2.refused_url.as_deref(), Some("https://example.com/"));

    // G5: External direct navigation refused
    let v3 = decide_frame_navigation(
        &GuardNavigation {
            url: "https://example.com/",
            is_main_frame: false,
            frame: Some(frame.as_ref()),
            initiator: AdmitInitiator::Other,
        },
        &ctx,
    );
    assert!(!v3.allow);
    assert_eq!(v3.blocked.as_deref(), Some("example.com"));

    // G6: Blocked load error reports host for admitted app frame
    assert_eq!(
        decide_blocked_load("https://example.com/blocked", ERR_BLOCKED_BY_CSP, false, Some(frame.as_ref()), &ctx,),
        Some(BlockedLoadVerdict {
            blocked: "example.com".to_owned(),
            refused_url: Some("https://example.com/blocked".to_owned()),
        })
    );
}

/// ts: G7, G8, G15, G16, G17: admission needs the record, its origin, the main frame as initiator, time and room
#[test]
fn g7_g8_g15_g16_g17_admission_requirements() {
    let clock = Arc::new(FakeClock::new(10_000));
    let reg = make_registry(Arc::clone(&clock));
    let v1 = DesignFrameNavigationGuard::new();
    let own = HashSet::from([5173u16]);
    let ctx = make_ctx(true, Some(&reg), &v1, &own);
    let main = StubFrame::main_frame();

    let name = app_frame_name("f1", "tok-0000000000000001").expect("valid");
    let frame = app_frame_ref(StubFrame::child(20, &name, "about:blank", main.clone()), Some(MAIN_ID));

    // G7: No placement record -> refused
    assert!(
        !decide_frame_navigation(
            &GuardNavigation {
                url: &format!("{APP_ORIGIN}/"),
                is_main_frame: false,
                frame: Some(frame.as_ref()),
                initiator: AdmitInitiator::MainFrame,
            },
            &ctx,
        )
        .allow
    );

    // G8: Wrong origin -> refused
    reg.expect_placement("f1", "tok-0000000000000001", APP_ORIGIN);
    assert!(
        !decide_frame_navigation(
            &GuardNavigation {
                url: &format!("{OTHER_LOOPBACK}/"),
                is_main_frame: false,
                frame: Some(frame.as_ref()),
                initiator: AdmitInitiator::MainFrame,
            },
            &ctx,
        )
        .allow
    );

    // G15: Non-main initiator -> refused
    assert!(
        !decide_frame_navigation(
            &GuardNavigation {
                url: &format!("{APP_ORIGIN}/"),
                is_main_frame: false,
                frame: Some(frame.as_ref()),
                initiator: AdmitInitiator::Other,
            },
            &ctx,
        )
        .allow
    );

    // G16: Expired record -> refused
    clock.advance((APP_FRAME_RECORD_TTL_MS + 1) as u64);
    assert!(
        !decide_frame_navigation(
            &GuardNavigation {
                url: &format!("{APP_ORIGIN}/"),
                is_main_frame: false,
                frame: Some(frame.as_ref()),
                initiator: AdmitInitiator::MainFrame,
            },
            &ctx,
        )
        .allow
    );

    // G17: Full live registry refuses new admission
    let reg_full = make_registry(Arc::new(FakeClock::new(1000)));
    for i in 0..APP_FRAME_REGISTRY_CAP {
        let fid = format!("f{i}");
        let tok = format!("tok-{i:016}");
        let fname = app_frame_name(&fid, &tok).expect("valid");
        reg_full.expect_placement(&fid, &tok, APP_ORIGIN);
        let info = AdmitFrameInfo { frame_tree_node_id: 1000 + i as i64, name: fname, url: "about:blank".to_owned() };
        let _ = reg_full.admit(&AdmitNavigation {
            frame: &info,
            target_url: &format!("{APP_ORIGIN}/"),
            is_direct_child: true,
            initiator: AdmitInitiator::MainFrame,
            design_frame: false,
        });
    }
    let over_name = app_frame_name("overflow", "tok-000000000000over").expect("valid");
    let _ = reg_full.expect_placement("overflow", "tok-000000000000over", APP_ORIGIN);
    let over_frame = app_frame_ref(StubFrame::child(9999, &over_name, "about:blank", main), Some(MAIN_ID));
    let ctx_full = make_ctx(true, Some(&reg_full), &v1, &own);
    assert!(
        !decide_frame_navigation(
            &GuardNavigation {
                url: &format!("{APP_ORIGIN}/"),
                is_main_frame: false,
                frame: Some(over_frame.as_ref()),
                initiator: AdmitInitiator::MainFrame,
            },
            &ctx_full,
        )
        .allow
    );
}

/// ts: G9–G14 and G24, flag on and off: frames that aren't admitted never reach loopback
#[test]
fn g9_to_g14_g24_unadmitted_frames_never_reach_loopback() {
    let clock = Arc::new(FakeClock::new(1000));
    let reg = make_registry(clock);
    let v1 = DesignFrameNavigationGuard::new();
    let own = HashSet::from([5173u16]);
    let main = StubFrame::main_frame();
    let plain = StubFrame::child(30, "", "about:blank", main);
    let plain_ref = app_frame_ref(plain.clone(), Some(MAIN_ID));
    let nested_ref = app_frame_ref(StubFrame::child(31, "", "about:blank", plain), Some(MAIN_ID));

    for enabled in [true, false] {
        let ctx = make_ctx(enabled, Some(&reg), &v1, &own);
        assert!(
            !decide_frame_navigation(
                &GuardNavigation {
                    url: &format!("{APP_ORIGIN}/"),
                    is_main_frame: false,
                    frame: Some(plain_ref.as_ref()),
                    initiator: AdmitInitiator::MainFrame,
                },
                &ctx,
            )
            .allow
        );
        assert!(
            !decide_frame_navigation(
                &GuardNavigation {
                    url: &format!("{APP_ORIGIN}/"),
                    is_main_frame: false,
                    frame: Some(nested_ref.as_ref()),
                    initiator: AdmitInitiator::Other,
                },
                &ctx,
            )
            .allow
        );
        // G12 / G13: frame null toward loopback, web, or unknown scheme refused; aiden-design keeps v1 handling.
        assert!(
            !decide_frame_navigation(
                &GuardNavigation {
                    url: &format!("{APP_ORIGIN}/"),
                    is_main_frame: false,
                    frame: None,
                    initiator: AdmitInitiator::MainFrame,
                },
                &ctx,
            )
            .allow
        );
        assert!(
            !decide_frame_navigation(
                &GuardNavigation {
                    url: "https://example.com/",
                    is_main_frame: false,
                    frame: None,
                    initiator: AdmitInitiator::MainFrame,
                },
                &ctx,
            )
            .allow
        );
        assert!(
            !decide_frame_navigation(
                &GuardNavigation {
                    url: "vscode://x",
                    is_main_frame: false,
                    frame: None,
                    initiator: AdmitInitiator::MainFrame,
                },
                &ctx,
            )
            .allow
        );
        assert!(
            decide_frame_navigation(
                &GuardNavigation {
                    url: "aiden-design://grant-a/design/a.html",
                    is_main_frame: false,
                    frame: None,
                    initiator: AdmitInitiator::MainFrame,
                },
                &ctx,
            )
            .allow
        );
    }
}

/// ts: G18, G19, G23: an app frame refuses Aiden's ports and external schemes, nested frames keep srcdoc and data
#[test]
fn g18_g19_g23_aiden_ports_external_schemes_and_nested_srcdoc_data() {
    let clock = Arc::new(FakeClock::new(1000));
    let reg = make_registry(clock);
    let v1 = DesignFrameNavigationGuard::new();
    let own = HashSet::from([5173u16, 9222u16]);
    let ctx = make_ctx(true, Some(&reg), &v1, &own);
    let main = StubFrame::main_frame();

    let name = app_frame_name("f1", "tok-0000000000000001").expect("valid");
    reg.expect_placement("f1", "tok-0000000000000001", APP_ORIGIN);
    let app_raw = StubFrame::child(40, &name, "about:blank", main);
    let app_ref = app_frame_ref(app_raw.clone(), Some(MAIN_ID));
    assert!(
        decide_frame_navigation(
            &GuardNavigation {
                url: &format!("{APP_ORIGIN}/"),
                is_main_frame: false,
                frame: Some(app_ref.as_ref()),
                initiator: AdmitInitiator::MainFrame,
            },
            &ctx,
        )
        .allow
    );

    // G18: Aiden's ports refused
    assert!(
        !decide_frame_navigation(
            &GuardNavigation {
                url: "http://127.0.0.1:9222/json",
                is_main_frame: false,
                frame: Some(app_ref.as_ref()),
                initiator: AdmitInitiator::Other,
            },
            &ctx,
        )
        .allow
    );
    assert!(
        !decide_frame_navigation(
            &GuardNavigation {
                url: "http://localhost:5173/",
                is_main_frame: false,
                frame: Some(app_ref.as_ref()),
                initiator: AdmitInitiator::Other,
            },
            &ctx,
        )
        .allow
    );

    // G19: External schemes refused
    assert!(
        !decide_frame_navigation(
            &GuardNavigation {
                url: "file:///etc/passwd",
                is_main_frame: false,
                frame: Some(app_ref.as_ref()),
                initiator: AdmitInitiator::Other,
            },
            &ctx,
        )
        .allow
    );

    // G23: Nested frames keep about:srcdoc and data:
    let nested_ref = app_frame_ref(StubFrame::child(41, "", "about:blank", app_raw), Some(MAIN_ID));
    assert!(
        decide_frame_navigation(
            &GuardNavigation {
                url: "about:srcdoc",
                is_main_frame: false,
                frame: Some(nested_ref.as_ref()),
                initiator: AdmitInitiator::Other,
            },
            &ctx,
        )
        .allow
    );
    assert!(
        decide_frame_navigation(
            &GuardNavigation {
                url: "data:text/html,<h1>ok</h1>",
                is_main_frame: false,
                frame: Some(nested_ref.as_ref()),
                initiator: AdmitInitiator::Other,
            },
            &ctx,
        )
        .allow
    );
}

/// ts: G20: a frame: null redirect is prevented and never opened
#[test]
fn g20_frame_null_redirect_prevented_never_opened() {
    let clock = Arc::new(FakeClock::new(1000));
    let reg = make_registry(clock);
    let v1 = DesignFrameNavigationGuard::new();
    let own = HashSet::from([5173u16]);
    let ctx = make_ctx(true, Some(&reg), &v1, &own);
    let r = decide_redirect("https://example.com/", false, None, &ctx);
    assert_eq!(r.action, RedirectAction::Prevent);
}

/// ts: G21: with the flag off a direct child may load the renderer's own dev origin
#[test]
fn g21_flag_off_direct_child_may_load_renderer_dev_origin() {
    let clock = Arc::new(FakeClock::new(1000));
    let reg = make_registry(clock);
    let v1 = DesignFrameNavigationGuard::new();
    let own = HashSet::from([5173u16]);
    let ctx = make_ctx(false, Some(&reg), &v1, &own);
    let main = StubFrame::main_frame();
    let child = app_frame_ref(StubFrame::child(50, "", "about:blank", main), Some(MAIN_ID));
    assert!(
        decide_frame_navigation(
            &GuardNavigation {
                url: &format!("{RENDERER}/preview.html"),
                is_main_frame: false,
                frame: Some(child.as_ref()),
                initiator: AdmitInitiator::MainFrame,
            },
            &ctx,
        )
        .allow
    );
}

/// ts: G22: with the flag on but no bound registry, every loopback subframe is refused
#[test]
fn g22_flag_on_without_registry_refuses_loopback_subframes() {
    let v1 = DesignFrameNavigationGuard::new();
    let own = HashSet::from([5173u16]);
    let ctx = make_ctx(true, None, &v1, &own);
    let main = StubFrame::main_frame();
    let child = app_frame_ref(StubFrame::child(60, "", "about:blank", main), Some(MAIN_ID));
    assert!(
        !decide_frame_navigation(
            &GuardNavigation {
                url: &format!("{APP_ORIGIN}/"),
                is_main_frame: false,
                frame: Some(child.as_ref()),
                initiator: AdmitInitiator::MainFrame,
            },
            &ctx,
        )
        .allow
    );
}

/// X1: a fresh subframe whose first navigation is a host-less `aiden-design:foo` URL is pinned to host `""`
/// and cannot later navigate to another host or external URL.
#[test]
fn x1_hostless_aiden_design_url_pins_frame_to_empty_host() {
    let clock = Arc::new(FakeClock::new(1000));
    let reg = make_registry(clock);
    let v1 = DesignFrameNavigationGuard::new();
    let own = HashSet::from([5173u16]);
    let ctx = make_ctx(true, Some(&reg), &v1, &own);
    let main = StubFrame::main_frame();

    // First navigation of a fresh subframe to a host-less `aiden-design:foo` URL succeeds and pins the frame.
    let fresh = app_frame_ref(StubFrame::child(70, "", "about:blank", main.clone()), Some(MAIN_ID));
    assert!(
        decide_frame_navigation(
            &GuardNavigation {
                url: "aiden-design:foo",
                is_main_frame: false,
                frame: Some(fresh.as_ref()),
                initiator: AdmitInitiator::MainFrame,
            },
            &ctx,
        )
        .allow
    );
    assert!(v1.has(70), "host-less aiden-design:foo must pin the subframe");

    // While still uncommitted, leaving for the web is refused.
    assert!(
        !decide_frame_navigation(
            &GuardNavigation {
                url: "https://example.com/",
                is_main_frame: false,
                frame: Some(fresh.as_ref()),
                initiator: AdmitInitiator::Other,
            },
            &ctx,
        )
        .allow
    );

    // Once showing `aiden-design:foo`, it cannot navigate to another host or non-design URL.
    let committed = app_frame_ref(StubFrame::child(70, "", "aiden-design:foo", main), Some(MAIN_ID));
    for disallowed in
        ["https://example.com/", "aiden-design://grant-a/design/hero.html", "about:blank", &format!("{APP_ORIGIN}/")]
    {
        assert!(
            !decide_frame_navigation(
                &GuardNavigation {
                    url: disallowed,
                    is_main_frame: false,
                    frame: Some(committed.as_ref()),
                    initiator: AdmitInitiator::Other,
                },
                &ctx,
            )
            .allow,
            "pinned host-less frame must not navigate to {disallowed}"
        );
    }

    // Navigating to another host-less `aiden-design:` URL (same empty host `""`) remains allowed.
    assert!(
        decide_frame_navigation(
            &GuardNavigation {
                url: "aiden-design:bar",
                is_main_frame: false,
                frame: Some(committed.as_ref()),
                initiator: AdmitInitiator::Other,
            },
            &ctx,
        )
        .allow
    );
}

//! port-of: main/services/design-canvas/frame-navigation.test.ts

use aiden_design_canvas::canvas_tools::frame_navigation::{DesignFrameNavigationGuard, FrameNavigation, GuardedFrame};

const PAGE: &str = "aiden-design://grant-a/design/hero.html";

fn frame(id: i64, url: &str) -> GuardedFrame {
    GuardedFrame { frame_tree_node_id: id, url: url.to_owned() }
}

/// ts: a design frame stays on its own aiden-design host
#[test]
fn design_frame_stays_on_its_own_aiden_design_host() {
    let guard = DesignFrameNavigationGuard::new();
    assert!(guard.allows(&FrameNavigation { is_main_frame: false, frame: Some(frame(7, "")), url: PAGE.to_owned() }));
    let showing = frame(7, PAGE);

    assert!(
        guard.allows(&FrameNavigation {
            is_main_frame: false,
            frame: Some(showing.clone()),
            url: format!("{PAGE}?v=2"),
        }),
        "a newer version"
    );
    assert!(
        guard.allows(&FrameNavigation {
            is_main_frame: false,
            frame: Some(showing.clone()),
            url: "aiden-design://grant-a/design/about.html".to_owned(),
        }),
        "a link to another workspace page"
    );
    for url in [
        "https://example.com/escape",
        "http://localhost:5173/",
        "about:blank",
        "data:text/html,<p>hi</p>",
        "file:///etc/hosts",
        "aiden-design://grant-b/design/hero.html",
    ] {
        assert!(
            !guard.allows(&FrameNavigation { is_main_frame: false, frame: Some(showing.clone()), url: url.to_owned() }),
            "{url}"
        );
    }
}

/// ts: a design frame that has not shown its page yet still cannot leave for the web
#[test]
fn uncommitted_design_frame_still_cannot_leave_for_web() {
    let guard = DesignFrameNavigationGuard::new();
    assert!(guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(3, "about:blank")),
        url: PAGE.to_owned(),
    }));
    assert!(!guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(3, "about:blank")),
        url: "https://example.com/".to_owned(),
    }));
    assert!(guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(3, "about:blank")),
        url: format!("{PAGE}?v=1"),
    }));
}

/// ts: other frames and the window itself are left alone, and a reload forgets old frames
#[test]
fn other_frames_left_alone_and_reset_forgets_old_frames() {
    let guard = DesignFrameNavigationGuard::new();
    assert!(guard.allows(&FrameNavigation {
        is_main_frame: true,
        frame: Some(frame(1, "app://index.html")),
        url: "https://example.com/".to_owned(),
    }));
    assert!(guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(9, "aiden-genui://artifact/1")),
        url: "aiden-genui://artifact/2".to_owned(),
    }));
    assert!(guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: None,
        url: "https://example.com/".to_owned(),
    }));

    assert!(guard.allows(&FrameNavigation { is_main_frame: false, frame: Some(frame(4, "")), url: PAGE.to_owned() }));
    assert!(!guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(4, "")),
        url: "about:blank".to_owned(),
    }));
    guard.reset();
    assert!(guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(4, "")),
        url: "about:blank".to_owned(),
    }));
}

/// C21: preserves `host:port` (matching JS `URL.host`) and pins empty-host `aiden-design:` URLs.
#[test]
fn design_host_preserves_port_and_pins_empty_host_urls() {
    let guard = DesignFrameNavigationGuard::new();
    let with_port = "aiden-design://grant-a:8080/design/hero.html";
    assert!(guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(21, "")),
        url: with_port.to_owned(),
    }));
    assert!(guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(21, with_port)),
        url: "aiden-design://grant-a:8080/design/about.html".to_owned(),
    }));
    assert!(!guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(21, with_port)),
        url: "aiden-design://grant-a:9090/design/about.html".to_owned(),
    }));
    assert!(!guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(21, with_port)),
        url: "aiden-design://grant-a/design/about.html".to_owned(),
    }));

    // Empty-host `aiden-design:foo` has JS `new URL("aiden-design:foo").host === ""`, which still pins.
    assert!(guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(22, "")),
        url: "aiden-design:foo".to_owned(),
    }));
    assert!(guard.has(22));
    assert!(!guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(22, "aiden-design:foo")),
        url: "https://example.com/".to_owned(),
    }));
    assert!(!guard.allows(&FrameNavigation {
        is_main_frame: false,
        frame: Some(frame(22, "aiden-design:foo")),
        url: PAGE.to_owned(),
    }));
}

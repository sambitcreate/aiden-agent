//! port-of: renderer/components/sidebar-primary-nav.test.tsx

use std::rc::Rc;

use aiden_shell::host::NavCapabilities;
use aiden_shell::look::Look;
use aiden_shell::primary_nav::PrimaryNav;
use aiden_ui::platform::Host;

use crate::support::{Piece, a11y_subtree, mount_el};

#[derive(Debug)]
struct Row {
    title: String,
    shortcut: Option<String>,
    current: bool,
    disabled: bool,
}

struct Nav {
    label: Option<String>,
    count: usize,
    rows: Vec<Row>,
}

fn caps(bots: bool, create_images: bool) -> NavCapabilities {
    NavCapabilities { scheduled: true, bots, create_images, ..NavCapabilities::default() }
}

fn render(f: impl FnOnce(&mut PrimaryNav<Piece>)) -> Nav {
    let mut nav = PrimaryNav::<Piece> {
        pathname: "/chat/chat-1".into(),
        caps: caps(true, false),
        new_agent_disabled: false,
        open_bot_shown_below: false,
        new_chat_in_shortcut: None,
        on_new_agent: Rc::new(|_, _| {}),
        on_new_chat_in: None,
        on_navigate: Rc::new(|_, _, _| {}),
    };
    f(&mut nav);
    let h = mount_el(nav.build(&Look::new(false, Host::MacOs, false, true)));
    let nodes = a11y_subtree(&h, "nav-primary");
    let navs: Vec<_> = nodes.iter().filter(|n| n["role"] == "navigation").collect();
    let rows = nodes
        .iter()
        .filter(|n| n["role"] == "button")
        .map(|n| Row {
            title: n["name"].as_str().unwrap_or_default().to_owned(),
            shortcut: n["shortcut"].as_str().map(str::to_owned),
            current: n["current"] == "page",
            disabled: n["states"].to_string().contains("disabled"),
        })
        .collect();
    Nav { label: navs.first().and_then(|n| n["name"].as_str().map(str::to_owned)), count: navs.len(), rows }
}

fn titles(nav: &Nav) -> Vec<&str> {
    nav.rows.iter().map(|r| r.title.as_str()).collect()
}

/// ts: with both flags off the nav is exactly New Agent, Scheduled, Bots
#[test]
fn the_nav_is_exactly_new_agent_scheduled_bots() {
    let nav = render(|_| {});
    assert_eq!(nav.count, 1);
    assert_eq!(nav.label.as_deref(), Some("Primary"));
    assert_eq!(titles(&nav), ["New Agent", "Scheduled", "Bots"]);
    assert_eq!(titles(&render(|n| n.caps = caps(false, false))), ["New Agent", "Scheduled"]);
    // v0.1 offers New Agent and New chat in… only (D26).
    let v01 = render(|n| {
        n.caps = NavCapabilities::V0_1;
        n.on_new_chat_in = Some(Rc::new(|_, _| {}));
    });
    assert_eq!(titles(&v01), ["New Agent", "New chat in…"]);
}

/// ts: the Images row appears only with its capability, after the existing rows, and no Design row exists
#[test]
fn the_images_row_appears_only_with_its_capability() {
    assert_eq!(titles(&render(|n| n.caps = caps(false, true))), ["New Agent", "Scheduled", "Images"]);
    let all = render(|n| n.caps = caps(true, true));
    assert_eq!(titles(&all), ["New Agent", "Scheduled", "Bots", "Images"]);
    assert!(!titles(&all).contains(&"Design"));
}

/// ts: the current row follows the path, including nested studio routes
#[test]
fn the_current_row_follows_the_path() {
    let current = |path: &str| {
        let nav = render(|n| {
            n.pathname = path.to_owned();
            n.caps = caps(true, true);
        });
        nav.rows.iter().filter(|r| r.current).map(|r| r.title.clone()).collect::<Vec<_>>()
    };
    assert_eq!(current("/images"), ["Images"]);
    assert!(current("/design").is_empty());
    assert_eq!(current("/images/workflow-1"), ["Images"]);
    assert_eq!(current("/bots/bot-1"), ["Bots"]);
    assert_eq!(current("/scheduled"), ["Scheduled"]);
    assert!(current("/chat/chat-1").is_empty());
}

/// ts: with the open Bot's Inbox row selected below, Bots doesn't read as selected too
#[test]
fn bots_is_not_current_with_the_open_bot_below() {
    let nav = render(|n| {
        n.pathname = "/bots/bot-1/chat".into();
        n.caps = caps(true, true);
        n.open_bot_shown_below = true;
    });
    assert!(nav.rows.iter().all(|r| !r.current));
}

/// ts: New Agent reflects its disabled state and nothing else is disabled
#[test]
fn new_agent_reflects_its_disabled_state() {
    let nav = render(|n| {
        n.new_agent_disabled = true;
        n.caps = caps(true, true);
    });
    let disabled: Vec<&str> = nav.rows.iter().filter(|r| r.disabled).map(|r| r.title.as_str()).collect();
    assert_eq!(disabled, ["New Agent"]);
}

/// ts: New chat in… sits beside New Agent only when offered, and follows its disabled state
#[test]
fn new_chat_in_sits_beside_new_agent_only_when_offered() {
    assert!(!titles(&render(|_| {})).contains(&"New chat in…"));
    let offered = render(|n| {
        n.on_new_chat_in = Some(Rc::new(|_, _| {}));
        n.new_chat_in_shortcut = Some("Meta+Shift+N".into());
    });
    assert_eq!(titles(&offered)[..3], ["New Agent", "New chat in…", "Scheduled"]);
    assert_eq!(offered.rows[1].shortcut.as_deref(), Some("Meta+Shift+N"));
    let disabled = render(|n| {
        n.on_new_chat_in = Some(Rc::new(|_, _| {}));
        n.new_agent_disabled = true;
    });
    let names: Vec<&str> = disabled.rows.iter().filter(|r| r.disabled).map(|r| r.title.as_str()).collect();
    assert_eq!(names, ["New Agent", "New chat in…"]);
}

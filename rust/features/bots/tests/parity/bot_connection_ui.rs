//! port-of: renderer/components/bots/bot-connection-ui.test.tsx

use aiden_feature_bots::connect_card::{ConnectCardEntry, ConnectCardHost, ConnectCardStatus, connect_card};
use aiden_rune_test::Harness;
use rune::{Cx, El};

struct ConnectHost {
    card: ConnectCardEntry,
    connect_label: String,
    busy: bool,
    has_dismiss: bool,
    has_add_to_bot: bool,
    calls: Vec<String>,
}

impl ConnectHost {
    fn new(status: ConnectCardStatus, plugin_id: &str) -> Self {
        Self {
            card: ConnectCardEntry {
                plugin_id: plugin_id.to_owned(),
                reason: "So I can sort your inbox each morning.".to_owned(),
                status,
            },
            connect_label: "Connect".to_owned(),
            busy: false,
            has_dismiss: true,
            has_add_to_bot: false,
            calls: Vec::new(),
        }
    }
}

impl ConnectCardHost for ConnectHost {
    fn connect_card(&self) -> &ConnectCardEntry {
        &self.card
    }
    fn connect_label(&self) -> &str {
        &self.connect_label
    }
    fn connect_busy(&self) -> bool {
        self.busy
    }
    fn connect_has_dismiss(&self) -> bool {
        self.has_dismiss
    }
    fn connect_has_add_to_bot(&self) -> bool {
        self.has_add_to_bot
    }
    fn connect_on_connect(&mut self, plugin_id: &str) {
        self.calls.push(format!("connect:{plugin_id}"));
    }
    fn connect_on_dismiss(&mut self, plugin_id: &str) {
        self.calls.push(format!("dismiss:{plugin_id}"));
    }
    fn connect_on_add_to_bot(&mut self, plugin_id: &str) {
        self.calls.push(format!("add:{plugin_id}"));
    }
}

fn view(host: &ConnectHost, cx: &mut Cx<ConnectHost>) -> El {
    connect_card(host, cx)
}

fn mount(host: ConnectHost) -> Harness<ConnectHost> {
    Harness::mount(host, view, (720.0, 480.0), false)
}

fn text(h: &Harness<ConnectHost>) -> String {
    h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join("")
}

fn button_names(h: &Harness<ConnectHost>) -> Vec<String> {
    h.all_by_role("button").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn sorted_buttons(h: &Harness<ConnectHost>) -> Vec<String> {
    let mut names = button_names(h);
    names.sort();
    names
}

fn click_named(h: &mut Harness<ConnectHost>, name: &str) {
    let node = h.by_role("button", name).unwrap_or_else(|| panic!("button {name}"));
    let key = node.key().to_owned();
    assert!(h.click(&key), "click {name}");
    h.settle();
}

fn a11y_states(h: &Harness<ConnectHost>, key: &str) -> Vec<String> {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
        .and_then(|n| n.get("states").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn is_disabled(h: &Harness<ConnectHost>, button: &aiden_rune_test::Node) -> bool {
    a11y_states(h, button.key()).iter().any(|s| s == "disabled")
}

/// ts: a pending card shows the app's name and why, and offers Connect and Not now
#[test]
fn a_pending_card_shows_the_apps_name_and_why_and_offers_connect_and_not_now() {
    let h = mount(ConnectHost::new(ConnectCardStatus::Pending, "gmail"));
    let view_text = text(&h);
    assert!(view_text.starts_with("Gmail"), "{view_text:?}");
    assert!(view_text.contains("So I can sort your inbox each morning."), "{view_text:?}");
    assert_eq!(sorted_buttons(&h), vec!["Connect Gmail", "Not now for Gmail"]);
    let group = h.by_role("group", "Connect Gmail").expect("group");
    assert_eq!(group.info.label.as_deref(), Some("Connect Gmail"));
}

/// ts: Connect and Not now call their handlers with the plugin id
#[test]
fn connect_and_not_now_call_their_handlers_with_the_plugin_id() {
    let mut h = mount(ConnectHost::new(ConnectCardStatus::Pending, "gmail"));
    click_named(&mut h, "Connect Gmail");
    click_named(&mut h, "Not now for Gmail");
    assert_eq!(h.state().calls, vec!["connect:gmail", "dismiss:gmail"]);
}

/// ts: a connected card shows Connected with no actions
#[test]
fn a_connected_card_shows_connected_with_no_actions() {
    let h = mount(ConnectHost::new(ConnectCardStatus::Connected, "gmail"));
    let view_text = text(&h);
    assert!(view_text.contains("Gmail"));
    assert!(view_text.contains("Connected ✓"));
    assert!(h.all_by_role("button").is_empty());
}

/// ts: a dismissed card stays as a quiet record with no actions
#[test]
fn a_dismissed_card_stays_as_a_quiet_record_with_no_actions() {
    let h = mount(ConnectHost::new(ConnectCardStatus::Dismissed, "gmail"));
    let view_text = text(&h);
    assert!(view_text.contains("Gmail"));
    assert!(view_text.contains("Not connected"));
    assert!(!view_text.contains("Connected ✓"));
    assert!(h.all_by_role("button").is_empty());
}

/// ts: an app connected in Aiden but left out of the Bot's access is the same Connect card, and Connect adds it to this Bot
#[test]
fn an_app_connected_in_aiden_but_left_out_of_the_bots_access_is_the_same_connect_card_and_connect_adds_it_to_this_bot()
{
    let mut host = ConnectHost::new(ConnectCardStatus::NeedsAccess, "notion");
    host.has_add_to_bot = true;
    let mut h = mount(host);
    assert_eq!(
        h.by_role("group", "Connect Notion").and_then(|n| n.info.label.clone()),
        Some("Connect Notion".to_owned())
    );
    assert!(text(&h).contains("So I can sort your inbox each morning."));
    assert_eq!(sorted_buttons(&h), vec!["Connect Notion", "Not now for Notion"]);
    click_named(&mut h, "Connect Notion");
    click_named(&mut h, "Not now for Notion");
    assert_eq!(
        h.state().calls,
        vec!["add:notion", "dismiss:notion"],
        "nothing is added without the tap, and nothing new is connected"
    );

    let mut busy_host = ConnectHost::new(ConnectCardStatus::NeedsAccess, "notion");
    busy_host.has_add_to_bot = true;
    busy_host.has_dismiss = false;
    busy_host.busy = true;
    let mut busy = mount(busy_host);
    let button = busy.by_role("button", "Connect Notion").expect("Connect Notion");
    assert!(is_disabled(&busy, &button), "disabled while busy");
    let key = button.key().to_owned();
    assert!(busy.click(&key));
    busy.settle();
    assert!(busy.state().calls.is_empty(), "a disabled button does not press");
}

/// ts: where the Bot's access can't be changed, a needs-access card falls back to Connect
#[test]
fn where_the_bots_access_cant_be_changed_a_needs_access_card_falls_back_to_connect() {
    let mut host = ConnectHost::new(ConnectCardStatus::NeedsAccess, "notion");
    host.connect_label = "Finish on Studio".to_owned();
    host.has_dismiss = false;
    let h = mount(host);
    assert_eq!(button_names(&h), vec!["Connect Notion"]);
    assert!(!text(&h).contains("Connected ✓"));
    assert!(text(&h).contains("Finish on Studio"));
}

/// ts: a busy card disables Connect
#[test]
fn a_busy_card_disables_connect() {
    let mut host = ConnectHost::new(ConnectCardStatus::Pending, "gmail");
    host.busy = true;
    let mut h = mount(host);
    let button = h.by_role("button", "Connect Gmail").expect("Connect Gmail");
    assert!(is_disabled(&h, &button));
    let key = button.key().to_owned();
    assert!(h.click(&key));
    h.settle();
    assert!(h.state().calls.is_empty(), "pressed while disabled");
}

/// ts: phones can relabel Connect without changing its accessible name
#[test]
fn phones_can_relabel_connect_without_changing_its_accessible_name() {
    let mut host = ConnectHost::new(ConnectCardStatus::Pending, "gmail");
    host.connect_label = "Finish on your Mac".to_owned();
    let h = mount(host);
    assert!(text(&h).contains("Finish on your Mac"));
    assert!(button_names(&h).iter().any(|name| name == "Connect Gmail"));
}

/// ts: a card on a paired Mac that cannot dismiss it offers only the host's Connect
#[test]
fn a_card_on_a_paired_mac_that_cannot_dismiss_it_offers_only_the_hosts_connect() {
    let mut host = ConnectHost::new(ConnectCardStatus::Pending, "gmail");
    host.connect_label = "Finish on Studio".to_owned();
    host.has_dismiss = false;
    let h = mount(host);
    assert!(text(&h).contains("Finish on Studio"));
    assert_eq!(button_names(&h), vec!["Connect Gmail"]);
}

/// ts: a card for an unknown plugin renders nothing
#[test]
fn a_card_for_an_unknown_plugin_renders_nothing() {
    let h = mount(ConnectHost::new(ConnectCardStatus::Pending, "made-up"));
    assert!(h.elements().iter().all(|e| e.text.is_none() && e.label.is_none()));
}

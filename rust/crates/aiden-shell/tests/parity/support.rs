//! Shared fixtures: a [`FakeShell`] with workspaces and chats, mounted in the full chat shell or
//! the sidebar alone.

#![allow(dead_code, reason = "shared helpers; not every module uses each one")]

use aiden_rune_test::Harness;
use aiden_shell::fake::FakeShell;
use aiden_shell::host::{ChipData, GitInfo, SidebarChat, TopBarData};
use aiden_shell::look::Look;
use aiden_shell::split::chat_shell;
use aiden_ui::platform::Host;
use rune::{Cx, El, Key, KeyEvent, Mods, el};

pub const WIDE: (f32, f32) = (1280.0, 800.0);

/// The platform the tests run on, so `mod` chords match the shell's ⌘ / Ctrl.
pub fn host() -> Host {
    if cfg!(target_os = "macos") { Host::MacOs } else { Host::Linux }
}

/// A chat in `ws`, last active at `at`.
pub fn chat(id: &str, ws: &str, title: &str, at: f64) -> SidebarChat {
    SidebarChat::new(id, ws, title, at)
}

/// One workspace "Aiden" holding `titles` (newest first), expanded, the first chat open.
pub fn one_workspace(titles: &[&str]) -> FakeShell {
    let mut s = FakeShell::new(host(), WIDE);
    s.data.now = 10_000_000.0;
    s.data.workspaces = vec![FakeShell::workspace("w1", "Aiden", 1.0)];
    s.data.chats = titles
        .iter()
        .enumerate()
        .map(|(i, t)| chat(&format!("c{}", i + 1), "w1", t, 9_000_000.0 - i as f64 * 1000.0))
        .collect();
    s.data.open_chat = s.data.chats.first().map(|c| c.id.clone());
    s.ui.expanded.insert("w1".to_owned());
    s.top = TopBarData {
        chat_id: s.data.open_chat.clone(),
        title: titles.first().map(|t| (*t).to_owned()).unwrap_or_default(),
        persisted: true,
        workspace: Some(chip("Aiden", true, Some(git("main", false)))),
    };
    s
}

/// A chip for a folder workspace.
pub fn chip(name: &str, access: bool, git: Option<GitInfo>) -> ChipData {
    ChipData { name: name.to_owned(), folder_path: Some(format!("/Users/me/{name}")), access, git, no_workspace: false }
}

pub fn git(branch: &str, detached: bool) -> GitInfo {
    GitInfo { is_repo: true, branch: (!detached).then(|| branch.to_owned()), detached }
}

/// The conversation page stand-in.
fn page() -> El {
    el().key("conversation").role("main").label("Conversation").focusable(true).grow(1.0).w_full()
}

fn shell_view(s: &FakeShell, cx: &mut Cx<FakeShell>) -> El {
    chat_shell(s, cx, page())
}

/// Mounts the full chat shell.
pub fn mount(s: FakeShell) -> Harness<FakeShell> {
    let (viewport, dark) = (s.ui.viewport, s.ui.dark);
    let mut h = Harness::mount(s, shell_view, viewport, dark);
    h.settle();
    h
}

/// The look a state renders with.
pub fn look_of(s: &FakeShell) -> Look {
    Look::new(s.ui.dark, s.ui.host, s.ui.translucent_sidebar, false)
}

/// A key event with modifiers.
pub fn key(key: Key, mods: Mods) -> KeyEvent {
    KeyEvent { key, mods }
}

/// Sends a raw key event and commits a frame.
pub fn send(h: &mut Harness<FakeShell>, ev: KeyEvent) {
    h.rt.key(ev);
    h.rt.frame(0.0);
}

/// F6 (or ⇧F6).
pub fn f6(shift: bool) -> KeyEvent {
    key(Key::Function(6), Mods { shift, ..Mods::default() })
}

/// Holds modifiers for the next pointer press.
pub fn hold(h: &mut Harness<FakeShell>, mods: Mods) {
    h.rt.physical_input(rune::PhysicalInput::Modifiers(mods));
}

/// The ⌘ (macOS) or Ctrl modifier the shell reads as `cmd`.
pub fn cmd() -> Mods {
    Mods { cmd: true, ..Mods::default() }
}

pub fn shift() -> Mods {
    Mods { shift: true, ..Mods::default() }
}

/// The keys of every element matching `role`, in order.
pub fn keys_with_role(h: &Harness<FakeShell>, role: &str) -> Vec<String> {
    h.all_by_role(role).iter().map(|n| n.key().rsplit('/').next().unwrap_or_default().to_owned()).collect()
}

/// The last segment of the focused key.
pub fn focused(h: &Harness<FakeShell>) -> Option<String> {
    h.focused().map(|k| k.rsplit('/').next().unwrap_or_default().to_owned())
}

/// The accessible names of a menu's items, in order.
pub fn menu_items(h: &Harness<FakeShell>) -> Vec<String> {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && matches!(e.role, "menuitem" | "menuitemradio" | "menuitemcheckbox"))
        .filter_map(|e| e.label.clone().or(e.text.clone()))
        .collect()
}

/// The AccessKit node keyed `key` (its last segment), as JSON.
pub fn a11y_node<S: 'static>(h: &Harness<S>, key: &str) -> Option<serde_json::Value> {
    fn find(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(|k| k.as_str()).is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))) {
            return Some(v.clone());
        }
        match v {
            serde_json::Value::Array(items) => items.iter().find_map(|i| find(i, key)),
            serde_json::Value::Object(o) => o.values().find_map(|i| find(i, key)),
            _ => None,
        }
    }
    find(&h.a11y(), key)
}

/// An element's AccessKit states (`checked`, `expanded`, `collapsed`, `disabled`, …).
pub fn states<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
    a11y_node(h, key)
        .and_then(|n| n.get("states").cloned())
        .and_then(|s| serde_json::from_value(s).ok())
        .unwrap_or_default()
}

/// What Tab reaches inside the chat list, in order, by accessible name: Tab from the search
/// field until the footer's Settings.
pub fn list_tab_stops(h: &mut Harness<FakeShell>) -> Vec<String> {
    h.focus(aiden_shell::sidebar::SEARCH_KEY);
    let mut out = Vec::new();
    for _ in 0..40 {
        h.press("Tab");
        let Some(k) = focused(h) else { break };
        if k == aiden_shell::sidebar::SETTINGS_KEY {
            break;
        }
        if k.starts_with("chat-") || k.starts_with("ws-") || k.starts_with("draft-") {
            out.push(h.by_key(&k).and_then(|n| n.name().map(str::to_owned)).unwrap_or(k));
        }
    }
    out
}

/// The accessible name of the focused element.
pub fn focused_name(h: &Harness<FakeShell>) -> Option<String> {
    let k = focused(h)?;
    h.by_key(&k).and_then(|n| n.name().map(str::to_owned))
}

/// Script focus (no keyboard modality), as `element.focus()` from code.
pub fn script_focus(h: &mut Harness<FakeShell>, key: &str) {
    let key = key.to_owned();
    h.update(move |_, tx| tx.focus(key, false));
}

/// A static piece of UI, mounted on its own.
pub struct Piece {
    pub el: El,
}

fn piece_view(s: &Piece, _cx: &mut Cx<Piece>) -> El {
    rune::col().w_full().h_full().child(s.el.clone())
}

/// Mounts `el` in a 400×200 window.
pub fn mount_el(el: El) -> Harness<Piece> {
    Harness::mount(Piece { el }, piece_view, (400.0, 200.0), false)
}

/// Every AccessKit node under (and including) `key`, depth first, as JSON.
pub fn a11y_subtree<S: 'static>(h: &Harness<S>, key: &str) -> Vec<serde_json::Value> {
    fn walk(v: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
        out.push(v.clone());
        if let Some(children) = v.get("children").and_then(|c| c.as_array()) {
            for c in children {
                walk(c, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Some(root) = a11y_node(h, key) {
        walk(&root, &mut out);
    }
    out
}

/// The accessible names under `key`, in order.
pub fn a11y_names<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
    a11y_subtree(h, key).iter().filter_map(|n| n.get("name").and_then(|v| v.as_str()).map(str::to_owned)).collect()
}

/// The roles under `key`, in order.
pub fn a11y_roles<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
    a11y_subtree(h, key).iter().filter_map(|n| n.get("role").and_then(|v| v.as_str()).map(str::to_owned)).collect()
}

/// ARIA `aria-busy` of the element keyed `key` (the JSON dump leaves it out).
pub fn busy<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    let tree = h.rt.accessibility_tree();
    tree.nodes
        .iter()
        .find(|(_, n)| n.author_id().is_some_and(|a| a == key || a.ends_with(&format!("/{key}"))))
        .is_some_and(|(_, n)| n.is_busy())
}

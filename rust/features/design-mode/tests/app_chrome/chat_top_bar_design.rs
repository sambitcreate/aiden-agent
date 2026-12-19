//! port-of: renderer/components/chat-top-bar-design.test.tsx

use std::rc::Rc;

use aiden_feature_design_mode::app_chrome::design_mode::{
    ChatDesignMeta, DesignModeControls, DesignModeSaveOutcome, DesignModeSource, DesignModeStore, WorkspaceDesignMeta,
};
use aiden_feature_design_mode::app_chrome::top_bar::{
    CHAT_TITLE_MENU_KEY, CHAT_TITLE_TEXT_KEY, ChatTitleMenuState, DESIGN_MODE_TOGGLE_KEY, FoldablePlacement,
    FoldableToolbarAction, MORE_WORKSPACE_TOOLS_KEY, WorkspaceToolButtonsState, WorkspaceToolsHandlers,
    chat_title_menu_view, design_mode_toggle_view, workspace_tool_buttons_view,
};
use aiden_keymap::{KeyboardPlatform, aria_key_shortcut_for_platform, pretty_accelerator_for_platform};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::layers::LayerStack;
use aiden_ui::{Pal, Type};
use rune::{Cx, El, col};

struct TopBarTestState {
    store: DesignModeStore,
    open_chat_id: String,
    bar_chat_id: String,
    saved: Vec<(String, bool)>,
    held_saves: Vec<(u64, String, bool)>,
}

impl TopBarTestState {
    fn new(open_chat_id: &str, bar_chat_id: &str, design_mode_cap: bool) -> Self {
        let mut store = DesignModeStore::new(design_mode_cap);
        let ws = WorkspaceDesignMeta {
            id: "site".to_owned(),
            name: "site".to_owned(),
            folder_path: Some("/Users/person/site".to_owned()),
            no_workspace: false,
        };
        let plain = ChatDesignMeta::project("plain-chat", "Plain", "site");
        let mut bot = ChatDesignMeta::project("bot-chat", "Bot", "site");
        bot.bot_id = Some("bot-1".to_owned());
        store.set_workspaces(Some(vec![ws]));
        store.set_chat(plain.clone());
        store.set_chat(bot.clone());
        store.set_sidebar_chats(vec![plain, bot]);
        Self {
            store,
            open_chat_id: open_chat_id.to_owned(),
            bar_chat_id: bar_chat_id.to_owned(),
            saved: Vec::new(),
            held_saves: Vec::new(),
        }
    }

    fn release_first_save(&mut self) {
        if self.held_saves.is_empty() {
            return;
        }
        let (save_id, chat_id, enabled) = self.held_saves.remove(0);
        let mut updated = ChatDesignMeta::project(chat_id, "Plain", "site");
        updated.design_mode = if enabled { Some(true) } else { None };
        self.store.settle_save(save_id, DesignModeSaveOutcome::Saved(Some(updated)));
    }
}

fn top_bar_view(s: &TopBarTestState, _cx: &mut Cx<TopBarTestState>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 13.0);
    let controls = s.store.controls(Some(&s.open_chat_id));
    let on_toggle = Rc::new(|st: &mut TopBarTestState, enabled: bool, source: DesignModeSource, _: &mut rune::Tx| {
        let cid = st.open_chat_id.clone();
        if let Some(save_id) = st.store.set(&cid, enabled, source) {
            st.saved.push((cid.clone(), enabled));
            st.held_saves.push((save_id, cid, enabled));
        }
    });
    let mut root = col().w_full().h_full().fill(p.window_base);
    if let Some(btn) = design_mode_toggle_view(
        Some(&s.bar_chat_id),
        controls.as_ref(),
        KeyboardPlatform::Darwin,
        None,
        on_toggle,
        &p,
        &t,
    ) {
        root = root.child(btn);
    }
    root
}

fn a11y_node_by_key<'a>(tree: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if tree.get("key").and_then(serde_json::Value::as_str) == Some(key) {
        return Some(tree);
    }
    for child in tree.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
        if let Some(found) = a11y_node_by_key(child, key) {
            return Some(found);
        }
    }
    None
}

fn has_state(node: &serde_json::Value, state: &str) -> bool {
    node.get("states")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|arr| arr.iter().any(|s| s.as_str() == Some(state)))
}

/// ts: the Design mode button turns design mode on and off and shows which
#[test]
fn design_mode_button_turns_design_mode_on_and_off_and_shows_which() {
    let mut h =
        Harness::mount(TopBarTestState::new("plain-chat", "plain-chat", true), top_bar_view, (600.0, 200.0), false);
    let button = h.by_role("button", "Design mode").expect("Design mode button");
    let a11y = h.a11y();
    let node = a11y_node_by_key(&a11y, DESIGN_MODE_TOGGLE_KEY).expect("toggle a11y node");
    assert!(!has_state(node, "checked"), "initially unpressed");
    assert_eq!(
        node.get("description").and_then(serde_json::Value::as_str),
        aria_key_shortcut_for_platform(Some("Command+Shift+L"), KeyboardPlatform::Darwin).as_deref()
    );
    assert_eq!(
        button.info.help.as_deref(),
        Some(
            format!(
                "Design mode ({})",
                pretty_accelerator_for_platform(Some("Command+Shift+L"), KeyboardPlatform::Darwin)
            )
            .as_str()
        )
    );

    h.click_node(&button);
    let a11y = h.a11y();
    let node = a11y_node_by_key(&a11y, DESIGN_MODE_TOGGLE_KEY).expect("toggle a11y node");
    assert!(has_state(node, "checked"), "pressed immediately while save is in flight");
    assert_eq!(h.state().store.chat("plain-chat").and_then(|c| c.design_mode), Some(true));
    assert_eq!(h.state().saved, vec![("plain-chat".to_owned(), true)]);
    assert_eq!(h.state().held_saves.len(), 1, "the save has not finished");
    h.update(|s, _| s.release_first_save());

    let button = h.by_role("button", "Design mode").expect("Design mode button");
    h.click_node(&button);
    let a11y = h.a11y();
    let node = a11y_node_by_key(&a11y, DESIGN_MODE_TOGGLE_KEY).expect("toggle a11y node");
    assert!(!has_state(node, "checked"), "unpressed immediately on second click");
    assert_eq!(h.state().saved, vec![("plain-chat".to_owned(), true), ("plain-chat".to_owned(), false)]);
    h.update(|s, _| s.release_first_save());
    let a11y = h.a11y();
    let node = a11y_node_by_key(&a11y, DESIGN_MODE_TOGGLE_KEY).expect("toggle a11y node");
    assert!(!has_state(node, "checked"));
}

/// ts: there is no Design mode button while the flag is off, in a Bot chat, or for another chat
#[test]
fn no_design_mode_button_when_flag_off_bot_chat_or_other_chat() {
    let flag_off =
        Harness::mount(TopBarTestState::new("plain-chat", "plain-chat", false), top_bar_view, (600.0, 200.0), false);
    assert!(flag_off.by_role("button", "Design mode").is_none(), "flag off");

    let bot = Harness::mount(TopBarTestState::new("bot-chat", "bot-chat", true), top_bar_view, (600.0, 200.0), false);
    assert!(bot.by_role("button", "Design mode").is_none(), "Bot chat");

    let mismatched =
        Harness::mount(TopBarTestState::new("plain-chat", "bot-chat", true), top_bar_view, (600.0, 200.0), false);
    assert!(mismatched.by_role("button", "Design mode").is_none(), "another chat's controls");
    assert!(mismatched.state().saved.is_empty());
}

struct ToolbarTestState {
    tools: WorkspaceToolButtonsState,
    design_on: bool,
    layers: LayerStack,
    selected: Vec<String>,
}

impl ToolbarTestState {
    fn new(width: f32, design_on: bool) -> Self {
        let mut tools = WorkspaceToolButtonsState::new("plain-chat", width);
        tools.foldable = vec![
            FoldableToolbarAction::new("quick-view", "Show Quick View", FoldablePlacement::Leading),
            FoldableToolbarAction::new("terminal", "Show terminal", FoldablePlacement::Tools),
        ];
        Self { tools, design_on, layers: LayerStack::new(), selected: Vec::new() }
    }
}

fn toolbar_view(s: &ToolbarTestState, _cx: &mut Cx<ToolbarTestState>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 13.0);
    let controls = DesignModeControls { chat_id: "plain-chat".to_owned(), on: s.design_on };
    let handlers = WorkspaceToolsHandlers {
        on_select_foldable: Rc::new(|st: &mut ToolbarTestState, key: &str, _| {
            st.selected.push(key.to_owned());
            st.tools.set_overflow_open(&mut st.layers, false, false);
        }),
        on_select_tool: Rc::new(|st: &mut ToolbarTestState, key: &str, _| {
            st.selected.push(key.to_owned());
            st.tools.set_overflow_open(&mut st.layers, false, false);
        }),
        on_toggle_menu: Rc::new(|st: &mut ToolbarTestState, by_keys: bool, _| {
            let next = !st.tools.overflow_menu.open;
            st.tools.set_overflow_open(&mut st.layers, next, by_keys);
        }),
        on_dismiss_menu: Rc::new(|st: &mut ToolbarTestState, _| {
            st.tools.set_overflow_open(&mut st.layers, false, false);
        }),
    };
    col().w_full().h_full().fill(p.window_base).child(workspace_tool_buttons_view(
        &s.tools,
        Some(&controls),
        handlers,
        &p,
        &t,
    ))
}

/// ts: a tight header in design mode, like its chat column, moves Quick View and Terminal into the tools menu
#[test]
fn tight_header_in_design_mode_moves_quick_view_and_terminal_into_tools_menu() {
    let roomy = Harness::mount(ToolbarTestState::new(1000.0, true), toolbar_view, (1000.0, 400.0), false);
    assert!(roomy.by_role("button", "Show Quick View").is_some(), "roomy header keeps Quick View");
    assert!(roomy.by_role("button", "Show terminal").is_some(), "roomy header keeps Terminal");

    let mut tight = Harness::mount(ToolbarTestState::new(360.0, true), toolbar_view, (360.0, 400.0), false);
    assert!(tight.by_role("button", "Show Quick View").is_none(), "Quick View folds away");
    assert!(tight.by_role("button", "Show terminal").is_none(), "Terminal folds away");
    assert!(tight.by_role("button", "More workspace tools").is_some());

    tight.focus(MORE_WORKSPACE_TOOLS_KEY);
    tight.press("Enter");
    let items = tight.all_by_role("menuitem");
    let first_two: Vec<&str> = items.iter().take(2).filter_map(|n| n.name()).collect();
    assert_eq!(first_two, vec!["Show Quick View", "Show terminal"], "they lead the menu");
    tight.click_node(&items[1]);
    assert_eq!(tight.state().selected, vec!["terminal".to_owned()]);

    let narrow_outside = Harness::mount(ToolbarTestState::new(360.0, false), toolbar_view, (360.0, 400.0), false);
    assert!(narrow_outside.by_role("button", "Show Quick View").is_some(), "Quick View stays outside design mode");
    assert!(narrow_outside.by_role("button", "Show terminal").is_some(), "Terminal stays outside design mode");
}

struct TitleTestState {
    menu: ChatTitleMenuState,
}

fn title_view(s: &TitleTestState, _cx: &mut Cx<TitleTestState>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 13.0);
    col().w(120.0).h(80.0).fill(p.window_base).child(chat_title_menu_view(
        &s.menu,
        Rc::new(|st: &mut TitleTestState, _| st.menu.menu_open = !st.menu.menu_open),
        &p,
        &t,
    ))
}

/// ts: a truncated chat title keeps its full text as the name and on hover
#[test]
fn truncated_chat_title_keeps_full_text_as_name_and_on_hover() {
    let full = "Design chat for the landing page and its pricing section";
    for persisted in [true, false] {
        let h = Harness::mount(
            TitleTestState { menu: ChatTitleMenuState::new(full, persisted) },
            title_view,
            (120.0, 80.0),
            false,
        );
        if persisted {
            let btn = h.by_role("button", full).expect("menu button is named by the whole title");
            assert_eq!(btn.info.key.as_deref(), Some(CHAT_TITLE_MENU_KEY));
            assert_eq!(btn.info.help.as_deref(), Some(full));
        }
        let title_el = h.by_key(CHAT_TITLE_TEXT_KEY).expect("title text element");
        assert_eq!(title_el.info.text.as_deref(), Some(full));
        assert_eq!(title_el.info.help.as_deref(), Some(full), "hovering the title shows all of it");
    }
}

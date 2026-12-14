//! port-of: renderer/components/chat-top-bar-subagents.test.tsx

use std::path::PathBuf;

use aiden_rune_test::Harness;
use aiden_shell::host::{
    ChatTopBarHost, ChipData, ShellUi, ShellUiAccess, SidebarChat, SidebarData, SidebarHost, TopBarData, TopBarToolTab,
    TopBarTools,
};
use aiden_shell::look::Look;
use aiden_shell::top_bar::{TOOLS_MENU_KEY, chat_top_bar, workspace_tools_menu};
use aiden_shell_core::sidebar::GroupMenuItem;
use aiden_ui::platform::Host;
use rune::{Cx, El, Tx, col};

struct TopBarSubagentsHost {
    ui: ShellUi,
    top: TopBarData,
    sidebar: SidebarData,
    tools: TopBarTools,
    shown_tools: Vec<TopBarToolTab>,
}

impl TopBarSubagentsHost {
    fn new(has_workspace: bool, subagents_enabled: bool) -> Self {
        let mut ui = ShellUi::new(Host::MacOs, (1000.0, 200.0), true, 0.0);
        ui.sync_top_bar_chat(Some("chat-1"));
        let sidebar = SidebarData {
            chats: vec![SidebarChat::new("chat-1", "ws-1", "Chat", 0.0)],
            open_chat: Some("chat-1".to_owned()),
            ..SidebarData::default()
        };
        Self {
            ui,
            top: TopBarData {
                chat_id: Some("chat-1".to_owned()),
                title: "Chat".to_owned(),
                persisted: true,
                workspace: has_workspace.then(|| ChipData {
                    name: "Workspace".to_owned(),
                    folder_path: None,
                    access: false,
                    git: None,
                    no_workspace: false,
                }),
            },
            sidebar,
            tools: TopBarTools { has_workspace, subagents_enabled, ..TopBarTools::default() },
            shown_tools: Vec::new(),
        }
    }
}

impl ShellUiAccess for TopBarSubagentsHost {
    fn ui(&self) -> &ShellUi {
        &self.ui
    }
    fn ui_mut(&mut self) -> &mut ShellUi {
        &mut self.ui
    }
}

impl SidebarHost for TopBarSubagentsHost {
    fn sidebar(&self) -> &SidebarData {
        &self.sidebar
    }
    fn open_chat(&mut self, _id: &str, _tx: &mut Tx) {}
    fn new_chat(&mut self, _workspace_id: Option<&str>, _tx: &mut Tx) {}
    fn new_chat_in(&mut self, _tx: &mut Tx) {}
    fn navigate(&mut self, _path: &str, _tx: &mut Tx) {}
    fn rename_chat(&mut self, _id: &str, _title: &str) -> Result<(), String> {
        Ok(())
    }
    fn delete_chat(&mut self, _id: &str) -> Result<(), String> {
        Ok(())
    }
    fn add_workspace_folder(&mut self, _path: PathBuf, _tx: &mut Tx) {}
    fn new_empty_workspace(&mut self, _tx: &mut Tx) {}
    fn workspace_action(&mut self, _workspace_id: &str, _item: GroupMenuItem, _tx: &mut Tx) {}
    fn retry_load(&mut self, _tx: &mut Tx) {}
    fn persist(&mut self, _key: &str, _value: String) {}
}

impl ChatTopBarHost for TopBarSubagentsHost {
    fn top_bar(&self) -> &TopBarData {
        &self.top
    }
    fn rename_open_chat(&mut self, title: &str) -> Result<(), String> {
        self.top.title = title.to_owned();
        Ok(())
    }
    fn top_bar_tools(&self) -> Option<TopBarTools> {
        Some(self.tools.clone())
    }
    fn activate_workspace_tool(&mut self, tab: TopBarToolTab, _tx: &mut Tx) {
        self.shown_tools.push(tab);
    }
    fn open_workspace_tool_from_menu(&mut self, tab: TopBarToolTab, _tx: &mut Tx) {
        self.shown_tools.push(tab);
    }
}

fn view(s: &TopBarSubagentsHost, cx: &mut Cx<TopBarSubagentsHost>) -> El {
    let l = Look::new(s.ui.dark, Host::MacOs, false, false);
    let mut root = col().w_full().h_full().fill(l.p.window_base).child(chat_top_bar(s, None, &l));
    if let Some(menu) = workspace_tools_menu(s, cx, &l) {
        root = root.child(menu);
    }
    root
}

fn has_running_count(h: &Harness<TopBarSubagentsHost>) -> bool {
    h.all_by_role("button")
        .iter()
        .any(|n| n.name().is_some_and(|name| name.contains("subagent running") || name.contains("subagents running")))
}

/// ts: working subagents add no running count to the toolbar; the card and pill carry it
#[test]
fn working_subagents_add_no_running_count_to_the_toolbar_the_card_and_pill_carry_it() {
    let mut h = Harness::mount(TopBarSubagentsHost::new(true, true), view, (1000.0, 200.0), false);
    h.settle();
    assert!(!has_running_count(&h));
    assert!(!h.elements().iter().any(|e| e.text.as_deref().map(str::trim) == Some("3")));
}

/// ts: the Subagents tool stays one menu choice away while subagents work
#[test]
fn the_subagents_tool_stays_one_menu_choice_away_while_subagents_work() {
    let mut h = Harness::mount(TopBarSubagentsHost::new(true, true), view, (1000.0, 200.0), false);
    h.settle();
    h.focus(TOOLS_MENU_KEY);
    h.press("Enter");
    h.settle();
    let item = h.by_role("menuitem", "Subagents").expect("Subagents menuitem in More workspace tools");
    h.click_node(&item);
    h.settle();
    assert_eq!(h.state().shown_tools, vec![TopBarToolTab::Subagents]);
}

/// ts: with subagents off, or no workspace, the menu offers no Subagents tool
#[test]
fn with_subagents_off_or_no_workspace_the_menu_offers_no_subagents_tool() {
    let mut off = Harness::mount(TopBarSubagentsHost::new(true, false), view, (1000.0, 200.0), false);
    off.settle();
    off.focus(TOOLS_MENU_KEY);
    off.press("Enter");
    off.settle();
    assert!(!off.all_by_role("menuitem").is_empty());
    assert!(off.by_role("menuitem", "Subagents").is_none());

    let mut no_ws = Harness::mount(TopBarSubagentsHost::new(false, true), view, (1000.0, 200.0), false);
    no_ws.settle();
    assert!(no_ws.by_role("button", "More workspace tools").is_none());
}

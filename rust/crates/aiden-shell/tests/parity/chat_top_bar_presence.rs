//! port-of: renderer/components/chat-top-bar-presence.test.tsx
//!
//! The v0.1 header control in this file is `Open` in editor; the workspace tool buttons
//! (Terminal, Files) and their Git-busy treatment arrive with the environment panel in v0.2 and
//! Git mutations in v0.3, and their cases are excluded in the ledger.

use std::path::PathBuf;

use aiden_rune_test::Harness;
use aiden_shell::host::{
    ChatTopBarHost, ChipData, GitInfo, ShellUi, SidebarChat, SidebarData, SidebarHost, TopBarData, TopBarToolTab,
    TopBarTools,
};
use aiden_shell::look::Look;
use aiden_shell::top_bar::{TOOLS_MENU_KEY, TOP_BAR_KEY, chat_top_bar, workspace_tools_menu};
use aiden_shell::top_bar_presence::{
    CHOOSE_EDITOR_KEY, DelayedFlag, Editor, EditorAccess, GIT_BUSY_DIM_DELAY_MS, OPEN_IN_EDITOR_BUTTON_KEY,
    OPEN_IN_EDITOR_DIVIDER_KEY, OPEN_IN_EDITOR_GROUP_KEY, OPEN_IN_EDITOR_PRESENCE_KEY, TitleReveal, title_reveal_text,
};
use aiden_shell_core::sidebar::GroupMenuItem;
use aiden_shell_core::title_reveal::create_chat_title_reveal;
use aiden_ui::platform::Host;
use rune::{Cx, El, Tx, col};

/// The chat header as the chat pane builds it.
struct Header {
    ui: ShellUi,
    top: TopBarData,
    sidebar: SidebarData,
    editors: EditorAccess,
    tools: Option<TopBarTools>,
    reveal: Option<TitleReveal>,
    opened: Vec<String>,
    menus: u32,
    shown_tools: Vec<TopBarToolTab>,
}

impl Header {
    fn new(editors: EditorAccess) -> Self {
        let mut header = Self {
            ui: ShellUi::new(Host::MacOs, (900.0, 200.0), false, 272.0),
            top: TopBarData {
                chat_id: Some("chat-1".to_owned()),
                title: "Fix sync".to_owned(),
                persisted: true,
                workspace: Some(ChipData {
                    name: "site".to_owned(),
                    folder_path: Some("/Users/person/site".to_owned()),
                    access: true,
                    git: Some(GitInfo { is_repo: false, branch: None, detached: false }),
                    no_workspace: false,
                }),
            },
            sidebar: SidebarData::default(),
            editors,
            tools: None,
            reveal: None,
            opened: Vec::new(),
            menus: 0,
            shown_tools: Vec::new(),
        };
        header.sidebar.chats = vec![SidebarChat::new("chat-1", "site", "Fix sync", 0.0)];
        header.sidebar.open_chat = Some("chat-1".to_owned());
        header
    }

    fn with_tools(access: bool, width: f32) -> Self {
        let mut header = Self::new(EditorAccess::default());
        header.ui = ShellUi::new(Host::MacOs, (width, 200.0), true, 0.0);
        header.ui.sync_top_bar_chat(header.top.chat_id.as_deref());
        header.tools = Some(TopBarTools {
            has_workspace: true,
            has_folder: true,
            has_folder_access: access,
            is_repo: false,
            devices_enabled: true,
            ..TopBarTools::default()
        });
        header
    }
}

fn look(h: &Header) -> Look {
    Look::new(h.ui.dark, Host::MacOs, false, false)
}

fn view(h: &Header, cx: &mut Cx<Header>) -> El {
    let l = look(h);
    let mut root = col().w_full().h_full().fill(l.p.window_base).child(chat_top_bar(h, None, &l));
    if let Some(menu) = workspace_tools_menu(h, cx, &l) {
        root = root.child(menu);
    }
    root
}

impl aiden_shell::host::ShellUiAccess for Header {
    fn ui(&self) -> &ShellUi {
        &self.ui
    }
    fn ui_mut(&mut self) -> &mut ShellUi {
        &mut self.ui
    }
}

impl SidebarHost for Header {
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

impl ChatTopBarHost for Header {
    fn top_bar(&self) -> &TopBarData {
        &self.top
    }
    fn rename_open_chat(&mut self, title: &str) -> Result<(), String> {
        self.top.title = title.to_owned();
        Ok(())
    }
    fn top_bar_editors(&self) -> EditorAccess {
        self.editors.clone()
    }
    fn top_bar_tools(&self) -> Option<TopBarTools> {
        self.tools.clone()
    }
    fn title_reveal(&self) -> Option<&TitleReveal> {
        self.reveal.as_ref()
    }
    fn open_preferred_editor(&mut self, _tx: &mut Tx) {
        if let Some(editor) = self.editors.preferred_editor() {
            self.opened.push(editor.id.clone());
        }
    }
    fn open_editor_menu(&mut self, _tx: &mut Tx) {
        self.menus += 1;
    }
    fn activate_workspace_tool(&mut self, tab: TopBarToolTab, _tx: &mut Tx) {
        self.shown_tools.push(tab);
    }
}

fn ready_editors() -> EditorAccess {
    EditorAccess {
        workspace_id: Some("site".to_owned()),
        folder_path: Some("/Users/person/site".to_owned()),
        editors: vec![Editor::new("cursor", "Cursor")],
        preferred: Some("cursor".to_owned()),
        shortcut: None,
    }
}

fn has(h: &Harness<Header>, key: &str) -> bool {
    h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
}

fn opacity(h: &Harness<Header>, key: &str) -> f32 {
    h.elements()
        .iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .unwrap_or_else(|| panic!("no element keyed {key}"))
        .opacity
}

/// ts: Open stays out of the header, divider included, until the editor list arrives, then slides in
#[test]
fn open_stays_out_of_the_header_divider_included_until_the_editor_list_arrives_then_slides_in() {
    // A header whose discovery has not finished: no greyed Open, and no divider waiting for it.
    let mut h = Harness::mount(Header::new(EditorAccess::default()), view, (900.0, 200.0), false);
    h.settle();
    assert!(h.by_role("group", "Open workspace in editor").is_none(), "no greyed Open while loading");
    assert!(!has(&h, OPEN_IN_EDITOR_GROUP_KEY), "no group");
    assert!(!has(&h, OPEN_IN_EDITOR_DIVIDER_KEY), "no divider is left waiting for it");
    assert!(h.by_role("button", "Open workspace in Cursor").is_none());
    assert!(has(&h, TOP_BAR_KEY), "the header itself is there");

    // The discovery finishes: Open arrives with its divider and its slide-in.
    h.update(|s, tx| {
        s.editors = ready_editors();
        tx.animated();
    });
    assert!(h.by_role("group", "Open workspace in editor").is_some(), "the group mounts");
    assert!(has(&h, OPEN_IN_EDITOR_DIVIDER_KEY), "the divider arrives with it");
    let entering = opacity(&h, OPEN_IN_EDITOR_PRESENCE_KEY);
    assert!(entering < 1.0, "it starts its entrance: opacity {entering}");
    h.settle();
    assert_eq!(opacity(&h, OPEN_IN_EDITOR_PRESENCE_KEY), 1.0, "then it shows whole");
    assert!(h.by_role("button", "Open workspace in Cursor").is_some());

    // Back in a fresh header (from Settings, say), the remembered list shows Open at once.
    let fresh = Harness::mount(Header::new(ready_editors()), view, (900.0, 200.0), false);
    let open = fresh.by_role("group", "Open workspace in editor").expect("Open at once");
    assert_eq!(open.info.opacity, 1.0, "no slide on a fresh header");
    assert!(fresh.by_role("button", "Open workspace in Cursor").is_some());
}

/// The picker's actions: `Open` opens the preferred editor, `Choose editor` asks for the menu,
/// with Enter as well as a click (`TS opens the editor menu with Enter`).
#[test]
fn open_and_choose_editor_run_the_host_actions() {
    let mut h = Harness::mount(Header::new(ready_editors()), view, (900.0, 200.0), false);
    h.settle();
    h.click(OPEN_IN_EDITOR_BUTTON_KEY);
    assert_eq!(h.state().opened, vec!["cursor".to_owned()]);
    h.click(CHOOSE_EDITOR_KEY);
    assert_eq!(h.state().menus, 1);

    h.focus(OPEN_IN_EDITOR_BUTTON_KEY);
    h.press("Enter");
    assert_eq!(h.state().opened, vec!["cursor".to_owned(), "cursor".to_owned()], "Enter presses Open");
    h.focus(CHOOSE_EDITOR_KEY);
    h.press("Enter");
    assert_eq!(h.state().menus, 2, "Enter presses Choose editor");
}

/// The generated-title reveal (`GeneratedTitleReveal` in `chat-sidebar.tsx`): the previous
/// title fades out over the first 200 ms while the generated one reveals character by character,
/// staggered by `createChatTitleReveal`. TS draws it in the chat's sidebar row only, so the
/// header keeps the new title whole while a reveal is in flight.
#[test]
fn a_generated_title_reveals_itself_and_the_header_shows_it_whole() {
    let mut h = Harness::mount(header_at("Fix sync", "Fix sync now"), view, (900.0, 200.0), false);
    h.settle();
    assert!(h.by_role("button", "Fix sync now").is_some(), "the title menu is named for the new title");
    assert!(!has(&h, "chat-title-reveal"), "no reveal in the header");

    let mut h = Harness::mount(
        Reveal(TitleReveal::new("chat-1", "Fix sync", "Fix sync now")),
        reveal_view,
        (400.0, 60.0),
        false,
    );
    // The words are hidden from assistive tech: the row's label carries the name.
    let tree = h.a11y().to_string();
    assert!(!tree.contains("Fix sync now"), "the reveal spans are aria-hidden");

    // The previous title and one span per character of the generated one.
    let previous = h.by_key("chat-title-reveal-previous").expect("the old title");
    assert_eq!(previous.info.text.as_deref(), Some("Fix sync"));
    let characters = create_chat_title_reveal("Fix sync now");
    let spans: Vec<_> = characters
        .iter()
        .enumerate()
        .map(|(index, _)| h.by_key(&format!("chat-title-reveal-{index}")).unwrap_or_else(|| panic!("char {index}")))
        .collect();
    assert_eq!(spans.len(), characters.len());
    let text: String = spans.iter().filter_map(|n| n.info.text.as_deref()).collect();
    assert_eq!(text.replace('\u{a0}', " "), "Fix sync now");

    // The characters start hidden and their entrances are staggered: at 210 ms only the early
    // ones have begun, and by the end of the sweep they all show.
    assert_eq!(reveal_opacity(&h, "chat-title-reveal-0"), 0.0, "characters start hidden");
    h.advance(210.0);
    let early = reveal_opacity(&h, "chat-title-reveal-0");
    let late = reveal_opacity(&h, &format!("chat-title-reveal-{}", characters.len() - 1));
    assert!(early > late, "the first character leads: {early} > {late}");
    h.advance(600.0);
    assert_eq!(reveal_opacity(&h, "chat-title-reveal-0"), 1.0);
    assert_eq!(reveal_opacity(&h, &format!("chat-title-reveal-{}", characters.len() - 1)), 1.0);
}

struct Reveal(TitleReveal);

fn reveal_view(s: &Reveal, _cx: &mut Cx<Reveal>) -> El {
    let look = Look::new(false, Host::MacOs, false, false);
    col().w_full().h_full().fill(look.p.window_base).child(title_reveal_text(&s.0, look.t.regular, look.p.text, false))
}

fn reveal_opacity(h: &Harness<Reveal>, key: &str) -> f32 {
    h.elements()
        .iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .unwrap_or_else(|| panic!("no element keyed {key}"))
        .opacity
}

fn header_at(previous: &str, title: &str) -> Header {
    let mut header = Header::new(EditorAccess::default());
    header.top.title = title.to_owned();
    header.reveal = Some(TitleReveal::new("chat-1", previous, title));
    header
}

/// ts: with workspace access off, Terminal and Files are left out of the header and the ⋯ menu
#[test]
fn with_workspace_access_off_terminal_and_files_are_left_out_of_header_and_menu() {
    let mut h = Harness::mount(Header::with_tools(false, 1000.0), view, (1000.0, 200.0), false);
    h.settle();
    assert!(h.by_role("button", "Show terminal").is_none());
    assert!(h.by_role("button", "Show Files").is_none());
    // ts: "tools that still work stay" — Browser and Device (when enabled) stay without folder access.
    assert!(h.by_role("button", "Show Browser").is_some());
    assert!(h.by_role("button", "Show Device").is_some());
    assert!(h.by_role("button", "Show Quick View").is_some());
    assert!(h.by_role("button", "Show Environment").is_some());

    // When `devices_enabled` is false (e.g. Linux or kill switch), Show Device stays hidden.
    let mut no_devices_header = Header::with_tools(false, 1000.0);
    no_devices_header.tools.as_mut().unwrap().devices_enabled = false;
    let mut no_devices = Harness::mount(no_devices_header, view, (1000.0, 200.0), false);
    no_devices.settle();
    assert!(no_devices.by_role("button", "Show Device").is_none());

    let mut narrow = Harness::mount(Header::with_tools(false, 600.0), view, (600.0, 200.0), false);
    narrow.settle();
    narrow.focus(TOOLS_MENU_KEY);
    narrow.press("Enter");
    narrow.settle();
    let items: Vec<String> =
        narrow.all_by_role("menuitem").iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert!(items.iter().any(|i| i == "Context"), "tools that still work stay in ⋯ menu: {items:?}");
    assert!(!items.iter().any(|i| i == "Files"), "no greyed Files row either: {items:?}");
    assert!(items.iter().any(|i| i == "Browser"), "ts: the ⋯ menu offers Browser: {items:?}");
    assert!(items.iter().any(|i| i == "Device"), "ts: the ⋯ menu offers Device when enabled: {items:?}");
}

/// ts: a running Git operation refuses tool clicks at once but dims them only past the delay
#[test]
fn running_git_operation_refuses_tool_clicks_at_once_but_dims_only_past_delay() {
    let mut header = Header::with_tools(true, 1000.0);
    header.tools.as_mut().unwrap().git_busy = true;
    header.tools.as_mut().unwrap().git_dimmed = false;
    let mut h = Harness::mount(header, view, (1000.0, 200.0), false);
    h.settle();

    let files = h.by_role("button", "Show Files").expect("Show Files button");
    assert!(!crate::support::states(&h, files.key()).iter().any(|s| s == "disabled"), "no dim for a quick commit");
    h.click_node(&files);
    h.settle();
    assert!(h.state().shown_tools.is_empty(), "but the click does nothing while Git runs");

    h.update(|s, _| {
        let t = s.tools.as_mut().unwrap();
        t.git_busy = false;
        t.git_dimmed = false;
    });
    h.settle();
    let files = h.by_role("button", "Show Files").expect("Show Files button");
    h.click_node(&files);
    h.settle();
    assert_eq!(h.state().shown_tools, vec![TopBarToolTab::Files], "and works again once it ends");

    h.update(|s, _| {
        let t = s.tools.as_mut().unwrap();
        t.git_busy = true;
        t.git_dimmed = false;
    });
    h.settle();
    h.update(|s, _| {
        let t = s.tools.as_mut().unwrap();
        t.git_busy = true;
        t.git_dimmed = true;
    });
    h.settle();
    let files = h.by_role("button", "Show Files").expect("Show Files");
    let more = h.by_role("button", "More workspace tools").expect("More workspace tools");
    assert!(crate::support::states(&h, files.key()).iter().any(|s| s == "disabled"));
    assert!(crate::support::states(&h, more.key()).iter().any(|s| s == "disabled"));
}

/// ts: a Git operation shorter than the dim delay never dims; a longer one does until it ends
#[test]
fn git_operation_shorter_than_dim_delay_never_dims_longer_one_does_until_it_ends() {
    let mut flag = DelayedFlag::new(GIT_BUSY_DIM_DELAY_MS);
    let mut now = 1_000;
    assert!(!flag.set_busy(true, now));
    now += GIT_BUSY_DIM_DELAY_MS - 100;
    assert!(!flag.tick(now), "a quick commit");
    assert!(!flag.set_busy(false, now));
    now += 1_000;
    assert!(!flag.tick(now), "and it never flashes afterwards");

    assert!(!flag.set_busy(true, now));
    now += GIT_BUSY_DIM_DELAY_MS;
    assert!(flag.tick(now), "a slow push dims");
    assert!(!flag.set_busy(false, now), "and undims the moment it ends");
}

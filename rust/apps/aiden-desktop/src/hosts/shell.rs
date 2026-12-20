//! `SidebarHost` and `ChatTopBarHost`: the shell's navigation, workspace and chat actions.

use std::path::PathBuf;

use aiden_core::OpenRequest;
use aiden_keymap::CommandId;
use aiden_keymap::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_shell::focus_regions::RegionSpec;
use aiden_shell::host::{ChatTopBarHost, SidebarData, SidebarHost, TopBarData};
use aiden_shell::top_bar_presence::{EditorAccess, TitleReveal};
use aiden_shell_core::focus::FocusRegion;
use aiden_shell_core::route::Route;
use aiden_shell_core::sidebar::GroupMenuItem;
use rune::{KeyEvent, Tx};

use crate::app::App;

thread_local! {
    /// `resources/app-icon.png` decoded once, for the update banner's 32 pt Aiden mark.
    static APP_ICON: std::cell::OnceCell<Option<rune::Pixels>> = const { std::cell::OnceCell::new() };
}

pub(crate) fn app_icon_pixels() -> Option<rune::Pixels> {
    APP_ICON.with(|cell| {
        cell.get_or_init(|| {
            const BYTES: &[u8] = include_bytes!("../../../../../resources/app-icon.png");
            let image = image::load_from_memory(BYTES).ok()?.to_rgba8();
            let pixels = rune::Pixels::new();
            pixels.set(image.width(), image.height(), image.into_raw());
            Some(pixels)
        })
        .clone()
    })
}

impl SidebarHost for App {
    fn sidebar(&self) -> &SidebarData {
        &self.sidebar
    }
    fn chat_delete_task_note(&self, ids: &[String]) -> String {
        let tasks =
            aiden_feature_scheduled::chat_task_chips::chat_delete_task_note(&self.scheduled.view_state.tasks, ids);
        let discards = ids.iter().any(|id| {
            crate::workspaces::chat_workspace_id(self, id).is_some_and(|workspace| {
                self.design_pane.has_refused_canvas(&workspace)
                    && crate::workspaces::hidden_without_remaining_chats(self, &workspace, ids)
            })
        });
        match (tasks.is_empty(), discards) {
            (_, false) => tasks,
            (true, true) => crate::workspaces::REFUSED_DESIGN_NOTE.to_owned(),
            (false, true) => format!("{tasks} {}", crate::workspaces::REFUSED_DESIGN_NOTE),
        }
    }
    // NOTE S-final3: the sidebar update banner (`UpdateReadyBanner`) above Profile. A source
    // build's updater stays idle, so this is `None` there and nothing is fetched.
    fn update_banner(&self) -> Option<rune::El> {
        use aiden_feature_settings::host::SettingsHost;
        aiden_updater::update_banner_key(&self.update_snapshot())?;
        // `environmentWorkBlockedReason({gitBusy, saving}, "restarting")`.
        let blocked = self
            .environment_ui
            .git_busy
            .then(|| "Wait for the current Git operation to finish before restarting.".to_owned());
        let look = self.settings_look();
        aiden_feature_settings::update_banner::update_banner(self, blocked, app_icon_pixels().as_ref(), &look)
    }
    fn open_chat(&mut self, id: &str, tx: &mut Tx) {
        // One chat replaces another in the same frame: the outgoing reply never fades over it.
        tx.instant();
        if self.is_draft(id) && self.sidebar.chats.iter().any(|c| c.id == id && c.draft) {
            self.open_draft(id);
            // TS: a draft route's composer autofocuses (draft-agent-chats.spec.ts clicks the
            // typed draft row and expects the composer focused with the text back).
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
        } else {
            self.navigate(Route::Chat { chat_id: id.to_owned() });
        }
    }
    fn new_chat(&mut self, workspace_id: Option<&str>, tx: &mut Tx) {
        App::new_chat(self, workspace_id);
        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
    }
    fn new_chat_in(&mut self, tx: &mut Tx) {
        crate::command_palette::open(self, crate::command_palette::PaletteMode::Workspaces, tx);
    }
    fn navigate(&mut self, path: &str, _tx: &mut Tx) {
        if path == crate::bots::ui::BOTS_PATH {
            self.navigate_to_bot_list();
        } else {
            App::navigate(self, Route::parse(path));
        }
    }
    fn rename_chat(&mut self, id: &str, title: &str) -> Result<(), String> {
        // `chatApplicationService.rename(id, title, { rejectFeatureOwned: true })`.
        self.chat_application().rename(
            id,
            title,
            &aiden_chats::application::ChatMutationOptions { reject_feature_owned: true, ..Default::default() },
        )?;
        self.reload_chats();
        self.sync();
        Ok(())
    }
    fn apple_rename_state(&self) -> Option<aiden_shell::host::AppleRenameState> {
        crate::foundation_models::apple_rename_state(self)
    }
    fn rename_chat_with_apple(&mut self, id: &str, _tx: &mut Tx) {
        crate::foundation_models::rename_chat_with_apple(self, id);
    }
    fn delete_chat(&mut self, id: &str) -> Result<(), String> {
        self.delete_chat_entry(id)
    }
    fn add_workspace_folder(&mut self, path: PathBuf, _tx: &mut Tx) {
        match crate::workspaces::add_folder(self, &path) {
            Ok(id) => {
                self.composer_snap.active_workspace_id = Some(id);
                self.reload_workspaces();
                self.sync();
            }
            Err(e) => self.toast_error_now("The folder could not be added.", Some(&e)),
        }
    }
    fn new_empty_workspace(&mut self, _tx: &mut Tx) {
        match crate::workspaces::create(self, "New workspace", None) {
            Ok(_) => {
                self.reload_workspaces();
                self.sync();
            }
            Err(e) => self.toast_error_now("The workspace could not be created.", Some(&e)),
        }
    }
    fn workspace_action(&mut self, workspace_id: &str, item: GroupMenuItem, tx: &mut Tx) {
        match item {
            GroupMenuItem::ShowInFileManager => {
                if let Some(folder) =
                    self.workspaces.iter().find(|w| w.id == workspace_id).and_then(|w| w.folder_path.as_deref())
                    && let Err(err) = self.env.opener.open(OpenRequest::Reveal(PathBuf::from(folder)))
                {
                    self.toast_error_now("Could not reveal workspace folder.", Some(&err));
                }
            }
            GroupMenuItem::WorkspaceSettings => {
                self.open_workspace_settings_for(workspace_id, None);
            }
            GroupMenuItem::Remove => crate::workspace_remove::open(self, workspace_id, tx),
            _ => {}
        }
    }
    fn workspace_is_managed_worktree(&self, workspace_id: &str) -> bool {
        crate::worktree_delete::is_managed_worktree(self, workspace_id)
    }
    fn delete_worktree_requested(&mut self, workspace_id: &str, tx: &mut Tx) {
        crate::worktree_delete::open(self, workspace_id, tx);
    }
    fn retry_load(&mut self, _tx: &mut Tx) {
        self.reload_chats();
        self.sync();
    }
    fn scope_workspace_id(&self) -> Option<String> {
        crate::design::layout::sidebar_scope(self)
    }
    fn restorable_scope_workspace_id(&self) -> Option<String> {
        crate::design::layout::restorable_sidebar_scope(self)
    }
    fn clear_sidebar_scope(&mut self, _tx: &mut Tx) {
        crate::design::layout::set_sidebar_scope_cleared(self, true);
    }
    fn restore_sidebar_scope(&mut self, _tx: &mut Tx) {
        crate::design::layout::set_sidebar_scope_cleared(self, false);
    }
    fn persist(&mut self, key: &str, value: String) {
        crate::ui_state::persist(self, key, &value);
    }
    fn history(&self) -> (bool, bool) {
        (self.history_index > 0, self.history_index + 1 < self.history.len())
    }
    fn traverse(&mut self, direction: i32, tx: &mut Tx) {
        tx.instant();
        self.traverse_history(direction);
    }
    fn regions(&self) -> Vec<RegionSpec> {
        let mut regions = vec![
            // Composer comes first so `current_region` picks it over `conversation` when the
            // composer dock overlays the scrollport inside `"conversation"`.
            RegionSpec {
                region: FocusRegion::Composer,
                container: "chat-footer".to_owned(),
                entry: Some(aiden_feature_composer::COMPOSER_INPUT_KEY.to_owned()),
            },
            RegionSpec {
                region: FocusRegion::Chat,
                container: "conversation".to_owned(),
                entry: Some("conversation".to_owned()),
            },
        ];
        if self.terminal.is_open() {
            regions.push(RegionSpec::new(
                FocusRegion::Panel,
                crate::terminal::TERMINAL_DRAWER_KEY,
                crate::terminal::TERMINAL_INPUT_KEY,
            ));
        }
        // The work surface beside the chat is the same area (`workbench-panel.tsx`); F6 lands on its
        // selected tab.
        if self.environment_ui.tools_presented(self.environment_container_width()) {
            regions.push(RegionSpec::new(
                FocusRegion::Panel,
                crate::environment_ui::TOOLS_SURFACE_KEY,
                crate::environment_ui::selected_strip_key(self),
            ));
        }
        regions
    }
    fn sidebar_title_reveal(&self) -> Option<&TitleReveal> {
        self.title_reveal.as_ref()
    }
    fn command_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        crate::commands::dispatch_key(self, ev, tx)
    }
    fn workspace_path_format(&self) -> Option<aiden_theme::WorkspacePathFormat> {
        self.appearance.show_workspace_paths.then_some(self.appearance.workspace_path_format)
    }
    fn open_main_menu(&mut self, tx: &mut Tx) {
        crate::menu::open_popup(self, (12.0, 52.0), tx);
    }
    fn triage_chat(
        &mut self,
        id: &str,
        kind: aiden_shell_core::inbox::InboxTriageKind,
        until: Option<f64>,
        _tx: &mut Tx,
    ) {
        crate::dock_badge::apply_triage(self, id, kind, until);
    }
    fn mark_chat_read(&mut self, id: &str, _tx: &mut Tx) {
        crate::dock_badge::mark_chat_read(self, id);
    }
    fn peer_hosts_section(&self) -> Option<rune::El> {
        crate::peers::sidebar_host_status(self)
    }
    fn remote_connection_accessory(&self) -> Option<rune::El> {
        crate::peers::sidebar_connection_popover(self)
    }
    // NOTE O-peers7: paired computers' rows in the outline (`peer_sidebar.rs`).
    fn remote_sidebar(&self) -> Option<&aiden_shell::host::SidebarRemoteRows> {
        self.peers.sidebar_store.rows.as_ref()
    }
    fn open_remote_chat(&mut self, host_id: &str, chat_id: &str, _tx: &mut Tx) {
        self.peers.open_remote_chat(host_id, chat_id);
        App::navigate(self, Route::parse(&format!("/host/{host_id}/chat/{chat_id}")));
    }
    fn mark_remote_chat_read(&mut self, host_id: &str, chat_id: &str, _tx: &mut Tx) {
        crate::peer_sidebar::mark_chat_read(self, host_id, chat_id);
    }
    fn rename_remote_chat(&mut self, host_id: &str, chat_id: &str, title: &str) -> Result<(), String> {
        crate::peer_sidebar::rename_chat(self, host_id, chat_id, title)
    }
    fn triage_remote_chat(
        &mut self,
        host_id: &str,
        chat_id: &str,
        kind: aiden_shell_core::inbox::InboxTriageKind,
        until: Option<f64>,
        _tx: &mut Tx,
    ) {
        crate::dock_badge::apply_remote_triage(self, host_id, chat_id, kind, until);
    }
    fn set_machine_filter(&mut self, filter: aiden_shell_core::sidebar::organize::SidebarMachineFilter) {
        self.peers.sidebar.filter = crate::peer_sidebar::peer_filter(&filter);
        crate::peer_sidebar::refresh_rows(self);
    }
    fn set_project_grouping(&mut self, grouping: aiden_shell_core::sidebar::organize::SidebarProjectGrouping) {
        self.peers.sidebar.grouping = crate::peer_sidebar::peer_grouping(grouping);
        crate::peer_sidebar::refresh_rows(self);
    }
    fn new_remote_chat(&mut self, host_id: &str, workspace_id: Option<&str>, _tx: &mut Tx) {
        self.peers.open_remote_new_chat(host_id);
        if let (Some(ws), Some(nc)) = (workspace_id, self.peers.active_new_chat.as_mut()) {
            nc.project = ws.to_owned();
        }
        App::navigate(self, Route::parse(&format!("/host/{host_id}/new")));
    }
}

impl ChatTopBarHost for App {
    fn top_bar(&self) -> &TopBarData {
        &self.top
    }
    fn title_reveal(&self) -> Option<&TitleReveal> {
        self.title_reveal.as_ref()
    }
    fn top_bar_editors(&self) -> EditorAccess {
        let Some(workspace) = self.top_bar_workspace_entry() else {
            return EditorAccess::default();
        };
        if workspace.no_workspace {
            return EditorAccess::default();
        }
        let Some(folder_path) = workspace.folder_path.clone().filter(|p| !p.is_empty()) else {
            return EditorAccess::default();
        };
        let kp = KeyboardPlatform::from_host(self.env.platform);
        let shortcut = self
            .bindings()
            .get(CommandId::WorkspaceOpenPreferredEditor)
            .map(|b| pretty_accelerator_for_platform(Some(b), kp))
            .filter(|s| !s.is_empty());
        self.external_editors.to_access(Some(workspace.id.clone()), Some(folder_path), shortcut)
    }
    fn open_preferred_editor(&mut self, _tx: &mut Tx) {
        let access = self.top_bar_editors();
        let Some(workspace_id) = access.workspace_id.as_deref() else { return };
        let Some(editor) = access.preferred_editor() else { return };
        let label = editor.label.clone();
        if let Err(err) = self.open_workspace_in_editor(&editor.id, workspace_id) {
            self.toast_error_now(&format!("Couldn't open this workspace in {label}."), Some(&err));
        }
    }
    fn open_editor_menu(&mut self, tx: &mut Tx) {
        App::open_editor_menu(self, tx);
    }
    fn rename_open_chat(&mut self, title: &str) -> Result<(), String> {
        let Some(id) = self.open_chat_id().map(str::to_owned) else { return Ok(()) };
        SidebarHost::rename_chat(self, &id, title)
    }
    fn can_duplicate_chat(&self) -> bool {
        self.open_chat_id().is_some()
    }
    fn duplicate_disabled_reason(&self) -> Option<String> {
        self.transcript.fork_busy_reason.clone()
    }
    fn duplicate_chat(&mut self, _tx: &mut Tx) {
        let Some(id) = self.open_chat_id().map(str::to_owned) else { return };
        if let Err(err) = crate::turns::fork::fork_or_duplicate(self, &id, None) {
            self.toast_error_now(&err, None);
        }
    }
    /// `copyToClipboard(title, "Chat title")`: the title, then `Chat title copied`.
    fn copy_title(&mut self, tx: &mut Tx) {
        tx.copy(self.top_bar().title.clone());
        self.toast_now(aiden_ui::toast::ToastKind::Success, crate::chat_copy_export::COPY_TITLE_TOAST, None);
    }
    fn forked_from(&self) -> Option<(String, String)> {
        let id = self.open_chat_id()?;
        let meta = self.services.chats.get_meta(id).ok().flatten()?;
        let source_id = meta.get("forkedFrom")?.get("chatId")?.as_str()?.to_owned();
        let source_title = self
            .services
            .chats
            .get_meta(&source_id)
            .ok()
            .flatten()
            .and_then(|m| m.get("title").and_then(aiden_json::Value::as_str).map(str::to_owned))
            // A deleted source reads "Forked from a deleted chat" (`forkedFromLabel(undefined)`).
            .unwrap_or_default();
        Some((source_id, source_title))
    }
    fn open_fork_source(&mut self, source_chat_id: &str, _tx: &mut Tx) {
        self.navigate(aiden_shell_core::route::Route::Chat { chat_id: source_chat_id.to_owned() });
    }
    fn started_by_chat(&self) -> Option<(String, Option<String>)> {
        let meta = self.services.chats.get_meta(self.open_chat_id()?).ok().flatten()?;
        let lead = crate::chat_lead::ChatLeadName::of(self, meta.get("startedBy")?)?;
        Some((aiden_shell::host::started_by_label(lead.lead()), lead.path()))
    }
    fn open_started_by_chat(&mut self, lead_path: &str, _tx: &mut Tx) {
        App::navigate(self, Route::parse(lead_path));
    }
    fn workspace_chip_menu_info(&self) -> Option<aiden_shell::host::WorkspaceChipMenuInfo> {
        App::workspace_chip_menu_info(self)
    }
    fn workspace_chip_action(&mut self, action: aiden_shell::host::WorkspaceChipAction, tx: &mut Tx) {
        self.handle_workspace_chip_action(action, tx);
    }
    fn top_bar_tools(&self) -> Option<aiden_shell::host::TopBarTools> {
        App::top_bar_tools(self)
    }
    fn docked_right_panel_width(&self) -> f32 {
        App::docked_environment_panel_width(self)
    }
    fn design_header(&self) -> Option<aiden_shell::host::DesignHeader> {
        use aiden_feature_design_mode::panels::layout::DesignLayoutMode;
        let layout = crate::design::layout::resolved(self);
        (layout.mode != DesignLayoutMode::Off).then_some(aiden_shell::host::DesignHeader {
            width: layout.chat_width,
            trailing_edge: layout.mode == DesignLayoutMode::Stacked,
        })
    }
    fn toggle_quick_view(&mut self, tx: &mut Tx) {
        App::toggle_quick_view(self, tx);
    }
    fn toggle_terminal(&mut self, tx: &mut Tx) {
        crate::terminal::toggle(self, tx);
    }
    fn toggle_environment(&mut self, tx: &mut Tx) {
        self.toggle_environment_panel(tx);
    }
    fn activate_workspace_tool(&mut self, tab: aiden_shell::host::TopBarToolTab, tx: &mut Tx) {
        App::activate_workspace_tool(self, tab, tx);
    }
    fn open_workspace_tool_from_menu(&mut self, tab: aiden_shell::host::TopBarToolTab, tx: &mut Tx) {
        self.show_environment_tools(tab, None, Some(aiden_shell::top_bar::TOOLS_MENU_KEY.to_owned()), tx);
    }
}

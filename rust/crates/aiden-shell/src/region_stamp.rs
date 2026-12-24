//! Exact structural stamps for `rune::region_with` isolation of the sidebar and chat top bar.
//!
//! Every host/UI/theme field read by [`crate::sidebar::sidebar`] and
//! [`crate::top_bar::chat_top_bar`] is folded into these hashes so unchanged shell subtrees reuse
//! their cached Rune `Built` tree across streaming transcript tokens and composer keystrokes,
//! while any real sidebar/header mutation invalidates immediately with zero `rune::region_warnings`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use aiden_shell_core::inbox::{
    ChatTriageEntry, HeldInboxOrder, INBOX_RECENT_WINDOW_MS, InboxHost, InboxRemoteRows, NEEDS_YOU_LEAVE_DEBOUNCE_MS,
};
use aiden_shell_core::sidebar::{SidebarRowPullRequest, SidebarView, SidebarWorkspace};
use aiden_ui::{Pal, Type};
use rune::{Color, TextStyle};

use crate::host::{
    ChipData, OpenMenu, ShellHost, SidebarChat, SidebarHost, SidebarRemoteProject, SidebarRemoteRows, TopBarTools,
};
use crate::look::Look;
use crate::top_bar_presence::EditorAccess;

fn hash_f32(h: &mut impl Hasher, v: f32) {
    v.to_bits().hash(h);
}

fn hash_f64(h: &mut impl Hasher, v: f64) {
    v.to_bits().hash(h);
}

fn hash_opt_f64(h: &mut impl Hasher, v: Option<f64>) {
    v.map(f64::to_bits).hash(h);
}

fn hash_color(h: &mut impl Hasher, c: Color) {
    [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()].hash(h);
}

fn hash_text_style(h: &mut impl Hasher, s: &TextStyle) {
    hash_f32(h, s.size);
    hash_f32(h, s.weight);
    hash_f32(h, s.line_height);
    hash_f32(h, s.tracking);
    s.italic.hash(h);
    std::mem::discriminant(&s.family).hash(h);
}

fn hash_pal(h: &mut impl Hasher, p: &Pal) {
    p.dark.hash(h);
    p.settled_software.hash(h);
    for c in [
        p.text,
        p.toolbar_icon,
        p.text2,
        p.text3,
        p.text4,
        p.background,
        p.sidebar,
        p.popover,
        p.context_bar,
        p.control,
        p.control_hover,
        p.control_active,
        p.input,
        p.well,
        p.list_hover,
        p.list_selection,
        p.scrim,
        p.border_field,
        p.separator,
        p.accent,
        p.accent_text,
        p.accent_foreground,
        p.match_text,
        p.fill_accent.rest,
        p.fill_accent.foreground,
        p.fill_accent.hover,
        p.fill_accent.active,
        p.fill_danger.rest,
        p.fill_danger.foreground,
        p.fill_danger.hover,
        p.fill_danger.active,
        p.focus_ring,
        p.glass,
        p.window_base,
    ] {
        hash_color(h, c);
    }
    for st in p.status {
        hash_color(h, st.ink);
        hash_color(h, st.surface);
    }
    for sp in p.support {
        hash_color(h, sp.fill);
        hash_color(h, sp.foreground);
    }
}

fn hash_type(h: &mut impl Hasher, t: &Type) {
    hash_f32(h, t.ui_font_size);
    for s in [
        &t.heading1,
        &t.heading2,
        &t.large_strong,
        &t.regular,
        &t.strong,
        &t.button,
        &t.semibold,
        &t.strong_plain,
        &t.large_plain,
        &t.small,
        &t.small_strong,
        &t.mini,
        &t.code,
    ] {
        hash_text_style(h, s);
    }
}

fn hash_look(h: &mut impl Hasher, look: &Look) {
    hash_pal(h, &look.p);
    hash_type(h, &look.t);
    look.m.reduced.hash(h);
    std::mem::discriminant(&look.host).hash(h);
    look.translucent_sidebar.hash(h);
    look.reduced.hash(h);
}

fn hash_workspace(h: &mut impl Hasher, w: &SidebarWorkspace) {
    w.id.hash(h);
    w.name.hash(h);
    w.folder_path.hash(h);
    w.worktree_branch.hash(h);
    w.no_workspace.hash(h);
    hash_f64(h, w.created_at);
    hash_f64(h, w.updated_at);
}

fn hash_pr(h: &mut impl Hasher, pr: &SidebarRowPullRequest) {
    pr.number.hash(h);
    pr.url.hash(h);
    pr.title.hash(h);
    std::mem::discriminant(&pr.state).hash(h);
    pr.is_draft.hash(h);
    pr.checks_state.map(|c| std::mem::discriminant(&c)).hash(h);
}

fn hash_triage(h: &mut impl Hasher, t: &ChatTriageEntry) {
    hash_f64(h, t.revision);
    hash_f64(h, t.updated_at);
    hash_opt_f64(h, t.pinned_at);
    hash_opt_f64(h, t.done_at);
    hash_opt_f64(h, t.snoozed_until);
}

fn hash_chat(h: &mut impl Hasher, c: &SidebarChat) {
    c.id.hash(h);
    c.workspace_id.hash(h);
    c.title.hash(h);
    hash_f64(h, c.created_at);
    hash_f64(h, c.last_activity_at);
    std::mem::discriminant(&c.state).hash(h);
    c.unread.hash(h);
    c.failed.hash(h);
    c.busy.hash(h);
    c.draft.hash(h);
    c.started_by_chat.hash(h);
    c.forked_from.hash(h);
    c.worktree_branch.hash(h);
    c.pull_request.is_some().hash(h);
    if let Some(pr) = &c.pull_request {
        hash_pr(h, pr);
    }
    hash_opt_f64(h, c.last_assistant_at);
    hash_opt_f64(h, c.last_assistant_sequence);
    c.attention.map(|a| std::mem::discriminant(&a)).hash(h);
    hash_opt_f64(h, c.attention_since);
    c.attention_summary.hash(h);
    hash_opt_f64(h, c.run_started_at);
    c.triage.is_some().hash(h);
    if let Some(t) = &c.triage {
        hash_triage(h, t);
    }
    c.remote.is_some().hash(h);
    if let Some(r) = &c.remote {
        r.host_id.hash(h);
        r.host_label.hash(h);
        r.chat_id.hash(h);
        r.stale.hash(h);
        r.can_triage.hash(h);
        r.can_mark_read.hash(h);
        r.actions.len().hash(h);
    }
}

fn hash_remote_project(h: &mut impl Hasher, p: &SidebarRemoteProject) {
    p.key.hash(h);
    p.name.hash(h);
    p.search_text.hash(h);
    hash_opt_f64(h, p.created_at);
    hash_opt_f64(h, p.last_activity_at);
    p.host_id.hash(h);
    p.host_label.hash(h);
    p.workspace_id.hash(h);
    p.branch_name.hash(h);
    p.stale.hash(h);
}

fn hash_inbox_remote(h: &mut impl Hasher, rows: &InboxRemoteRows) {
    rows.projects.len().hash(h);
    for p in &rows.projects {
        p.key.hash(h);
        p.name.hash(h);
    }
    rows.chats.len().hash(h);
    for c in &rows.chats {
        c.key.hash(h);
        c.chat_id.hash(h);
        c.host_id.hash(h);
        c.host_label.hash(h);
        c.project_key.hash(h);
        c.title.hash(h);
        std::mem::discriminant(&c.row_state).hash(h);
        c.unread.hash(h);
        c.last_run_failed.hash(h);
        c.stale.hash(h);
        hash_opt_f64(h, c.created_at);
        hash_opt_f64(h, c.last_activity_at);
        hash_opt_f64(h, c.attention_since);
        c.attention_summary.hash(h);
        hash_opt_f64(h, c.run_started_at);
        hash_opt_f64(h, c.last_assistant_at);
    }
}

fn hash_inbox_host(h: &mut impl Hasher, host: &InboxHost) {
    host.id.hash(h);
    host.label.hash(h);
    std::mem::discriminant(&host.availability).hash(h);
}

fn hash_remote_sidebar(h: &mut impl Hasher, r: &SidebarRemoteRows, include_inbox: bool) {
    r.show_local.hash(h);
    r.open_key.hash(h);
    r.projects.len().hash(h);
    for p in &r.projects {
        hash_remote_project(h, p);
    }
    r.chats.len().hash(h);
    for c in &r.chats {
        hash_chat(h, c);
    }
    r.machine_labels.len().hash(h);
    for (k, labels) in &r.machine_labels {
        k.hash(h);
        labels.hash(h);
    }
    r.machines.filter.as_str().hash(h);
    r.machines.grouping.as_str().hash(h);
    if include_inbox {
        r.inbox.len().hash(h);
        for rows in &r.inbox {
            hash_inbox_remote(h, rows);
        }
        r.inbox_hosts.len().hash(h);
        for host in &r.inbox_hosts {
            hash_inbox_host(h, host);
        }
    }
}

fn hash_held_inbox(h: &mut impl Hasher, held: &HeldInboxOrder) {
    for section in [&held.needs_you, &held.pinned, &held.updates, &held.earlier, &held.working] {
        section.len().hash(h);
        for row in section {
            row.key.hash(h);
            row.leaving.hash(h);
            row.live_section.map(|s| std::mem::discriminant(&s)).hash(h);
        }
    }
}

fn hash_open_menu_for_sidebar(h: &mut impl Hasher, menu: Option<&OpenMenu>) {
    match menu {
        None => 0u8.hash(h),
        Some(OpenMenu::Organize) => 1u8.hash(h),
        Some(OpenMenu::AddWorkspace) => 2u8.hash(h),
        Some(OpenMenu::Group(id)) => {
            3u8.hash(h);
            id.hash(h);
        }
        Some(OpenMenu::Row { chat, .. }) => {
            4u8.hash(h);
            chat.hash(h);
        }
        Some(OpenMenu::InboxSnooze { chat, .. }) => {
            5u8.hash(h);
            chat.hash(h);
        }
        Some(OpenMenu::Title | OpenMenu::WorkspaceChip | OpenMenu::WorkspaceTools) => 6u8.hash(h),
    }
}

fn inbox_duration_minutes(now: f64, since: f64) -> u64 {
    ((now - since).max(0.0) / 60_000.0).floor() as u64
}

fn hash_opt_inbox_minutes(h: &mut impl Hasher, now: f64, since: Option<f64>) {
    since.map(|s| inbox_duration_minutes(now, s)).hash(h);
}

/// Computes the exact structural stamp for [`crate::sidebar::sidebar`].
///
/// Intentionally excludes streaming transcript text, composer input, `shortcut_reveal_due_ms`,
/// and (outside Chronological/Inbox views) `data.now` so typing and streaming tokens produce
/// identical stamps and zero sidebar rebuilds.
pub fn sidebar_stamp<H: SidebarHost>(host: &H, look: &Look) -> u64 {
    let mut h = DefaultHasher::new();
    let data = host.sidebar();
    let ui = host.ui();

    hash_look(&mut h, look);

    // Primary nav & sidebar data.
    std::mem::discriminant(&data.load).hash(&mut h);
    data.pathname.hash(&mut h);
    data.open_chat.hash(&mut h);
    (
        data.caps.scheduled,
        data.caps.bots,
        data.caps.create_images,
        data.caps.inbox,
        data.caps.profile,
        data.caps.new_chat_in,
    )
        .hash(&mut h);
    data.new_agent_disabled.hash(&mut h);
    data.settings_blocked.hash(&mut h);

    data.workspaces.len().hash(&mut h);
    for w in &data.workspaces {
        hash_workspace(&mut h, w);
    }
    data.chats.len().hash(&mut h);
    for c in &data.chats {
        hash_chat(&mut h, c);
    }

    // Scope & view mode.
    let scope = host.scope_workspace_id();
    let restore = host.restorable_scope_workspace_id();
    let effective_view = if scope.is_some() { SidebarView::Projects } else { ui.view };
    scope.hash(&mut h);
    restore.hash(&mut h);
    std::mem::discriminant(&effective_view).hash(&mut h);
    std::mem::discriminant(&ui.chat_sort).hash(&mut h);
    std::mem::discriminant(&ui.project_sort).hash(&mut h);
    ui.project_order.hash(&mut h);

    // Time sensitivity only for views whose rendered output depends on `data.now`.
    match effective_view {
        SidebarView::Projects => {}
        SidebarView::Recent => {
            let local_day = ((data.now + data.utc_offset_ms as f64) / 86_400_000.0).floor() as i64;
            local_day.hash(&mut h);
            data.utc_offset_ms.hash(&mut h);
        }
        SidebarView::Inbox => {
            // Avoid hashing raw millisecond `data.now` (updated on every poll tick while Inbox is
            // active). Hash only the exact time boundaries that affect Inbox placement, debounce,
            // snooze expiry, calendar-day formatting, and relative-minute duration labels.
            let local_day = ((data.now + data.utc_offset_ms as f64) / 86_400_000.0).floor() as i64;
            local_day.hash(&mut h);
            data.utc_offset_ms.hash(&mut h);
            std::mem::discriminant(&data.clock_format).hash(&mut h);
            for c in &data.chats {
                c.triage.as_ref().and_then(|t| t.snoozed_until).is_some_and(|u| u > data.now).hash(&mut h);
                (data.now - c.last_activity_at <= INBOX_RECENT_WINDOW_MS).hash(&mut h);
                inbox_duration_minutes(data.now, c.last_activity_at).hash(&mut h);
                hash_opt_inbox_minutes(&mut h, data.now, c.attention_since);
                hash_opt_inbox_minutes(&mut h, data.now, c.run_started_at);
                hash_opt_inbox_minutes(&mut h, data.now, c.last_assistant_at);
            }
            if let Some(remote) = host.remote_sidebar() {
                for rows in &remote.inbox {
                    for c in &rows.chats {
                        c.last_activity_at.is_some_and(|t| data.now - t <= INBOX_RECENT_WINDOW_MS).hash(&mut h);
                        hash_opt_inbox_minutes(&mut h, data.now, c.last_activity_at);
                        hash_opt_inbox_minutes(&mut h, data.now, c.attention_since);
                        hash_opt_inbox_minutes(&mut h, data.now, c.run_started_at);
                        hash_opt_inbox_minutes(&mut h, data.now, c.last_assistant_at);
                    }
                }
            }
            ui.overlay_open().hash(&mut h);
            ui.inbox_show_all_earlier.hash(&mut h);
            ui.inbox_working_collapsed.hash(&mut h);
            ui.inbox_frozen.hash(&mut h);
            ui.inbox_state.show_all_earlier.hash(&mut h);
            ui.inbox_state.working_collapsed.hash(&mut h);
            ui.inbox_state.pointer_inside.hash(&mut h);
            ui.inbox_state.focus_inside.hash(&mut h);
            ui.inbox_state.overlay_open.hash(&mut h);
            ui.inbox_state.window_active.hash(&mut h);
            ui.inbox_state.shown_needs_you.hash(&mut h);
            ui.inbox_state.touched.len().hash(&mut h);
            for k in &ui.inbox_state.touched {
                k.hash(&mut h);
            }
            ui.inbox_state.left_at.len().hash(&mut h);
            let mut left_entries: Vec<(&str, u64, bool)> = ui
                .inbox_state
                .left_at
                .iter()
                .map(|(k, &v)| (k.as_str(), v.to_bits(), data.now >= v + NEEDS_YOU_LEAVE_DEBOUNCE_MS))
                .collect();
            left_entries.sort_unstable();
            left_entries.hash(&mut h);
            ui.inbox_state.held.is_some().hash(&mut h);
            if let Some(held) = &ui.inbox_state.held {
                hash_held_inbox(&mut h, held);
            }
            hash_f32(&mut h, ui.viewport.1);
            ui.appearance.as_ref().is_some_and(|a| a.reduce_motion).hash(&mut h);
        }
    }

    // Search, expansion, selection, focus, hover, menus, reveal hints.
    ui.search.hash(&mut h);
    ui.search_focused.hash(&mut h);
    ui.expanded.hash(&mut h);
    ui.expanded_remote.hash(&mut h);
    ui.revealed.hash(&mut h);
    ui.revealed_remote.hash(&mut h);
    ui.selection.ids.hash(&mut h);
    ui.roving.preferred().hash(&mut h);
    ui.recovery.container_focusable().hash(&mut h);
    ui.hovered_row.hash(&mut h);
    ui.focused_row.hash(&mut h);
    hash_open_menu_for_sidebar(&mut h, ui.menu.as_ref());
    // Note: only visible hint state (`shortcuts_revealed`), never `shortcut_reveal_due_ms`.
    ui.shortcuts_revealed.hash(&mut h);
    hash_f64(&mut h, ui.mark_time);
    ui.dragging_project.hash(&mut h);
    ui.project_drop_target.as_ref().map(|(k, p)| (k.as_str(), std::mem::discriminant(p))).hash(&mut h);
    std::mem::discriminant(&ui.host).hash(&mut h);

    // Host extras read inside `sidebar`.
    host.workspace_path_format().map(|f| std::mem::discriminant(&f)).hash(&mut h);
    if let Some(reveal) = host.sidebar_title_reveal() {
        true.hash(&mut h);
        reveal.chat_id.hash(&mut h);
        reveal.previous_title.hash(&mut h);
        reveal.title.hash(&mut h);
    } else {
        false.hash(&mut h);
    }
    if let Some(remote) = host.remote_sidebar() {
        true.hash(&mut h);
        hash_remote_sidebar(&mut h, remote, effective_view == SidebarView::Inbox);
    } else {
        false.hash(&mut h);
    }
    host.sidebar_stamp_extra().hash(&mut h);

    h.finish()
}

fn hash_chip(h: &mut impl Hasher, chip: &ChipData) {
    chip.name.hash(h);
    chip.folder_path.hash(h);
    chip.access.hash(h);
    chip.no_workspace.hash(h);
    if let Some(git) = &chip.git {
        true.hash(h);
        git.is_repo.hash(h);
        git.branch.hash(h);
        git.detached.hash(h);
    } else {
        false.hash(h);
    }
}

fn hash_tools(h: &mut impl Hasher, tools: &TopBarTools) {
    (
        tools.has_workspace,
        tools.has_folder,
        tools.has_folder_access,
        tools.is_repo,
        tools.quick_view_open,
        tools.environment_open,
        tools.tools_presented,
        tools.active_tab.map(|t| std::mem::discriminant(&t)),
        tools.terminal_open,
        tools.git_busy,
        tools.git_dimmed,
        tools.subagents_enabled,
    )
        .hash(h);
    tools.devices_enabled.hash(h);
}

fn hash_editors(h: &mut impl Hasher, editors: &EditorAccess) {
    editors.workspace_id.hash(h);
    editors.folder_path.hash(h);
    editors.preferred.hash(h);
    editors.shortcut.hash(h);
    editors.editors.len().hash(h);
    for ed in &editors.editors {
        ed.id.hash(h);
        ed.label.hash(h);
    }
}

/// Computes the exact structural stamp for [`crate::top_bar::chat_top_bar`].
pub fn top_bar_stamp<H: ShellHost>(host: &H, inset: Option<f32>, look: &Look) -> u64 {
    let mut h = DefaultHasher::new();
    let data = host.top_bar();
    let ui = host.ui();

    hash_look(&mut h, look);
    inset.map(f32::to_bits).hash(&mut h);

    data.chat_id.hash(&mut h);
    data.title.hash(&mut h);
    data.persisted.hash(&mut h);
    if let Some(chip) = &data.workspace {
        true.hash(&mut h);
        hash_chip(&mut h, chip);
    } else {
        false.hash(&mut h);
    }

    host.workspace_chip_menu_info().is_some().hash(&mut h);
    if let Some(tools) = host.top_bar_tools() {
        true.hash(&mut h);
        hash_tools(&mut h, &tools);
    } else {
        false.hash(&mut h);
    }
    hash_editors(&mut h, &host.top_bar_editors());
    host.top_bar_update_pill().hash(&mut h);
    host.started_by_chat().hash(&mut h);
    host.forked_from().hash(&mut h);
    if let Some(design) = host.design_header() {
        true.hash(&mut h);
        hash_f32(&mut h, design.width);
        design.trailing_edge.hash(&mut h);
    } else {
        false.hash(&mut h);
    }
    hash_f32(&mut h, host.docked_right_panel_width());

    let split = ui.split.state();
    split.collapsed.hash(&mut h);
    split.compact().hash(&mut h);
    hash_f32(&mut h, split.rendered_width());
    hash_f32(&mut h, ui.viewport.0);
    ui.docked_right_panel.hash(&mut h);
    std::mem::discriminant(&ui.window_chrome).hash(&mut h);
    ui.has_window_menu_button().hash(&mut h);
    ui.window_full_screen.hash(&mut h);
    ui.top_bar_animate_tools.hash(&mut h);
    ui.menu_open(&OpenMenu::Title).hash(&mut h);
    ui.menu_open(&OpenMenu::WorkspaceChip).hash(&mut h);
    ui.menu_open(&OpenMenu::WorkspaceTools).hash(&mut h);

    host.top_bar_stamp_extra().hash(&mut h);
    h.finish()
}

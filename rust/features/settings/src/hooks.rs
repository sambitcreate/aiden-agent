//! Settings → Hooks page (`renderer/components/settings/hooks-settings.tsx`).

use aiden_hooks::types::{HookRunRecord, HookRunResultKind, HookScriptCoverage};
use aiden_hooks::{
    HookEvent, HookListing, HookProposal, HookProposalAction, HookScope, HookSource, HookStatus, HookTestResult,
    HooksOverview, group_hooks_by_scope, hook_event_uses_matcher, hook_events_for_scope,
};
use aiden_theme::generated::RADII;
use aiden_ui::ShapeExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls;
use aiden_ui::components::field::{Focus, input};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, col, row, text};

use crate::Look;
use crate::host::SettingsHost;

/// Payload submitted by the Settings → Hooks "Add hook" form.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveHookInput {
    pub id: Option<String>,
    pub name: Option<String>,
    pub scope: HookScope,
    pub event: HookEvent,
    pub matcher: Option<String>,
    pub command: String,
    pub timeout: Option<u32>,
    pub r#async: Option<bool>,
    pub fail_closed: Option<bool>,
    pub env_allow: Option<Vec<String>>,
    pub enabled: Option<bool>,
}

const CARD_RADIUS: f32 = RADII.composer - 12.0;

#[derive(Debug, Clone, Default)]
pub struct AddHookFormState {
    pub open: bool,
    pub scope_index: usize,
    pub selected_workspace_root: Option<String>,
    pub event: String,
    pub command: String,
    pub matcher: String,
    pub timeout: String,
    pub command_edit: TextEdit,
    pub matcher_edit: TextEdit,
    pub timeout_edit: TextEdit,
    pub focused_field: Option<String>,
    pub fail_closed: bool,
    pub r#async: bool,
    pub where_open: bool,
    pub when_open: bool,
    pub error: Option<String>,
}

impl AddHookFormState {
    pub fn open_fresh() -> Self {
        Self {
            open: true,
            scope_index: 0,
            selected_workspace_root: None,
            event: "PreToolUse".to_owned(),
            command: String::new(),
            matcher: String::new(),
            timeout: "30".to_owned(),
            command_edit: TextEdit::default(),
            matcher_edit: TextEdit::default(),
            timeout_edit: TextEdit::new("30"),
            focused_field: None,
            fail_closed: false,
            r#async: false,
            where_open: false,
            when_open: false,
            error: None,
        }
    }

    fn effective_command(&self) -> &str {
        if !self.command_edit.text.is_empty() { self.command_edit.text.as_str() } else { self.command.as_str() }
    }

    fn effective_matcher(&self) -> &str {
        if !self.matcher_edit.text.is_empty() { self.matcher_edit.text.as_str() } else { self.matcher.as_str() }
    }

    fn effective_timeout(&self) -> &str {
        if self.timeout != "30" && self.timeout_edit.text == "30" {
            self.timeout.as_str()
        } else {
            self.timeout_edit.text.as_str()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HooksSettingsUi {
    pub add_form: AddHookFormState,
    pub approve_confirm_id: Option<String>,
    pub detail_hook_id: Option<String>,
    pub test_confirm_id: Option<String>,
    pub delete_confirm_id: Option<String>,
    pub last_test_result: Option<HookTestResult>,
    pub pause_error: Option<String>,
    /// The last page action that failed (`toast.error(error.message)` in React).
    pub action_error: Option<String>,
}

/// Keeps a failed page action's message on the page; a success clears it.
fn report_action<H: SettingsHost>(h: &mut H, result: Result<(), String>) {
    h.settings_ui_mut().hooks.action_error = result.err();
}

pub fn escape_untrusted_command(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        let code = u32::from(c);
        let is_bidi = matches!(
            code,
            0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
        );
        let is_ctrl = c.is_control() && !matches!(c, '\n' | '\r' | '\t');
        if is_bidi || is_ctrl {
            out.push_str(&format!("\\u{{{code:x}}}"));
        } else {
            out.push(c);
        }
    }
    out
}

fn status_label(status: HookStatus) -> &'static str {
    match status {
        HookStatus::Active => "Active",
        HookStatus::Disabled => "Off",
        HookStatus::WaitingForApproval => "Waiting for approval",
        HookStatus::Changed => "Changed — re-approve",
        HookStatus::DisabledAfterFailures => "Disabled after failures",
        HookStatus::Unsupported => "Not supported in Aiden",
        HookStatus::Missing => "Missing",
    }
}

fn status_badge_color(status: HookStatus) -> BadgeColor {
    match status {
        HookStatus::Active => BadgeColor::Green,
        HookStatus::WaitingForApproval | HookStatus::Changed => BadgeColor::Warning,
        HookStatus::DisabledAfterFailures | HookStatus::Missing => BadgeColor::Red,
        HookStatus::Disabled | HookStatus::Unsupported => BadgeColor::Gray,
    }
}

fn event_line(hook: &HookListing) -> String {
    let ev = hook.configured_event.as_str();
    if hook_event_uses_matcher(ev) && !hook.matcher.trim().is_empty() {
        format!("{ev} · {}", hook.matcher.trim())
    } else {
        ev.to_owned()
    }
}

fn parse_event(name: &str) -> Option<HookEvent> {
    HookEvent::parse(name)
}

fn event_name(ev: HookEvent) -> String {
    ev.as_str().to_owned()
}

pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    let overview = host.hooks_overview();
    let ui = &host.settings_ui().hooks;

    let add_disabled = overview.as_ref().is_none_or(|ov| !ov.available);
    // `HooksHeading`: the page's one heading, with Add hook trailing it as on Connectors and
    // Providers.
    let header = row()
        .key("hooks-header")
        .w_full()
        .items_start()
        .justify_between()
        .gap(16.0)
        .child(col().grow(1.0).min_w(0.0).child(crate::widgets::page_heading(
            "settings-page-heading",
            "Hooks",
            Some(
                "Run your own shell commands at points in a chat, such as before a tool runs. Each one runs only after you approve it.",
            ),
            look,
        )))
        .child(
            Button::<H>::new("hooks-add-open", "Add hook")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::PLUS)
                .reduced(look.m.reduced)
                .disabled(add_disabled)
                .on_press(|h: &mut H, _| {
                    h.settings_ui_mut().hooks.add_form = AddHookFormState::open_fresh();
                })
                .build(p, t)
                .label("Add hook"),
        );

    let mut root = col().key("hooks-settings-page").w_full().gap(16.0).child(header);

    let Some(ov) = overview else {
        return root.child(
            row()
                .key("hooks-loading")
                .role("status")
                .label("Reading your hooks")
                .w_full()
                .px(14.0)
                .py(12.0)
                .squircle(CARD_RADIUS)
                .fill(p.well)
                .child(text("Reading your hooks…").font(t.small).color(p.text2)),
        );
    };

    if ov.disabled_by_environment {
        let warn = p.status(Tone::Warning);
        root = root.child(
            col().key("hooks-env-disabled").w_full().px(14.0).py(10.0).squircle(CARD_RADIUS).fill(warn.surface).child(
                text("AIDEN_HOOKS=0 is set in your environment, so hooks are paused.")
                    .font(t.small)
                    .color(warn.ink)
                    .wrap(),
            ),
        );
    }

    // Pause all hooks switch
    let paused = ov.paused;
    root = root.child(
        row()
            .key("hooks-pause-row")
            .w_full()
            .items_center()
            .gap(12.0)
            .px(14.0)
            .py(10.0)
            .squircle(CARD_RADIUS)
            .fill(p.well)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text("Pause all hooks").font(t.strong).color(p.text))
                    .child(text("Temporarily stop every hook from running.").font(t.small).color(p.text2)),
            )
            .child(controls::switch(
                "hooks-pause-all",
                "Pause all hooks",
                paused,
                move |h: &mut H| {
                    let next = !h.hooks_overview().is_some_and(|o| o.paused);
                    if let Err(err) = h.hooks_set_paused(next) {
                        h.settings_ui_mut().hooks.pause_error = Some(err);
                    } else {
                        h.settings_ui_mut().hooks.pause_error = None;
                    }
                },
                p,
            )),
    );

    if let Some(err) = ui.action_error.as_ref().or(ui.pause_error.as_ref()) {
        let warn = p.status(Tone::Warning);
        root = root.child(
            col()
                .key("hooks-action-error")
                .role("alert")
                .w_full()
                .px(14.0)
                .py(10.0)
                .squircle(CARD_RADIUS)
                .fill(warn.surface)
                .child(text(err).font(t.small).color(warn.ink).wrap()),
        );
    }

    // Agent proposals
    if !ov.proposals.is_empty() {
        let mut prop_col = col().key("hooks-proposals").w_full().gap(10.0);
        for prop in &ov.proposals {
            prop_col = prop_col.child(proposal_card::<H>(prop, &ov.hooks, look));
        }
        root = root.child(prop_col);
    }

    // Hooks list or empty state
    if ov.hooks.is_empty() {
        root = root.child(
            col()
                .key("hooks-empty")
                .w_full()
                .gap(4.0)
                .px(14.0)
                .py(14.0)
                .squircle(CARD_RADIUS)
                .fill(p.well)
                .child(text("No hooks yet").font(t.strong).color(p.text))
                .child(
                    text("A hook runs your own shell command before or after Aiden acts.")
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                ),
        );
    } else {
        let groups = group_hooks_by_scope(&ov.hooks, &ov.workspace_files, &ov.workspaces);
        for (gi, group) in groups.iter().enumerate() {
            let mut gcol = col().key(format!("hooks-group-{gi}")).w_full().gap(8.0);
            let mut ghead = col().gap(2.0).child(text(&group.title).font(t.strong).color(p.text));
            if let Some(sub) = &group.detail {
                ghead = ghead.child(text(sub).font(t.small).color(p.text3));
            }
            gcol = gcol.child(ghead);
            for hook in &group.hooks {
                gcol = gcol.child(hook_row::<H>(hook, look));
            }
            root = root.child(gcol);
        }
    }

    root
}

fn modal_layer(viewport: (f32, f32), card: El, look: &Look) -> El {
    let mut frame = col()
        .w(480.0_f32.min((viewport.0 - 32.0).max(280.0)))
        .max_h((viewport.1 - 64.0).max(240.0))
        .radius(RADII.dialog)
        .fill(look.p.popover)
        .child(card);
    for s in look.p.elevation.dialog {
        frame = frame.box_shadow(aiden_ui::pal::to_shadow(s));
    }
    col()
        .absolute(0.0, 0.0)
        .w(viewport.0)
        .h(viewport.1)
        .items_center()
        .justify_center()
        .paint_order(80)
        .modal_trap()
        .child(frame)
}

/// Modal dialogs opened by the Hooks settings page, mounted at the Settings shell root so
/// `alert_dialog` / `dialog` center against the full viewport rather than the scrolled content column.
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    let ui = &host.settings_ui().hooks;
    let Some(ov) = host.hooks_overview() else {
        return Vec::new();
    };
    let viewport = (host.viewport_width(), host.settings_viewport_height());
    let mut out = Vec::new();
    if ui.add_form.open {
        out.push(modal_layer(viewport, add_hook_dialog::<H>(host, &ov, look), look));
    }
    if let Some(id) = &ui.approve_confirm_id
        && let Some(hook) = ov.hooks.iter().find(|h| &h.id == id)
    {
        out.push(modal_layer(viewport, approve_confirm_dialog::<H>(hook, look), look));
    }
    if let Some(id) = &ui.detail_hook_id
        && let Some(hook) = ov.hooks.iter().find(|h| &h.id == id)
    {
        out.push(modal_layer(viewport, detail_dialog::<H>(host, hook, look), look));
    }
    if let Some(id) = &ui.test_confirm_id
        && let Some(hook) = ov.hooks.iter().find(|h| &h.id == id)
    {
        out.push(modal_layer(viewport, test_confirm_dialog::<H>(hook, look), look));
    }
    if let Some(id) = &ui.delete_confirm_id
        && let Some(hook) = ov.hooks.iter().find(|h| &h.id == id)
    {
        out.push(modal_layer(viewport, delete_confirm_dialog::<H>(hook, look), look));
    }
    out
}

fn proposal_card<H: SettingsHost + 'static>(prop: &HookProposal, existing: &[HookListing], look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    let mono = t.small.family(t.code.family);
    let label = format!("What {} will run", prop.definition.name);
    let mut card = col()
        .key(format!("hook-proposal-{}", prop.id))
        .role("region")
        .label(label)
        .w_full()
        .gap(8.0)
        .px(14.0)
        .py(12.0)
        .squircle(CARD_RADIUS)
        .fill(p.well)
        .child(text(&prop.definition.name).font(t.strong).color(p.text))
        .child(text(&prop.summary).font(t.small).color(p.text2).wrap());

    if prop.action == HookProposalAction::Update
        && let Some(before) = existing.iter().find(|h| h.id == prop.hook_id)
    {
        if before.handler.command != prop.definition.handler.command {
            card = card
                .child(text("Command").font(t.small_strong).color(p.text2))
                .child(text(format!("− Before: {}", before.handler.command)).font(mono).color(p.text2).wrap())
                .child(text(format!("+ After: {}", prop.definition.handler.command)).font(mono).color(p.text).wrap());
        }
        let before_async = before.handler.runs_async.unwrap_or(false);
        let after_async = prop.definition.handler.runs_async.unwrap_or(false);
        if before_async != after_async {
            let yn = |b: bool| if b { "Yes" } else { "No" };
            card = card
                .child(text("In the background").font(t.small_strong).color(p.text2))
                .child(text(format!("− Before: {}", yn(before_async))).font(t.small).color(p.text2))
                .child(text(format!("+ After: {}", yn(after_async))).font(t.small).color(p.text));
        }
        let before_ev = before.configured_event.as_str();
        let after_ev = event_name(prop.definition.event);
        if before_ev != after_ev {
            card = card
                .child(text("Event").font(t.small_strong).color(p.text2))
                .child(text(format!("− Before: {before_ev}")).font(t.small).color(p.text2))
                .child(text(format!("+ After: {after_ev}")).font(t.small).color(p.text));
        }
    } else {
        card = card
            .child(text(escape_untrusted_command(&prop.definition.handler.command)).font(mono).color(p.text).wrap());
    }

    for w in &prop.warnings {
        card = card.child(text(w).font(t.small).color(p.status(Tone::Warning).ink).wrap());
    }

    let id_approve = prop.id.clone();
    let id_reject = prop.id.clone();
    card.child(
        row()
            .gap(8.0)
            .child(
                Button::<H>::new(format!("hook-prop-approve-{}", prop.id), "Approve")
                    .variant(Variant::Accent)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _| {
                        let result = h.hooks_approve_proposal(&id_approve);
                        report_action(h, result);
                    })
                    .build(p, t)
                    .label("Approve"),
            )
            .child(
                Button::<H>::new(format!("hook-prop-reject-{}", prop.id), "Reject")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _| {
                        let result = h.hooks_reject_proposal(&id_reject);
                        report_action(h, result);
                    })
                    .build(p, t)
                    .label("Reject"),
            ),
    )
}

fn hook_row<H: SettingsHost + 'static>(hook: &HookListing, look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    let mono = t.small.family(t.code.family);

    let id_detail = hook.id.clone();
    let id_toggle = hook.id.clone();
    let id_approve = hook.id.clone();

    let checked = hook.status == HookStatus::Active;
    let switch_disabled =
        matches!(hook.status, HookStatus::Unsupported | HookStatus::WaitingForApproval | HookStatus::Changed);

    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        // The name opens the detail sheet; it sits left like the Field label it is in React.
        .child(
            row().child(
                Button::<H>::new(format!("hook-open-{}", hook.id), &hook.name)
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .padding(0.0)
                    .on_press(move |h: &mut H, _| {
                        let ui = &mut h.settings_ui_mut().hooks;
                        ui.detail_hook_id = Some(id_detail.clone());
                        ui.last_test_result = None;
                    })
                    .build(p, t)
                    .label(&hook.name),
            ),
        )
        // `HookRow`'s description: the event and matcher with the status badge, then the command.
        .child(row().items_center().gap(8.0).child(text(event_line(hook)).font(t.small).color(p.text3)).child(badge(
            status_label(hook.status),
            status_badge_color(hook.status),
            true,
            p,
            t,
        )));
    if hook.status != HookStatus::Missing {
        info = info.child(text(escape_untrusted_command(&hook.handler.command)).font(mono).color(p.text2).wrap());
    }
    if let Some(reason) = &hook.unsupported_reason {
        info = info.child(text(reason).font(t.small).color(p.text3).wrap());
    }

    let mut controls = row().items_center().gap(8.0);
    if matches!(hook.status, HookStatus::WaitingForApproval | HookStatus::Changed) {
        let approve_label = if hook.status == HookStatus::Changed { "Re-approve" } else { "Approve" };
        controls = controls.child(
            Button::<H>::new(format!("hook-approve-{}", hook.id), approve_label)
                .variant(Variant::Accent)
                .size(Size::Small)
                .on_press(move |h: &mut H, _| {
                    h.settings_ui_mut().hooks.approve_confirm_id = Some(id_approve.clone());
                })
                .build(p, t)
                .label(approve_label),
        );
    }

    let sw_key = format!("hook-switch-{}", hook.id);
    let sw_label = format!("Run {}", hook.name);
    let mut row_switch = controls::switch(
        &sw_key,
        &sw_label,
        checked,
        move |h: &mut H| {
            let result = h.hooks_set_enabled(&id_toggle, !checked);
            report_action(h, result);
        },
        p,
    );
    if switch_disabled {
        row_switch = row_switch.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    controls = controls.child(row_switch);

    row()
        .key(format!("hook-row-{}", hook.id))
        .w_full()
        .items_center()
        .gap(12.0)
        .px(14.0)
        .py(10.0)
        .squircle(CARD_RADIUS)
        .fill(p.well)
        .child(info)
        .child(controls)
}

fn approve_confirm_dialog<H: SettingsHost + 'static>(hook: &HookListing, look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    let mono = t.small.family(t.code.family);
    let is_async = hook.handler.runs_async.unwrap_or(false);
    let timeout = hook.handler.timeout.unwrap_or(if is_async { 60.0 } else { 30.0 });
    let env_text = match &hook.handler.env_allow {
        Some(list) if !list.is_empty() => list.join(", "),
        _ => "None".to_owned(),
    };
    let bg_text = if is_async { "Yes (runs in the background; can't block tools)" } else { "No" };

    let mut details = col()
        .w_full()
        .gap(4.0)
        .child(detail_row("Timeout", &format!("{timeout} seconds"), p, t))
        .child(detail_row("In the background", bg_text, p, t))
        .child(detail_row("Extra environment", &env_text, p, t));
    if !is_async && hook.configured_event == "PreToolUse" {
        let fail_text = if hook.handler.fail_closed.unwrap_or(false) { "Block the tool" } else { "Let the tool run" };
        details = details.child(detail_row("If it fails", fail_text, p, t));
    }

    let mut dlg = col()
        .key("hooks-approve-dialog")
        .role("alertdialog")
        .label(format!("Approve {}", hook.name))
        .w_full()
        .gap(10.0)
        .padding(16.0)
        .squircle(CARD_RADIUS)
        .fill(p.popover)
        .child(text(format!("Approve {}", hook.name)).font(t.strong).color(p.text))
        .child(text(escape_untrusted_command(&hook.handler.command)).font(mono).color(p.text).wrap())
        .child(details);

    dlg = append_script_coverage(dlg, hook, p, t);

    let id = hook.id.clone();
    let digest = hook.digest.clone();
    dlg.child(
        row()
            .gap(8.0)
            .child(
                Button::<H>::new("hooks-approve-cancel", "Cancel")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(|h: &mut H, _| {
                        h.settings_ui_mut().hooks.approve_confirm_id = None;
                    })
                    .build(p, t)
                    .label("Cancel"),
            )
            .child(
                Button::<H>::new("hooks-approve-confirm", "Approve")
                    .variant(Variant::Accent)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _| {
                        {
                            let result = h.hooks_approve_digest(&id, &digest);
                            report_action(h, result);
                        }
                        h.settings_ui_mut().hooks.approve_confirm_id = None;
                    })
                    .build(p, t)
                    .label("Approve"),
            ),
    )
}

fn detail_row(label: &str, value: &str, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    row()
        .gap(12.0)
        .child(text(label).font(t.small).color(p.text3))
        .child(text(value).font(t.small).color(p.text).wrap())
}

fn append_script_coverage(mut container: El, hook: &HookListing, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    let mono = t.small.family(t.code.family);
    if let Some(files) = &hook.script_files
        && !files.is_empty()
    {
        let mut list = col().key("hooks-script-files").role("list").label("Script files").w_full().gap(4.0);
        for (idx, f) in files.iter().enumerate() {
            list = list.child(
                row().key(format!("hooks-script-file-{idx}")).role("listitem").child(text(f).font(mono).color(p.text)),
            );
        }
        container = container.child(text("Script files").font(t.small_strong).color(p.text)).child(list).child(
            text("Editing one of these files asks you to approve the hook again.").font(t.small).color(p.text2).wrap(),
        );
    }
    if hook.script_coverage == Some(HookScriptCoverage::Partial) {
        let warn = p.status(Tone::Warning);
        container = container.child(
            col()
                .key("hooks-script-coverage-note")
                .role("note")
                .w_full()
                .px(10.0)
                .py(8.0)
                .squircle(CARD_RADIUS)
                .fill(warn.surface)
                .child(text("Aiden can’t check every file this command runs").font(t.small_strong).color(warn.ink)),
        );
    }
    container
}

fn add_hook_dialog<H: SettingsHost + 'static>(host: &H, ov: &HooksOverview, look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    let form = &host.settings_ui().hooks.add_form;

    let selected_ws = form
        .selected_workspace_root
        .as_deref()
        .and_then(|root| ov.workspaces.iter().find(|w| w.workspace_root == root));
    let where_label = match (&form.selected_workspace_root, selected_ws) {
        (None, _) => "Every chat".to_owned(),
        (Some(_), Some(ws)) => ws.name.clone(),
        (Some(_), None) => "Unavailable workspace".to_owned(),
    };

    let scope_for_events = if form.selected_workspace_root.is_some() {
        HookScope::Workspace { workspace_root: form.selected_workspace_root.clone().unwrap_or_default() }
    } else {
        HookScope::Global
    };
    let allowed_events = hook_events_for_scope(scope_for_events.kind());
    let current_event =
        parse_event(&form.event).filter(|e| allowed_events.contains(e)).unwrap_or_else(|| allowed_events[0]);
    let current_event_str = event_name(current_event);

    let effective_cmd = form.effective_command();
    let effective_timeout = form.effective_timeout();
    let parsed_timeout: Option<u32> = effective_timeout.trim().parse::<u32>().ok();
    let max_timeout = if form.r#async { 600 } else { 120 };
    let timeout_ok = effective_timeout.trim().is_empty() || parsed_timeout.is_some_and(|v| v >= 1 && v <= max_timeout);
    let submit_disabled = effective_cmd.trim().is_empty() || !timeout_ok;

    let mut dlg = col()
        .key("hooks-add-dialog")
        .role("dialog")
        .label("Add hook")
        .w_full()
        .gap(10.0)
        .padding(16.0)
        .squircle(CARD_RADIUS)
        .fill(p.popover)
        .child(text("Add hook").font(t.strong).color(p.text));

    // Where combobox
    dlg = dlg.child(
        Button::<H>::new("hooks-add-where", &where_label)
            .variant(Variant::Filled)
            .size(Size::Small)
            .on_press(|h: &mut H, _| {
                let f = &mut h.settings_ui_mut().hooks.add_form;
                f.where_open = !f.where_open;
                f.when_open = false;
            })
            .build(p, t)
            .role("combobox")
            .label("Where"),
    );

    // When combobox
    dlg = dlg.child(
        Button::<H>::new("hooks-add-when", &current_event_str)
            .variant(Variant::Filled)
            .size(Size::Small)
            .on_press(|h: &mut H, _| {
                let f = &mut h.settings_ui_mut().hooks.add_form;
                f.when_open = !f.when_open;
                f.where_open = false;
            })
            .build(p, t)
            .role("combobox")
            .label("When"),
    );

    let cmd_edit = if !form.command.is_empty() && form.command_edit.text.is_empty() {
        TextEdit::new(&form.command)
    } else {
        form.command_edit.clone()
    };
    let matcher_edit = if !form.matcher.is_empty() && form.matcher_edit.text.is_empty() {
        TextEdit::new(&form.matcher)
    } else {
        form.matcher_edit.clone()
    };
    let timeout_edit = if form.timeout != "30" && form.timeout_edit.text == "30" {
        TextEdit::new(&form.timeout)
    } else {
        form.timeout_edit.clone()
    };

    dlg = dlg
        .child(
            col().w_full().gap(4.0).child(text("Command").font(t.small_strong).color(p.text2)).child(
                input(
                    "hooks-add-command",
                    "Command",
                    &cmd_edit,
                    |h: &mut H| &mut h.settings_ui_mut().hooks.add_form.command_edit,
                    "./scripts/check.sh",
                    (false, false),
                    Focus {
                        focused: form.focused_field.as_deref() == Some("command"),
                        set: |h: &mut H, on| {
                            h.settings_ui_mut().hooks.add_form.focused_field = on.then(|| "command".to_owned());
                        },
                    },
                    p,
                    t,
                )
                .w_full(),
            ),
        )
        .child(
            col().w_full().gap(4.0).child(text("Tools").font(t.small_strong).color(p.text2)).child(
                input(
                    "hooks-add-tools",
                    "Tools",
                    &matcher_edit,
                    |h: &mut H| &mut h.settings_ui_mut().hooks.add_form.matcher_edit,
                    "Optional tool filter (e.g. bash)",
                    (false, false),
                    Focus {
                        focused: form.focused_field.as_deref() == Some("tools"),
                        set: |h: &mut H, on| {
                            h.settings_ui_mut().hooks.add_form.focused_field = on.then(|| "tools".to_owned());
                        },
                    },
                    p,
                    t,
                )
                .w_full(),
            ),
        )
        .child(
            col().w_full().gap(4.0).child(text("Timeout").font(t.small_strong).color(p.text2)).child(
                input(
                    "hooks-add-timeout",
                    "Timeout",
                    &timeout_edit,
                    |h: &mut H| &mut h.settings_ui_mut().hooks.add_form.timeout_edit,
                    "30",
                    (!timeout_ok, false),
                    Focus {
                        focused: form.focused_field.as_deref() == Some("timeout"),
                        set: |h: &mut H, on| {
                            h.settings_ui_mut().hooks.add_form.focused_field = on.then(|| "timeout".to_owned());
                        },
                    },
                    p,
                    t,
                )
                .w_full(),
            ),
        );

    if current_event == HookEvent::PreToolUse {
        dlg = dlg.child(controls::switch(
            "hooks-add-fail-closed",
            "Block if the hook fails",
            form.fail_closed,
            |h: &mut H| {
                let next = !h.settings_ui().hooks.add_form.fail_closed;
                h.settings_ui_mut().hooks.add_form.fail_closed = next;
            },
            p,
        ));
    }

    if let Some(err) = &form.error {
        dlg = dlg.child(text(err).font(t.small).color(p.status(Tone::Red).ink).wrap());
    }

    dlg = dlg.child(
        row()
            .gap(8.0)
            .child(
                Button::<H>::new("hooks-add-cancel", "Cancel")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(|h: &mut H, _| {
                        h.settings_ui_mut().hooks.add_form.open = false;
                    })
                    .build(p, t)
                    .label("Cancel"),
            )
            .child(
                Button::<H>::new("hooks-add-submit", "Add hook")
                    .variant(Variant::Accent)
                    .size(Size::Small)
                    .disabled(submit_disabled)
                    .on_press(|h: &mut H, _| {
                        let ov_now = h.hooks_overview();
                        let form = h.settings_ui().hooks.add_form.clone();
                        let scope = match &form.selected_workspace_root {
                            None => HookScope::Global,
                            Some(root) => {
                                let still_exists = ov_now
                                    .as_ref()
                                    .is_some_and(|o| o.workspaces.iter().any(|w| &w.workspace_root == root));
                                if !still_exists {
                                    h.settings_ui_mut().hooks.add_form.error =
                                        Some("That workspace is no longer available.".to_owned());
                                    return;
                                }
                                HookScope::Workspace { workspace_root: root.clone() }
                            }
                        };
                        let allowed = hook_events_for_scope(scope.kind());
                        let event = parse_event(&form.event).filter(|e| allowed.contains(e)).unwrap_or(allowed[0]);
                        let timeout = form.effective_timeout().trim().parse::<u32>().ok();
                        let matcher_raw = form.effective_matcher().trim();
                        let matcher = if matcher_raw.is_empty() { None } else { Some(matcher_raw.to_owned()) };
                        let input = SaveHookInput {
                            id: None,
                            name: None,
                            scope,
                            event,
                            matcher,
                            command: form.effective_command().trim().to_owned(),
                            timeout,
                            r#async: if form.r#async { Some(true) } else { None },
                            fail_closed: if form.fail_closed { Some(true) } else { None },
                            env_allow: None,
                            enabled: None,
                        };
                        match h.hooks_save(input) {
                            Ok(()) => {
                                h.settings_ui_mut().hooks.add_form.open = false;
                                h.settings_ui_mut().hooks.add_form.error = None;
                            }
                            Err(err) => {
                                h.settings_ui_mut().hooks.add_form.error = Some(err);
                            }
                        }
                    })
                    .build(p, t)
                    .label("Add hook"),
            ),
    );

    if form.where_open {
        let mut opts = col().key("hooks-where-options").w_full().gap(4.0).child(
            Button::<H>::new("hooks-where-global", "Every chat")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(|h: &mut H, _| {
                    let f = &mut h.settings_ui_mut().hooks.add_form;
                    f.selected_workspace_root = None;
                    f.where_open = false;
                })
                .build(p, t)
                .role("option")
                .label("Every chat"),
        );
        for (idx, ws) in ov.workspaces.iter().enumerate() {
            let root = ws.workspace_root.clone();
            let name = ws.name.clone();
            opts = opts.child(
                Button::<H>::new(format!("hooks-where-ws-{idx}"), &name)
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _| {
                        let f = &mut h.settings_ui_mut().hooks.add_form;
                        f.selected_workspace_root = Some(root.clone());
                        let ws_events = hook_events_for_scope(aiden_hooks::types::HookScopeKind::Workspace);
                        if parse_event(&f.event).is_none_or(|e| !ws_events.contains(&e)) {
                            f.event = event_name(ws_events[0]);
                        }
                        f.where_open = false;
                    })
                    .build(p, t)
                    .role("option")
                    .label(&name),
            );
        }
        dlg = dlg.child(opts);
    }

    if form.when_open {
        let mut opts = col().key("hooks-when-options").w_full().gap(4.0);
        for ev in &allowed_events {
            let name = event_name(*ev);
            let name_c = name.clone();
            opts = opts.child(
                Button::<H>::new(format!("hooks-when-{name}"), &name)
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _| {
                        let f = &mut h.settings_ui_mut().hooks.add_form;
                        f.event = name_c.clone();
                        f.when_open = false;
                    })
                    .build(p, t)
                    .role("option")
                    .label(&name),
            );
        }
        dlg = dlg.child(opts);
    }

    dlg
}

fn detail_dialog<H: SettingsHost + 'static>(host: &H, hook: &HookListing, look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    let digest_prefix: String = hook.digest.chars().take(12).collect();
    let source_label = match hook.source {
        HookSource::WorkspaceFile => "From the repo’s .aiden/hooks.json",
        HookSource::Agent => "Added by Aiden",
        HookSource::Bot => "Added by a Bot",
        HookSource::Settings => "Saved in Aiden settings",
    };

    let mut dlg = col()
        .key("hooks-detail-dialog")
        .role("dialog")
        .label(&hook.name)
        .w_full()
        .gap(10.0)
        .padding(16.0)
        .squircle(CARD_RADIUS)
        .fill(p.popover)
        .child(text(&hook.name).font(t.strong).color(p.text))
        .child(text(source_label).font(t.small).color(p.text2))
        .child(text(digest_prefix).font(t.small.family(t.code.family)).color(p.text3));

    dlg = append_script_coverage(dlg, hook, p, t);

    let needs_confirm = matches!(hook.status, HookStatus::WaitingForApproval | HookStatus::Changed);
    let id_test = hook.id.clone();
    let digest_test = hook.digest.clone();
    let id_delete = hook.id.clone();

    dlg = dlg.child(
        row()
            .gap(8.0)
            .child(
                Button::<H>::new("hooks-detail-test", "Test")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _| {
                        if needs_confirm {
                            h.settings_ui_mut().hooks.test_confirm_id = Some(id_test.clone());
                        } else if let Ok(res) = h.hooks_test(&id_test, &digest_test) {
                            h.settings_ui_mut().hooks.last_test_result = Some(res);
                        }
                    })
                    .build(p, t)
                    .label("Test"),
            )
            .child(
                Button::<H>::new("hooks-detail-delete", "Delete")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _| {
                        h.settings_ui_mut().hooks.delete_confirm_id = Some(id_delete.clone());
                    })
                    .build(p, t)
                    .label("Delete"),
            )
            .child(
                Button::<H>::new("hooks-detail-close", "Close")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .on_press(|h: &mut H, _| {
                        h.settings_ui_mut().hooks.detail_hook_id = None;
                    })
                    .build(p, t)
                    .label("Close"),
            ),
    );

    if let Some(res) = &host.settings_ui().hooks.last_test_result {
        dlg = dlg.child(
            col()
                .key("hooks-test-output")
                .w_full()
                .px(10.0)
                .py(8.0)
                .squircle(CARD_RADIUS)
                .fill(p.well)
                .child(text(&res.stdout).font(t.small.family(t.code.family)).color(p.text).wrap()),
        );
    }

    // Last runs
    match host.hooks_run_log(&hook.id) {
        None => {
            dlg = dlg.child(
                row()
                    .key("hooks-runs-loading")
                    .role("status")
                    .label("Reading its runs")
                    .child(text("Reading its runs…").font(t.small).color(p.text2)),
            );
        }
        Some(runs) => {
            let mut list = col().key("hooks-last-runs").role("list").label("Last runs").w_full().gap(4.0);
            for (idx, run) in runs.iter().enumerate() {
                list = list.child(run_log_item(idx, run, p, t));
            }
            dlg = dlg.child(list);
        }
    }

    dlg
}

fn run_log_item(idx: usize, run: &HookRunRecord, p: &aiden_ui::Pal, t: &aiden_ui::Type) -> El {
    let result_label = match run.result {
        HookRunResultKind::Ok => "ok",
        HookRunResultKind::Blocked => "blocked",
        HookRunResultKind::Asked => "asked",
        HookRunResultKind::Error => "error",
    };
    row()
        .key(format!("hooks-run-{idx}"))
        .role("listitem")
        .gap(8.0)
        .child(text(result_label).font(t.small_strong).color(p.text))
        .child(text(format!("{} ms", run.duration_ms)).font(t.small).color(p.text3))
}

fn test_confirm_dialog<H: SettingsHost + 'static>(hook: &HookListing, look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    let id = hook.id.clone();
    let digest = hook.digest.clone();
    col()
        .key("hooks-test-confirm")
        .role("alertdialog")
        .label("Run unapproved hook once?")
        .w_full()
        .gap(10.0)
        .padding(16.0)
        .squircle(CARD_RADIUS)
        .fill(p.popover)
        .child(text("Run this hook once to test it?").font(t.strong).color(p.text))
        .child(
            row()
                .gap(8.0)
                .child(
                    Button::<H>::new("hooks-test-cancel", "Cancel")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .on_press(|h: &mut H, _| {
                            h.settings_ui_mut().hooks.test_confirm_id = None;
                        })
                        .build(p, t)
                        .label("Cancel"),
                )
                .child(
                    Button::<H>::new("hooks-test-run-once", "Run once")
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .on_press(move |h: &mut H, _| {
                            h.settings_ui_mut().hooks.test_confirm_id = None;
                            if let Ok(res) = h.hooks_test(&id, &digest) {
                                h.settings_ui_mut().hooks.last_test_result = Some(res);
                            }
                        })
                        .build(p, t)
                        .label("Run once"),
                ),
        )
}

fn delete_confirm_dialog<H: SettingsHost + 'static>(hook: &HookListing, look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    let id = hook.id.clone();
    col()
        .key("hooks-delete-confirm")
        .role("alertdialog")
        .label(format!("Delete {}?", hook.name))
        .w_full()
        .gap(10.0)
        .padding(16.0)
        .squircle(CARD_RADIUS)
        .fill(p.popover)
        .child(text(format!("Delete {}?", hook.name)).font(t.strong).color(p.text))
        .child(
            row()
                .gap(8.0)
                .child(
                    Button::<H>::new("hooks-delete-cancel", "Cancel")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .on_press(|h: &mut H, _| {
                            h.settings_ui_mut().hooks.delete_confirm_id = None;
                        })
                        .build(p, t)
                        .label("Cancel"),
                )
                .child(
                    Button::<H>::new("hooks-delete-confirm-btn", "Delete")
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .on_press(move |h: &mut H, _| {
                            {
                                let result = h.hooks_delete(&id);
                                report_action(h, result);
                            }
                            let ui = &mut h.settings_ui_mut().hooks;
                            ui.delete_confirm_id = None;
                            ui.detail_hook_id = None;
                        })
                        .build(p, t)
                        .label("Delete"),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::AddHookFormState;
    use rune::TextEdit;

    #[test]
    fn add_hook_form_effective_fields_prefer_text_edit_and_fall_back_to_legacy() {
        let mut form = AddHookFormState::open_fresh();
        assert_eq!(form.effective_timeout(), "30");

        form.command = "./legacy.sh".to_owned();
        assert_eq!(form.effective_command(), "./legacy.sh");

        form.command_edit = TextEdit::new("./typed.sh");
        assert_eq!(form.effective_command(), "./typed.sh");

        form.timeout = "45".to_owned();
        assert_eq!(form.effective_timeout(), "45");

        form.timeout_edit = TextEdit::new("60");
        assert_eq!(form.effective_timeout(), "60");
    }
}

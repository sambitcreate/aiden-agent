//! Settings → Hooks (`renderer/components/settings/hooks-settings.tsx`): every hook, what it runs
//! and whether it may run. The host checks every argument; Test executes the command, so it runs
//! only from its button.

mod add;
mod detail;
mod explain;
mod parts;
mod proposals;

pub use add::{ADD_DIALOG_KEY, AddHookFormState, SaveHookInput};
pub use detail::{DELETE_DIALOG_KEY, DETAIL_DIALOG_KEY, HookDetailUi, HookTestRun, HookTestSlot, TEST_DIALOG_KEY};
pub use explain::EXPLAIN_DIALOG_KEY;
pub use parts::visible_command;

use aiden_hooks::{
    HookListing, HookScope, HookScopeGroup, HookStatus, HooksOverview, HooksWorkspaceLabel, group_hooks_by_scope,
    hook_needs_approval, hook_scope_label, hook_switch_available, hook_switch_on,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls;
use aiden_ui::components::overlay::{AlertFrame, DialogActions, DialogLayer, DialogState, alert_dialog, dialog_footer};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::text::empty_state;
use aiden_ui::pal::Tone;
use rune::{El, Tx, col, el, row, text};

use crate::Look;
use crate::host::{SettingsHost, computer_noun};
use crate::widgets::{field, settings_group, settings_group_described};
use parts::{command_block, event_line, note, rich_field, run_detail_rows, script_coverage, status_badge};

pub const APPROVE_DIALOG_KEY: &str = "hooks-approve-dialog";

#[derive(Debug, Clone, Default)]
pub struct HooksSettingsUi {
    pub add_form: AddHookFormState,
    /// The hook an open approval question shows. Its digest is what gets approved, so a file that
    /// changes behind the question is refused rather than approved unread.
    pub approving: Option<HookListing>,
    pub approve_dialog: DialogState,
    pub detail: HookDetailUi,
    pub explain_dialog: DialogState,
}

/// An open dialog's state.
fn opened() -> DialogState {
    let mut state = DialogState::new();
    state.open = true;
    state
}

/// `errorMessage(error, fallback)`.
fn message_or(error: String, fallback: &str) -> String {
    if error.trim().is_empty() { fallback.to_owned() } else { error }
}

fn report_failure(host: &mut dyn SettingsHost, result: Result<(), String>, fallback: &str) {
    if let Err(error) = result {
        host.toast_error(&message_or(error, fallback), None);
    }
}

/// `BotPageSkeleton` with two groups, of two and three rows.
fn skeleton(look: &Look) -> El {
    let p = &look.p;
    let bar = |w: f32, h: f32| el().size(w, h).radius(RADII.pill).fill(p.control);
    let groups = [2, 3].map(|rows| {
        let card =
            col().w_full().radius(RADII.card).fill(p.well).padding(12.0).gap(8.0).children((0..rows).map(|_| {
                row()
                    .w_full()
                    .items_center()
                    .gap(12.0)
                    .min_h(40.0)
                    .child(col().grow(1.0).gap(6.0).child(bar(128.0, 12.0)).child(bar(224.0, 10.0)))
                    .child(el().size(96.0, 28.0).radius(RADII.control).fill(p.control))
            }));
        col().w_full().gap(8.0).child(bar(112.0, 14.0)).child(card)
    });
    col().key("hooks-loading").role("status").label("Reading your hooks").w_full().gap(16.0).children(groups)
}

/// `HooksHeading`: the tab's content header, with Add hook trailing it.
fn heading<H: SettingsHost + 'static>(can_add: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    row()
        .key("hooks-header")
        .w_full()
        .items_center()
        .justify_between()
        .gap(16.0)
        .px(4.0)
        .mb(20.0)
        .child(text("Hooks").role("heading").level(2).label("Hooks").font(t.heading2).color(p.text))
        .child(
            Button::<H>::new("hooks-add-open", "Add hook")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::PLUS)
                .reduced(look.m.reduced)
                .disabled(!can_add)
                .on_press(|h: &mut H, _| h.settings_ui_mut().hooks.add_form = AddHookFormState::open_fresh())
                .build(p, t),
        )
}

pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let root = col().key("hooks-settings-page").w_full();
    let overview = match host.hooks_overview() {
        Some(overview) => overview,
        None => {
            let root = root.child(heading::<H>(false, look));
            return root.child(match host.hooks_overview_error() {
                Some(error) => {
                    let error = message_or(error, "Aiden could not read your hooks.");
                    let callout = note("hooks-error", None, &[&error], Some(Tone::Red), look).role("alert");
                    settings_group(
                        "hooks-error-group",
                        "",
                        None,
                        vec![col().w_full().padding(16.0).child(callout)],
                        look,
                    )
                }
                None => skeleton(look),
            });
        }
    };

    let mut root = root.child(heading::<H>(overview.available, look));
    if overview.disabled_by_environment {
        let copy = "AIDEN_HOOKS=0 is set for this launch, so no hook runs. Quit Aiden and open it without that variable to use hooks.";
        root = root.child(note("hooks-env-disabled", None, &[copy], Some(Tone::Warning), look).role("status").mb(28.0));
    }
    if !overview.available {
        let copy = "Hooks are still starting. This page fills in a moment.";
        root = root.child(note("hooks-starting", None, &[copy], None, look).role("status").mb(28.0));
    }

    let paused = overview.paused;
    let mut pause = controls::switch(
        "hooks-pause-all",
        "Pause all hooks",
        paused,
        move |h: &mut H| {
            if h.hooks_set_paused(!paused).is_err() {
                h.toast_error("Couldn’t change Pause all hooks.", None);
            }
        },
        p,
    );
    if !overview.available {
        pause = pause.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    let show = Button::<H>::new("hooks-explain-open", "Show")
        .variant(Variant::Filled)
        .size(Size::Small)
        .on_press(|h: &mut H, _| {
            h.settings_ui_mut().hooks.explain_dialog = opened();
        })
        .build(p, t);
    root = root.child(settings_group(
        "hooks-general",
        "",
        None,
        vec![
            field(
                "hooks-pause-row",
                "Pause all hooks",
                Some("Nothing runs while paused. Your hooks and approvals stay as they are."),
                pause,
                FieldLayout::Trailing,
                look,
            ),
            field(
                "hooks-explain-row",
                "What hooks can see",
                Some("The data each hook gets, its environment, and what Aiden does with its output."),
                show,
                FieldLayout::Trailing,
                look,
            ),
        ],
        look,
    ));

    if !overview.proposals.is_empty() {
        let cards = overview
            .proposals
            .iter()
            .map(|proposal| {
                let existing = overview.hooks.iter().find(|hook| hook.id == proposal.hook_id);
                proposals::proposal_card(host, proposal, existing, &overview.workspaces, look)
            })
            .collect();
        root = root.child(settings_group("hooks-proposals", "Proposed by the agent", None, cards, look));
    }

    let groups = group_hooks_by_scope(&overview.hooks, &overview.workspace_files, &overview.workspaces);
    if groups.is_empty() && overview.proposals.is_empty() {
        let empty = empty_state(
            "No hooks yet",
            Some(
                "A hook runs your own shell command at a point in a chat, such as before a tool runs. Use Add hook to make one."
                    .to_owned(),
            ),
            None,
            false,
            p,
            t,
        );
        return root.child(settings_group("hooks-empty", "", None, vec![empty], look));
    }
    root.children(groups.iter().enumerate().map(|(idx, group)| hook_group::<H>(idx, group, look)))
}

/// The hooks of one place, with what is wrong in its hooks file first.
fn hook_group<H: SettingsHost + 'static>(idx: usize, group: &HookScopeGroup, look: &Look) -> El {
    let mut rows = Vec::new();
    if !group.file_problems.is_empty() || !group.file_warnings.is_empty() {
        let lines: Vec<&str> = group.file_problems.iter().chain(&group.file_warnings).map(String::as_str).collect();
        let tone = if group.file_problems.is_empty() { Tone::Warning } else { Tone::Red };
        rows.push(col().w_full().padding(16.0).child(note(
            &format!("hooks-file-{idx}"),
            Some(".aiden/hooks.json"),
            &lines,
            Some(tone),
            look,
        )));
    }
    rows.extend(group.hooks.iter().map(|hook| hook_row::<H>(hook, look)));
    let key = format!("hooks-group-{idx}");
    match (&group.scope, group.detail.as_deref()) {
        (HookScope::Workspace { .. }, Some(folder)) => settings_group_described(&key, &group.title, folder, rows, look),
        _ => settings_group(&key, &group.title, None, rows, look),
    }
}

/// `HookRow`: the name opens the detail sheet; the switch turns an approved hook on or off.
fn hook_row<H: SettingsHost + 'static>(hook: &HookListing, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let id = hook.id.clone();
    let name = Button::<H>::new(format!("hook-open-{}", hook.id), &hook.name)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .padding(0.0)
        .on_press(move |h: &mut H, _| h.settings_ui_mut().hooks.detail = HookDetailUi::opened(&id))
        .build(p, t);
    let small = |copy: &str| text(copy.to_owned()).font(t.small).color(p.text2).wrap();
    let mut copy = col()
        .gap(6.0)
        .child(row().child(name))
        .child(row().items_center().gap(8.0).child(small(&event_line(hook))).child(status_badge(hook.status, look)));
    if hook.status != HookStatus::Missing {
        copy = copy.child(command_block(&hook.handler.command, false, look));
    }
    if let Some(reason) = hook.unsupported_reason.as_deref().filter(|_| hook.status == HookStatus::Unsupported) {
        copy = copy.child(small(reason));
    }

    let mut trailing = row().items_center().gap(8.0);
    if hook_needs_approval(hook.status) {
        let label = if hook.status == HookStatus::Changed { "Re-approve" } else { "Approve" };
        let shown = hook.clone();
        trailing = trailing.child(
            Button::<H>::new(format!("hook-approve-{}", hook.id), label)
                .variant(Variant::Accent)
                .size(Size::Small)
                .on_press(move |h: &mut H, _| {
                    let ui = &mut h.settings_ui_mut().hooks;
                    ui.approving = Some(shown.clone());
                    ui.approve_dialog = opened();
                })
                .build(p, t),
        );
    }
    let on = hook_switch_on(hook.status);
    let (id, name) = (hook.id.clone(), hook.name.clone());
    let mut switch = controls::switch(
        &format!("hook-switch-{}", hook.id),
        &format!("Run {}", hook.name),
        on,
        move |h: &mut H| {
            if h.hooks_set_enabled(&id, !on).is_err() {
                h.toast_error(&format!("Couldn’t turn {} {name}.", if on { "off" } else { "on" }), None);
            }
        },
        p,
    );
    if !hook_switch_available(hook.status) {
        switch = switch.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    rich_field(&format!("hook-row-{}", hook.id), &hook.name, copy, Some(trailing.child(switch)))
}

/// The page's sheets and questions, drawn over the whole window.
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    let ui = &host.settings_ui().hooks;
    let viewport = (host.viewport_width(), host.settings_viewport_height());
    let mut open: Vec<El> = explain::overlay(host, viewport, look).into_iter().collect();
    let sheets_open = ui.add_form.dialog.open || ui.approving.is_some() || ui.detail.id.is_some();
    // The overview is read only for an open sheet, not on every page of Settings.
    let Some(overview) = sheets_open.then(|| host.hooks_overview()).flatten() else { return open };
    if let Some(hook) = ui.detail.id.as_ref().and_then(|id| overview.hooks.iter().find(|hook| hook.id == *id)) {
        open.extend(detail::overlays(host, hook, &overview.workspaces, viewport, look));
    }
    open.extend(add::overlay(host, &overview, viewport, look));
    if let Some(hook) = &ui.approving {
        open.push(approve_question(host, hook, &overview, viewport, look));
    }
    open
}

fn approve_question<H: SettingsHost + 'static>(
    host: &H,
    hook: &HookListing,
    overview: &HooksOverview,
    viewport: (f32, f32),
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let state = &host.settings_ui().hooks.approve_dialog;
    let workspaces: &[HooksWorkspaceLabel] = &overview.workspaces;
    let description = format!(
        "It will run this command on {} in {}, on this {}.",
        event_line(hook),
        hook_scope_label(&hook.scope, workspaces),
        computer_noun(host)
    );
    let body = col()
        .w_full()
        .gap(8.0)
        .child(command_block(&hook.handler.command, false, look))
        .child(col().w_full().children(run_detail_rows(hook, look)))
        .children(script_coverage(hook, look));
    let (id, digest, name) = (hook.id.clone(), hook.digest.clone(), hook.name.clone());
    let footer = dialog_footer(
        DialogActions {
            key: APPROVE_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Approve"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, _: &mut Tx| s.settings_ui_mut().hooks.approving = None),
            on_confirm: Box::new(move |s: &mut H, _: &mut Tx| {
                s.settings_ui_mut().hooks.approving = None;
                detail::approve(s, &id, &digest, &name);
            }),
        },
        state,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key: APPROVE_DIALOG_KEY,
            title: &format!("Approve {}?", hook.name),
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport,
        },
        state,
        Some(body),
        footer,
        |s: &mut H, _: &mut Tx| s.settings_ui_mut().hooks.approving = None,
        &look.m,
        p,
        t,
    )
}

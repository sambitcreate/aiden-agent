//! One hook's sheet (`HookDetailSheet` in `hooks-settings.tsx`): what it runs, whether it may,
//! its last runs, and Test. Test runs the command, so only its button starts it.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_hooks::types::{HookPermissionDecision, HookRunRecord, HookRunResultKind};
use aiden_hooks::{
    HookListing, HookSource, HookStatus, HookTestResult, HooksWorkspaceLabel, hook_needs_approval, hook_scope_label,
    hook_short_digest, hook_switch_on,
};
use aiden_theme::generated::RADII;
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, INFO_HINTS, alert_dialog, dialog,
    dialog_footer, tooltip,
};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{El, Tx, col, el, row, text};

use super::parts::{
    command_block, detail_row, detail_row_with, event_line, note, run_detail_rows, script_coverage, status_badge,
};
use crate::host::computer_noun;
use crate::{Look, SettingsHost};

pub const DETAIL_DIALOG_KEY: &str = "hooks-detail-dialog";
pub const TEST_DIALOG_KEY: &str = "hooks-test-confirm";
pub const DELETE_DIALOG_KEY: &str = "hooks-delete-confirm";
const DIGEST_KEY: &str = "hooks-detail-digest";
/// How many of the last runs the sheet lists.
const RUNS_SHOWN: usize = 10;

/// A Test press: the command is running, or how it ended.
#[derive(Debug, Clone, PartialEq)]
pub enum HookTestRun {
    Running,
    Done(Box<HookTestResult>),
    Failed(String),
}

/// Where a test's result lands. The command can take two minutes, so the host runs it off the
/// window's thread; opening another sheet takes a new slot, and a late result has nowhere to show.
#[derive(Debug, Clone, Default)]
pub struct HookTestSlot(Arc<Mutex<Option<HookTestRun>>>);

impl HookTestSlot {
    pub fn read(&self) -> Option<HookTestRun> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn start(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(HookTestRun::Running);
    }

    pub fn finish(&self, result: Result<HookTestResult, String>) {
        let run = match result {
            Ok(result) => HookTestRun::Done(Box::new(result)),
            Err(error) => HookTestRun::Failed(super::message_or(error, "The test could not run.")),
        };
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(run);
    }
}

/// The open sheet.
#[derive(Debug, Clone, Default)]
pub struct HookDetailUi {
    /// The hook shown.
    pub id: Option<String>,
    pub dialog: DialogState,
    pub confirm_test: DialogState,
    pub confirm_delete: DialogState,
    pub test: HookTestSlot,
    /// Whether the pointer or the keyboard is on the digest, which shows it in full.
    pub digest_shown: bool,
}

impl HookDetailUi {
    pub fn opened(id: &str) -> Self {
        Self { id: Some(id.to_owned()), dialog: super::opened(), ..Self::default() }
    }
}

fn ui(host: &mut dyn SettingsHost) -> &mut HookDetailUi {
    &mut host.settings_ui_mut().hooks.detail
}

fn close(host: &mut dyn SettingsHost) {
    *ui(host) = HookDetailUi::default();
}

fn run_test(host: &mut dyn SettingsHost, id: &str, digest: &str) {
    let slot = ui(host).test.clone();
    slot.start();
    host.hooks_test(id, digest, slot);
}

/// `sourceLabel`.
fn source_label(source: HookSource) -> &'static str {
    match source {
        HookSource::Settings => "Added in Settings",
        HookSource::WorkspaceFile => "From the repo’s .aiden/hooks.json",
        HookSource::Agent => "Proposed by the agent",
        HookSource::Bot => "A Bot’s hook",
    }
}

fn exit_text(code: Option<i32>) -> String {
    code.map_or_else(|| "Exit none".to_owned(), |code| format!("Exit {code}"))
}

/// What Aiden would do with a test's result.
fn outcome_text(result: &HookTestResult) -> String {
    let outcome = &result.outcome;
    let because = |start: &str| match outcome.reason.as_deref().filter(|reason| !reason.is_empty()) {
        Some(reason) => format!("{start}: {reason}"),
        None => format!("{start}."),
    };
    let mut said = if result.timed_out {
        "It timed out.".to_owned()
    } else if outcome.decision == Some(HookPermissionDecision::Deny) {
        because("Aiden would block the tool")
    } else if outcome.decision == Some(HookPermissionDecision::Ask) {
        because("Aiden would ask you first")
    } else if outcome.block_prompt == Some(true) {
        "Aiden would refuse the message.".to_owned()
    } else if outcome.continue_turn == Some(true) {
        "Aiden would keep the turn going.".to_owned()
    } else if outcome.additional_context.as_deref().is_some_and(|context| !context.is_empty()) {
        "Aiden would give its output to the model as data.".to_owned()
    } else {
        "Aiden would carry on as normal.".to_owned()
    };
    if !result.matched {
        said.push_str(" Its matcher would skip this sample; it ran anyway.");
    }
    said
}

/// `TestResultView`.
fn test_result(result: &HookTestResult, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut view = col()
        .key("hooks-test-output")
        .role("status")
        .w_full()
        .gap(8.0)
        .radius(RADII.card)
        .fill(p.control.alpha(p.control.a * 0.5))
        .padding(12.0)
        .child(
            text(format!("{} · {} ms", exit_text(result.exit_code), result.duration_ms))
                .font(t.small_strong)
                .color(p.text),
        )
        .child(text(outcome_text(result)).font(t.small).color(p.text2).wrap());
    if !result.stdout.is_empty() {
        view = view.child(command_block(&result.stdout, false, look));
    }
    if !result.stderr.is_empty() {
        view = view.child(command_block(&result.stderr, true, look));
    }
    view
}

fn run_row<H: SettingsHost>(host: &H, idx: usize, run: &HookRunRecord, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let (label, color) = match run.result {
        HookRunResultKind::Ok => ("OK", BadgeColor::Green),
        HookRunResultKind::Blocked => ("Blocked", BadgeColor::Warning),
        HookRunResultKind::Asked => ("Asked you", BadgeColor::Blue),
        HookRunResultKind::Error => ("Failed", BadgeColor::Red),
    };
    let small = |copy: String| text(copy).font(t.small).color(p.text2);
    let ended = if run.timed_out { "Timed out".to_owned() } else { exit_text(run.exit_code) };
    let mut item = col().key(format!("hooks-run-{idx}")).role("listitem").w_full().gap(4.0).child(
        row()
            .items_center()
            .gap(8.0)
            .child(badge(label, color, false, p, t))
            .child(small(aiden_limits::dates::medium_date_time(
                run.started_at,
                host.settings_utc_offset_ms(run.started_at),
            )))
            .child(small(format!("{ended} · {} ms", run.duration_ms))),
    );
    if !run.output_excerpt.is_empty() {
        item = item.child(command_block(&run.output_excerpt, true, look));
    }
    item
}

fn last_runs<H: SettingsHost>(host: &H, hook: &HookListing, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let small = |copy: &str| text(copy.to_owned()).font(t.small).color(p.text2);
    let runs =
        match host.hooks_run_log(&hook.id) {
            Some(Err(_)) => small("Couldn’t read its runs."),
            None => {
                let bar = |w: f32| el().size(w, 12.0).radius(RADII.pill).fill(p.control);
                col()
                    .key("hooks-runs-loading")
                    .role("status")
                    .label("Reading its runs")
                    .gap(8.0)
                    .child(bar(192.0))
                    .child(bar(128.0))
            }
            Some(Ok(runs)) if runs.is_empty() => small("It hasn’t run yet."),
            Some(Ok(runs)) => col().key("hooks-last-runs").role("list").label("Last runs").w_full().gap(8.0).children(
                runs.iter().rev().take(RUNS_SHOWN).enumerate().map(|(idx, run)| run_row(host, idx, run, look)),
            ),
        };
    col().w_full().gap(8.0).child(text("Last runs").font(t.small_strong).color(p.text)).child(runs)
}

/// The digest's first characters, in full in a tooltip.
fn digest_value<H: SettingsHost + 'static>(host: &H, hook: &HookListing, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let short = row()
        .key(DIGEST_KEY)
        .label(hook_short_digest(&hook.digest).to_owned())
        .description(hook.digest.clone())
        .focusable(true)
        .radius(RADII.xs)
        .focus_default(p)
        .on_hover_change(|s: &mut H, on, _: &mut Tx| ui(s).digest_shown = on)
        .on_focus_change(|s: &mut H, on, _: &mut Tx| ui(s).digest_shown = on)
        .child(text(hook_short_digest(&hook.digest).to_owned()).font(t.small.family(t.code.family)).color(p.text));
    let mut value = row().child(short);
    if host.settings_ui().hooks.detail.digest_shown {
        // In the window's own layer: the sheet's rows neither narrow it nor cover it.
        value = value.portal(INFO_HINTS, tooltip("hooks-detail-digest-tip", DIGEST_KEY, &hook.digest, p, t));
    }
    value
}

pub(super) fn approve(host: &mut dyn SettingsHost, id: &str, digest: &str, name: &str) {
    match host.hooks_approve_digest(id, digest) {
        Ok(()) => host.toast_success(&format!("{name} is approved."), None),
        Err(error) => super::report_failure(host, Err(error), "Couldn’t approve this hook."),
    }
}

fn delete(host: &mut dyn SettingsHost, id: &str, name: &str, source: HookSource) {
    match host.hooks_delete(id) {
        Ok(()) => {
            close(host);
            let what = if source == HookSource::WorkspaceFile { "no longer approved" } else { "deleted" };
            host.toast_success(&format!("{name} is {what}."), None);
        }
        // The question stays open, so it can be tried again.
        Err(error) => super::report_failure(host, Err(error), "Couldn’t delete this hook."),
    }
}

/// The sheet, with its questions over it.
pub(super) fn overlays<H: SettingsHost + 'static>(
    host: &H,
    hook: &HookListing,
    workspaces: &[HooksWorkspaceLabel],
    viewport: (f32, f32),
    look: &Look,
) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let state = &host.settings_ui().hooks.detail;
    let missing = hook.status == HookStatus::Missing;
    let unsupported = hook.status == HookStatus::Unsupported;
    let needs_approval = hook_needs_approval(hook.status);
    let repo_hook = hook.source == HookSource::WorkspaceFile && !missing;
    let test = state.test.read();
    let testing = test == Some(HookTestRun::Running);

    let mut body = col().w_full().gap(16.0).child(row().child(status_badge(hook.status, look)));
    if let Some(reason) = hook.unsupported_reason.as_deref().filter(|_| unsupported) {
        body = body.child(note("hooks-detail-unsupported", None, &[reason], None, look));
    }
    let warning = match hook.status {
        HookStatus::Changed => Some((
            if hook.handler.fail_closed == Some(true) {
                "This hook changed since you approved it. It won’t run until you approve the new version. It blocks when it fails, so the tools it covers stay blocked until then."
            } else {
                "This hook changed since you approved it. It won’t run until you approve the new version."
            },
            Tone::Warning,
        )),
        HookStatus::Missing => Some((
            "This hook blocks when it fails, and it’s gone from where you approved it. The tools it covered stay blocked until you restore it or remove it here.",
            Tone::Red,
        )),
        HookStatus::DisabledAfterFailures => Some((
            "It failed several times in a row, so Aiden turned it off. Turn it back on once it’s fixed.",
            Tone::Red,
        )),
        _ => None,
    };
    if let Some((copy, tone)) = warning {
        body = body.child(note("hooks-detail-warning", None, &[copy], Some(tone), look));
    }
    if !missing {
        body = body.child(
            col().w_full().gap(6.0).child(text("Command").font(t.small_strong).color(p.text)).child(command_block(
                &hook.handler.command,
                false,
                look,
            )),
        );
    }
    body = body.child(
        col()
            .w_full()
            .child(detail_row("Event", &event_line(hook), false, look))
            .child(detail_row("Where", &hook_scope_label(&hook.scope, workspaces), false, look))
            .child(detail_row("Source", source_label(hook.source), false, look))
            .children(run_detail_rows(hook, look))
            .child(detail_row_with("Digest", digest_value(host, hook, look), look))
            .child(detail_row("Runs", if hook_switch_on(hook.status) { "On" } else { "Off" }, false, look)),
    );
    if let Some(coverage) = script_coverage(hook, look) {
        body = body.child(coverage);
    }
    body = body.child(last_runs(host, hook, look));
    match &test {
        Some(HookTestRun::Done(result)) => body = body.child(test_result(result, look)),
        Some(HookTestRun::Failed(error)) => {
            body = body.child(note("hooks-test-error", None, &[error], Some(Tone::Red), look).role("alert"));
        }
        Some(HookTestRun::Running) | None => {}
    }

    let (id, digest) = (hook.id.clone(), hook.digest.clone());
    let mut actions = row().w_full().items_center().gap(8.0).child(
        Button::<H>::new("hooks-detail-test", if testing { "Testing…" } else { "Test" })
            .variant(Variant::Filled)
            .size(Size::Small)
            .disabled(unsupported || missing || testing)
            .on_press(move |s: &mut H, _| {
                if needs_approval {
                    ui(s).confirm_test.open = true;
                } else {
                    run_test(s, &id, &digest);
                }
            })
            .build(p, t),
    );
    let delete_label = if repo_hook {
        "Remove approval"
    } else if missing {
        "Remove"
    } else {
        "Delete"
    };
    // A repo hook with no approval has nothing here to remove.
    if !(repo_hook && needs_approval) {
        actions = actions.child(
            Button::<H>::new("hooks-detail-delete", delete_label)
                .variant(Variant::Destructive)
                .size(Size::Small)
                .on_press(|s: &mut H, _| ui(s).confirm_delete.open = true)
                .build(p, t),
        );
    }
    body = body.child(
        actions.child(
            text("Test runs the command once now with a sample payload. Its result isn’t logged.")
                .font(t.small)
                .color(p.text2)
                .grow(1.0)
                .w(0.0)
                .min_w(0.0)
                .wrap(),
        ),
    );

    let (id, digest, name) = (hook.id.clone(), hook.digest.clone(), hook.name.clone());
    let footer = dialog_footer(
        DialogActions {
            key: DETAIL_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(if hook.status == HookStatus::Changed { "Re-approve" } else { "Approve" }),
            confirm_hidden: !needs_approval,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, _: &mut Tx| close(s)),
            on_confirm: Box::new(move |s: &mut H, _: &mut Tx| approve(s, &id, &digest, &name)),
        },
        &state.dialog,
        p,
        t,
    );
    let mut open = vec![dialog(
        DialogFrame {
            key: DETAIL_DIALOG_KEY,
            title: &hook.name,
            description: None,
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state.dialog,
        body,
        Some(footer),
        |s: &mut H, _: &mut Tx| close(s),
        &look.m,
        p,
        t,
    )];
    if state.confirm_test.open {
        open.push(test_question(host, hook, viewport, look));
    }
    if state.confirm_delete.open {
        open.push(delete_question::<H>(hook, repo_hook, delete_label, &state.confirm_delete, viewport, look));
    }
    open
}

fn test_question<H: SettingsHost + 'static>(host: &H, hook: &HookListing, viewport: (f32, f32), look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let state = &host.settings_ui().hooks.detail.confirm_test;
    let description =
        format!("You haven’t approved this version. Testing runs it once on this {}.", computer_noun(host));
    let (id, digest) = (hook.id.clone(), hook.digest.clone());
    let footer = dialog_footer(
        DialogActions {
            key: TEST_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Run once"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, _: &mut Tx| ui(s).confirm_test.open = false),
            on_confirm: Box::new(move |s: &mut H, _: &mut Tx| {
                ui(s).confirm_test.open = false;
                run_test(s, &id, &digest);
            }),
        },
        state,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key: TEST_DIALOG_KEY,
            title: "Run this command now?",
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport,
        },
        state,
        Some(command_block(&hook.handler.command, false, look)),
        footer,
        |s: &mut H, _: &mut Tx| ui(s).confirm_test.open = false,
        &look.m,
        p,
        t,
    )
}

fn delete_question<H: SettingsHost + 'static>(
    hook: &HookListing,
    repo_hook: bool,
    confirm_label: &str,
    state: &DialogState,
    viewport: (f32, f32),
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let (title, description) = if repo_hook {
        (
            format!("Remove approval for {}?", hook.name),
            "It stays in the repo’s .aiden/hooks.json and won’t run until you approve it again.",
        )
    } else if hook.status == HookStatus::Missing {
        (format!("Remove {}?", hook.name), "The tools it covered can run again, with nothing checking them.")
    } else {
        (format!("Delete {}?", hook.name), "It stops running and is removed from Aiden. This can’t be undone.")
    };
    let (id, name, source) = (hook.id.clone(), hook.name.clone(), hook.source);
    let footer = dialog_footer(
        DialogActions {
            key: DELETE_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some(confirm_label),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|s: &mut H, _: &mut Tx| ui(s).confirm_delete.open = false),
            on_confirm: Box::new(move |s: &mut H, _: &mut Tx| delete(s, &id, &name, source)),
        },
        state,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key: DELETE_DIALOG_KEY,
            title: &title,
            description: Some(description),
            layer: DialogLayer::Modal,
            viewport,
        },
        state,
        None,
        footer,
        |s: &mut H, _: &mut Tx| ui(s).confirm_delete.open = false,
        &look.m,
        p,
        t,
    )
}

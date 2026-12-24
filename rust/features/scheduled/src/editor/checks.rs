//! Zero-token JavaScript in the editor: a watch's own check, the check before a scheduled run,
//! and the dry run both share.

use aiden_schedule::trigger::ScheduledTaskCodemodeTestResult;
use aiden_schedule::types::ScheduledTaskInput;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Density, Focus, textarea};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, col, row, text};

use super::controls::{
    check_args_access, check_args_focus, check_code_access, check_code_focus, disclosure, precheck_args_access,
    precheck_args_focus, precheck_code_access, precheck_code_focus, red_callout, row_field, small,
};
use super::{
    CodemodeTarget, CodemodeTest, EditorAction, ScheduledEditorState, parse_optional_json_args, run_codemode_test,
};
use crate::host::{ScheduledLook, ScheduledViewHost};

/// What a [`code_area`] is called and shows while it is empty; it is `rows` lines tall before it
/// grows.
pub(super) struct CodeField<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub placeholder: &'a str,
    pub rows: f32,
}

/// A field of code or JSON in the app's code font.
pub(super) fn code_area<H: ScheduledViewHost>(
    field: &CodeField<'_>,
    edit: &TextEdit,
    access: fn(&mut H) -> &mut TextEdit,
    invalid: bool,
    focus: Focus<H>,
    look: &ScheduledLook,
) -> El {
    let mut t = look.t;
    t.regular = t.regular.family(t.code.family);
    let state = (invalid, false);
    let CodeField { key, label, placeholder, rows } = *field;
    textarea::<H>(key, label, edit, access, placeholder, state, Density::Default, focus, &look.p, &t)
        .min_h(rows * 20.0 + 12.0)
        .w_full()
}

/// The code a new check starts with, in the shape a check must return. Main's starters return
/// `wake: true` and `wake: false`, which its own decoder refuses (`scheduled-codemode.ts:818`).
pub(super) const STAYS_QUIET: &str = "return {};";
pub(super) const WAKES: &str = "return { wake: { prompt: \"The check passed.\" } };";

/// The line under arguments that are not JSON.
fn args_error(edit: &TextEdit, look: &ScheduledLook) -> Option<El> {
    let error = parse_optional_json_args(&edit.text).err()?;
    Some(small(error, look.p.status(Tone::Red).ink, look).role("alert"))
}

/// Test check / Test filter, and what the last dry run gave.
pub(super) fn dry_run<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    target: CodemodeTarget,
    look: &ScheduledLook,
) -> El {
    let (key, label, test) = match target {
        CodemodeTarget::Watch => ("sched-editor-test-check", "Test check", &ed.check_test),
        CodemodeTarget::McpFilter => ("sched-editor-test-filter", "Test filter", &ed.filter_test),
        CodemodeTarget::Precheck => ("sched-editor-test-precheck", "Test check", &ed.precheck_test),
    };
    let testing = test.running.is_some();
    col()
        .w_full()
        .gap(8.0)
        .child(
            row().child(
                Button::<H>::new(key, if testing { "Testing…" } else { label })
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .disabled(testing || ed.test_input(target).is_none())
                    .on_press(move |h, _| run_codemode_test(h, target))
                    .build(&look.p, &look.t),
            ),
        )
        .children(result_panel(&format!("{key}-result"), test, look))
}

/// Logs or state from a dry run, scrolling past 112 points.
fn output(key: String, body: String, look: &ScheduledLook) -> El {
    col()
        .key(key)
        .w_full()
        .max_h(112.0)
        .scroll(rune::ScrollSpec::default())
        .child(text(body).font(look.t.small.family(look.t.code.family)).color(look.p.text2).wrap())
}

/// `CodemodeTestResultPanel`.
fn result_panel(key: &str, test: &CodemodeTest, look: &ScheduledLook) -> Option<El> {
    if let Some(error) = &test.error {
        return Some(red_callout(error, look).key(key.to_owned()).role("alert"));
    }
    test.result.as_ref().map(|result| result_body(key, result, look))
}

fn result_body(key: &str, result: &ScheduledTaskCodemodeTestResult, look: &ScheduledLook) -> El {
    let (p, t) = (&look.p, &look.t);
    let failed = !result.ok || result.error.is_some();
    let quiet = |line: String| small(line, p.text3, look);
    let mut badges = row().items_center().gap(8.0);
    if failed {
        badges = badges.child(badge("Check failed", BadgeColor::Red, false, p, t));
    } else {
        let (label, color) = if result.would_wake {
            ("Would wake Aiden", BadgeColor::Green)
        } else {
            ("Would stay quiet (0 tokens)", BadgeColor::Gray)
        };
        badges = badges.child(badge(label, color, false, p, t));
        if result.done == Some(true) {
            badges = badges.child(badge("Marks task done", BadgeColor::Gray, false, p, t));
        }
    }
    let mut body = col()
        .key(key.to_owned())
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .role(if failed { "alert" } else { "status" })
        .radius(if failed { RADII.card } else { RADII.control })
        .fill(if failed { p.status(Tone::Red).surface } else { p.background })
        .child(badges.child(quiet(format!("{} ms", result.duration_ms))));
    let summary = if failed {
        Some(result.error.clone().unwrap_or_else(|| "Dry-run check failed.".to_owned()))
    } else {
        result.wake_summary.clone().or_else(|| result.wake_prompt.clone())
    };
    if let Some(summary) = summary.filter(|summary| !summary.is_empty()) {
        body = body.child(small(summary, if failed { p.status(Tone::Red).ink } else { p.text2 }, look));
    }
    if !result.approved_tools.is_empty() {
        body = body.child(quiet(format!("Approved tools: {}", result.approved_tools.join(", "))));
    }
    if !failed && !result.tool_calls.is_empty() {
        body = body.child(quiet(format!("Tool calls: {}", result.tool_calls.join(", "))));
    }
    if !result.logs.is_empty() {
        if !failed {
            body = body.child(quiet("Logs".to_owned()));
        }
        body = body.child(output(format!("{key}-logs"), result.logs.join("\n"), look));
    }
    if let Some(state) = result.next_state.as_ref().filter(|_| !failed) {
        body = body.child(quiet("Next state".to_owned())).child(output(
            format!("{key}-state"),
            serde_json::to_string_pretty(state).unwrap_or_default(),
            look,
        ));
    }
    body
}

/// A JavaScript watch: its code, its arguments and a dry run.
pub(super) fn check_fields<H: ScheduledViewHost>(ed: &ScheduledEditorState, look: &ScheduledLook) -> Vec<El> {
    let error = args_error(&ed.check_args, look);
    vec![
        row_field(
            "sched-editor-check-code-field",
            "JS check code",
            Some(
                "Plain JS (top-level await allowed) executed in QuickJS with 0 tokens. Return { wake: { prompt }, state, done } to wake Aiden, or { state } to stay quiet.",
            ),
            code_area::<H>(
                &CodeField {
                    key: "sched-editor-check-code",
                    label: "JS check code",
                    placeholder: STAYS_QUIET,
                    rows: 5.0,
                },
                &ed.check_code,
                check_code_access::<H>,
                false,
                Focus { focused: ed.focused == Some("check_code"), set: check_code_focus::<H> },
                look,
            ),
            FieldLayout::Vertical,
            look,
        ),
        row_field(
            "sched-editor-check-args-field",
            "Arguments (JSON)",
            Some("Optional JSON passed as input.args on every check."),
            col()
                .w_full()
                .gap(4.0)
                .child(code_area::<H>(
                    &CodeField {
                        key: "sched-editor-check-args",
                        label: "JS check JSON arguments",
                        placeholder: "{\"threshold\": 5}",
                        rows: 2.0,
                    },
                    &ed.check_args,
                    check_args_access::<H>,
                    error.is_some(),
                    Focus { focused: ed.focused == Some("check_args"), set: check_args_focus::<H> },
                    look,
                ))
                .children(error),
            FieldLayout::Vertical,
            look,
        ),
        row_field(
            "sched-editor-dry-run",
            "Dry run",
            Some("Test this JS check without advancing state or waking a model."),
            dry_run::<H>(ed, CodemodeTarget::Watch, look),
            FieldLayout::Vertical,
            look,
        ),
    ]
}

/// "Zero-token JS pre-check": a check before each scheduled run that can skip it.
pub(super) fn precheck_fields<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    d: &ScheduledTaskInput,
    look: &ScheduledLook,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let section = disclosure::<H>(
        "sched-editor-precheck",
        "Zero-token JS pre-check",
        ed.precheck_open,
        || EditorAction::TogglePrecheckSection,
        look,
    );
    if !ed.precheck_open {
        return section;
    }
    let on = d.precheck.as_ref().is_some_and(Option::is_some);
    let mut body = col().key("sched-editor-precheck-body").mt(12.0).gap(12.0).pl(24.0).child(
        row()
            .items_center()
            .gap(12.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text("Enable zero-token JS pre-check").font(t.small_strong).color(p.text))
                    .child(
                        small(
                            "Run a QuickJS check before waking the model. Return { wake: { prompt } } to go ahead, or nothing to skip the run with 0 tokens.",
                            p.text2,
                            look,
                        )
                        .mt(2.0),
                    ),
            )
            .child(switch::<H>(
                "sched-editor-precheck-on",
                "Enable zero-token JS pre-check",
                on,
                move |h| h.scheduled_editor_action(EditorAction::SetPrecheck(!on)),
                p,
            )),
    );
    if on {
        let error = args_error(&ed.precheck_args, look);
        body = body
            .child(code_area::<H>(
                &CodeField {
                    key: "sched-editor-precheck-code",
                    label: "Pre-check JS code",
                    placeholder: WAKES,
                    rows: 4.0,
                },
                &ed.precheck_code,
                precheck_code_access::<H>,
                false,
                Focus { focused: ed.focused == Some("precheck_code"), set: precheck_code_focus::<H> },
                look,
            ))
            .child(code_area::<H>(
                &CodeField {
                    key: "sched-editor-precheck-args",
                    label: "Pre-check JSON arguments",
                    placeholder: "Optional JSON args, e.g. {\"threshold\": 5}",
                    rows: 2.0,
                },
                &ed.precheck_args,
                precheck_args_access::<H>,
                error.is_some(),
                Focus { focused: ed.focused == Some("precheck_args"), set: precheck_args_focus::<H> },
                look,
            ))
            .children(error)
            .child(dry_run::<H>(ed, CodemodeTarget::Precheck, look));
    }
    section.child(body)
}

//! "What hooks can see" (`WhatHooksSeeSheet` in `hooks-settings.tsx`).

use aiden_ui::components::overlay::{DialogActions, DialogFrame, DialogLayer, DialogSize, dialog, dialog_footer};
use rune::{El, Span, Tx, col, text};

use crate::host::computer_noun;
use crate::{Look, SettingsHost};

pub const EXPLAIN_DIALOG_KEY: &str = "hooks-explain-dialog";

fn close(host: &mut dyn SettingsHost) {
    host.settings_ui_mut().hooks.explain_dialog.open = false;
}

/// The names a hook reads (`hook_event_name`, `PATH`, …) in the monospaced face and primary ink
/// (`<span className="font-mono text-small text-primary">`).
fn names(copy: &str, ink: rune::Color) -> Vec<Span> {
    let of_name = |word: &str| {
        matches!(
            word,
            "cwd"
                | "prompt"
                | "source"
                | "message"
                | "trigger"
                | "PATH"
                | "HOME"
                | "LANG"
                | "USER"
                | "SHELL"
                | "TMPDIR"
        ) || word.contains('_')
    };
    let mut spans = Vec::new();
    let mut start = 0;
    for piece in copy.split_inclusive([' ', ',', ';', '.']) {
        let word = piece.trim_end_matches([' ', ',', ';', '.']);
        if of_name(word) {
            spans.push(Span::new(start, start + word.len()).mono().color(ink));
        }
        start += piece.len();
    }
    spans
}

pub(super) fn overlay<H: SettingsHost + 'static>(host: &H, viewport: (f32, f32), look: &Look) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    let state = &host.settings_ui().hooks.explain_dialog;
    if !state.open {
        return None;
    }
    let environment = format!(
        "Only PATH, HOME, LANG, LC_ALL, TMPDIR, USER, SHELL come from this {}, plus AIDEN_PROJECT_DIR, AIDEN_HOOK_EVENT, AIDEN_SESSION_ID. API keys and other variables reach a hook only if it names them, and that list is part of what you approve.",
        computer_noun(host)
    );
    let sections = [
        (
            "The event, as JSON on stdin",
            "Every hook gets hook_event_name, session_id, cwd. Tool hooks also get tool_name, tool_input, and tool_response after the tool runs. Message hooks get prompt; others get source, message, trigger when they apply.",
        ),
        ("A minimal environment", environment.as_str()),
        (
            "Its output is data",
            "Text a hook adds is given to the model as data, never as instructions, and capped at 10,000 characters per hook and 20,000 per event. A hook can block a tool, ask you first or add context. It can never let a chat do more than it already may.",
        ),
        (
            "Only what you approve runs",
            "Hooks from a repo’s .aiden/hooks.json and hooks the agent proposes wait for your approval. Any change to what runs needs approval again.",
        ),
    ];
    let body = col().w_full().gap(16.0).children(sections.into_iter().map(|(title, copy)| {
        col()
            .w_full()
            .gap(6.0)
            .child(text(title).role("heading").level(3).font(t.small_strong).color(p.text))
            .child(text(copy.to_owned()).font(t.small).color(p.text2).spans(names(copy, p.text)).wrap())
    }));
    let footer = dialog_footer(
        DialogActions {
            key: EXPLAIN_DIALOG_KEY,
            cancel_label: None,
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, _: &mut Tx| close(s)),
            on_confirm: Box::new(|_: &mut H, _: &mut Tx| {}),
        },
        state,
        p,
        t,
    );
    Some(dialog(
        DialogFrame {
            key: EXPLAIN_DIALOG_KEY,
            title: "What hooks can see",
            description: None,
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport,
        },
        state,
        body,
        Some(footer),
        |s: &mut H, _: &mut Tx| close(s),
        &look.m,
        p,
        t,
    ))
}

//! Pieces the Hooks page and its sheets share (`hooks-settings.tsx`, `hook-script-coverage.tsx`).

use aiden_hooks::types::HookScriptCoverage;
use aiden_hooks::{
    HOOK_DEFAULT_TIMEOUT_SECONDS, HookEvent, HookListing, HookStatus, HookStatusColor, ListingEvent,
    hook_matcher_label, hook_status_presentation,
};
use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{El, col, row, text};

use crate::Look;

/// `HIDDEN_COMMAND_CHARACTER`: control and text-direction characters, which would hide or reorder
/// what a command says.
fn hidden_character(c: char) -> bool {
    matches!(
        u32::from(c),
        0x00..=0x08
            | 0x0B
            | 0x0C
            | 0x0E..=0x1F
            | 0x7F..=0x9F
            | 0x061C
            | 0x200E
            | 0x200F
            | 0x202A..=0x202E
            | 0x2028
            | 0x2029
            | 0x2066..=0x2069
    )
}

/// `visibleCommand`: hidden characters shown as `\u{…}` escapes, so a hooks file Aiden refuses
/// still can't reorder how its command reads.
pub fn visible_command(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    for c in command.chars() {
        if hidden_character(c) {
            out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// `eventAndMatcher`: “PreToolUse · Bash”.
pub(super) fn event_and_matcher(event: ListingEvent, configured_event: &str, matcher: &str) -> String {
    let name = match event {
        ListingEvent::Known(event) => event.as_str(),
        ListingEvent::Unknown => configured_event,
    };
    match hook_matcher_label(event, matcher) {
        Some(matcher) => format!("{name} · {matcher}"),
        None => name.to_owned(),
    }
}

pub(super) fn event_line(hook: &HookListing) -> String {
    event_and_matcher(hook.event, &hook.configured_event, &hook.matcher)
}

/// `CommandBlock`. `secondary` draws output rather than a command.
pub(super) fn command_block(command: &str, secondary: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    col().w_full().radius(RADII.control).fill(p.well).px(10.0).py(6.0).child(
        text(visible_command(command))
            .font(t.small.family(t.code.family))
            .color(if secondary { p.text2 } else { p.text })
            .wrap(),
    )
}

pub(super) fn status_badge(status: HookStatus, look: &Look) -> El {
    let shown = hook_status_presentation(status);
    let color = match shown.color {
        HookStatusColor::Green => BadgeColor::Green,
        HookStatusColor::Warning => BadgeColor::Warning,
        HookStatusColor::Red => BadgeColor::Red,
        HookStatusColor::Gray => BadgeColor::Gray,
        HookStatusColor::Blue => BadgeColor::Blue,
    };
    badge(shown.label, color, false, &look.p, &look.t)
}

/// A `Callout` holding plain lines; `title` is its strong first line. The caller adds its role.
pub(super) fn note(key: &str, title: Option<&str>, lines: &[&str], tone: Option<Tone>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let (fill, ink) = match tone {
        Some(tone) => (p.status(tone).surface, p.status(tone).ink),
        None => (p.well, p.text2),
    };
    let mut callout = col().key(key.to_owned()).w_full().radius(RADII.card).fill(fill).padding(12.0).gap(4.0);
    if let Some(title) = title {
        callout = callout.child(text(title.to_owned()).font(t.small_strong).color(ink).wrap());
    }
    callout.children(lines.iter().map(|line| text((*line).to_owned()).font(t.small).color(ink).wrap()))
}

/// `DetailRow`: a label beside its value.
pub(super) fn detail_row(label: &str, value: &str, mono: bool, look: &Look) -> El {
    let t = &look.t;
    let font = if mono { t.small.family(t.code.family) } else { t.small };
    detail_row_with(label, text(value.to_owned()).font(font).color(look.p.text).wrap(), look)
}

pub(super) fn detail_row_with(label: &str, value: El, look: &Look) -> El {
    row()
        .w_full()
        .gap(12.0)
        .py(6.0)
        .items_start()
        .child(row().w(128.0).child(text(label.to_owned()).font(look.t.small).color(look.p.text2)))
        .child(col().grow(1.0).w(0.0).min_w(0.0).child(value))
}

/// `HookRunDetailRows`: how an approved hook runs beyond its command, shared by the detail sheet
/// and the approval confirmation, so approving shows everything the digest covers.
pub(super) fn run_detail_rows(hook: &HookListing, look: &Look) -> Vec<El> {
    let handler = &hook.handler;
    let runs_async = handler.runs_async == Some(true);
    let timeout = handler.timeout.unwrap_or_else(|| f64::from(HOOK_DEFAULT_TIMEOUT_SECONDS));
    let mut rows = vec![
        detail_row("Timeout", &format!("{timeout} seconds"), false, look),
        detail_row("In the background", if runs_async { "Yes, Aiden doesn’t wait for it" } else { "No" }, false, look),
    ];
    if hook.event == ListingEvent::Known(HookEvent::PreToolUse) && !runs_async {
        let failing = if handler.fail_closed == Some(true) { "Block the tool" } else { "Let the tool run" };
        rows.push(detail_row("If it fails", failing, false, look));
    }
    let env = handler.env_allow.as_deref().unwrap_or_default();
    rows.push(if env.is_empty() {
        detail_row("Extra environment", "None", false, look)
    } else {
        detail_row("Extra environment", &env.join(", "), true, look)
    });
    rows
}

/// `HookScriptCoverage`: the workspace files an approval covers beyond the command, and a soft
/// warning when the command also runs something Aiden can't follow to a file.
pub(super) fn script_coverage(hook: &HookListing, look: &Look) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    let files = hook.script_files.as_deref().unwrap_or_default();
    let partial = hook.script_coverage == Some(HookScriptCoverage::Partial);
    if files.is_empty() && !partial {
        return None;
    }
    let mut section = col().w_full().gap(8.0);
    if !files.is_empty() {
        let list = col()
            .key("hooks-script-files")
            .role("list")
            .label("Script files")
            .w_full()
            .gap(4.0)
            .radius(RADII.control)
            .fill(p.well)
            .px(12.0)
            .py(8.0)
            .children(files.iter().enumerate().map(|(idx, file)| {
                row()
                    .key(format!("hooks-script-file-{idx}"))
                    .role("listitem")
                    .child(text(file.clone()).font(t.small.family(t.code.family)).color(p.text).wrap())
            }));
        section = section.child(
            col().w_full().gap(6.0).child(text("Script files").font(t.small_strong).color(p.text)).child(list).child(
                text("Editing one of these files asks you to approve the hook again.")
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            ),
        );
    }
    if partial {
        section = section.child(
            note(
                "hooks-script-coverage-note",
                Some("Aiden can’t check every file this command runs"),
                &[
                    "It also runs something Aiden can’t follow to a file, such as a script started through cd, source, npx or npm run. Editing that won’t ask you to approve the hook again.",
                ],
                Some(Tone::Warning),
                look,
            )
            .role("note"),
        );
    }
    Some(section)
}

/// A `Field` whose copy column holds more than plain text (`HookRow`, `ProposalCard`).
pub(super) fn rich_field(key: &str, label: &str, copy: El, control: Option<El>) -> El {
    let mut field = row().items_center().child(copy.grow(1.0).w(0.0).min_w(0.0));
    if let Some(control) = control {
        field = field.child(row().justify_end().child(control));
    }
    field
        .key(key.to_owned())
        .role("group")
        .label(label.to_owned())
        .w_full()
        .px(SETTINGS.row_inset)
        .py(12.0)
        .min_h(64.0)
        .gap(SETTINGS.row_gap)
}

#[cfg(test)]
mod tests {
    use super::visible_command;

    #[test]
    fn only_hidden_characters_are_escaped() {
        assert_eq!(visible_command("a\tb\nc é"), "a\tb\nc é");
        assert_eq!(visible_command("a\u{202e}b\u{2028}c\u{7}"), "a\\u{202e}b\\u{2028}c\\u{7}");
    }
}

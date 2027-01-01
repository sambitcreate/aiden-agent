//! What a turn changed in the workspace, under its reply (`turn-footer-checkpoint-actions.tsx`):
//! the counts, Rollback with its second step, and what stays possible where a rollback is refused.

use aiden_icons::{Icon, lucide};
use aiden_markdown::MarkdownTheme;
use aiden_protocol::ChatMessage;
use aiden_shared::turn_checkpoints::RecordedTurnCheckpoint;
use aiden_theme::generated::{MOTION, RADII};
use aiden_ui::components::button::{Button, Size};
use aiden_ui::pal::{CLEAR, Tone};
use aiden_ui::{FocusExt as _, ShapeExt as _};
use rune::{El, LiveRegion, Tx, col, el, icon, row, text};

use crate::chat_find_bar::{FindPaint, painted};
use crate::host::TranscriptHost;
use crate::ui::TranscriptUi;

/// Where the rollback of one turn stands.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum RollbackStep {
    /// Not asked for.
    #[default]
    Idle,
    /// `Restore pre-turn files?`
    Confirming,
    /// The files are being put back.
    RollingBack,
    /// It was refused, and why; the diff and the reverse patch are offered instead.
    Blocked(String),
    /// It failed.
    Failed(String),
    /// Done in this window; the saved reply says so as well.
    Done,
}

/// What the footer of one turn shows beside its counts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct TurnCheckpointUi {
    /// The rollback.
    pub step: RollbackStep,
    /// Why the turn's diff or reverse patch is not there.
    pub note: Option<String>,
}

impl TranscriptUi {
    /// The rollback of `turn_id` is at `step`; what was said about the turn before is gone.
    pub fn set_rollback_step(&mut self, turn_id: &str, step: RollbackStep) {
        self.turn_checkpoints.insert(turn_id.to_owned(), TurnCheckpointUi { step, note: None });
    }

    /// The rollback of `turn_id` ended while its chat was not on screen: its footer, if this
    /// window still has it, no longer says that files are being put back.
    pub fn rollback_ended_off_screen(&mut self, turn_id: &str, step: RollbackStep) {
        if let Some(shown) = self.turn_checkpoints.get_mut(turn_id)
            && shown.step == RollbackStep::RollingBack
        {
            shown.step = step;
        }
    }

    /// The key of the Rollback button of `turn_id`.
    #[must_use]
    pub fn rollback_button_key(turn_id: &str) -> String {
        format!("turn-checkpoint-{turn_id}-rollback")
    }

    /// Says `note` under the turn, the rollback staying where it is.
    pub fn set_turn_checkpoint_note(&mut self, turn_id: &str, note: Option<String>) {
        self.turn_checkpoints.entry(turn_id.to_owned()).or_default().note = note;
    }

    /// The reverse patch of `turn_id` is on the clipboard.
    pub fn reverse_patch_copied(&mut self, turn_id: &str, now: f64) {
        self.set_turn_checkpoint_note(turn_id, None);
        self.copied = Some((copy_key(turn_id), now));
    }
}

fn copy_key(turn_id: &str) -> String {
    format!("turn-checkpoint-{turn_id}-copy-patch")
}

fn checkpoint_of(message: &ChatMessage) -> Option<RecordedTurnCheckpoint> {
    let kept = message.extra.get("turnCheckpoint")?;
    RecordedTurnCheckpoint::parse(kept.as_object()?)
}

/// A small press beside the turn's facts.
struct Action<'a> {
    key: String,
    label: &'a str,
    help: Option<String>,
    glyph: Option<&'static Icon>,
    ink: rune::Color,
    fill: rune::Color,
    disabled: bool,
    medium: bool,
}

impl Action<'_> {
    fn build<H: 'static>(
        self,
        more: Option<El>,
        theme: &MarkdownTheme,
        press: impl Fn(&mut H, &mut Tx) + 'static,
    ) -> El {
        let p = &theme.pal;
        let mut b = el()
            .key(self.key)
            .role("button")
            .label(self.label.to_owned())
            .focusable(!self.disabled)
            .items_center()
            .gap(4.0)
            .px(6.0)
            .py(2.0)
            .button_shape()
            .fill(self.fill)
            .color(self.ink);
        if let Some(glyph) = self.glyph {
            b = b.child(icon(glyph, 12.0).color(self.ink).a11y_hidden());
        }
        let mut font = theme.ty.mini;
        if self.medium {
            font.weight = aiden_ui::typo::weight::MEDIUM;
        }
        b = b.child(text(self.label.to_owned()).font(font).color(self.ink).nowrap().a11y_hidden());
        if let Some(more) = more {
            b = b.child(more);
        }
        if let Some(help) = self.help {
            b = b.help(help);
        }
        if self.disabled {
            return b.disabled(true);
        }
        if !theme.reduced_motion {
            b = b.press_offset(0.0, MOTION.press_distance);
        }
        b.hover_fill(p.list_hover)
            .press_fill(p.list_selection)
            .focus_fill(p.list_selection)
            .focus_default(p)
            .press_on_return()
            .on_press(press)
    }
}

/// `TurnFooter`: `facts` (the line of [`crate::bubble::turn_footer_with_find`]) and, for a turn that
/// changed files in a workspace on this computer, what it changed and Rollback.
pub(crate) fn turn_footer<H: TranscriptHost + 'static>(
    host: &H,
    message: &ChatMessage,
    facts: Option<El>,
    theme: &MarkdownTheme,
    find: Option<&FindPaint<'_>>,
) -> Option<El> {
    if !host.transcript().turn_checkpoints {
        return facts;
    }
    let Some(checkpoint) = checkpoint_of(message).filter(|checkpoint| checkpoint.has_changes) else { return facts };
    let ui = host.transcript_ui();
    let shown = ui.turn_checkpoints.get(&checkpoint.turn_id).cloned().unwrap_or_default();
    let (p, t) = (&theme.pal, &theme.ty);
    let key = format!("turn-checkpoint-{}", checkpoint.turn_id);

    let mut actions = row().key(format!("{key}-actions")).items_center().gap(6.0).flex_wrap().justify_end();
    if facts.is_some() {
        actions = actions.child(text("·").font(t.mini).color(p.text3).a11y_hidden());
    }
    actions = actions.child(changes_button::<H>(&key, &checkpoint, theme));
    actions = actions.child(match &shown.step {
        _ if checkpoint.rolled_back => rolled_back(&key, theme),
        RollbackStep::Done => rolled_back(&key, theme),
        RollbackStep::Confirming => confirm::<H>(&key, &checkpoint.turn_id, false, theme),
        RollbackStep::RollingBack => confirm::<H>(&key, &checkpoint.turn_id, true, theme),
        RollbackStep::Idle | RollbackStep::Blocked(_) | RollbackStep::Failed(_) => {
            let (turn, cancel) = (checkpoint.turn_id.clone(), format!("{key}-cancel"));
            Action {
                key: format!("{key}-rollback"),
                label: "Rollback",
                help: Some("Restore working tree files to the checkpoint before this turn".to_owned()),
                glyph: Some(&lucide::ROTATE_CCW),
                ink: p.text2,
                fill: CLEAR,
                disabled: false,
                medium: false,
            }
            .build::<H>(None, theme, move |h, tx| {
                h.transcript_ui_mut().set_rollback_step(&turn, RollbackStep::Confirming);
                // The button is gone: the way out takes its place under the keyboard.
                tx.focus(cancel.clone(), true);
            })
        }
    });

    let line = row()
        .key(key.clone())
        .shrink()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(8.0)
        .children(facts)
        .child(painted(find, actions));
    let mut footer = col().key(format!("{key}-footer")).grow(1.0).min_w(0.0).items_end().gap(6.0).child(line);
    match &shown.step {
        RollbackStep::Blocked(reason) if !checkpoint.rolled_back => {
            footer = footer.child(painted(find, blocked::<H>(host, &key, &checkpoint.turn_id, reason, theme)));
        }
        RollbackStep::Failed(reason) if !checkpoint.rolled_back => {
            footer = footer.child(painted(find, notice(&format!("{key}-failed"), Tone::Red, reason, theme)));
        }
        _ => {}
    }
    if let Some(note) = &shown.note {
        footer = footer.child(painted(find, notice(&format!("{key}-note"), Tone::Red, note, theme)));
    }
    Some(footer)
}

/// The counts; pressing them opens what the turn changed.
fn changes_button<H: TranscriptHost + 'static>(
    key: &str,
    checkpoint: &RecordedTurnCheckpoint,
    theme: &MarkdownTheme,
) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let files = format!("{} {}", checkpoint.file_count, if checkpoint.file_count == 1 { "file" } else { "files" });
    let RecordedTurnCheckpoint { additions, deletions, .. } = *checkpoint;
    let lines = (additions > 0 || deletions > 0).then(|| {
        let count = |words: String, tone: Tone| text(words).font(t.mini).color(p.status(tone).ink).nowrap();
        row()
            .gap(4.0)
            .a11y_hidden()
            .child(count(format!("+{additions}"), Tone::Green))
            .child(count(format!("\u{2212}{deletions}"), Tone::Red))
    });
    let turn = checkpoint.turn_id.clone();
    let spoken = if lines.is_some() {
        format!("{files} changed, {additions} added and {deletions} removed lines")
    } else {
        format!("{files} changed")
    };
    Action {
        key: format!("{key}-diff"),
        label: &files,
        help: Some(format!("Inspect {} changed {} from this turn", checkpoint.file_count, {
            if checkpoint.file_count == 1 { "file" } else { "files" }
        })),
        glyph: Some(&lucide::GIT_COMPARE_ARROWS),
        ink: p.text2,
        fill: CLEAR,
        disabled: false,
        medium: false,
    }
    .build::<H>(lines, theme, move |h, tx| h.open_turn_diff(&turn, tx))
    .label(spoken)
}

fn rolled_back(key: &str, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    row()
        .key(format!("{key}-rolled-back"))
        .role("status")
        .live_region(LiveRegion::Polite)
        .items_center()
        .gap(4.0)
        .px(6.0)
        .py(2.0)
        .radius(RADII.menu)
        .fill(p.well)
        .child(icon(&lucide::CHECK, 12.0).color(p.text2).a11y_hidden())
        .child(text("Rolled back").font(theme.ty.mini).color(p.text2).nowrap())
}

/// The second step.
fn confirm<H: TranscriptHost + 'static>(key: &str, turn_id: &str, running: bool, theme: &MarkdownTheme) -> El {
    let p = &theme.pal;
    let red = p.status(Tone::Red);
    let (confirmed, cancelled, back) = (turn_id.to_owned(), turn_id.to_owned(), format!("{key}-rollback"));
    row()
        .key(format!("{key}-confirm-step"))
        .role("group")
        .label("Restore pre-turn files?")
        .items_center()
        .gap(4.0)
        .px(6.0)
        .py(2.0)
        .radius(RADII.menu)
        .fill(p.well)
        .child(text("Restore pre-turn files?").font(theme.ty.mini).color(p.text2).nowrap())
        .child(
            Action {
                key: format!("{key}-confirm"),
                label: if running { "Rolling back\u{2026}" } else { "Confirm" },
                help: None,
                glyph: None,
                ink: red.ink,
                fill: red.surface,
                disabled: running,
                medium: true,
            }
            .build::<H>(None, theme, move |h, tx| h.rollback_turn(&confirmed, tx)),
        )
        .child(
            Action {
                key: format!("{key}-cancel"),
                label: "Cancel",
                help: None,
                glyph: None,
                ink: p.text2,
                fill: CLEAR,
                disabled: running,
                medium: false,
            }
            .build::<H>(None, theme, move |h, tx| {
                h.transcript_ui_mut().set_rollback_step(&cancelled, RollbackStep::Idle);
                tx.focus(back.clone(), true);
            }),
        )
}

fn surface(key: &str, tone: Tone, words: &str, theme: &MarkdownTheme) -> El {
    let status = theme.pal.status(tone);
    row()
        .key(key.to_owned())
        .shrink()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .px(10.0)
        .py(6.0)
        .radius(RADII.control)
        .fill(status.surface)
        .child(text(words.to_owned()).font(theme.ty.small).color(status.ink).wrap().min_w(0.0).shrink())
}

fn notice(key: &str, tone: Tone, words: &str, theme: &MarkdownTheme) -> El {
    surface(key, tone, words, theme).role("alert").live_region(LiveRegion::Assertive)
}

/// Why it was refused, and the two things that change no files.
fn blocked<H: TranscriptHost + 'static>(host: &H, key: &str, turn_id: &str, reason: &str, theme: &MarkdownTheme) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let copied = host.transcript_ui().copied.as_ref().is_some_and(|(copied, _)| *copied == copy_key(turn_id));
    let (diff, patch) = (turn_id.to_owned(), turn_id.to_owned());
    let (glyph, label) = if copied { (&lucide::CHECK, "Copied patch") } else { (&lucide::COPY, "Copy reverse patch") };
    surface(&format!("{key}-blocked"), Tone::Warning, reason, theme)
        .role("status")
        .live_region(LiveRegion::Polite)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(
                    Button::<H>::new(format!("{key}-view-diff"), "View turn diff")
                        .size(Size::Small)
                        .icon(&lucide::GIT_COMPARE_ARROWS)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, tx| h.open_turn_diff(&diff, tx))
                        .build(p, t),
                )
                .child(
                    Button::<H>::new(copy_key(turn_id), label)
                        .size(Size::Small)
                        .icon(glyph)
                        .reduced(theme.reduced_motion)
                        .on_press(move |h, tx| h.copy_reverse_patch(&patch, tx))
                        .build(p, t),
                ),
        )
}

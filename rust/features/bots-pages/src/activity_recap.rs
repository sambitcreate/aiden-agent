//! Bot activity recap disclosure (`renderer/main/bots/bot-activity-recap.tsx`).

use aiden_ui::pal::Tone;
use aiden_ui::typo::weight;
use aiden_ui::{Pal, Type};
use rune::{Easing, El, LoopSpec, Span, col, el, rich, row, text};
use serde::{Deserialize, Serialize};

use crate::activity_steps::{
    BotRecapStep, BotStepTone, bot_recap_header, bot_recap_issues, bot_step_line, merge_bot_steps,
};
use crate::transcript_rows::BotChatActivityLevel;

const LIVE_ROWS: usize = 3;
/// `aiden-thinking-shimmer` (`renderer/styles.css:1631-1646`).
const SHIMMER_PERIOD_S: f64 = 1.8;
const SHIMMER_OPACITY: f32 = 0.65;

/// Global work details mode (`WorkDetailsMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkDetailsMode {
    Compact,
    #[default]
    Standard,
    Detailed,
    Verbose,
}

/// Persistent disclosure state for one `BotActivityRecap`.
#[derive(Debug, Clone, Default)]
pub struct BotActivityRecapState {
    /// Manual open/close override; `None` follows automatic rules.
    pub choice: Option<bool>,
}

/// Props for [`bot_activity_recap`].
#[derive(Debug, Clone)]
pub struct BotActivityRecapProps<'a> {
    pub steps: &'a [BotRecapStep],
    pub duration_ms: u64,
    pub live: bool,
    pub level: BotChatActivityLevel,
    pub mode: WorkDetailsMode,
    pub retain_details: bool,
    /// The person allows motion, so a running step shimmers.
    pub moves: bool,
}

impl BotActivityRecapProps<'_> {
    pub fn is_open(&self, state: &BotActivityRecapState) -> bool {
        let automatic = self.level == BotChatActivityLevel::Detailed
            && self.mode != WorkDetailsMode::Compact
            && (self.live || self.retain_details || self.mode == WorkDetailsMode::Verbose);
        state.choice.unwrap_or(automatic)
    }

    pub fn accessible_name(&self) -> String {
        let header = bot_recap_header(self.steps, self.duration_ms, self.live);
        let issues = bot_recap_issues(self.steps);
        let mut parts = vec![header];
        if issues.failed > 0 {
            parts.push(if issues.failed == 1 { "1 issue".to_owned() } else { format!("{} issues", issues.failed) });
        }
        if issues.blocked > 0 {
            parts.push(format!("{} blocked", issues.blocked));
        }
        parts.join(" · ")
    }

    pub fn visible_steps(&self, state: &BotActivityRecapState) -> Vec<BotRecapStep> {
        if state.choice == Some(true) || self.mode == WorkDetailsMode::Verbose || self.mode == WorkDetailsMode::Detailed
        {
            merge_bot_steps(self.steps)
        } else if self.live || self.retain_details {
            let start = self.steps.len().saturating_sub(LIVE_ROWS);
            self.steps[start..].to_vec()
        } else {
            merge_bot_steps(self.steps)
        }
    }
}

fn step_tone_color(tone: BotStepTone, p: &Pal) -> rune::Color {
    match tone {
        BotStepTone::Error => p.status(Tone::Red).ink,
        BotStepTone::Warning => p.status(Tone::Warning).ink,
        BotStepTone::Normal => p.text2,
    }
}

/// One step as a list item (`BotStepRow`, small): what it did in its tone, then what it did it to. A
/// long line wraps. While the step runs and `moves`, a veil of the page's colour crosses it
/// (`.agent-thinking-shimmer`): the transcript's own sweep repeats a line of known width, and this
/// one may wrap.
pub fn bot_step_row(step: &BotRecapStep, moves: bool, p: &Pal, t: &Type) -> El {
    let line = bot_step_line(step);
    let ink = step_tone_color(line.tone, p);
    let mut said = line.text;
    let mut spans = vec![Span::new(0, said.len()).color(ink).weight(weight::MEDIUM)];
    if let Some(detail) = line.detail {
        let start = said.len();
        said.push_str(" · ");
        said.push_str(&detail);
        spans.push(Span::new(start, said.len()).color(p.text3));
    }
    let item = row().key(format!("bot-step-{}", step.id)).role("listitem").w_full().min_w(0.0).min_h(24.0).py(2.0);
    let words = rich(said, spans).font(t.small).color(ink).wrap().min_w(0.0);
    if !(line.active && moves) {
        return item.child(words.w(0.0).grow(1.0));
    }
    let sweep = LoopSpec::slide(SHIMMER_PERIOD_S, [-1.0, 0.0], [1.0, 0.0]).easing(Easing::EASE_IN_OUT);
    let veil = el()
        .key(format!("bot-step-{}-shimmer", step.id))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [(0.0, p.background.alpha(0.0)), (0.5, p.background), (1.0, p.background.alpha(0.0))],
        )
        .opacity(SHIMMER_OPACITY)
        .looping(sweep)
        .a11y_hidden();
    item.child(row().min_w(0.0).shrink().clip_rounded(0.0).child(words.shrink()).child(veil))
}

/// Renders `BotActivityRecap` (`bot-activity-recap.tsx`).
pub fn bot_activity_recap<S: 'static>(
    props: &BotActivityRecapProps<'_>,
    state: &BotActivityRecapState,
    on_toggle: impl Fn(&mut S, bool) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let open = props.is_open(state);
    let header = bot_recap_header(props.steps, props.duration_ms, props.live);
    let issues = bot_recap_issues(props.steps);
    let name = props.accessible_name();

    let mut trigger = row()
        .key("bot-recap-toggle")
        .role("button")
        .label(name)
        .expanded(open)
        .focusable(true)
        .items_center()
        .gap(6.0)
        .on_press(move |s: &mut S| on_toggle(s, !open))
        .child(text(header).font(t.small).color(p.text2));

    if issues.failed > 0 {
        let issue_text = if issues.failed == 1 { "1 issue".to_owned() } else { format!("{} issues", issues.failed) };
        trigger = trigger.child(text(issue_text).font(t.small).color(p.status(Tone::Red).ink));
    }
    if issues.blocked > 0 {
        trigger =
            trigger.child(text(format!("{} blocked", issues.blocked)).font(t.small).color(p.status(Tone::Warning).ink));
    }

    let mut root = col().key("bot-activity-recap").gap(4.0).child(trigger);
    if open {
        let mut list = col().key("bot-recap-steps").role("list").label("Steps").gap(2.0);
        for step in props.visible_steps(state) {
            list = list.child(bot_step_row(&step, props.moves, p, t));
        }
        root = root.child(list);
    }
    root
}

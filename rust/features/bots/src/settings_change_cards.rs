//! Settings from chat (`renderer/components/bots/settings-change-cards.tsx`,
//! `renderer/shared/bot-settings-changes.ts`). A change the Bot made in a run the person started
//! is a receipt line, "Settings updated · Undo", that reads "Restored" once undone. A change that
//! waits sits in the Needs-you slot as "Update instructions?" with Apply, Edit and Dismiss, and
//! shows the whole proposed text, what changes marked, before Apply.

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{Ink, Step, styled};
use aiden_ui::pal::{Pal, Tone};
use aiden_ui::typo::Type;
use rune::{Cx, El, ScrollSpec, Tx, col, text};

use crate::Look;
use crate::shared_cards::{NoticeCard, NoticeTone, ReceiptActionSpec, notice_card, receipt_line};

/// `BOT_SETTINGS_CHANGE_ENTRY_KIND`.
pub const BOT_SETTINGS_CHANGE_ENTRY_KIND: &str = "aiden.bot-settings-change";
/// `BOT_SETTINGS_CHANGE_STATUS_ENTRY_KIND`.
pub const BOT_SETTINGS_CHANGE_STATUS_ENTRY_KIND: &str = "aiden.bot-settings-change-status";
/// `BOT_SETTINGS_UNDO_REFUSED_MESSAGE`.
pub const BOT_SETTINGS_UNDO_REFUSED_MESSAGE: &str =
    "These settings changed again since, so Undo left them as they are.";
/// Lines compared at most; longer instructions show as all removed then all added.
pub const DIFF_LINES_COMPARED: usize = 400;

/// `BotSettingsField`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotSettingsField {
    Name,
    Description,
    Look,
    Instructions,
    DailyCheckIns,
    Notifications,
    Model,
}

impl BotSettingsField {
    pub const ALL: [BotSettingsField; 7] = [
        Self::Name,
        Self::Description,
        Self::Look,
        Self::Instructions,
        Self::DailyCheckIns,
        Self::Notifications,
        Self::Model,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Description => "description",
            Self::Look => "look",
            Self::Instructions => "instructions",
            Self::DailyCheckIns => "dailyCheckIns",
            Self::Notifications => "notifications",
            Self::Model => "model",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.as_str() == value)
    }
}

/// `BotSettingsChangeMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BotSettingsChangeMode {
    #[default]
    Applied,
    Held,
}

/// `BotSettingsHeldReason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotSettingsHeldReason {
    NotOwner,
    OutsideContent,
    Widens,
}

impl BotSettingsHeldReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotOwner => "not_owner",
            Self::OutsideContent => "outside_content",
            Self::Widens => "widens",
        }
    }
}

/// `BotSettingsChangeStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotSettingsChangeStatus {
    Restored,
    UndoRefused,
    Applied,
    Edited,
    Dismissed,
}

/// The receipt's displayed status: `pending` or a settled status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsReceiptStatus {
    Pending,
    Settled(BotSettingsChangeStatus),
}

/// `BotSettingsChangeEntryData`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotSettingsChangeEntryData {
    pub change_id: String,
    pub mode: BotSettingsChangeMode,
    pub fields: Vec<BotSettingsField>,
    /// One line per changed field, e.g. "Name: Chief → Planner".
    pub lines: Vec<String>,
    /// The proposed instructions, for a held change that has them (Edit starts from these).
    pub instructions: Option<String>,
    /// The instructions when the held change was proposed, so the card can mark what changes.
    pub previous_instructions: Option<String>,
    /// Why a held change waits; absent on older entries, which were all `not_owner`.
    pub held_reason: Option<BotSettingsHeldReason>,
    /// False when Undo can't put this change back (the Bot had no model of its own before).
    pub undoable: bool,
}

impl BotSettingsChangeEntryData {
    /// An applied change with the given fields and lines.
    pub fn applied(change_id: impl Into<String>, fields: Vec<BotSettingsField>, lines: Vec<String>) -> Self {
        Self {
            change_id: change_id.into(),
            mode: BotSettingsChangeMode::Applied,
            fields,
            lines,
            instructions: None,
            previous_instructions: None,
            held_reason: None,
            undoable: true,
        }
    }

    /// A held change with the given fields and lines.
    pub fn held(change_id: impl Into<String>, fields: Vec<BotSettingsField>, lines: Vec<String>) -> Self {
        Self {
            change_id: change_id.into(),
            mode: BotSettingsChangeMode::Held,
            fields,
            lines,
            instructions: None,
            previous_instructions: None,
            held_reason: None,
            undoable: true,
        }
    }
}

/// `botSettingsReceiptLabel`: "Instructions updated" when only the instructions changed, else
/// "Settings updated".
pub fn bot_settings_receipt_label(fields: &[BotSettingsField]) -> &'static str {
    if fields == [BotSettingsField::Instructions] { "Instructions updated" } else { "Settings updated" }
}

/// `botSettingsHeldTitle`: "Update instructions?" when the held change touches the instructions,
/// else "Update settings?".
pub fn bot_settings_held_title(fields: &[BotSettingsField]) -> &'static str {
    if fields.contains(&BotSettingsField::Instructions) { "Update instructions?" } else { "Update settings?" }
}

/// `BotInstructionsDiffLine`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotInstructionsDiffKind {
    Same,
    Added,
    Removed,
}

impl BotInstructionsDiffKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Added => "added",
            Self::Removed => "removed",
        }
    }
}

/// One line of the instructions diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotInstructionsDiffLine {
    pub kind: BotInstructionsDiffKind,
    pub text: String,
}

/// Java/JS `text.split(/\r?\n/u)` semantics.
pub fn split_instructions_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
            lines.push(std::mem::take(&mut current));
        } else if c == '\n' {
            lines.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    lines.push(current);
    lines
}

/// `botInstructionsDiff`: a line-by-line comparison of two instructions (longest common
/// subsequence), in reading order with removed lines before the added ones that replace them.
pub fn bot_instructions_diff(before: &str, after: &str) -> Vec<BotInstructionsDiffLine> {
    let a = split_instructions_lines(before);
    let b = split_instructions_lines(after);
    if a.len() > DIFF_LINES_COMPARED || b.len() > DIFF_LINES_COMPARED {
        let mut out = Vec::new();
        for line in &a {
            out.push(BotInstructionsDiffLine { kind: BotInstructionsDiffKind::Removed, text: line.clone() });
        }
        for line in &b {
            out.push(BotInstructionsDiffLine { kind: BotInstructionsDiffKind::Added, text: line.clone() });
        }
        return out;
    }
    // lengths[i][j]: the longest common run of a[i..] and b[j..].
    let mut lengths = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lengths[i][j] =
                if a[i] == b[j] { lengths[i + 1][j + 1] + 1 } else { lengths[i + 1][j].max(lengths[i][j + 1]) };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push(BotInstructionsDiffLine { kind: BotInstructionsDiffKind::Same, text: a[i].clone() });
            i += 1;
            j += 1;
        } else if j >= b.len() || (i < a.len() && lengths[i + 1][j] >= lengths[i][j + 1]) {
            out.push(BotInstructionsDiffLine { kind: BotInstructionsDiffKind::Removed, text: a[i].clone() });
            i += 1;
        } else {
            out.push(BotInstructionsDiffLine { kind: BotInstructionsDiffKind::Added, text: b[j].clone() });
            j += 1;
        }
    }
    out
}

/// `settingsReceiptText`: what the receipt reads, from its status.
pub fn settings_receipt_text(change: &BotSettingsChangeEntryData, status: SettingsReceiptStatus) -> String {
    let label = bot_settings_receipt_label(&change.fields);
    let detail = if change.fields.len() == 1 && change.fields[0] == BotSettingsField::Instructions {
        String::new()
    } else {
        format!(" · {}", change.lines.join(", "))
    };
    match status {
        SettingsReceiptStatus::Settled(BotSettingsChangeStatus::Restored) => {
            format!("{label}{detail} · Restored")
        }
        SettingsReceiptStatus::Settled(BotSettingsChangeStatus::UndoRefused) => {
            format!("{label}{detail} · Changed again since, so not undone")
        }
        _ => format!("{label}{detail}"),
    }
}

/// `heldReasonText`: why the held change waits for the person.
pub fn held_reason_text(bot_name: &str, reason: BotSettingsHeldReason) -> String {
    match reason {
        BotSettingsHeldReason::NotOwner => {
            format!("{bot_name} asked to change its settings in a run you didn't start.")
        }
        BotSettingsHeldReason::OutsideContent => {
            format!(
                "{bot_name} asked to change its settings after this chat read content from outside it, like a web page or an app's data."
            )
        }
        BotSettingsHeldReason::Widens => format!("{bot_name} asked to reach out to you more on its own."),
    }
}

/// Data marker on the settings receipt (`data-settings-receipt`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsReceiptMarker;

/// Data marker on the proposed-instructions region (`data-held-instructions`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldInstructionsMarker;

/// Data marker on a proposed line (`data-line`): `Some(kind)` when the diff is marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffLineMarker(pub Option<BotInstructionsDiffKind>);

/// What `SettingsChangeReceipt` needs from its host.
pub trait SettingsReceiptHost {
    fn receipt_change(&self) -> &BotSettingsChangeEntryData;
    /// The status the transcript gives it; `None` while pending.
    fn receipt_initial_status(&self) -> Option<BotSettingsChangeStatus>;
    fn receipt_answered(&self) -> Option<BotSettingsChangeStatus>;
    fn set_receipt_answered(&mut self, status: BotSettingsChangeStatus);
    fn receipt_busy(&self) -> bool;
    fn set_receipt_busy(&mut self, busy: bool);
    /// Whether `onUndo` is present (left out where settings can't be changed).
    fn receipt_has_undo(&self) -> bool {
        false
    }
    /// Resolves to the settled status, or rejects after saying why.
    fn receipt_undo(&mut self) -> Result<BotSettingsChangeStatus, String> {
        Ok(BotSettingsChangeStatus::Restored)
    }
}

fn undo<H: SettingsReceiptHost + 'static>(h: &mut H, _tx: &mut Tx) {
    h.set_receipt_busy(true);
    match h.receipt_undo() {
        Ok(status) => h.set_receipt_answered(status),
        Err(_) => {
            // The caller reports why; the Undo button comes back.
        }
    }
    h.set_receipt_busy(false);
}

/// The receipt line for an applied settings change, with Undo while pending.
pub fn settings_change_receipt_with<H: SettingsReceiptHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let change = h.receipt_change();
    let settled = h.receipt_initial_status().or_else(|| h.receipt_answered());
    let status = match settled {
        Some(status) => SettingsReceiptStatus::Settled(status),
        None => SettingsReceiptStatus::Pending,
    };
    let busy = h.receipt_busy();
    let mut actions = Vec::new();
    if settled.is_none() && change.undoable && h.receipt_has_undo() {
        actions.push((
            ReceiptActionSpec {
                key: "settings-receipt-undo".to_owned(),
                label: if busy { "Undoing…".to_owned() } else { "Undo".to_owned() },
                aria_label: Some(format!("Undo: {}", bot_settings_receipt_label(&change.fields))),
                disabled: busy,
            },
            Some(Box::new(|s: &mut H, tx: &mut Tx| undo(s, tx)) as Box<dyn Fn(&mut H, &mut Tx)>),
        ));
    }
    receipt_line::<H>(
        "settings-receipt",
        Some(&lucide::SLIDERS_HORIZONTAL),
        &settings_receipt_text(change, status),
        actions,
        p,
        t,
    )
    .data(SettingsReceiptMarker)
}

/// The `SettingsChangeReceipt` mounted view.
pub fn settings_change_receipt<H: SettingsReceiptHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    settings_change_receipt_with(h, &look.p, &look.t)
}

/// The held card's decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldSettingsDecision {
    Apply,
    Dismiss,
}

/// What `HeldSettingsCard` needs from its host.
pub trait HeldSettingsHost {
    fn held_change(&self) -> &BotSettingsChangeEntryData;
    fn held_bot_name(&self) -> &str;
    /// The Bot's instructions now: what the marks compare against, since the person may have
    /// edited them since.
    fn held_current_instructions(&self) -> Option<&str> {
        None
    }
    fn held_busy(&self) -> Option<HeldSettingsDecision>;
    fn set_held_busy(&mut self, busy: Option<HeldSettingsDecision>);
    /// Whether `onEdit` is present.
    fn held_has_edit(&self) -> bool {
        false
    }
    fn held_on_edit(&mut self, instructions: &str);
    fn held_on_respond(&mut self, decision: HeldSettingsDecision) -> Result<(), String>;
}

fn respond<H: HeldSettingsHost + 'static>(h: &mut H, decision: HeldSettingsDecision) {
    if h.held_busy().is_some() {
        return;
    }
    h.set_held_busy(Some(decision));
    let _ignored = h.held_on_respond(decision);
    h.set_held_busy(None);
}

/// The whole proposed instructions in a bounded scroller, so every line can be read before Apply.
/// Against the instructions as they are now (or, when those can't be read, as they were when
/// proposed), added and removed lines are marked.
pub fn proposed_instructions(proposed: &str, previous: Option<&str>, p: &Pal, t: &Type) -> El {
    let lines: Vec<BotInstructionsDiffLine> = match previous {
        None => split_instructions_lines(proposed)
            .into_iter()
            .map(|text| BotInstructionsDiffLine { kind: BotInstructionsDiffKind::Same, text })
            .collect(),
        Some(previous) => bot_instructions_diff(previous, proposed),
    };
    let marked = lines.iter().any(|line| line.kind != BotInstructionsDiffKind::Same);
    let mut region = col()
        .key("held-instructions")
        .role("region")
        .label("Proposed instructions")
        .data(HeldInstructionsMarker)
        .focusable(true)
        .focus_default(p)
        .mt(4.0)
        .max_h(192.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .radius(RADII.control)
        .fill(p.well)
        .px(6.0)
        .py(6.0)
        .gap(1.0);
    for (index, line) in lines.iter().enumerate() {
        let mut line_el = col().key(format!("held-instructions-line-{index}")).px(6.0).radius(RADII.control);
        let (ink, step) = if line.kind == BotInstructionsDiffKind::Same {
            (Ink::Secondary, Step::Small)
        } else {
            (Ink::Primary, Step::Small)
        };
        match line.kind {
            BotInstructionsDiffKind::Added => line_el = line_el.fill(p.status(Tone::Green).surface),
            BotInstructionsDiffKind::Removed => line_el = line_el.fill(p.status(Tone::Red).surface),
            BotInstructionsDiffKind::Same => {}
        }
        if marked {
            line_el = line_el.data(DiffLineMarker(Some(line.kind)));
        } else {
            line_el = line_el.data(DiffLineMarker(None));
        }
        if line.kind == BotInstructionsDiffKind::Added {
            line_el = line_el.child(sr_only(text("Added:").font(t.small)));
        } else if line.kind == BotInstructionsDiffKind::Removed {
            line_el = line_el.child(sr_only(text("Removed:").font(t.small)));
        }
        let mut text_el =
            styled(line.text.clone(), step, ink, p, t).wrap().key(format!("held-instructions-text-{index}"));
        if marked {
            text_el = text_el.data(DiffLineMarker(Some(line.kind)));
        } else {
            text_el = text_el.data(DiffLineMarker(None));
        }
        line_el = line_el.child(text_el);
        region = region.child(line_el);
    }
    region
}

fn sr_only(e: El) -> El {
    e.absolute(0.0, 0.0).w(1.0).h(1.0).clip_rounded(0.0)
}

/// The held settings card: "Update instructions?" with Dismiss, Edit and Apply, showing the
/// reason, the other changed lines and the marked proposed instructions.
pub fn held_settings_card_with<H: HeldSettingsHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let change = h.held_change();
    let bot_name = h.held_bot_name();
    let busy = h.held_busy();
    let title = bot_settings_held_title(&change.fields);
    let other: Vec<String> = change.lines.iter().filter(|line| line.as_str() != "Instructions").cloned().collect();
    let mut actions = Vec::new();
    actions.push(
        Button::<H>::new("held-settings-dismiss", "Dismiss")
            .variant(Variant::Transparent)
            .size(Size::Small)
            .disabled(busy.is_some())
            .on_press(|s: &mut H, _tx: &mut Tx| respond(s, HeldSettingsDecision::Dismiss))
            .build(p, t),
    );
    if h.held_has_edit()
        && let Some(instructions) = &change.instructions
    {
        let instructions = instructions.clone();
        actions.push(
            Button::<H>::new("held-settings-edit", "Edit")
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(busy.is_some())
                .on_press(move |s: &mut H, _tx: &mut Tx| s.held_on_edit(&instructions))
                .build(p, t),
        );
    }
    let apply_label = if busy == Some(HeldSettingsDecision::Apply) { "Applying…" } else { "Apply" };
    actions.push(
        Button::<H>::new("held-settings-apply", apply_label)
            .variant(Variant::Accent)
            .size(Size::Small)
            .disabled(busy.is_some())
            .on_press(|s: &mut H, _tx: &mut Tx| respond(s, HeldSettingsDecision::Apply))
            .build(p, t),
    );
    let mut body = col().gap(2.0).child(
        styled(
            held_reason_text(bot_name, change.held_reason.unwrap_or(BotSettingsHeldReason::NotOwner)),
            Step::Small,
            Ink::Secondary,
            p,
            t,
        )
        .wrap(),
    );
    if !other.is_empty() {
        body = body.child(styled(other.join(" · "), Step::Small, Ink::Secondary, p, t).wrap());
    }
    if let Some(instructions) = &change.instructions {
        body = body.child(
            styled(
                format!("Apply replaces {bot_name}'s instructions with this text."),
                Step::Small,
                Ink::Secondary,
                p,
                t,
            )
            .wrap(),
        );
        let previous = h.held_current_instructions().or(change.previous_instructions.as_deref());
        body = body.child(proposed_instructions(instructions, previous, p, t));
    }
    let mut card = NoticeCard::new("held-settings-card", title, title)
        .icon(&lucide::SLIDERS_HORIZONTAL, NoticeTone::Neutral)
        .elevated(true);
    card.body = Some(body);
    card.actions = actions;
    notice_card(card, p, t)
}

/// The `HeldSettingsCard` mounted view.
pub fn held_settings_card<H: HeldSettingsHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    held_settings_card_with(h, &look.p, &look.t)
}

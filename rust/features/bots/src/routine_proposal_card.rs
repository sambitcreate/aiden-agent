//! A routine the Bot suggested (`renderer/components/bots/routine-proposal-card.tsx`,
//! `renderer/shared/bot-routine-proposals.ts`), as a suggestion card. The Bot never starts
//! recurring work on its own: the person adds it here (Add) or turns it down (Not now). Once
//! answered, on this Mac or a phone, the card settles to a receipt line; a card turned down here
//! offers an optional "Why not?" link that records one reason. A card the Bot revised settles as
//! replaced, and the new card follows it. A link routine's link is shown here once, right after
//! Add routine, the same way the Bot's profile shows it; the Bot never sees it.

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Pal;
use aiden_ui::typo::Type;
use rune::{Cx, El, Icon, Tx, col, row, text};

use crate::Look;
use crate::shared_cards::{NoticeCard, NoticeTone, ReceiptActionSpec, notice_card, receipt_line, suggestion_card};

/// `BOT_ROUTINES_TOOL_NAME`.
pub const BOT_ROUTINES_TOOL_NAME: &str = "routines";
/// `BOT_ROUTINE_PROPOSAL_PENDING_LIMIT`.
pub const BOT_ROUTINE_PROPOSAL_PENDING_LIMIT: usize = 2;
/// `BOT_ROUTINE_PROPOSAL_REASON_LIMIT`.
pub const BOT_ROUTINE_PROPOSAL_REASON_LIMIT: usize = 280;
/// `BOT_ROUTINE_PROPOSAL_ENTRY_KIND`.
pub const BOT_ROUTINE_PROPOSAL_ENTRY_KIND: &str = "aiden.routine-proposal";
/// `BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND`.
pub const BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND: &str = "aiden.routine-proposal-status";

/// `ROUTINE_LINK_OFF_DESCRIPTION`.
pub const ROUTINE_LINK_OFF_DESCRIPTION: &str =
    "Turn on remote access in Settings → Connections → Control this device to use this routine's link.";

/// What a link routine's link is, naming this computer by its platform (`routineLinkDescription`).
pub fn routine_link_description(platform: Option<&str>) -> String {
    let computer = crate::access_request_card::local_computer_noun(platform);
    format!(
        "Works on your network or Tailscale while this {computer} is awake. It is shown only now; New link makes another and stops this one. The {computer}'s certificate is self-signed, so callers may need to allow that (curl -k)."
    )
}

/// `BotRoutineProposalStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotRoutineProposalStatus {
    Pending,
    Accepted,
    Dismissed,
}

/// `BotRoutineProposalDecision`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotRoutineProposalDecision {
    Accept,
    Dismiss,
}

/// `BotRoutineProposalDeclineReason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotRoutineProposalDeclineReason {
    NotUseful,
    WrongTime,
    AlreadyHave,
    Other,
}

impl BotRoutineProposalDeclineReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotUseful => "not_useful",
            Self::WrongTime => "wrong_time",
            Self::AlreadyHave => "already_have",
            Self::Other => "other",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::NotUseful => "Not useful",
            Self::WrongTime => "Wrong time",
            Self::AlreadyHave => "Already have this",
            Self::Other => "Something else",
        }
    }
}

/// `BOT_ROUTINE_PROPOSAL_DECLINE_REASONS`.
pub const BOT_ROUTINE_PROPOSAL_DECLINE_REASONS: [BotRoutineProposalDeclineReason; 4] = [
    BotRoutineProposalDeclineReason::NotUseful,
    BotRoutineProposalDeclineReason::WrongTime,
    BotRoutineProposalDeclineReason::AlreadyHave,
    BotRoutineProposalDeclineReason::Other,
];

/// `BOT_ROUTINE_PROPOSAL_DECLINE_LABELS`.
pub fn bot_routine_proposal_decline_label(reason: BotRoutineProposalDeclineReason) -> &'static str {
    reason.label()
}

/// The trigger of an event routine (`BotRoutineTrigger.kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotRoutineProposalTrigger {
    Webhook,
    FileChange,
    Watch,
}

/// The proposal subset the card reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotRoutineProposalData {
    pub name: String,
    /// Host label, e.g. "Every day at 9:00 AM".
    pub label: String,
    pub prompt: String,
    pub timezone: Option<String>,
    pub trigger: Option<BotRoutineProposalTrigger>,
}

/// `BotRoutineProposalRespondResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotRoutineProposalRespondResult {
    pub status: BotRoutineProposalStatus,
    pub routine_id: Option<String>,
    /// `Some(value)` only on the desktop answer that just added a link routine: the link the
    /// person can call, shown once (`Some(None)` while Aiden On The Go is off).
    pub link: Option<Option<String>>,
}

impl BotRoutineProposalRespondResult {
    pub fn accepted(routine_id: Option<String>) -> Self {
        Self { status: BotRoutineProposalStatus::Accepted, routine_id, link: None }
    }

    pub fn dismissed() -> Self {
        Self { status: BotRoutineProposalStatus::Dismissed, routine_id: None, link: None }
    }
}

/// `botRoutineTimezoneName`: the person-readable name of a timezone, e.g. "Pacific Time"; the IANA
/// id when there is none.
pub fn bot_routine_timezone_name(timezone: &str) -> String {
    let bare = timezone.strip_prefix("Etc/").unwrap_or(timezone);
    if ["UTC", "UCT", "GMT", "Zulu", "Universal"].iter().any(|name| name.eq_ignore_ascii_case(bare)) {
        return "UTC".to_owned();
    }
    const NAMES: [(&str, &str); 37] = [
        ("America/Los_Angeles", "Pacific Time"),
        ("America/Ensenada", "Pacific Time"),
        ("America/Santa_Isabel", "Pacific Time"),
        ("America/Tijuana", "Pacific Time"),
        ("Mexico/BajaNorte", "Pacific Time"),
        ("US/Pacific", "Pacific Time"),
        ("America/Denver", "Mountain Time"),
        ("America/Boise", "Mountain Time"),
        ("America/Phoenix", "Mountain Time"),
        ("America/Chicago", "Central Time"),
        ("America/Mexico_City", "Central Time"),
        ("America/New_York", "Eastern Time"),
        ("America/Detroit", "Eastern Time"),
        ("America/Toronto", "Eastern Time"),
        ("America/Vancouver", "Pacific Time (Canada)"),
        ("America/Halifax", "Atlantic Time"),
        ("America/Anchorage", "Alaska Time"),
        ("Pacific/Honolulu", "Hawaii-Aleutian Standard Time"),
        ("Europe/London", "United Kingdom Time"),
        ("Europe/Dublin", "Ireland Time"),
        ("Europe/Lisbon", "Western European Time"),
        ("Europe/Paris", "Central European Time"),
        ("Europe/Berlin", "Central European Time"),
        ("Europe/Madrid", "Central European Time"),
        ("Europe/Rome", "Central European Time"),
        ("Europe/Amsterdam", "Central European Time"),
        ("Europe/Stockholm", "Central European Time"),
        ("Europe/Warsaw", "Central European Time"),
        ("Europe/Athens", "Eastern European Time"),
        ("Europe/Helsinki", "Eastern European Time"),
        ("Europe/Moscow", "Moscow Standard Time"),
        ("Asia/Dubai", "Gulf Standard Time"),
        ("Asia/Kolkata", "India Standard Time"),
        ("Asia/Calcutta", "India Standard Time"),
        ("Asia/Shanghai", "China Standard Time"),
        ("Asia/Tokyo", "Japan Standard Time"),
        ("Australia/Sydney", "Australian Eastern Time"),
    ];
    match NAMES.iter().find(|(zone, _)| *zone == timezone) {
        Some((_, name)) => (*name).to_owned(),
        None => timezone.to_owned(),
    }
}

/// `botRoutineProposalWhen`: the time and its timezone, or what starts it.
pub fn bot_routine_proposal_when(proposal: &BotRoutineProposalData) -> String {
    match (&proposal.trigger, proposal.timezone.as_deref()) {
        (None, Some(timezone)) if !timezone.is_empty() => {
            format!("{} · {}", proposal.label, bot_routine_timezone_name(timezone))
        }
        _ => proposal.label.clone(),
    }
}

fn proposal_icon(proposal: &BotRoutineProposalData) -> &'static Icon {
    match proposal.trigger {
        Some(BotRoutineProposalTrigger::Webhook) => &lucide::LINK_2,
        Some(BotRoutineProposalTrigger::FileChange) => &lucide::FOLDER_OPEN,
        Some(BotRoutineProposalTrigger::Watch) => &lucide::EYE,
        None => &lucide::CALENDAR_CLOCK,
    }
}

/// After Not now here, "Why not?" offers the reasons once; choosing one records it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutineProposalWhyNot {
    Offered,
    Asking,
    Given,
}

/// The answer or link in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoutineProposalBusy {
    Accept,
    Dismiss,
    Link,
}

/// The card's element state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutineProposalCardState {
    pub proposal: BotRoutineProposalData,
    pub status: BotRoutineProposalStatus,
    /// The routine an accepted card added.
    pub routine_id: Option<String>,
    /// Set when the Bot replaced this card with a revised one.
    pub superseded_by: Option<String>,
    /// After Not now, offer "Why not?".
    pub decline_reasons: bool,
    /// The platform that names this computer in link guidance (`"darwin"` = Mac).
    pub platform: Option<String>,
    pub why_not: Option<RoutineProposalWhyNot>,
    pub answered: Option<BotRoutineProposalRespondResult>,
    pub busy: Option<RoutineProposalBusy>,
    /// A link routine's link, shown only on this card, only now.
    pub link: Option<Option<String>>,
}

impl RoutineProposalCardState {
    pub fn new(proposal: BotRoutineProposalData, status: BotRoutineProposalStatus) -> Self {
        Self {
            proposal,
            status,
            routine_id: None,
            superseded_by: None,
            decline_reasons: true,
            platform: None,
            why_not: None,
            answered: None,
            busy: None,
            link: None,
        }
    }

    /// The settled status shown on the receipt, if any.
    pub fn settled(&self) -> Option<BotRoutineProposalStatus> {
        if self.status != BotRoutineProposalStatus::Pending {
            Some(self.status)
        } else {
            self.answered.as_ref().map(|a| a.status)
        }
    }

    /// The routine an accepted card added.
    pub fn added_routine(&self) -> Option<String> {
        self.routine_id.clone().or_else(|| self.answered.as_ref().and_then(|a| a.routine_id.clone()))
    }
}

/// What `RoutineProposalCard` needs from its host.
pub trait RoutineProposalHost {
    fn routine_card(&self) -> &RoutineProposalCardState;
    fn routine_card_mut(&mut self) -> &mut RoutineProposalCardState;
    /// Sends the answer; resolves with the settled answer, or `None` when nothing was taken.
    fn routine_proposal_respond(
        &mut self,
        decision: BotRoutineProposalDecision,
        reason: Option<BotRoutineProposalDeclineReason>,
    ) -> Result<Option<BotRoutineProposalRespondResult>, String>;
    /// Whether `onNewLink` was passed.
    fn routine_has_new_link(&self) -> bool {
        false
    }
    /// A new link for an added link routine; the old one stops working.
    fn routine_new_link(&mut self, routine_id: &str) -> Result<Option<String>, String> {
        let _ignored = routine_id;
        Ok(None)
    }
    /// A quiet affirmative toast ("Link copied.").
    fn routine_proposal_toast(&mut self, message: &str) {
        let _ignored = message;
    }
}

fn respond<H: RoutineProposalHost + 'static>(
    h: &mut H,
    decision: BotRoutineProposalDecision,
    reason: Option<BotRoutineProposalDeclineReason>,
) -> bool {
    if h.routine_card().busy.is_some() {
        return false;
    }
    h.routine_card_mut().busy = Some(match decision {
        BotRoutineProposalDecision::Accept => RoutineProposalBusy::Accept,
        BotRoutineProposalDecision::Dismiss => RoutineProposalBusy::Dismiss,
    });
    let result = h.routine_proposal_respond(decision, reason);
    let mut taken = false;
    match result {
        Ok(Some(answer)) => {
            taken = true;
            let link = answer.link.clone();
            let card = h.routine_card_mut();
            card.answered = Some(answer);
            if let Some(value) = link {
                card.link = Some(value);
            }
        }
        Ok(None) | Err(_) => {}
    }
    h.routine_card_mut().busy = None;
    taken
}

fn new_link<H: RoutineProposalHost + 'static>(h: &mut H, _tx: &mut Tx) {
    if h.routine_card().busy.is_some() || !h.routine_has_new_link() {
        return;
    }
    let Some(routine_id) = h.routine_card().added_routine() else { return };
    h.routine_card_mut().busy = Some(RoutineProposalBusy::Link);
    match h.routine_new_link(&routine_id) {
        Ok(value) => h.routine_card_mut().link = Some(value),
        Err(_) => {
            // The caller reports the failure.
        }
    }
    h.routine_card_mut().busy = None;
}

fn copy_link<H: RoutineProposalHost + 'static>(h: &mut H, url: String, tx: &mut Tx) {
    tx.copy(url);
    h.routine_proposal_toast("Link copied.");
}

fn why_not_asking<H: RoutineProposalHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let card = h.routine_card();
    let label = format!("Why not {}?", card.proposal.name);
    let mut group = row()
        .key("why-not-group")
        .role("group")
        .label(label)
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(6.0)
        .py(4.0);
    for reason in BOT_ROUTINE_PROPOSAL_DECLINE_REASONS {
        group = group.child(
            Button::<H>::new(format!("why-not-{}", reason.as_str()), reason.label())
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(card.busy.is_some())
                .on_press(move |s: &mut H, _tx: &mut Tx| {
                    let taken = respond(s, BotRoutineProposalDecision::Dismiss, Some(reason));
                    s.routine_card_mut().why_not =
                        Some(if taken { RoutineProposalWhyNot::Given } else { RoutineProposalWhyNot::Offered });
                })
                .build(p, t),
        );
    }
    group
}

/// The `RoutineProposalCard` view.
pub fn routine_proposal_card_with<H: RoutineProposalHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let card = h.routine_card();
    let proposal = &card.proposal;
    let when = bot_routine_proposal_when(proposal);
    let settled = card.settled();
    let icon = proposal_icon(proposal);
    if settled == Some(BotRoutineProposalStatus::Dismissed) && card.superseded_by.is_some() {
        return receipt_line::<H>(
            "routine-proposal-receipt",
            Some(icon),
            &format!("{} · replaced by a newer suggestion", proposal.name),
            Vec::new(),
            p,
            t,
        );
    }
    let link_routine = settled == Some(BotRoutineProposalStatus::Accepted)
        && proposal.trigger == Some(BotRoutineProposalTrigger::Webhook);
    if settled == Some(BotRoutineProposalStatus::Accepted) && !link_routine {
        return receipt_line::<H>(
            "routine-proposal-receipt",
            Some(&lucide::CHECK),
            &format!("Added {} · {when}", proposal.name),
            Vec::new(),
            p,
            t,
        );
    }
    if settled == Some(BotRoutineProposalStatus::Dismissed) {
        if card.why_not == Some(RoutineProposalWhyNot::Asking) {
            return why_not_asking(h, p, t);
        }
        let message = if card.why_not == Some(RoutineProposalWhyNot::Given) {
            format!("Not added: {}. Noted, thanks.", proposal.name)
        } else {
            format!("Not added: {}", proposal.name)
        };
        let mut actions = Vec::new();
        if card.why_not == Some(RoutineProposalWhyNot::Offered) {
            actions.push((
                ReceiptActionSpec {
                    key: "routine-why-not".to_owned(),
                    label: "Why not?".to_owned(),
                    aria_label: Some(format!("Why not {}?", proposal.name)),
                    disabled: false,
                },
                Some(Box::new(|s: &mut H, _tx: &mut Tx| {
                    s.routine_card_mut().why_not = Some(RoutineProposalWhyNot::Asking);
                }) as Box<dyn Fn(&mut H, &mut Tx)>),
            ));
        }
        return receipt_line::<H>("routine-proposal-receipt", Some(icon), &message, actions, p, t);
    }
    if settled == Some(BotRoutineProposalStatus::Accepted) {
        // A link routine's link is shown once, so its receipt keeps the card's room for it.
        let copy = card.link.as_ref().and_then(|value| value.clone());
        let mut actions = Vec::new();
        let mut has_actions = false;
        if let Some(url) = copy {
            has_actions = true;
            let url_for_click = url.clone();
            actions.push(
                Button::<H>::new("routine-copy-link", "Copy link")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .icon(&lucide::COPY)
                    .on_press(move |s: &mut H, tx: &mut Tx| copy_link(s, url_for_click.clone(), tx))
                    .build(p, t),
            );
        } else if card.link.is_none() && h.routine_has_new_link() && card.added_routine().is_some() {
            has_actions = true;
            let label = if card.busy == Some(RoutineProposalBusy::Link) { "Making…" } else { "New link" };
            actions.push(
                Button::<H>::new("routine-new-link", label)
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .disabled(card.busy.is_some())
                    .on_press(new_link::<H>)
                    .build(p, t),
            );
        }
        let mut body = col().gap(2.0).child(text(format!("Added ✓ · {when}")).font(t.small).color(p.text2).wrap());
        if let Some(link_state) = &card.link {
            let guidance = if link_state.is_some() {
                routine_link_description(card.platform.as_deref())
            } else {
                ROUTINE_LINK_OFF_DESCRIPTION.to_owned()
            };
            body = body.child(text(guidance).font(t.small).color(p.text2).wrap());
        } else if has_actions {
            body = body.child(
                text("Its link is shown once. New link makes one here and stops any earlier one.")
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            );
        }
        let mut notice = NoticeCard::new(
            "routine-proposal-card",
            format!("Routine suggestion: {}", proposal.name),
            proposal.name.clone(),
        )
        .icon(&lucide::CHECK, NoticeTone::Green);
        notice.body = Some(body);
        notice.actions = actions;
        return notice_card(notice, p, t);
    }
    let busy = card.busy.is_some();
    let adding = card.busy == Some(RoutineProposalBusy::Accept);
    let body = col()
        .gap(2.0)
        .child(text(format!("{} · {when}", proposal.name)).font(t.regular).color(p.text).wrap())
        .child(text(proposal.prompt.clone()).font(t.small).color(p.text2).wrap().max_lines(2));
    let label = format!("Routine suggestion: {}", proposal.name);
    suggestion_card(
        "routine-proposal-card",
        &label,
        icon,
        "Add a routine?",
        Some(body),
        busy,
        adding,
        |s: &mut H, _tx: &mut Tx| {
            let _ignored = respond(s, BotRoutineProposalDecision::Accept, None);
        },
        |s: &mut H, _tx: &mut Tx| {
            let taken = respond(s, BotRoutineProposalDecision::Dismiss, None);
            let card = s.routine_card_mut();
            if taken && card.decline_reasons {
                card.why_not = Some(RoutineProposalWhyNot::Offered);
            }
        },
        p,
        t,
    )
}

/// The mounted view function.
pub fn routine_proposal_card<H: RoutineProposalHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    routine_proposal_card_with(h, &look.p, &look.t)
}

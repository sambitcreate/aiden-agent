//! The agent's hook proposals (`ProposalCard` in `hooks-settings.tsx`).

use aiden_hooks::types::HookCommandHandler;
use aiden_hooks::{
    HOOK_DEFAULT_TIMEOUT_SECONDS, HookListing, HookProposal, HookProposalAction, HookScope, HooksWorkspaceLabel,
    ListingEvent, hook_scope_label,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{El, col, el, row, text};

use super::parts::{command_block, event_and_matcher, note, rich_field, visible_command};
use crate::{Look, SettingsHost};

/// What of a hook an edit can change.
struct Shown<'a> {
    event: String,
    matcher: &'a str,
    handler: &'a HookCommandHandler,
    scope: &'a HookScope,
}

/// `definitionFields`: each field as the card reads it, in order.
fn fields(shown: &Shown<'_>, workspaces: &[HooksWorkspaceLabel]) -> [(&'static str, String); 8] {
    let Shown { event, matcher, handler, scope } = shown;
    let env = handler.env_allow.as_deref().unwrap_or_default();
    let timeout = handler.timeout.unwrap_or_else(|| f64::from(HOOK_DEFAULT_TIMEOUT_SECONDS));
    let every_tool = matcher.trim().is_empty() || *matcher == "*";
    [
        ("Event", event.clone()),
        ("Matcher", if every_tool { "Every tool".to_owned() } else { (*matcher).to_owned() }),
        ("Command", handler.command.clone()),
        ("Timeout", format!("{timeout} seconds")),
        ("In the background", if handler.runs_async == Some(true) { "Yes" } else { "No" }.to_owned()),
        (
            "If it fails",
            if handler.fail_closed == Some(true) { "Block the tool" } else { "Let the tool run" }.to_owned(),
        ),
        ("Extra environment", if env.is_empty() { "None".to_owned() } else { env.join(", ") }),
        ("Where", hook_scope_label(scope, workspaces)),
    ]
}

/// `hookProposalDiff`: `(field, before, after)` for each field the edit changes.
fn diff(
    existing: &HookListing,
    proposal: &HookProposal,
    workspaces: &[HooksWorkspaceLabel],
) -> Vec<(&'static str, String, String)> {
    let proposed = &proposal.definition;
    let event = match existing.event {
        ListingEvent::Known(event) => event.as_str().to_owned(),
        ListingEvent::Unknown => "unknown".to_owned(),
    };
    let before = fields(
        &Shown { event, matcher: &existing.matcher, handler: &existing.handler, scope: &existing.scope },
        workspaces,
    );
    let after = fields(
        &Shown {
            event: proposed.event.as_str().to_owned(),
            matcher: &proposed.matcher,
            handler: &proposed.handler,
            scope: &proposed.scope,
        },
        workspaces,
    );
    before
        .into_iter()
        .zip(after)
        .filter(|((_, before), (_, after))| before != after)
        .map(|((label, before), (_, after))| (label, before, after))
        .collect()
}

/// `proposalWhere`: where a proposed hook would run, as the end of a sentence.
fn proposal_where(scope: &HookScope, workspaces: &[HooksWorkspaceLabel]) -> String {
    match scope {
        HookScope::Global => "in every chat".to_owned(),
        HookScope::Workspace { .. } => format!("in chats in {}", hook_scope_label(scope, workspaces)),
        HookScope::Chat { .. } => "in the chat that proposed it".to_owned(),
        HookScope::Bot { .. } => "for this Bot".to_owned(),
    }
}

fn diff_line(prefix: &str, value: &str, tone: Tone, look: &Look) -> El {
    let status = look.p.status(tone);
    col().w_full().radius(RADII.control).fill(status.surface).px(10.0).py(4.0).child(
        text(format!("{prefix}{}", visible_command(value)))
            .font(look.t.small.family(look.t.code.family))
            .color(status.ink)
            .wrap(),
    )
}

/// One proposal: what it is, exactly what will run, and Approve or Reject.
pub(super) fn proposal_card<H: SettingsHost + 'static>(
    host: &H,
    proposal: &HookProposal,
    existing: Option<&HookListing>,
    workspaces: &[HooksWorkspaceLabel],
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let definition = &proposal.definition;
    let deleting = proposal.action == HookProposalAction::Delete;
    let action = match proposal.action {
        HookProposalAction::Create => "New hook",
        HookProposalAction::Update => "Change",
        HookProposalAction::Delete => "Delete",
    };
    let small = |copy: String| text(copy).font(t.small).color(p.text2).wrap();

    let mut will_run = col()
        .key(format!("hook-prop-run-{}", proposal.id))
        .role("region")
        .label(format!("What {} will run", definition.name))
        .w_full()
        .gap(8.0)
        .mt(12.0);
    match existing.filter(|_| proposal.action == HookProposalAction::Update) {
        Some(existing) => {
            let lines = diff(existing, proposal, workspaces);
            if lines.is_empty() {
                will_run = will_run.child(small("Nothing that runs changes.".to_owned()));
            }
            for (label, before, after) in lines {
                will_run = will_run.child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(small(label.to_owned()))
                        .child(diff_line("− Before: ", &before, Tone::Red, look))
                        .child(diff_line("+ After: ", &after, Tone::Green, look)),
                );
            }
        }
        None => {
            let event = event_and_matcher(
                ListingEvent::Known(definition.event),
                definition.event.as_str(),
                &definition.matcher,
            );
            will_run = will_run
                .child(small(format!(
                    "{} on {event}, {}",
                    if deleting { "Stops running" } else { "Runs" },
                    proposal_where(&definition.scope, workspaces)
                )))
                .child(command_block(&definition.handler.command, false, look));
        }
    }
    if !proposal.warnings.is_empty() {
        let lines: Vec<&str> = proposal.warnings.iter().map(String::as_str).collect();
        will_run = will_run.child(note(
            &format!("hook-prop-warnings-{}", proposal.id),
            None,
            &lines,
            Some(Tone::Warning),
            look,
        ));
    }
    let (reject_id, approve_id) = (proposal.id.clone(), proposal.id.clone());
    let offset = host.settings_utc_offset_ms(proposal.expires_at);
    let approve_label = if deleting { "Approve delete" } else { "Approve" };
    will_run = will_run.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                text(format!("Expires {}", aiden_limits::dates::medium_date_time(proposal.expires_at, offset)))
                    .font(t.small)
                    .color(p.text3),
            )
            .child(el().grow(1.0))
            .child(
                Button::<H>::new(format!("hook-prop-reject-{}", proposal.id), "Reject")
                    .aria_label(format!("Reject {}", definition.name))
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _| {
                        let result = h.hooks_reject_proposal(&reject_id);
                        super::report_failure(h, result, "Couldn’t reject this hook.");
                    })
                    .build(p, t),
            )
            .child(
                Button::<H>::new(format!("hook-prop-approve-{}", proposal.id), approve_label)
                    .aria_label(format!(
                        "{} {}",
                        if deleting { "Approve delete for" } else { "Approve" },
                        definition.name
                    ))
                    .variant(if deleting { Variant::Destructive } else { Variant::Accent })
                    .size(Size::Small)
                    .on_press(move |h: &mut H, _| {
                        let result = h.hooks_approve_proposal(&approve_id);
                        super::report_failure(h, result, "Couldn’t approve this hook.");
                    })
                    .build(p, t),
            ),
    );

    let title = row()
        .items_center()
        .gap(8.0)
        .child(text(definition.name.clone()).font(t.strong_plain).color(p.text))
        .child(badge(action, if deleting { BadgeColor::Red } else { BadgeColor::Blue }, false, p, t));
    let copy = col().child(title).child(small(proposal.summary.clone()).mt(2.0)).child(will_run);
    rich_field(&format!("hook-proposal-{}", proposal.id), &definition.name, copy, None)
}

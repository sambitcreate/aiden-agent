//! What Bot messaging and one exchange look like: dialogs over the window.

use std::rc::Rc;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use rune::{El, TextEdit, Tx, col, el, row, text, text_input};

use super::{
    BotPeerAttempt, BotPeerAttemptKind, BotPeerDialogAction, BotPeerEvidence, BotPeerExchangeDetail, BotPeerExchanges,
    BotPeerManagerState, BotPeerMutation, BotPeerRef, BotPeerSettings, exchange_return_label, exchange_state_label,
};
use crate::panel_fields::{
    Ask, PanelLook, SelectAccess, SelectField, ask, ask_about, entry, filled, group, loading_row, notice, select,
    stacked, words,
};

type OnAction<S> = crate::ActionCallback<S, BotPeerDialogAction>;

/// What the manager shows.
pub struct BotPeerManagerProps<'a, S> {
    pub state: &'a BotPeerManagerState,
    pub saved_changes: &'a [BotPeerAttempt],
    pub description: (&'a TextEdit, fn(&mut S) -> &mut TextEdit),
    pub select: SelectAccess<'a, S>,
    /// The control that gets focus back.
    pub opener: Option<String>,
    pub viewport: (f32, f32),
    pub on_action: OnAction<S>,
}

/// What the dialog of one exchange shows.
pub struct BotPeerExchangeProps<'a, S> {
    pub exchange: Option<&'a BotPeerExchangeDetail>,
    pub saved_stops: &'a [BotPeerAttempt],
    pub confirm_stop: bool,
    pub busy: bool,
    pub error: Option<&'a str>,
    pub message: Option<&'a str>,
    pub evidence: Option<&'a BotPeerEvidence>,
    pub viewport: (f32, f32),
    pub on_action: OnAction<S>,
}

struct Parts<'a, S> {
    on_action: &'a OnAction<S>,
    look: PanelLook<'a>,
}

impl<S: 'static> Parts<'_, S> {
    fn press(&self, action: BotPeerDialogAction) -> impl Fn(&mut S, &mut Tx) + 'static {
        let on_action = self.on_action.clone();
        move |s: &mut S, _: &mut Tx| on_action(s, action.clone())
    }

    fn act(&self, action: BotPeerDialogAction) -> impl Fn(&mut S) + 'static {
        let on_action = self.on_action.clone();
        move |s: &mut S| on_action(s, action.clone())
    }

    fn button(&self, key: &str, label: &str, action: BotPeerDialogAction) -> Button<S> {
        Button::new(key, label).size(Size::Small).on_press(self.press(action))
    }

    fn quiet(&self, key: &str, label: &str, action: BotPeerDialogAction) -> Button<S> {
        self.button(key, label, action).variant(Variant::Transparent)
    }

    fn build(&self, button: Button<S>) -> El {
        button.build(self.look.p, self.look.t)
    }

    /// A row that says only `line`.
    fn line(&self, key: &str, line: &str) -> El {
        let PanelLook { p, t, .. } = self.look;
        filled(key, "", None, text(line.to_owned()).font(t.small).color(p.text3).wrap(), p, t)
    }

    fn notices(&self, key: &str, error: Option<&str>, message: Option<&str>) -> Vec<El> {
        let PanelLook { p, t, .. } = self.look;
        let error = error.map(|error| notice(&format!("{key}-error"), error, true, p, t));
        let message = message.map(|message| notice(&format!("{key}-status"), message, false, p, t));
        error.into_iter().chain(message).collect()
    }

    fn window(
        &self,
        (key, title): (&str, &str),
        opener: Option<String>,
        body: El,
        (close_key, close): (&str, BotPeerDialogAction),
        viewport: (f32, f32),
    ) -> El {
        let PanelLook { m, p, t } = self.look;
        let mut shell = DialogState::new();
        shell.opener = opener;
        let footer = Button::new(close_key, "Close").on_press(self.press(close.clone())).build(p, t);
        let frame = DialogFrame {
            key,
            title,
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        };
        dialog(frame, &shell, body, Some(footer), self.press(close), m, p, t)
    }
}

/// `BotPeerManagerDialog` and the question it asks (`bot-peers.tsx:134-560`).
pub fn bot_peer_manager_dialogs<S: 'static>(props: &BotPeerManagerProps<'_, S>, look: PanelLook<'_>) -> Vec<El> {
    let PanelLook { p, t, .. } = look;
    let state = props.state;
    let parts = Parts { on_action: &props.on_action, look };
    let intro = "Approve named Bot pairs to let them exchange requests in both directions. Each Bot keeps its own \
                 model, access, rules and spending limits.";
    let mut body = col()
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(text(intro).font(t.small).color(p.text2).wrap())
        .children(parts.notices("bot-peer", state.error.as_deref(), state.message.as_deref()));
    for attempt in props.saved_changes {
        let BotPeerAttemptKind::Settings { request } = &attempt.kind else { continue };
        let id = request.mutation_id();
        let retry = parts
            .button(&format!("bot-peer-retry-btn-{id}"), "Retry saved change", {
                BotPeerDialogAction::RetrySavedChange(request.clone())
            })
            .disabled(state.busy);
        body = body.child(filled(
            &format!("bot-peer-retry-{id}"),
            "Saved change awaiting confirmation",
            Some("Keep the original request until the computer confirms its outcome."),
            row().child(parts.build(retry)),
            p,
            t,
        ));
    }
    let disabled = state.busy || !props.saved_changes.is_empty();
    if let Some(settings) = &state.settings {
        body = body
            .child(
                group("bot-peer-desc-set", "Routing description", None, description(props, &parts, disabled), p, t)
                    .mb(0.0),
            )
            .child(
                group("bot-peer-pairs-set", "Approved pairs", None, pairs(props, &parts, settings, disabled), p, t)
                    .mb(0.0),
            );
    } else if state.settings_failed {
        let again = parts.build(parts.button("bot-peer-again", "Try again", BotPeerDialogAction::Reload));
        body = body.child(stacked("bot-peer-unavailable", "Bot messaging unavailable", None, again, p, t));
    } else {
        body = body.child(loading_row("bot-peer-loading", "Loading Bot messaging", p));
    }
    body = body.child(group("bot-peer-exchanges-set", "Exchanges", None, exchanges(state, &parts), p, t).mb(0.0));

    let title = format!("Bot messaging · {}", state.bot_name);
    let mut shown = vec![parts.window(
        ("bot-peer-manager-dialog", &title),
        props.opener.clone(),
        body,
        ("bot-peer-close", BotPeerDialogAction::Close),
        props.viewport,
    )];
    shown.extend(confirmation(props, &parts, disabled));
    if state.leaving {
        shown.push(ask(
            Ask {
                key: "bot-peer-discard-dialog",
                buttons: "bot-peer-discard",
                title: "Discard changes?",
                description: "Your unsaved Bot routing description will be discarded.",
                confirm: "Discard",
                destructive: true,
                busy: false,
                opener: Some("bot-peer-close".to_owned()),
                viewport: props.viewport,
            },
            parts.act(BotPeerDialogAction::KeepEditing),
            parts.act(BotPeerDialogAction::Discard),
            look,
        ));
    }
    shown
}

fn description<S: 'static>(props: &BotPeerManagerProps<'_, S>, parts: &Parts<'_, S>, disabled: bool) -> Vec<El> {
    let PanelLook { p, t, .. } = parts.look;
    let state = props.state;
    let (edit, access) = props.description;
    let on_action = props.on_action.clone();
    let input = text_input(edit, t.regular)
        .key("bot-peer-desc-input")
        .label("When other Bots should ask me")
        .caret(p.text, p.list_selection)
        .disabled(disabled)
        .on_edit(access)
        .on_input_change(move |s: &mut S, _tx| {
            let typed = access(s).text.clone();
            on_action(s, BotPeerDialogAction::EditDescription(typed));
        });
    let mut rows = vec![filled(
        "bot-peer-desc-field",
        "When other Bots should ask me",
        Some("A short description of this Bot’s role. This helps route requests; it grants no access."),
        entry(input, 2.0, p, t),
        p,
        t,
    )];
    if let Some(conflict) = &state.conflict {
        let theirs = match conflict.routing_description.as_str() {
            "" => "The computer has a newer version of these settings.",
            theirs => theirs,
        };
        let keep = parts
            .button("bot-peer-use-latest", "Use latest revision for my description", {
                BotPeerDialogAction::UseLatestRevision
            })
            .disabled(disabled);
        rows.push(filled(
            "bot-peer-conflict-row",
            "Changed on another device",
            Some(theirs),
            row().child(parts.build(keep)),
            p,
            t,
        ));
    }
    let save = parts
        .button("bot-peer-save-desc", "Save description", BotPeerDialogAction::SaveDescription)
        .variant(Variant::Accent)
        .disabled(disabled || !state.dirty() || state.conflict.is_some());
    rows.push(stacked("bot-peer-save-desc-row", "", None, parts.build(save), p, t));
    rows
}

fn pairs<S: 'static>(
    props: &BotPeerManagerProps<'_, S>,
    parts: &Parts<'_, S>,
    settings: &BotPeerSettings,
    disabled: bool,
) -> Vec<El> {
    let PanelLook { p, t, .. } = parts.look;
    let state = props.state;
    let mut rows: Vec<El> = settings
        .pairs
        .iter()
        .map(|pair| {
            let peer = pair.peer.name.as_str();
            let revoke = parts
                .quiet(&format!("bot-peer-revoke-{}", pair.id), "Revoke", {
                    BotPeerDialogAction::ReviewRevoke {
                        pair_id: pair.id.clone(),
                        pair_revision: pair.revision.clone(),
                        peer_name: peer.to_owned(),
                    }
                })
                .aria_label(format!("Revoke pair with {peer}"))
                .disabled(disabled);
            let about = format!("{} and {peer} can message each other.", state.bot_name);
            stacked(&format!("bot-peer-pair-{}", pair.id), peer, Some(&about), parts.build(revoke), p, t)
        })
        .collect();
    if rows.is_empty() {
        rows.push(parts.line("bot-peer-pairs-empty", "No Bot pairs approved."));
    }
    let available: Vec<&BotPeerRef> = state
        .catalog
        .iter()
        .flat_map(|catalog| &catalog.bots)
        .filter(|bot| bot.bot_id != state.bot_id)
        .filter(|bot| !settings.pairs.iter().any(|pair| pair.peer.bot_id == bot.bot_id))
        .collect();
    let chosen = available.iter().find(|bot| bot.bot_id == state.candidate && bot.available);
    let chooser = if state.catalog.is_none() && state.catalog_failed {
        row().child(parts.build(parts.button("bot-peer-reload", "Reload Bots", BotPeerDialogAction::Reload)))
    } else {
        let on_action = props.on_action.clone();
        let named = |bot: &&BotPeerRef| {
            let name = if bot.available { bot.name.clone() } else { format!("{} · Unavailable", bot.name) };
            (bot.bot_id.clone(), name)
        };
        select(
            SelectField {
                key: "bot-peer-candidate",
                label: "Bot to approve",
                value: &state.candidate,
                choices: available.iter().map(named).collect(),
                unavailable: available.iter().filter(|bot| !bot.available).map(|bot| bot.bot_id.clone()).collect(),
                placeholder: "Choose a Bot",
                small: false,
                disabled: disabled || available.is_empty(),
            },
            props.select,
            Rc::new(move |s: &mut S, id: &str| on_action(s, BotPeerDialogAction::ChooseCandidate(id.to_owned()))),
            parts.look,
        )
    };
    let review = parts
        .button("bot-peer-review-pair", "Review pair", {
            let (peer_bot_id, peer_name) =
                chosen.map_or_else(Default::default, |bot| (bot.bot_id.clone(), bot.name.clone()));
            BotPeerDialogAction::ReviewApprove { peer_bot_id, peer_name }
        })
        .variant(Variant::Accent)
        .disabled(disabled || chosen.is_none());
    let add = col().gap(8.0).child(chooser).child(row().child(parts.build(review)));
    rows.push(filled("bot-peer-add-row", "Add a Bot pair", None, add, p, t));
    rows
}

fn exchanges<S: 'static>(state: &BotPeerManagerState, parts: &Parts<'_, S>) -> Vec<El> {
    let PanelLook { p, t, .. } = parts.look;
    match &state.exchanges {
        BotPeerExchanges::Loading => vec![loading_row("bot-peer-exchanges-loading", "Loading exchanges", p)],
        BotPeerExchanges::Failed => {
            let again = parts.button("bot-peer-exchanges-again", "Try again", BotPeerDialogAction::Reload);
            vec![stacked("bot-peer-exchanges-failed", "Exchanges unavailable", None, parts.build(again), p, t)]
        }
        BotPeerExchanges::Read(rows) if rows.is_empty() => {
            vec![parts.line("bot-peer-exchanges-empty", "No exchanges yet.")]
        }
        BotPeerExchanges::Read(rows) => rows
            .iter()
            .map(|exchange| {
                let with = if exchange.direction == "sent" {
                    format!("To {}", exchange.recipient.name)
                } else {
                    format!("From {}", exchange.sender.name)
                };
                let about = format!("{with} · {}", exchange_state_label(&exchange.state));
                let view = parts.quiet(&format!("bot-peer-view-{}", exchange.id), "View exchange", {
                    BotPeerDialogAction::ViewExchange(exchange.id.clone())
                });
                let key = format!("bot-peer-exchange-{}", exchange.id);
                filled(&key, &exchange.title, Some(&about), row().ml(-8.0).child(parts.build(view)), p, t)
            })
            .collect(),
    }
}

/// "Approve Bot pair" or "Revoke Bot pair", with both names.
fn confirmation<S: 'static>(props: &BotPeerManagerProps<'_, S>, parts: &Parts<'_, S>, disabled: bool) -> Option<El> {
    let PanelLook { m, p, t } = parts.look;
    let review = props.state.confirmation.as_ref()?;
    let names = format!("{} ↔ {}", props.state.bot_name, review.peer_name);
    let names = text(names).font(t.strong).color(p.text).wrap();
    let confirm = BotPeerDialogAction::ConfirmMutation(review.request.clone());
    if !matches!(review.request, BotPeerMutation::Approve { .. }) {
        return Some(ask_about(
            Ask {
                key: "bot-peer-confirm-dialog",
                buttons: "bot-peer-revoke-ask",
                title: "Revoke Bot pair",
                description: "This removes the pair’s permission to exchange requests. A Stop acknowledgement is \
                              still needed to confirm cancellation of work already running.",
                confirm: "Revoke pair",
                destructive: true,
                busy: disabled,
                opener: None,
                viewport: props.viewport,
            },
            Some(names),
            parts.act(BotPeerDialogAction::CancelConfirmation),
            parts.act(confirm),
            parts.look,
        ));
    }
    let button = |key: &str, label: &str, variant: Variant, action: BotPeerDialogAction| {
        Button::new(key, label).variant(variant).on_press(parts.press(action))
    };
    let footer = row()
        .gap(8.0)
        .child(parts.build(button("bot-peer-confirm-cancel", "Cancel", Variant::Filled, {
            BotPeerDialogAction::CancelConfirmation
        })))
        .child(parts.build(
            button("bot-peer-confirm-ok", "Approve both directions", Variant::Accent, confirm).disabled(disabled),
        ));
    let mut shell = DialogState::new();
    shell.opener = Some("bot-peer-review-pair".to_owned());
    Some(dialog(
        DialogFrame {
            key: "bot-peer-confirm-dialog",
            title: "Approve Bot pair",
            description: Some(
                "Both Bots may send requests to each other. Each recipient keeps its own access and rules.",
            ),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: props.viewport,
        },
        &shell,
        names,
        Some(footer),
        parts.press(BotPeerDialogAction::CancelConfirmation),
        m,
        p,
        t,
    ))
}

/// `BotPeerExchangeDialog` and "Stop this exchange?" (`bot-peers.tsx:561-833`).
pub fn bot_peer_exchange_dialogs<S: 'static>(props: &BotPeerExchangeProps<'_, S>, look: PanelLook<'_>) -> Vec<El> {
    let PanelLook { p, t, .. } = look;
    let parts = Parts { on_action: &props.on_action, look };
    let mut body = col().w_full().min_w(0.0).gap(16.0).children(parts.notices("bot-ex", props.error, props.message));
    for attempt in props.saved_stops {
        let BotPeerAttemptKind::Stop { request } = &attempt.kind else { continue };
        let retry = parts
            .button("bot-ex-retry-stop-btn", "Retry saved Stop", BotPeerDialogAction::RetrySavedStop(request.clone()))
            .disabled(props.busy);
        body = body.child(filled(
            &format!("bot-ex-retry-stop-{}", request.mutation_id),
            "Saved Stop awaiting confirmation",
            Some("A sent Stop does not confirm cancellation. The original request is retained."),
            row().child(parts.build(retry)),
            p,
            t,
        ));
    }
    if let Some(exchange) = props.exchange {
        body = body.child(group("bot-ex-detail", &exchange.title, None, detail(props, &parts, exchange), p, t).mb(0.0));
    } else if props.busy {
        body = body.child(loading_row("bot-ex-loading", "Loading exchange", p));
    } else if props.error.is_some() {
        let again = parts.build(parts.button("bot-ex-again", "Try again", BotPeerDialogAction::RefreshExchange));
        body = body.child(stacked("bot-ex-unavailable", "Exchange unavailable", None, again, p, t));
    } else {
        body = body.child(text("This exchange is no longer available.").font(t.regular).color(p.text).wrap());
    }
    if let Some(evidence) = props.evidence {
        let mut shown = col().w_full().min_w(0.0).gap(8.0).child(written(&evidence.text, look));
        if evidence.truncated {
            shown = shown.child(shortened("Evidence shortened by the computer.", look));
        }
        let rows = vec![filled("bot-ex-evidence", "", None, shown, p, t)];
        body = body.child(group("bot-ex-evidence-set", &evidence.title, None, rows, p, t).mb(0.0));
    }
    let mut shown = vec![parts.window(
        ("bot-peer-exchange-dialog", "Bot exchange"),
        None,
        body,
        ("bot-peer-exchange-close", BotPeerDialogAction::CloseExchange),
        props.viewport,
    )];
    if props.confirm_stop && props.exchange.is_some() {
        shown.push(ask(
            Ask {
                key: "bot-ex-confirm-stop-dialog",
                buttons: "bot-ex-stop",
                title: "Stop this exchange?",
                description: "Stop only the work linked to this exchange. If its inputs are mixed with other work, the \
                              computer may refuse the Stop.",
                confirm: "Confirm Stop",
                destructive: true,
                busy: props.busy,
                opener: Some("bot-ex-stop".to_owned()),
                viewport: props.viewport,
            },
            parts.act(BotPeerDialogAction::CancelStop),
            parts.act(BotPeerDialogAction::ConfirmStop),
            look,
        ));
    }
    shown
}

/// Another Bot's words, exactly as they were written.
fn written(words: &str, PanelLook { p, t, .. }: PanelLook<'_>) -> El {
    text(words.to_owned()).font(t.small).color(p.text).wrap().selectable(true)
}

fn shortened(words: &str, PanelLook { p, t, .. }: PanelLook<'_>) -> El {
    text(words.to_owned()).font(t.small).color(p.text3).wrap()
}

fn detail<S: 'static>(
    props: &BotPeerExchangeProps<'_, S>,
    parts: &Parts<'_, S>,
    exchange: &BotPeerExchangeDetail,
) -> Vec<El> {
    let look = parts.look;
    let PanelLook { p, t, .. } = look;
    let kind = match exchange.kind.as_str() {
        "fyi" => "FYI",
        "status" => "Status update",
        "question" => "Question",
        _ => "Request",
    };
    let about = format!(
        "{kind} · {} · {}",
        exchange_state_label(&exchange.state),
        exchange_return_label(&exchange.return_state)
    );
    let between = format!("{} → {}", exchange.sender.name, exchange.recipient.name);
    let mut rows = vec![filled("bot-ex-request", &between, Some(&about), written(&exchange.request_text, look), p, t)];
    if let Some(result) = &exchange.result {
        let mut shown = col().gap(8.0).child(written(&result.text, look));
        if result.truncated {
            shown = shown.child(shortened("Result shortened by the computer.", look));
        }
        rows.push(filled("bot-ex-result", &format!("Result · {}", result.outcome), None, shown, p, t));
    }
    if let Some(reason) = &exchange.blocked_reason {
        rows.push(words("bot-ex-blocked", "Needs attention", Some(&reason.replace('_', " ")), p, t));
    }
    let stop_waits = exchange.state == "stopping"
        || exchange.last_stop.as_ref().is_some_and(|stop| matches!(stop.state.as_str(), "requested" | "uncertain"));
    if stop_waits && props.saved_stops.is_empty() {
        let refresh = parts.quiet("bot-ex-refresh", "Refresh exchange", BotPeerDialogAction::RefreshExchange);
        rows.push(filled(
            "bot-ex-host-stop-pending",
            "Stop awaiting acknowledgement",
            Some(
                "The computer already has a pending Stop. Refresh to read its outcome; this device cannot replace the \
                 original request.",
            ),
            row().ml(-8.0).child(parts.build(refresh)),
            p,
            t,
        ));
    }
    let mut buttons = row()
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(8.0)
        .child(
            parts.build(
                parts
                    .quiet("bot-ex-source", "View source", BotPeerDialogAction::ReadEvidence("source"))
                    .disabled(props.busy),
            ),
        )
        .child(
            parts.build(
                parts
                    .quiet(
                        "bot-ex-evidence-result",
                        "View result evidence",
                        BotPeerDialogAction::ReadEvidence("result"),
                    )
                    .disabled(props.busy),
            ),
        );
    if exchange.can_stop && !stop_waits {
        let stop = parts
            .button("bot-ex-stop", "Stop exchange", BotPeerDialogAction::RequestStop)
            .disabled(props.busy || !props.saved_stops.is_empty());
        buttons = buttons.child(parts.build(stop));
    }
    rows.push(filled("bot-ex-actions", "", None, el().w_full().child(buttons), p, t));
    rows
}

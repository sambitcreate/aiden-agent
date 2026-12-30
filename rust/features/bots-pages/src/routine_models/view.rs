//! "Model for <routine>": the routine's own model or the Bot's, a fallback, and the recent runs.

use std::rc::Rc;

use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::pal::Tone;
use rune::{El, Tx, col, text};

use super::{
    BotRoutineModelDialogState, BotRoutineModelSelection, BotRoutineModelUiAction, BotRoutineThinkingLevel,
    RoutineModelAttempt, RoutineModelChoiceTarget, format_routine_run_lines, routine_run_title,
};
use crate::ActionCallback;
use crate::panel_fields::{
    Ask, PanelLook, SelectAccess, SelectField, ask, beside, filled, group, loading_row, select, stacked, words,
};

/// The model choosers, which the page that has the catalog draws.
#[derive(Default)]
pub struct RoutineModelParts {
    pub primary: Option<El>,
    pub fallback: Option<El>,
}

/// `BotRoutineModelDialog` props.
pub struct RoutineModelProps<'a, S> {
    pub state: &'a BotRoutineModelDialogState,
    pub pending: &'a [RoutineModelAttempt],
    pub parts: RoutineModelParts,
    pub select: SelectAccess<'a, S>,
    /// The control that gets focus back.
    pub opener: Option<String>,
    pub viewport: (f32, f32),
    pub on_action: ActionCallback<S, BotRoutineModelUiAction>,
}

/// `BotRoutineModelDialog`, with "Discard changes?" over it while that is asked.
pub fn bot_routine_model_dialog<S: 'static>(props: RoutineModelProps<'_, S>, look: PanelLook<'_>) -> Vec<El> {
    let PanelLook { m, p, t } = look;
    let RoutineModelProps { state, pending, parts, select, opener, viewport, on_action } = props;
    let view = View { state, frozen: state.busy || !pending.is_empty(), select, on_action: &on_action, look };
    let mut page = col().key("bot-routine-model-dialog").w_full().min_w(0.0);
    if let Some(message) = &state.message {
        page = page.child(view.callout("rm-status", "status", message, None));
    }
    if let Some(error) = &state.error {
        page = page.child(view.callout("rm-error", "alert", error, Some(Tone::Red)));
    }
    for attempt in pending {
        let retry = view.button("rm-retry-saved", "Retry saved request", {
            BotRoutineModelUiAction::RetrySaved(attempt.request.clone())
        });
        page = page.child(stacked(
            &format!("rm-pending-{}", attempt.request.mutation_id),
            "Saved change awaiting confirmation",
            Some("The exact request is retained on this device. A matching receipt from the computer is needed to confirm it."),
            retry.disabled(state.busy).build(p, t),
            p,
            t,
        ));
    }
    page = page.child(if state.settings.is_some() {
        group("rm-fieldset", "Routine model", None, view.choices(!pending.is_empty(), parts), p, t)
    } else if state.load_error {
        let retry = view.button("rm-try-again", "Try again", BotRoutineModelUiAction::RetryLoad).build(p, t);
        stacked("rm-load-error", "Routine model unavailable", None, retry, p, t)
    } else {
        loading_row("rm-loading", "Loading routine model", p)
    });
    page = page.child(group("rm-runs", "Recent runs", None, view.runs(), p, t));

    let press = |action: BotRoutineModelUiAction| {
        let on_action = on_action.clone();
        move |s: &mut S, _: &mut Tx| on_action(s, action.clone())
    };
    let mut shell = DialogState::new();
    shell.opener = opener;
    let close = Button::new("rm-close", "Close").on_press(press(BotRoutineModelUiAction::Close)).build(p, t);
    let mut shown = vec![dialog(
        DialogFrame {
            key: "bot-routine-model",
            title: &format!("Model for {}", state.routine_name),
            description: None,
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &shell,
        page,
        Some(close),
        press(BotRoutineModelUiAction::Close),
        m,
        p,
        t,
    )];
    if state.leaving {
        let (keep, discard) = (on_action.clone(), on_action.clone());
        shown.push(ask(
            Ask {
                key: "rm-discard-dialog",
                buttons: "rm-discard",
                title: "Discard changes?",
                description: "Your unsaved routine model choices will be discarded.",
                confirm: "Discard",
                destructive: true,
                busy: false,
                opener: Some("rm-close".to_owned()),
                viewport,
            },
            move |s: &mut S| keep(s, BotRoutineModelUiAction::KeepEditing),
            move |s: &mut S| discard(s, BotRoutineModelUiAction::Discard),
            look,
        ));
    }
    shown
}

struct View<'a, S> {
    state: &'a BotRoutineModelDialogState,
    frozen: bool,
    select: SelectAccess<'a, S>,
    on_action: &'a ActionCallback<S, BotRoutineModelUiAction>,
    look: PanelLook<'a>,
}

impl<S: 'static> View<'_, S> {
    fn button(&self, key: &str, label: &str, action: BotRoutineModelUiAction) -> Button<S> {
        let on_action = self.on_action.clone();
        Button::new(key, label).size(Size::Small).on_press(move |s: &mut S, _tx| on_action(s, action.clone()))
    }

    fn callout(&self, key: &str, role: &'static str, words: &str, tone: Option<Tone>) -> El {
        let PanelLook { p, t, .. } = self.look;
        let (ink, fill) = tone.map_or((p.text, p.well), |tone| (p.status(tone).ink, p.status(tone).surface));
        let words = text(words.to_owned()).font(t.small).color(ink).wrap();
        col().key(key.to_owned()).role(role).w_full().mb(16.0).padding(12.0).radius(RADII.card).fill(fill).child(words)
    }

    fn quiet(&self, key: &str, words: &str) -> El {
        let PanelLook { p, t, .. } = self.look;
        filled(key, "", None, text(words.to_owned()).font(t.small).color(p.text3).wrap(), p, t)
    }

    fn choices(&self, has_pending: bool, parts: RoutineModelParts) -> Vec<El> {
        let (PanelLook { p, t, .. }, state) = (self.look, self.state);
        let on_action = self.on_action.clone();
        let mode = SelectField {
            key: "rm-mode",
            label: "Model choice",
            value: if state.mode_selected { "selected" } else { "inherit" },
            choices: [("inherit", "Inherit Bot model"), ("selected", "Choose a routine model")]
                .map(|(id, label)| (id.to_owned(), label.to_owned()))
                .to_vec(),
            disabled: self.frozen,
            ..Default::default()
        };
        let pick = Rc::new(move |s: &mut S, id: &str| {
            on_action(s, BotRoutineModelUiAction::SetMode { selected: id == "selected" })
        });
        let mode = select(mode, self.select, pick, self.look);
        let mut rows = vec![filled("rm-mode-row", "Model choice", None, mode, p, t)];
        if !state.mode_selected {
            rows.push(self.quiet(
                "rm-inherit",
                "Each new run keeps the Bot model and thinking chosen when that run is accepted.",
            ));
        } else if state.catalog.is_none() {
            let retry = self.button("rm-catalog-again", "Try again", BotRoutineModelUiAction::RetryLoad).build(p, t);
            rows.push(stacked("rm-no-catalog", "Models unavailable", None, retry, p, t));
        } else {
            rows.extend(self.choice(RoutineModelChoiceTarget::Primary, parts.primary));
            let (on_action, next) = (self.on_action.clone(), !state.fallback_enabled);
            let allow = switch(
                "rm-fallback-switch",
                "Allow a fallback I choose",
                state.fallback_enabled,
                move |s: &mut S| on_action(s, BotRoutineModelUiAction::ToggleFallback(next)),
                p,
            );
            let allow = if self.frozen { allow.disabled(true) } else { allow };
            let about = "If the primary model is unavailable before work starts, the routine may use this exact fallback. Access changes and spending limits still stop the run.";
            rows.push(beside("rm-allow-fallback-row", "Allow a fallback I choose", Some(about), allow, p, t));
            if state.fallback_enabled {
                rows.extend(self.choice(RoutineModelChoiceTarget::Fallback, parts.fallback));
            }
        }
        if let Some(conflict) = &state.conflict {
            let saved = match conflict.selection {
                BotRoutineModelSelection::Inherit => "Inherit Bot model",
                BotRoutineModelSelection::Selected { .. } => "a selected routine model",
            };
            let latest = BotRoutineModelUiAction::UseLatestRevision;
            let latest = self.button("rm-use-latest", "Use latest revision for my choices", latest);
            let about = format!("The saved choice is {saved}. Review it before replacing it.");
            let latest = latest.disabled(self.frozen).build(p, t);
            rows.push(stacked("rm-conflict", "Changed on another device", Some(&about), latest, p, t));
        }
        let save = Button::new("rm-save-btn", "Save model").variant(Variant::Accent).on_press({
            let on_action = self.on_action.clone();
            move |s: &mut S, _tx| on_action(s, BotRoutineModelUiAction::Save)
        });
        let save = save.disabled(!state.can_save(has_pending)).build(p, t);
        let about = "Saving grants this routine access to the chosen models under the Bot’s rules and spending limits.";
        let about = state.mode_selected.then_some(about);
        rows.push(words("rm-save-row", "", about, p, t).child(rune::row().child(save)));
        rows
    }

    /// One model, with its thinking.
    fn choice(&self, target: RoutineModelChoiceTarget, picker: Option<El>) -> Vec<El> {
        let (PanelLook { p, t, .. }, state) = (self.look, self.state);
        let (key, label, choice) = match target {
            RoutineModelChoiceTarget::Primary => ("rm-primary", "Primary model", &state.primary),
            RoutineModelChoiceTarget::Fallback => ("rm-fallback", "Fallback model", &state.fallback),
        };
        let option = choice.as_ref().zip(state.catalog.as_ref()).and_then(|(choice, catalog)| catalog.model(choice));
        let usable = option.is_some_and(|(provider, model)| provider.available && model.available);
        let mut control = col().gap(8.0).children(picker.map(El::w_full));
        if choice.is_some() && !usable {
            let gone = format!(
                "The saved {} is unavailable. Choose an available model or inherit the Bot model.",
                label.to_lowercase()
            );
            control = control.child(text(gone).font(t.small).color(p.text3).wrap());
        }
        let mut rows = vec![filled(&format!("{key}-row"), label, None, control, p, t)];
        let Some(choice) = choice else { return rows };
        let offered = option.map(|(_, model)| model.thinking_levels.clone()).unwrap_or_default();
        let mut levels = offered.clone();
        if !levels.contains(&choice.thinking_level) {
            levels.push(choice.thinking_level);
        }
        let (name, key) = (format!("{label} thinking"), format!("{key}-thinking"));
        let of = |levels: &[BotRoutineThinkingLevel]| -> Vec<(String, String)> {
            levels.iter().map(|level| (level.key().to_owned(), level.label().to_owned())).collect()
        };
        let field = SelectField {
            key: &key,
            label: &name,
            value: choice.thinking_level.key(),
            choices: of(&levels),
            unavailable: levels.iter().filter(|l| !offered.contains(l)).map(|l| l.key().to_owned()).collect(),
            disabled: self.frozen || offered.is_empty(),
            ..Default::default()
        };
        let on_action = self.on_action.clone();
        let pick = Rc::new(move |s: &mut S, id: &str| {
            if let Some(&thinking_level) = levels.iter().find(|level| level.key() == id) {
                on_action(s, BotRoutineModelUiAction::SelectThinking { target, thinking_level });
            }
        });
        rows.push(filled(&format!("{key}-row"), &name, None, select(field, self.select, pick, self.look), p, t));
        rows
    }

    fn runs(&self) -> Vec<El> {
        let (PanelLook { p, t, .. }, state) = (self.look, self.state);
        if state.settings.is_none() && !state.load_error {
            return vec![loading_row("rm-runs-loading", "Loading runs", p)];
        }
        if state.runs.is_empty() {
            return vec![self.quiet("rm-no-runs", "No runs with model details yet.")];
        }
        let runs = state.runs.iter().map(|run| {
            let lines = format_routine_run_lines(run).into_iter();
            let lines = lines.map(|line| text(line).font(t.small).color(p.text2).wrap());
            let key = format!("rm-run-{}", run.run_id);
            words(&key, &routine_run_title(run), None, p, t).gap(4.0).children(lines)
        });
        runs.collect()
    }
}

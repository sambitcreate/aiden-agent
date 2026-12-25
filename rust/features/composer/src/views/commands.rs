//! Aiden's slash commands in the composer: which of them the draft may run, the palette's session
//! and picks, and what Send does with a typed command.
//!
//! Only text the person typed runs a command ([`crate::ComposerState::is_typed`]). What Aiden Live,
//! an app, a visual or a saved message put in the message box is sent as words.

use aiden_slash::catalog::{SLASH_COMMANDS, SkillCatalogEntry, SkillInvocationV1, SlashCommandDefinition};
use aiden_slash::core::{
    SelectedSkillComposerAction, SelectedSkillInvocation, SlashSession, SlashSessionKind, SlashTriggerInput,
    complete_slash_command_token, consume_slash_token, derive_slash_session, parse_submitted_slash_command,
    selected_skill_composer_reducer, slash_command_takes_argument, slash_command_waits_for_argument,
};
use rune::Tx;

use super::shell::{COMPOSER_INPUT_KEY, active_design_controls, submit_with_alternate};
use crate::{ComposerHost, DesignModeSource, SendCommand};

/// What the composer says when Aiden Live presses Send on a command the person typed.
pub(super) const COMMAND_NEEDS_PERSON: &str = "Press Send yourself to run a command.";

/// The commands v0.1 runs (the rest of the catalog is hidden, D10), plus the v0.2/v0.3 ones a
/// desktop host runs (`visualize`, `btw`, `clone`, `copy`, `export`, `fork`, `worktree`, `goal`,
/// `until`, `follow`), plus `/design` when design mode is available for this chat.
pub(super) fn active_commands_for(h: &dyn ComposerHost) -> Vec<SlashCommandDefinition> {
    if !h.surfaces().slash_commands {
        return Vec::new();
    }
    let arg_cmds = h.supports_argument_slash_commands();
    let design_offered = active_design_controls(h).is_some();
    SLASH_COMMANDS
        .iter()
        .filter(|c| {
            c.active_in_v0_1()
                || (design_offered && c.name == "design")
                || (arg_cmds
                    && matches!(
                        c.name,
                        "visualize"
                            | "btw"
                            | "compact-LLM"
                            | "compact-VCC"
                            | "clone"
                            | "copy"
                            | "export"
                            | "fork"
                            | "worktree"
                            | "goal"
                            | "until"
                            | "follow"
                    ))
        })
        .copied()
        .collect()
}

/// The command Send runs for the draft, by name or alias in any spelling, with the text after it.
pub(super) fn submitted_command(h: &dyn ComposerHost) -> Option<(SlashCommandDefinition, SlashSession)> {
    let state = h.composer();
    if !h.surfaces().slash_commands || !state.is_typed() {
        return None;
    }
    let commands = active_commands_for(h);
    let with_words = parse_submitted_slash_command(&state.edit.text, &commands);
    with_words.map(|(command, session)| (*command, session)).or_else(|| follow_command(&state.edit.text, &commands))
}

/// `/follow` takes no words after it, and Send runs it when it is the whole draft.
fn follow_command(text: &str, commands: &[SlashCommandDefinition]) -> Option<(SlashCommandDefinition, SlashSession)> {
    let text = text.trim();
    let name = text.strip_prefix('/')?;
    let follow = commands.iter().find(|command| command.name == "follow")?;
    if !std::iter::once(&follow.name).chain(follow.aliases).any(|known| known.eq_ignore_ascii_case(name)) {
        return None;
    }
    let input = SlashTriggerInput {
        draft: text,
        selection_start: text.len(),
        selection_end: text.len(),
        composing: false,
        tracker: None,
    };
    Some((*follow, derive_slash_session(&input)?))
}

/// The palette's session for the current draft, unless Esc dismissed its token, prompt history
/// suppressed palettes or the person did not type the draft.
pub(crate) fn slash_session(h: &dyn ComposerHost) -> Option<SlashSession> {
    let state = h.composer();
    if !state.is_typed()
        || h.slash_palette_blocked()
        || state.history.open
        || h.composer_history_blocked()
        || state.history_palette_suppress.as_deref() == Some(state.edit.text.as_str())
    {
        return None;
    }
    let edit = &state.edit;
    let session = derive_slash_session(&SlashTriggerInput {
        draft: &edit.text,
        selection_start: edit.anchor.min(edit.focus),
        selection_end: edit.anchor.max(edit.focus),
        composing: edit.is_composing() && edit.text.is_empty(),
        tracker: None,
    })?;
    if !h.surfaces().slash_commands && session.kind != SlashSessionKind::Skill {
        return None;
    }
    if session.kind == SlashSessionKind::Skill && !h.surfaces().slash_commands && h.host_skills().is_none() {
        return None;
    }
    if h.composer().slash.dismissed.as_deref() == Some(session.token.as_str()) {
        return None;
    }
    Some(session)
}

pub(super) fn pick_skill(h: &mut dyn ComposerHost, session: &SlashSession, skill: &SkillCatalogEntry, tx: &mut Tx) {
    if !skill.available {
        return;
    }
    let draft = h.composer().edit.text.clone();
    let rest = consume_slash_token(&draft, session);
    let workspace_id = h.host_skills().map(|hs| hs.scope_id).or_else(|| h.skill_workspace_id()).unwrap_or_default();
    let selected = SelectedSkillInvocation {
        workspace_id,
        invocation: SkillInvocationV1 {
            invocation_id: skill.invocation_id.clone(),
            display_name: skill.name.clone(),
            source: skill.source,
        },
    };
    {
        let state = h.composer_mut();
        state.edit.text = rest.trim_start().to_owned();
        state.edit.set_caret(state.edit.text.len());
        state.typed.keep(&state.edit);
        state.skill_selection =
            selected_skill_composer_reducer(&state.skill_selection, SelectedSkillComposerAction::Select(selected));
        state.slash = crate::SlashUi::default();
        state.client_send_blocked_reason = None;
    }
    tx.focus(COMPOSER_INPUT_KEY, false);
}

/// Runs the command picked in the palette. One that reads the text after its name waits for it.
pub(super) fn pick_command(
    h: &mut dyn ComposerHost,
    session: &SlashSession,
    command: &SlashCommandDefinition,
    tx: &mut Tx,
) {
    if h.composer().driven {
        h.composer_mut().client_send_blocked_reason = Some(COMMAND_NEEDS_PERSON.to_owned());
        return;
    }
    if !h.slash_command_availability(command).available {
        return;
    }
    let draft = h.composer().edit.text.clone();
    if slash_command_waits_for_argument(command) && session.argument.trim().is_empty() {
        let (completed, caret) = complete_slash_command_token(&draft, session.token_start, command);
        let state = h.composer_mut();
        state.edit.text = completed;
        state.edit.set_caret(caret);
        state.typed.keep(&state.edit);
        state.slash.dismissed = Some(format!("/{}", command.name));
        state.slash.selected = None;
    } else if slash_command_takes_argument(command) {
        // The rest of the draft is its argument: it runs as if the whole of it had been typed.
        submit_with_alternate(h, tx, false, Some((*command, session.clone())));
        return;
    } else {
        let rest = consume_slash_token(&draft, session);
        let state = h.composer_mut();
        state.edit.text = rest.trim_start().to_owned();
        state.edit.set_caret(state.edit.text.len());
        state.typed.keep(&state.edit);
        state.slash = crate::SlashUi::default();
        h.run_slash_command(command.name, "");
    }
    tx.focus(COMPOSER_INPUT_KEY, false);
}

/// What became of a command the person sent.
pub(super) enum CommandRun {
    /// It ran, or it says why not. There is nothing to send.
    Settled,
    /// These words go to the model, as the command asks.
    Send(SendCommand, String),
}

/// Empties the message box of a command that ran, with the text it took.
fn clear_command(h: &mut dyn ComposerHost) {
    let state = h.composer_mut();
    state.edit.clear();
    state.slash = crate::SlashUi::default();
    state.send_error = None;
    state.client_send_blocked_reason = None;
    h.persist_draft("");
}

/// Runs a command that reads the text after its name (`selectSlashResult` with a submitted
/// session). The draft stays when the command cannot run.
pub(super) fn run_command(
    h: &mut dyn ComposerHost,
    command: &SlashCommandDefinition,
    session: &SlashSession,
    tx: &mut Tx,
) -> CommandRun {
    // `slashCommandAvailability` first: it says why (no chat, no folder, access off).
    let availability = h.slash_command_availability(command);
    // A prompt to draw is a message: it also starts a chat, and waits its turn in a busy one.
    if !availability.available && command.name != "visualize" {
        let reason = availability.reason.unwrap_or_else(|| "That command is unavailable right now.".to_owned());
        match command.name {
            "design" | "btw" => h.composer_mut().client_send_blocked_reason = Some(reason),
            "until" => {
                h.composer_mut().send_error = Some(reason.clone());
                h.toast(&reason, None);
            }
            _ => h.toast(&reason, None),
        }
        return CommandRun::Settled;
    }
    let argument = session.argument.trim();
    // A prompt to draw is ordinary message text: it may have lines.
    if command.name != "visualize" {
        let checked = aiden_slash::actions::validate_slash_command_argument(command, argument);
        if !checked.valid {
            let reason = checked.reason.unwrap_or_else(|| "That command argument is invalid.".to_owned());
            h.toast(&reason, None);
            return CommandRun::Settled;
        }
    }
    match command.name {
        "design" => {
            if h.set_design_mode(!argument.eq_ignore_ascii_case("off"), DesignModeSource::Slash) {
                clear_command(h);
            }
            tx.focus(COMPOSER_INPUT_KEY, false);
        }
        "until" => set_until_check(h, argument),
        "goal" => return run_goal(h, argument),
        "name" if argument.is_empty() => h.toast("Add the new name after /name, then send.", None),
        "visualize" if argument.is_empty() => {
            h.toast("Add what to visualize after /visualize, then send.", None);
        }
        "visualize" => return CommandRun::Send(SendCommand::Visualize, argument.to_owned()),
        "worktree" => {
            clear_command(h);
            h.run_slash_command("worktree", argument);
            tx.blur();
        }
        "btw" => ask_side_question(h, argument, tx),
        name => {
            clear_command(h);
            h.run_slash_command(name, argument);
        }
    }
    CommandRun::Settled
}

/// `/until <check>`.
fn set_until_check(h: &mut dyn ComposerHost, check: &str) {
    if !h.has_folder_access() {
        h.composer_mut().send_error = Some("Turn on folder access for this chat first.".to_owned());
        return;
    }
    if check.is_empty() {
        h.composer_mut().send_error = Some("Name the check to run, for example /until npm test.".to_owned());
        h.toast("Add the check after /until, for example /until npm test.", None);
        return;
    }
    let chat_id = h.snapshot().chat_id.clone();
    match h.set_until_goal(&chat_id, check) {
        Ok(()) => clear_command(h),
        // `followThrough`: `toast.error(error.message)` and the command stays in the draft.
        Err(err) => {
            h.toast_error(&err, None);
            h.composer_mut().send_error = Some(err);
        }
    }
}

/// `/goal [objective|pause|resume|clear]`: an objective is the message its goal is set with, so it
/// is sent like any first message, in a new worktree when the draft asks for one.
fn run_goal(h: &mut dyn ComposerHost, objective: &str) -> CommandRun {
    let changes_goal = ["", "pause", "resume", "clear"].iter().any(|word| objective.eq_ignore_ascii_case(word));
    if changes_goal {
        clear_command(h);
        h.run_slash_command("goal", objective);
        return CommandRun::Settled;
    }
    if h.snapshot().is_generating || !h.snapshot().queued.is_empty() {
        h.toast("Finish the current answer first, then set the goal.", None);
        return CommandRun::Settled;
    }
    // `sendComposerPayload({ sendText: command.objective, goal })`.
    CommandRun::Send(SendCommand::Goal, objective.to_owned())
}

/// `/btw <question>` (`submitComposerInstruction("btw")`): a side question carries no attachments,
/// grabbed elements or skill.
fn ask_side_question(h: &mut dyn ComposerHost, question: &str, tx: &mut Tx) {
    if question.is_empty() {
        h.toast("Add a question after /btw, then send.", None);
        return;
    }
    let state = h.composer();
    if !state.attachments.is_empty() || !state.grabbed_elements.is_empty() || state.skill_selection.selected.is_some() {
        h.toast("Remove attachments, browser elements, and the selected skill before asking a side question.", None);
        return;
    }
    clear_command(h);
    h.run_slash_command("btw", question);
    tx.focus(COMPOSER_INPUT_KEY, false);
}

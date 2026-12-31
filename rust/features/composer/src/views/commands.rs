//! Aiden's slash commands in the composer: which of them the draft may run, the palette's session
//! and picks, and what Send does with a typed command (`selectSlashResult` in `composer.tsx`).
//!
//! Only text the person typed runs a command ([`crate::ComposerState::is_typed`]). What Aiden Live,
//! an app, a visual or a saved message put in the message box is sent as words.

use aiden_slash::actions::{SlashCommandAvailabilityResult, validate_slash_command_argument};
use aiden_slash::catalog::{SLASH_COMMANDS, SkillCatalogEntry, SkillInvocationV1, SlashCommandDefinition};
use aiden_slash::core::{
    Direction, SLASH_PAGE_SIZE, SelectedSkillComposerAction, SelectedSkillInvocation, SlashSession, SlashSessionKind,
    SlashTriggerInput, complete_slash_command_token, consume_slash_token, derive_slash_session,
    move_slash_selection_id, page_slash_selection_id, parse_submitted_slash_command, selected_skill_composer_reducer,
    slash_command_takes_argument, slash_command_waits_for_argument, slash_tab_accepts_selection,
};
use rune::{Key, KeyEvent, Tx};

use super::shell::{
    COMPOSER_INPUT_KEY, SLASH_KEY, active_design_controls, active_skill_catalog, skill_option_key, skill_rows,
    slash_option_key, slash_rows, submit_with_alternate,
};
use crate::{CommandEnd, ComposerHost, DesignModeSource, SendCommand};

/// What the composer says when the app could not run a command it offered.
const ACTION_UNAVAILABLE: &str = "That app action is unavailable right now.";

/// What the composer says when Aiden Live presses Send on a command the person typed.
pub(super) const COMMAND_NEEDS_PERSON: &str = "Press Send yourself to run a command.";

/// The commands offered: all of them on a host that runs them, the v0.1 ones on any other, and
/// `/design` where Design Mode is available for this chat (`designCommandOffered`).
pub(super) fn active_commands_for(h: &dyn ComposerHost) -> Vec<SlashCommandDefinition> {
    if !h.surfaces().slash_commands {
        return Vec::new();
    }
    let all = h.supports_argument_slash_commands();
    let design_offered = active_design_controls(h).is_some();
    SLASH_COMMANDS
        .iter()
        .filter(|c| if c.name == "design" { design_offered } else { all || c.active_in_v0_1() })
        .copied()
        .collect()
}

/// The command Send runs for the draft, by name or alias in any spelling, with the text after it.
pub(super) fn submitted_command(h: &dyn ComposerHost) -> Option<(SlashCommandDefinition, SlashSession)> {
    if !h.surfaces().slash_commands || !h.composer().is_typed() {
        return None;
    }
    let text = &h.composer().edit.text;
    let commands = active_commands_for(h);
    let with_words = parse_submitted_slash_command(text, &commands);
    with_words.map(|(command, session)| (*command, session)).or_else(|| bare_command(text, &commands))
}

/// A command that takes no words after it is the whole draft, and Send runs it. The palette picks
/// it first when it can run, so this is how one that cannot says why. Electron sends such a draft
/// to the model as a message.
fn bare_command(text: &str, commands: &[SlashCommandDefinition]) -> Option<(SlashCommandDefinition, SlashSession)> {
    let name = text.trim().strip_prefix('/')?;
    let end = text.trim_end().len();
    let command = commands.iter().find(|command| is_named(command, name))?;
    let input =
        SlashTriggerInput { draft: text, selection_start: end, selection_end: end, composing: false, tracker: None };
    Some((*command, derive_slash_session(&input)?))
}

/// Whether Send would run the draft as a slash command instead of sending it to the model.
pub(crate) fn submits_slash_command(h: &dyn ComposerHost) -> bool {
    submitted_command(h).is_some()
}

/// Whether the draft holds more than its command: words after it, attachments, grabbed elements,
/// review comments or a skill (`payloadAfterToken`). A command that starts another chat or page would lose them.
pub fn payload_after_command(h: &dyn ComposerHost) -> bool {
    let Some(session) = slash_session(h).or_else(|| submitted_command(h).map(|(_, session)| session)) else {
        return false;
    };
    let state = h.composer();
    !consume_slash_token(&state.edit.text, &session).trim().is_empty() || has_attachments_or_skill(h)
}

/// `hasAttachmentsOrSelectedSkill`: a quote does not count, as it stays for the next message.
pub fn has_attachments_or_skill(h: &dyn ComposerHost) -> bool {
    let state = h.composer();
    !state.attachments.is_empty()
        || !state.grabbed_elements.is_empty()
        || !state.chips.review_comments.is_empty()
        || state.skill_selection.selected.is_some()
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

/// The row Enter picks (`effectiveActiveSlashId`): the one the person moved to, or else the first
/// that can run. A command typed by its whole name is never swapped for another one: when it cannot
/// run, no row is picked and Send says why. Electron runs the next match (`/logout` opens
/// `/login`).
pub(super) fn selected_command(
    h: &dyn ComposerHost,
    session: &SlashSession,
    rows: &[CommandRow],
    availabilities: &[SlashCommandAvailabilityResult],
) -> Option<usize> {
    let can_run = |row: usize| availabilities.get(row).is_some_and(|availability| availability.available);
    let chosen = h.composer().slash.selected.as_deref();
    let chosen = chosen.and_then(|id| rows.iter().position(|(row_id, _)| row_id == id)).filter(|&row| can_run(row));
    chosen.or_else(|| match rows.iter().position(|(_, command)| is_named(command, &session.query)) {
        Some(named) => can_run(named).then_some(named),
        None => (0..rows.len()).find(|&row| can_run(row)),
    })
}

/// A command in the palette, with its row's id.
type CommandRow = (String, SlashCommandDefinition);

/// Whether each row can run, in the rows' order.
pub(super) fn row_availabilities(h: &dyn ComposerHost, rows: &[CommandRow]) -> Vec<SlashCommandAvailabilityResult> {
    let commands: Vec<SlashCommandDefinition> = rows.iter().map(|(_, command)| *command).collect();
    h.slash_command_availabilities(&commands)
}

/// Whether `key` takes a row of the open list, or moves to another one.
pub(super) fn answers_palette(key: &Key) -> bool {
    matches!(key, Key::Enter | Key::Tab | Key::Down | Key::Up | Key::Home | Key::End | Key::PageDown | Key::PageUp)
}

/// Whether a pick from the list still answers the draft: the person wrote it, it holds the word the
/// list was opened for, and Aiden Live is not the one who picks.
fn may_pick(h: &mut dyn ComposerHost, session: &SlashSession) -> bool {
    let state = h.composer_mut();
    if state.driven {
        state.client_send_blocked_reason = Some(COMMAND_NEEDS_PERSON.to_owned());
        return false;
    }
    state.is_typed() && state.edit.text.get(session.token_start..session.token_end) == Some(session.token.as_str())
}

/// A key while the palette is open. False leaves it to the message box and, for Tab, to the next
/// control.
pub(super) fn palette_key(h: &mut dyn ComposerHost, session: &SlashSession, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match session.kind {
        SlashSessionKind::Command => command_key(h, session, ev, tx),
        SlashSessionKind::Skill => skill_key(h, session, ev, tx),
    }
}

fn command_key(h: &mut dyn ComposerHost, session: &SlashSession, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let rows = slash_rows(session, &active_commands_for(h));
    if rows.is_empty() {
        return false;
    }
    let availabilities = row_availabilities(h, &rows);
    let current = selected_command(h, session, &rows, &availabilities);
    let ids: Vec<&str> =
        rows.iter().zip(&availabilities).filter(|(_, can)| can.available).map(|((id, _), _)| id.as_str()).collect();
    if let Some(next) = moved_selection(&ev.key, &ids, current.map(|row| rows[row].0.as_str())) {
        if let Some((_, command)) = rows.iter().find(|(id, _)| *id == next) {
            // The listbox scrolls; keep the keyboard's row in view.
            tx.scroll_into_view_in(SLASH_KEY, slash_option_key(command));
        }
        h.composer_mut().slash.selected = Some(next);
        return true;
    }
    if ev.key == Key::Escape {
        h.composer_mut().slash.dismissed = Some(session.token.clone());
        return true;
    }
    if accepts_selection(ev, ids.len())
        && let Some(row) = current
    {
        pick_command(h, session, &rows[row].1, tx);
        return true;
    }
    false
}

fn skill_key(h: &mut dyn ComposerHost, session: &SlashSession, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == Key::Escape {
        h.composer_mut().slash.dismissed = Some(session.token.clone());
        return true;
    }
    let (_, skills) = active_skill_catalog(h);
    let rows = skill_rows(session, &skills);
    let ids: Vec<&str> = rows.iter().filter(|(_, skill)| skill.available).map(|(id, _)| id.as_str()).collect();
    let selected = h.composer().slash.selected.as_deref();
    let current = ids.iter().find(|id| Some(**id) == selected).or(ids.first()).copied();
    let skill = |id: &str| rows.iter().find(|(row, _)| row == id).map(|(_, skill)| skill);
    if let Some(next) = moved_selection(&ev.key, &ids, current) {
        if let Some(skill) = skill(&next) {
            tx.scroll_into_view_in(SLASH_KEY, skill_option_key(skill));
        }
        h.composer_mut().slash.selected = Some(next);
        return true;
    }
    if accepts_selection(ev, ids.len())
        && let Some(skill) = current.and_then(skill)
    {
        pick_skill(h, session, skill, tx);
        return true;
    }
    false
}

/// The row a key moves the selection to, from the rows that can run: the arrows go round, a page
/// stops at the ends.
fn moved_selection(key: &Key, ids: &[&str], current: Option<&str>) -> Option<String> {
    let next = match key {
        Key::Down => move_slash_selection_id(ids, current, Direction::Next),
        Key::Up => move_slash_selection_id(ids, current, Direction::Previous),
        Key::Home => move_slash_selection_id(ids, None, Direction::Next),
        Key::End => move_slash_selection_id(ids, None, Direction::Previous),
        Key::PageDown => page_slash_selection_id(ids, current, Direction::Next, SLASH_PAGE_SIZE),
        Key::PageUp => page_slash_selection_id(ids, current, Direction::Previous, SLASH_PAGE_SIZE),
        _ => None,
    };
    next.map(str::to_owned)
}

/// Enter takes the selected row. Tab takes it only when no other row could be meant; otherwise it
/// moves on to the next control, as it does without a palette.
fn accepts_selection(ev: &KeyEvent, selectable: usize) -> bool {
    match ev.key {
        Key::Enter => !ev.mods.shift,
        Key::Tab => !ev.mods.shift && slash_tab_accepts_selection(selectable, false),
        _ => false,
    }
}

/// Whether `name` is the command's name or one of its aliases, in any spelling.
fn is_named(command: &SlashCommandDefinition, name: &str) -> bool {
    std::iter::once(&command.name).chain(command.aliases).any(|known| known.eq_ignore_ascii_case(name))
}

pub(super) fn pick_skill(h: &mut dyn ComposerHost, session: &SlashSession, skill: &SkillCatalogEntry, tx: &mut Tx) {
    if !skill.available || !may_pick(h, session) {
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
    if !may_pick(h, session) || !h.slash_command_availability(command).available {
        return;
    }
    if slash_command_waits_for_argument(command) && session.argument.trim().is_empty() {
        let draft = h.composer().edit.text.clone();
        let (completed, caret) = complete_slash_command_token(&draft, session.token_start, command);
        let state = h.composer_mut();
        state.edit.text = completed;
        state.edit.set_caret(caret);
        state.typed.keep(&state.edit);
        state.slash.dismissed = Some(format!("/{}", command.name));
        state.slash.selected = None;
        tx.focus(COMPOSER_INPUT_KEY, false);
    } else if slash_command_takes_argument(command) {
        // The rest of the draft is its argument: it runs as if the whole of it had been typed.
        submit_with_alternate(h, tx, false, Some((*command, session.clone())));
    } else {
        run_action(h, command, session, "", tx);
    }
}

/// What became of a command the person sent.
pub(super) enum CommandRun {
    /// It ran, or it says why not. There is nothing to send.
    Settled,
    /// These words go to the model, as the command asks.
    Send(SendCommand, String),
}

/// Runs an app command and takes it out of the draft. The words the person typed come back when
/// the app could not run it.
fn run_action(
    h: &mut dyn ComposerHost,
    command: &SlashCommandDefinition,
    session: &SlashSession,
    argument: &str,
    tx: &mut Tx,
) {
    let chat_id = h.snapshot().chat_id.clone();
    let before = h.composer().edit.clone();
    let after = if slash_command_takes_argument(command) {
        before.text.get(..session.token_start).unwrap_or_default().to_owned()
    } else {
        consume_slash_token(&before.text, session).trim_start().to_owned()
    };
    // The command leaves the draft first: some of them open another chat with a draft of its own.
    let state = h.composer_mut();
    state.edit = rune::TextEdit::new(&after);
    state.edit.set_caret(after.len());
    // What is left of the draft is still the person's.
    state.typed.keep(&state.edit);
    state.slash = crate::SlashUi::default();
    state.send_error = None;
    state.client_send_blocked_reason = None;
    h.persist_draft(&after);
    let end = h.run_command_action(command, argument, tx);
    // The person types on here, unless the command moved the keyboard to a dialog or a page.
    tx.return_focus(COMPOSER_INPUT_KEY, false);
    if end == CommandEnd::Ran {
        return;
    }
    if h.snapshot().chat_id == chat_id {
        h.persist_draft(&before.text);
        h.composer_mut().edit = before;
    }
    if end == CommandEnd::Unavailable {
        h.toast(ACTION_UNAVAILABLE, None);
    }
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
    if !availability.available {
        let reason = availability.reason.unwrap_or_else(|| "That command is unavailable right now.".to_owned());
        h.command_refused(&reason);
        match command.name {
            "goal" | "follow" | "worktree" => h.toast(&reason, None),
            "until" => {
                h.composer_mut().send_error = Some(reason.clone());
                h.toast(&reason, None);
            }
            _ => h.composer_mut().client_send_blocked_reason = Some(reason),
        }
        return CommandRun::Settled;
    }
    let argument = session.argument.trim();
    // A prompt to draw is ordinary message text: it may have lines.
    if command.name != "visualize" {
        let checked = validate_slash_command_argument(command, argument);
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
        "visualize" if argument.is_empty() => {
            h.toast("Add what to visualize after /visualize, then send.", None);
        }
        "visualize" => return CommandRun::Send(SendCommand::Visualize, argument.to_owned()),
        "btw" => ask_side_question(h, argument, tx),
        "worktree" => {
            // The form it opens takes the keyboard.
            tx.blur();
            run_action(h, command, session, argument, tx);
        }
        _ => run_action(h, command, session, argument, tx),
    }
    CommandRun::Settled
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
/// grabbed elements, review comments or skill.
fn ask_side_question(h: &mut dyn ComposerHost, question: &str, tx: &mut Tx) {
    if question.is_empty() {
        h.toast("Add a question after /btw, then send.", None);
        return;
    }
    if has_attachments_or_skill(h) {
        h.toast(
            "Remove attachments, review comments, browser elements, and the selected skill before asking a side question.",
            None,
        );
        return;
    }
    clear_command(h);
    h.run_slash_command("btw", question);
    tx.focus(COMPOSER_INPUT_KEY, false);
}

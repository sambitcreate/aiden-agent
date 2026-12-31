//! An agent's Memory & Refinements sheet (`subagent-agent-detail-sheet.tsx`): the notes it reads at
//! the start of a run, and the prompt habits a person let Aiden suggest.

use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::settings::{DisclosureVariant, FieldSetHead, field_set_with};
use rune::{Key, KeyEvent};

use super::*;

pub(super) const NEW_NOTE_KEY: &str = "agent-memory-new-input";
pub(super) const EDIT_NOTE_KEY: &str = "agent-memory-edit-input";
const CLEAR_DIALOG_KEY: &str = "agent-memory-clear-alert";

fn scope_key(agent: &SubagentAgentItem) -> String {
    match (&agent.source, &agent.workspace_id) {
        (AgentSource::Project, Some(workspace)) => format!("workspace:{workspace}"),
        _ => "user".to_owned(),
    }
}

/// The open sheet's agent and scope, which its notes are stored under.
fn open_agent(host: &dyn SettingsHost) -> Option<(String, String)> {
    let id = host.settings_ui().subagents.inspecting_agent_id.as_ref()?;
    let agent = host.subagent_agents_list().agents.into_iter().find(|agent| agent.id == *id)?;
    let scope = scope_key(&agent);
    Some((agent.name, scope))
}

/// Edits the open agent's notes and offers Undo; the failure's message on an error.
fn edit_notes(
    host: &mut dyn SettingsHost,
    action: SubagentMemoryEditAction,
    done: &str,
    failure: &str,
) -> Result<(), String> {
    let Some((name, scope)) = open_agent(host) else { return Ok(()) };
    let previous: Vec<String> = host.subagent_memory_view(&name, &scope).entries.into_iter().map(|e| e.text).collect();
    host.subagent_memory_edit(&name, &scope, action).map_err(|error| error_message(&error, failure))?;
    if previous.is_empty() && failure == CLEAR_FAILED {
        host.toast_success(done, None);
        return Ok(());
    }
    host.settings_ui_mut().subagents.pending_undo =
        Some(SubagentUndo::Memory { agent_name: name, scope_key: scope, texts: previous });
    host.subagent_undo_toast(done);
    Ok(())
}

const CLEAR_FAILED: &str = "Could not clear agent memory.";

/// `handleAddMemory`.
fn add_note(host: &mut dyn SettingsHost) {
    let content = host.settings_ui().subagents.new_memory_input.text.trim().to_owned();
    if content.is_empty() {
        return;
    }
    let action = SubagentMemoryEditAction::Add { content };
    match edit_notes(host, action, "Added memory note.", "Could not add memory note.") {
        Ok(()) => host.settings_ui_mut().subagents.new_memory_input = TextEdit::new(""),
        Err(message) => host.toast_error(&message, None),
    }
}

/// `handleSaveEntry`.
fn save_note(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let ui = &host.settings_ui().subagents;
    let content = ui.editing_memory_input.text.clone();
    let Some(id) = ui.editing_memory_id.clone().filter(|_| !content.trim().is_empty()) else { return };
    let action = SubagentMemoryEditAction::Update { id, content };
    match edit_notes(host, action, "Updated memory note.", "Could not update memory note.") {
        Ok(()) => stop_editing(host, tx),
        Err(message) => host.toast_error(&message, None),
    }
}

/// Puts the note back as a row, with the keyboard on its Edit button.
fn stop_editing(host: &mut dyn SettingsHost, tx: &mut Tx) {
    let ui = &mut host.settings_ui_mut().subagents;
    ui.editing_memory_input = TextEdit::new("");
    if let Some(id) = ui.editing_memory_id.take() {
        tx.focus_when_shown(edit_button_key(&id), tx.focus_visible());
    }
}

fn edit_button_key(id: &str) -> String {
    format!("agent-memory-edit-btn-{id}")
}

/// Escape leaves the note that is being edited, never the sheet (`onEscapeKeyDown`).
fn escape_leaves_note<H: SettingsHost + 'static>(part: El) -> El {
    part.on_key_preview(|h: &mut H, ev: &KeyEvent, tx: &mut Tx| {
        if ev.key != Key::Escape || h.settings_ui().subagents.editing_memory_id.is_none() {
            return false;
        }
        if tx.focused() == Some(EDIT_NOTE_KEY) {
            stop_editing(h, tx);
        }
        true
    })
}

fn padded(part: El) -> El {
    col().w_full().px(16.0).py(12.0).child(part)
}

fn warning(message: impl Into<String>, tone: Tone, look: &Look) -> El {
    padded(callout(message.into(), None, Some(tone), &look.p, &look.t))
}

/// `SettingsDisclosure variant="inset"` around saved notes or snapshots.
fn saved<H: SettingsHost + 'static>(
    key: &str,
    title: &str,
    (count, noun): (usize, &str),
    open: bool,
    body: El,
    toggle: impl Fn(&mut H) + 'static,
    look: &Look,
) -> El {
    let summary = format!("{count} {noun}{} saved", if count == 1 { "" } else { "s" });
    settings_disclosure_with(
        key,
        title,
        Some(&summary),
        None,
        SettingsDisclosureExtras { variant: DisclosureVariant::Inset, ..SettingsDisclosureExtras::default() },
        open,
        body,
        toggle,
        Chrome::Default,
        &look.p,
        &look.t,
    )
}

fn note_field<H: SettingsHost + 'static>(
    host: &H,
    key: &'static str,
    label: &str,
    placeholder: &str,
    disabled: bool,
    look: &Look,
) -> El {
    let ui = &host.settings_ui().subagents;
    let new = key == NEW_NOTE_KEY;
    input_submitting(
        key,
        label,
        if new { &ui.new_memory_input } else { &ui.editing_memory_input },
        if new { new_memory_access::<H> } else { editing_memory_access::<H> },
        placeholder,
        (false, disabled),
        Focus {
            focused: ui.focused_note == Some(key),
            set: if new {
                |h: &mut H, on| h.settings_ui_mut().subagents.focused_note = on.then_some(NEW_NOTE_KEY)
            } else {
                |h: &mut H, on| h.settings_ui_mut().subagents.focused_note = on.then_some(EDIT_NOTE_KEY)
            },
        },
        Some(if new { |h: &mut H, _: &mut Tx| add_note(h) } else { |h: &mut H, tx: &mut Tx| save_note(h, tx) }),
        &look.p,
        &look.t,
    )
}

/// The note as a field with Cancel and Save.
fn edited_note<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let empty = host.settings_ui().subagents.editing_memory_input.text.trim().is_empty();
    col()
        .w_full()
        .gap(8.0)
        .child(row().w_full().child(note_field(host, EDIT_NOTE_KEY, "Edit memory note", "", false, look)))
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    Button::new("agent-memory-edit-cancel", "Cancel")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(|h: &mut H, tx: &mut Tx| stop_editing(h, tx))
                        .build(p, t),
                )
                .child(
                    Button::new("agent-memory-edit-save", "Save")
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .disabled(empty)
                        .on_press(|h: &mut H, tx: &mut Tx| save_note(h, tx))
                        .build(p, t),
                ),
        )
}

/// The note as it reads, with Edit and Delete named by its place in the list.
fn note_row<H: SettingsHost + 'static>(entry: &SubagentMemoryEntry, number: usize, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let edited = entry.clone();
    let id = entry.id.clone();
    row()
        .w_full()
        .items_start()
        .justify_between()
        .gap(12.0)
        .child(text(&entry.text).font(t.small).color(p.text).grow(1.0).w(0.0).min_w(0.0).wrap())
        .child(
            row()
                .gap(4.0)
                .child(
                    Button::new(edit_button_key(&entry.id), "Edit")
                        .aria_label(format!("Edit memory note {number}"))
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            let ui = &mut h.settings_ui_mut().subagents;
                            ui.editing_memory_id = Some(edited.id.clone());
                            ui.editing_memory_input = TextEdit::new(&edited.text);
                            tx.focus_when_shown(EDIT_NOTE_KEY, tx.focus_visible());
                        })
                        .build(p, t),
                )
                .child(
                    Button::new(format!("agent-memory-del-btn-{}", entry.id), "Delete")
                        .aria_label(format!("Delete memory note {number}"))
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(move |h: &mut H, _: &mut Tx| {
                            let action = SubagentMemoryEditAction::Delete { id: id.clone() };
                            if let Err(message) =
                                edit_notes(h, action, "Removed memory note.", "Could not remove memory note.")
                            {
                                h.toast_error(&message, None);
                            }
                        })
                        .build(p, t),
                ),
        )
}

fn memory_section<H: SettingsHost + 'static>(host: &H, memory: &SubagentMemoryView, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().subagents;
    let budget_pct = ((memory.used_bytes * 100) / memory.max_bytes.max(1)).min(100) as f32;
    let mut rows: Vec<El> = Vec::new();
    if !memory.enabled {
        rows.push(warning("Per-agent memory is turned off for this launch.", Tone::Warning, look));
    }
    if !memory.readable {
        rows.push(warning(
            format!(
                "This agent's MEMORY.md is unreadable ({}). Clear memory to reset it.",
                memory.unreadable_reason.as_deref().unwrap_or("corrupted")
            ),
            Tone::Red,
            look,
        ));
    }
    let clear_disabled = memory.entries.is_empty() && memory.readable;
    rows.push(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .px(16.0)
            .py(12.0)
            .child(
                col()
                    .gap(4.0)
                    .child(
                        row()
                            .items_center()
                            .gap(8.0)
                            .child(memory_card_icon(16.0, p))
                            .child(text("Memory budget").font(t.strong_plain).color(p.text))
                            .child(badge(
                                format!("{}/{} entries", memory.entries.len(), memory.max_entries),
                                if budget_pct >= 85.0 { BadgeColor::Warning } else { BadgeColor::Gray },
                                false,
                                p,
                                t,
                            )),
                    )
                    .child(
                        text(format!(
                            "{} / {} bytes · {}/{} lines",
                            aiden_shared::js::locale_integer(memory.used_bytes as f64),
                            aiden_shared::js::locale_integer(memory.max_bytes as f64),
                            memory.used_lines,
                            memory.max_lines
                        ))
                        .font(t.small)
                        .color(p.text2),
                    ),
            )
            .child(
                Button::new("agent-memory-clear-open", "Clear memory…")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(clear_disabled)
                    .on_press(|h: &mut H, _tx: &mut Tx| {
                        h.settings_ui_mut().subagents.clear_memory.open = true;
                    })
                    .build(p, t),
            ),
    );
    rows.push(col().w_full().px(16.0).pb(8.0).child(progress(
        "agent-memory-progressbar",
        "Agent memory byte usage",
        Some(budget_pct as f64),
        p,
    )));

    let new_note = note_field(
        host,
        NEW_NOTE_KEY,
        "New memory note",
        "Add a short declarative note for future runs…",
        !memory.readable,
        look,
    );
    let add = Button::new("agent-memory-add-btn", "Add note")
        .variant(Variant::Filled)
        .size(Size::Small)
        .disabled(ui.new_memory_input.text.trim().is_empty() || !memory.readable)
        .on_press(|h: &mut H, _tx: &mut Tx| add_note(h))
        .build(p, t);
    rows.push(padded(
        row().w_full().items_center().gap(8.0).child(col().grow(1.0).w(0.0).min_w(0.0).child(new_note)).child(add),
    ));
    if memory.entries.is_empty() {
        if memory.readable {
            let words =
                "Notes added here or saved by this agent during a run appear in future runs as read-only context.";
            rows.push(padded(empty_state("No saved notes yet", Some(words.to_owned()), None, true, p, t)));
        }
    } else {
        let mut notes = col().w_full();
        for (index, entry) in memory.entries.iter().enumerate() {
            let editing = ui.editing_memory_id.as_deref() == Some(entry.id.as_str());
            let note = if editing { edited_note(host, look) } else { note_row::<H>(entry, index + 1, look) };
            notes = notes.child(padded(note).key(format!("agent-memory-entry-{}", entry.id)));
        }
        rows.push(saved(
            "agent-memory-saved",
            "Saved notes",
            (memory.entries.len(), "note"),
            ui.saved_notes_open,
            notes,
            |h: &mut H| {
                let ui = &mut h.settings_ui_mut().subagents;
                ui.saved_notes_open = !ui.saved_notes_open;
            },
            look,
        ));
    }
    let hint = info_hint(
        host,
        "agent-detail-memory-hint",
        "agent memory",
        "Stores bounded notes for this agent (up to 16 KiB, 200 lines, and 80 entries). Notes are scanned for secrets and prompt injection on every read and write.",
        look,
    );
    let beside = FieldSetHead { hint: Some(hint), ..FieldSetHead::default() };
    field_set_with("agent-detail-memory", "Agent memory", beside, None, rows, Chrome::Default, p, t).mb(0.0)
}

fn refinement_section<H: SettingsHost + 'static>(
    host: &H,
    (name, scope): (&str, &str),
    refinement: &SubagentRefinementView,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().subagents;
    let mut rows: Vec<El> = Vec::new();
    if !refinement.enabled {
        rows.push(warning("Refinement overlays are turned off for this launch.", Tone::Warning, look));
    }
    if !refinement.readable {
        rows.push(warning(
            format!(
                "Stored refinement overlay failed validation ({}) and is not injected.",
                refinement.unreadable_reason.as_deref().unwrap_or("unreadable")
            ),
            Tone::Red,
            look,
        ));
    }
    let suggest_name = name.to_owned();
    let suggest_scope = scope.to_owned();
    let mut ref_actions = row().items_center().gap(8.0).child(
        Button::new("agent-refinement-suggest", "Suggest refinement from recent runs…")
            .variant(Variant::Filled)
            .size(Size::Small)
            .disabled(!refinement.enabled || refinement.recent_run_count == 0)
            .on_press(move |h: &mut H, _tx: &mut Tx| {
                match h.subagent_refinement_suggest(&suggest_name, &suggest_scope) {
                    Ok(proposal) => h.settings_ui_mut().subagents.refinement_proposal = Some(proposal),
                    Err(err) => {
                        h.toast_error(&error_message(&err, "Could not generate a refinement suggestion."), None);
                    }
                }
            })
            .build(p, t),
    );
    if refinement.active_text.is_some() || !refinement.readable {
        let clear_name = name.to_owned();
        let clear_scope = scope.to_owned();
        ref_actions = ref_actions.child(
            Button::new("agent-refinement-clear", "Clear overlay")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |h: &mut H, _tx: &mut Tx| {
                    let before = h.subagent_refinement_view(&clear_name, &clear_scope);
                    match h.subagent_refinement_clear(&clear_name, &clear_scope) {
                        Ok(()) => {
                            h.settings_ui_mut().subagents.pending_undo = Some(SubagentUndo::Refinement {
                                agent_name: clear_name.clone(),
                                scope_key: clear_scope.clone(),
                                previous_text: before.active_text,
                                previous_revision_id: before.active_revision_id,
                            });
                            h.subagent_undo_toast("Cleared active refinement overlay.");
                        }
                        Err(err) => h.toast_error(&error_message(&err, "Could not clear refinement overlay."), None),
                    }
                })
                .build(p, t),
        );
    }
    rows.push(field(
        "agent-refinement-suggest-field",
        "Evidence-backed suggestion",
        Some(&format!(
            "Analyzes sanitized metadata from the last {} terminal run(s) using one tool-free model call.",
            refinement.recent_run_count
        )),
        ref_actions,
        FieldLayout::Trailing,
        look,
    ));

    if let Some(proposal) = &ui.refinement_proposal {
        let apply_name = name.to_owned();
        let apply_scope = scope.to_owned();
        let apply_text = proposal.proposed_text.clone();
        let apply_summary = proposal.rationale.clone();
        rows.push(
            col()
                .key("agent-refinement-proposal")
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .child(
                            text(format!(
                                "Proposed refinement ({} runs · {})",
                                proposal.run_count, proposal.model_label
                            ))
                            .font(t.small_strong)
                            .color(p.text),
                        )
                        .child(badge("Review diff before applying", BadgeColor::Blue, false, p, t)),
                )
                .child(text(&proposal.rationale).font(t.small).color(p.text2).wrap())
                .child(
                    row()
                        .w_full()
                        .equal_columns(2)
                        .items_start()
                        .gap(12.0)
                        .child(code_well(
                            "Before (active overlay)",
                            proposal.current_text.as_deref().unwrap_or("(none)"),
                            look,
                        ))
                        .child(code_well("After (proposed overlay)", &proposal.proposed_text, look)),
                )
                .child(
                    row()
                        .justify_end()
                        .gap(8.0)
                        .child(
                            Button::new("agent-refinement-discard", "Discard")
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .on_press(|h: &mut H, _tx: &mut Tx| {
                                    h.settings_ui_mut().subagents.refinement_proposal = None;
                                })
                                .build(p, t),
                        )
                        .child(
                            Button::new("agent-refinement-apply", "Apply")
                                .variant(Variant::Accent)
                                .size(Size::Small)
                                .on_press(move |h: &mut H, _tx: &mut Tx| {
                                    let before = h.subagent_refinement_view(&apply_name, &apply_scope);
                                    match h.subagent_refinement_apply(
                                        &apply_name,
                                        &apply_scope,
                                        &apply_text,
                                        &apply_summary,
                                    ) {
                                        Ok(()) => {
                                            let ui = &mut h.settings_ui_mut().subagents;
                                            ui.refinement_proposal = None;
                                            ui.pending_undo = Some(SubagentUndo::Refinement {
                                                agent_name: apply_name.clone(),
                                                scope_key: apply_scope.clone(),
                                                previous_text: before.active_text,
                                                previous_revision_id: before.active_revision_id,
                                            });
                                            h.subagent_undo_toast(&format!(
                                                "Applied refinement overlay for \"{apply_name}\"."
                                            ));
                                        }
                                        Err(err) => h.toast_error(
                                            &error_message(&err, "Could not apply refinement overlay."),
                                            None,
                                        ),
                                    }
                                })
                                .build(p, t),
                        ),
                ),
        );
    }

    let mut active_block = col()
        .key("agent-refinement-active")
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .child(text("Active overlay").font(t.small_strong).color(p.text));
    if let Some(active) = refinement.active_text.as_deref().filter(|s| !s.is_empty()) {
        active_block = active_block.child(
            col()
                .w_full()
                .radius(RADII.control)
                .fill(p.well)
                .padding(12.0)
                .child(text(active).font(t.code).color(p.text).wrap()),
        );
    } else {
        active_block =
            active_block.child(text("No active refinement overlay for this agent.").font(t.small).color(p.text2));
    }
    rows.push(active_block);

    if !refinement.revisions.is_empty() {
        let mut snaps = col().w_full().px(16.0).py(12.0).gap(8.0);
        for rev in &refinement.revisions {
            let is_active = refinement.active_revision_id.as_deref() == Some(rev.revision_id.as_str());
            let mut rev_row = row()
                .key(format!("agent-rev-{}", rev.revision_id))
                .w_full()
                .items_center()
                .justify_between()
                .px(10.0)
                .py(8.0)
                .radius(RADII.control)
                .fill(p.well)
                .gap(12.0)
                .child({
                    let mut title = row()
                        .items_center()
                        .gap(8.0)
                        .min_w(0.0)
                        .child(text(&rev.summary).font(t.mini).color(p.text).truncate().min_w(0.0));
                    if is_active {
                        title = title.child(badge("Active", BadgeColor::Green, false, p, t));
                    }
                    col().min_w(0.0).gap(2.0).child(title).child(
                        text(format!("{} · {} chars", format_locale_date_time(rev.created_at), rev.char_count))
                            .font(t.mini)
                            .color(p.text2),
                    )
                });
            if !is_active {
                let rb_name = name.to_owned();
                let rb_scope = scope.to_owned();
                let rb_id = rev.revision_id.clone();
                rev_row = rev_row.child(
                    Button::new(format!("agent-rev-rollback-{}", rev.revision_id), "Rollback")
                        .aria_label(format!("Rollback to {}", rev.summary))
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .on_press(move |h: &mut H, _tx: &mut Tx| {
                            let before = h.subagent_refinement_view(&rb_name, &rb_scope);
                            match h.subagent_refinement_rollback(&rb_name, &rb_scope, &rb_id) {
                                Ok(()) => {
                                    h.settings_ui_mut().subagents.pending_undo = Some(SubagentUndo::Refinement {
                                        agent_name: rb_name.clone(),
                                        scope_key: rb_scope.clone(),
                                        previous_text: before.active_text,
                                        previous_revision_id: before.active_revision_id,
                                    });
                                    h.subagent_undo_toast("Restored refinement snapshot.");
                                }
                                Err(err) => h.toast_error(
                                    &error_message(&err, "Could not roll back refinement snapshot."),
                                    None,
                                ),
                            }
                        })
                        .build(p, t),
                );
            }
            snaps = snaps.child(rev_row);
        }
        rows.push(saved(
            "agent-refinement-saved",
            "Saved snapshots",
            (refinement.revisions.len(), "snapshot"),
            ui.saved_snapshots_open,
            snaps,
            |h: &mut H| {
                let ui = &mut h.settings_ui_mut().subagents;
                ui.saved_snapshots_open = !ui.saved_snapshots_open;
            },
            look,
        ));
    }
    let hint = info_hint(
        host,
        "agent-detail-refinement-hint",
        "refinement overlay",
        "Optional prompt habits stored locally in your Aiden profile. Never modifies the base agent definition or widens its capabilities.",
        look,
    );
    let beside = FieldSetHead { hint: Some(hint), ..FieldSetHead::default() };
    field_set_with("agent-detail-refinement", "Refinement overlay", beside, None, rows, Chrome::Default, p, t).mb(0.0)
}

fn close_clear(host: &mut dyn SettingsHost) {
    host.settings_ui_mut().subagents.clear_memory = DialogState::new();
}

/// `handleClearMemory`: the question stays open, and says why, when the notes can't be cleared.
fn clear_memory(host: &mut dyn SettingsHost) {
    if !host.settings_ui_mut().subagents.clear_memory.begin_confirm() {
        return;
    }
    let Some((name, _)) = open_agent(host) else { return close_clear(host) };
    let done = format!("Cleared memory for \"{name}\".");
    match edit_notes(host, SubagentMemoryEditAction::Clear, &done, CLEAR_FAILED) {
        Ok(()) => close_clear(host),
        Err(message) => host.settings_ui_mut().subagents.clear_memory.confirm_failed(&message),
    }
}

fn clear_question<H: SettingsHost + 'static>(host: &H, agent: &SubagentAgentItem, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let state = &host.settings_ui().subagents.clear_memory;
    let footer = dialog_footer::<H>(
        DialogActions {
            key: CLEAR_DIALOG_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some(state.confirm_label("Clear memory", "Clearing…")),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|h: &mut H, _: &mut Tx| close_clear(h)),
            on_confirm: Box::new(|h: &mut H, _: &mut Tx| clear_memory(h)),
        },
        state,
        p,
        t,
    );
    alert_dialog::<H>(
        AlertFrame {
            key: CLEAR_DIALOG_KEY,
            title: &format!("Clear memory for \"{}\"?", agent.name),
            description: Some(
                "This removes all saved notes in this agent's MEMORY.md file. You can still undo immediately from the confirmation toast.",
            ),
            layer: DialogLayer::Modal,
            viewport: host_viewport(host),
        },
        state,
        None,
        footer,
        |h: &mut H, _: &mut Tx| close_clear(h),
        &look.m,
        p,
        t,
    )
}

pub(super) fn agent_detail_sheet<H: SettingsHost + 'static>(host: &H, agent: &SubagentAgentItem, look: &Look) -> El {
    let (p, t, m) = (&look.p, &look.t, &look.m);
    let scope = scope_key(agent);
    let memory = host.subagent_memory_view(&agent.name, &scope);
    let refinement = host.subagent_refinement_view(&agent.name, &scope);
    let body = col().w_full().gap(24.0).py(8.0).child(memory_section(host, &memory, look)).child(refinement_section(
        host,
        (&agent.name, &scope),
        &refinement,
        look,
    ));

    let detail_title = format!("{} — Memory & Refinements", agent.name);
    let scope_label = match (&agent.source, &agent.workspace_name) {
        (AgentSource::Project, Some(name)) => format!("Workspace: {name}"),
        _ => "User profile scope".to_owned(),
    };
    let detail_desc = format!(
        "Base role: {} · {scope_label}. Stored locally in Aiden's profile (never committed to git).",
        agent.base_role
    );
    let detail_state = DialogState::default();
    let detail_footer = dialog_footer::<H>(
        DialogActions {
            key: "agent-detail-sheet",
            cancel_label: Some("Close"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| {
                h.settings_ui_mut().subagents.inspecting_agent_id = None;
            }),
            on_confirm: Box::new(|_h: &mut H, _tx: &mut Tx| {}),
        },
        &detail_state,
        p,
        t,
    );
    let mut wrapper = col().key("agent-detail-sheet-wrap").child(dialog::<H>(
        DialogFrame {
            key: "agent-detail-sheet",
            title: &detail_title,
            description: Some(&detail_desc),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: host_viewport(host),
        },
        &detail_state,
        escape_leaves_note::<H>(body),
        Some(escape_leaves_note::<H>(detail_footer)),
        |h: &mut H, _tx: &mut Tx| {
            h.settings_ui_mut().subagents.inspecting_agent_id = None;
        },
        m,
        p,
        t,
    ));

    if host.settings_ui().subagents.clear_memory.open {
        wrapper = wrapper.child(clear_question(host, agent, look));
    }
    wrapper
}

//! Explicit focus requests run against the new view and share keyboard/AX focus.
use rune::tok::TextStyle;
use rune::{Cx, El, Env, Ime, Key, KeyEvent, Mods, Runtime, TextEdit, col, el, text_input};

#[derive(Default)]
struct Form {
    question: bool,
    binding: u32,
    composer: TextEdit,
    custom: TextEdit,
    editor: bool,
    late: bool,
    modal: bool,
    picks: Vec<u32>,
    submits: u32,
    poll_mount: bool,
    poll_focus: Vec<Option<String>>,
}

fn control(key: &str) -> El {
    el().key(key).role("button").focusable(true).size(120.0, 24.0)
}

fn view(s: &Form, _: &mut Cx<Form>) -> El {
    let mut root = col().key("form").size(400.0, 600.0)
        .child(control("outside"))
        .child(control("disabled").disabled(true).focusable(true))
        .child(col().key("inert").inert().child(control("inert-child")))
        .child(col().key("hidden").opacity(0.0).child(control("hidden-child")))
        .child(col().key("ax-hidden").a11y_hidden().child(control("ax-hidden-child")))
        .child(control("zero").size(0.0, 0.0))
        .child(control("submit").default_button().on_press(|s: &mut Form| s.submits += 1));
    if s.question {
        let mut question = col().key(format!("question-{}", s.binding)).focus_return("outside")
            .child(col().key("options").role("listbox").focus_group()
                .child(control("first").role("option").focus_selected(false)
                    .on_press(|s: &mut Form| s.picks.push(1)))
                .child(control("second").role("option").focus_selected(true)
                    .on_press(|s: &mut Form| s.picks.push(2))));
        if s.editor {
            question = question.child(text_input(&s.custom, TextStyle::new(14.0, 400.0))
                .key("custom").w(200.0).on_edit(|s: &mut Form| &mut s.custom)
                .on_submit(|s: &mut Form, _| s.submits += 1));
        }
        root = root.child(question);
    } else {
        root = root.child(text_input(&s.composer, TextStyle::new(14.0, 400.0))
            .key("composer").w(200.0).focus_return("options")
            .on_edit(|s: &mut Form| &mut s.composer));
    }
    if s.late { root = root.child(control("late")); }
    if s.modal {
        root = root.child(col().key("modal").modal(false, |s: &mut Form| s.modal = false)
            .child(control("modal-child")));
    }
    root
}

fn runtime(state: Form) -> Runtime<Form> {
    let mut rt = Runtime::new(state, view, (400.0, 600.0), Env::default());
    rt.frame(0.0);
    rt
}

fn focus(rt: &Runtime<Form>) -> Option<String> {
    let focused: Vec<_> = rt.elements().into_iter().filter(|e| e.focused).collect();
    assert!(focused.len() <= 1, "only one committed control owns keyboard focus");
    focused.into_iter().next().and_then(|e| e.key)
}

fn ax_focus(rt: &Runtime<Form>) -> Option<String> {
    let tree = rt.accessibility_tree();
    tree.nodes.iter().find(|(id, _)| *id == tree.focus)
        .and_then(|(_, node)| node.author_id().map(str::to_owned))
}

fn key(rt: &mut Runtime<Form>, key: Key) {
    rt.key(KeyEvent { key, mods: Mods::default() });
    rt.frame(1.0 / 60.0);
}

#[test]
fn no_focus_mount_picks_selected_descendant_without_activation_then_routes_enter() {
    let mut rt = runtime(Form::default());
    assert_eq!(focus(&rt), None);
    rt.update(|s, tx| { s.question = true; tx.focus("question-0/options"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("second"));
    assert_eq!(ax_focus(&rt), focus(&rt));
    assert!(rt.state.picks.is_empty());
    assert_eq!(rt.state.submits, 0, "mount must not activate the default button");
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.picks, [2]);
    assert_eq!(rt.state.submits, 0, "Enter belongs to the focused option");
}

#[test]
fn focused_composer_handoff_and_queued_key_reach_the_new_question() {
    let mut state = Form::default();
    state.composer.focused = true;
    let mut rt = runtime(state);
    assert_eq!(focus(&rt).as_deref(), Some("composer"));
    rt.update(|s, tx| { s.question = true; tx.focus("options"); });
    // A key already queued for the next frame must see the new binding, without a click.
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.picks, [2]);
    assert_eq!(rt.state.submits, 0);
    assert_eq!(focus(&rt).as_deref(), Some("second"));
    assert_eq!(ax_focus(&rt), focus(&rt));
}

#[test]
fn focus_only_update_requests_a_frame_and_does_not_steal_focus_on_refresh() {
    let mut rt = runtime(Form { question: true, ..Form::default() });
    assert!(rt.update_if(|_, tx| { tx.focus("options"); false }));
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("second"));
    key(&mut rt, Key::Up);
    assert_eq!(focus(&rt).as_deref(), Some("first"));
    rt.update(|_, _| {});
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("first"), "the consumed request must not replay");
}

#[test]
fn binding_replacement_resolves_the_new_key_and_never_revives_the_removed_path() {
    let mut rt = runtime(Form { question: true, ..Form::default() });
    rt.update(|_, tx| tx.focus("question-0/options/first"));
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("first"), "establish focus inside the outgoing binding");
    rt.update(|s, tx| { s.binding = 1; tx.focus("question-0/options/first"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("outside"), "normal return-focus survives an invalid explicit target");
    assert!(!rt.elements().iter().any(|e| e.focused && e.path.contains("/question-0/")));
    rt.update(|s, tx| { s.binding = 2; tx.focus("question-2/options"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("second"));
    assert_eq!(ax_focus(&rt), focus(&rt));
    assert!(rt.state.picks.is_empty());
}

#[test]
fn missing_target_is_consumed_before_a_later_mount() {
    let mut rt = runtime(Form::default());
    rt.update(|_, tx| tx.focus("outside"));
    rt.frame(0.0);
    rt.update(|_, tx| tx.focus("late"));
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("outside"));
    rt.update(|s, _| s.late = true);
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("outside"));
}

#[test]
fn ineligible_targets_do_not_move_keyboard_or_accessibility_focus() {
    let mut rt = runtime(Form::default());
    rt.update(|_, tx| tx.focus("outside"));
    rt.frame(0.0);
    for target in ["disabled", "inert", "inert-child", "hidden", "hidden-child", "ax-hidden", "ax-hidden-child", "zero"] {
        rt.update(|_, tx| tx.focus(target));
        rt.frame(0.0);
        assert_eq!(focus(&rt).as_deref(), Some("outside"), "rejected {target}");
        assert_eq!(ax_focus(&rt), focus(&rt));
    }
}

#[test]
fn a_new_modal_rejects_an_outside_request_but_accepts_its_own_control() {
    let mut rt = runtime(Form::default());
    rt.update(|s, tx| { s.modal = true; tx.focus("outside"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("modal-child"));
    assert_eq!(ax_focus(&rt), focus(&rt));
    rt.update(|_, tx| tx.focus("modal"));
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("modal-child"));
    rt.update(|s, tx| { s.modal = false; tx.focus("outside"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("outside"));
}

#[test]
fn invalid_target_allows_a_new_declarative_editor_and_valid_target_overrides_it() {
    let mut rt = runtime(Form { question: true, ..Form::default() });
    rt.update(|s, tx| { s.editor = true; s.custom.focused = true; tx.focus("missing"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("custom"));
    rt.update(|s, tx| { s.composer.focused = true; s.question = false; tx.focus("outside"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("outside"));
    assert!(!rt.state.composer.focused);
    assert_eq!(ax_focus(&rt), focus(&rt));
}

#[test]
fn last_explicit_request_wins_within_and_between_updates() {
    let mut rt = runtime(Form::default());
    rt.update(|_, tx| { tx.focus("outside"); tx.blur(); });
    rt.frame(0.0);
    assert_eq!(focus(&rt), None);
    rt.update(|_, tx| { tx.blur(); tx.focus("outside"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("outside"));
    rt.update(|_, tx| tx.focus("submit"));
    rt.update(|_, tx| tx.blur());
    rt.frame(0.0);
    assert_eq!(focus(&rt), None, "a latched blur still cancels an older pending focus");
    rt.update(|_, tx| tx.blur());
    rt.update(|_, tx| tx.focus("outside"));
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("outside"));
    rt.update(|_, tx| tx.focus("outside"));
    rt.update(|_, tx| tx.focus("submit"));
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("submit"));
    assert_eq!(rt.state.submits, 0, "focus alone is never activation");
}

#[test]
fn separate_handlers_in_one_frame_merge_focus_then_blur_in_order() {
    let mut rt = runtime(Form::default());
    rt.on_key = Some(|_, event, tx| match &event.key {
        Key::Text(text) if text == "f" => { tx.focus("outside"); true }
        Key::Text(text) if text == "b" => { tx.blur(); true }
        _ => false,
    });
    for text in ["f", "b"] {
        rt.key(KeyEvent { key: Key::Text(text.into()), mods: Mods::default() });
    }
    rt.frame(0.0);
    assert_eq!(focus(&rt), None);
    for text in ["b", "f"] {
        rt.key(KeyEvent { key: Key::Text(text.into()), mods: Mods::default() });
    }
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("outside"));
}

#[test]
fn blur_keeps_its_existing_immediate_behavior_and_new_editor_requests_still_run() {
    let mut state = Form::default();
    state.composer.focused = true;
    let mut rt = runtime(state);
    assert!(rt.update_if(|_, tx| { tx.blur(); false }));
    assert!(!rt.state.composer.focused, "blur still latches before a frame");
    rt.frame(0.0);
    assert_eq!(focus(&rt), None);
    assert!(!rt.update_if(|_, tx| { tx.blur(); false }));
    rt.update(|s, tx| { s.question = true; s.editor = true; s.custom.focused = true; tx.blur(); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("custom"), "blur does not suppress a new declarative editor");
}

#[test]
fn custom_editor_composition_is_preserved_by_refresh_and_cleared_by_explicit_handoff() {
    let mut rt = runtime(Form { question: true, editor: true, ..Form::default() });
    rt.update(|_, tx| tx.focus("custom"));
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("custom"));
    rt.ime(Ime::Preedit("ni".into(), Some((2, 2))));
    rt.frame(0.0);
    assert!(rt.state.custom.preedit.is_some());
    rt.update(|_, _| {});
    rt.frame(0.0);
    assert!(rt.state.custom.preedit.is_some());
    assert_eq!(focus(&rt).as_deref(), Some("custom"));
    rt.update(|_, tx| tx.focus_if_unfocused("options"));
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("custom"));
    assert!(rt.state.custom.preedit.is_some(), "conditional focus must not interrupt a live composition");
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.submits, 0, "composition Return cannot activate a submit handler");
    rt.update(|_, tx| tx.focus("options"));
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("second"));
    assert!(!rt.state.custom.focused);
    assert!(rt.state.custom.preedit.is_none(), "the normal input blur path clears preedit");
    assert_eq!(rt.state.custom.text, "", "uncommitted preedit is never an answer");
    assert_eq!(ax_focus(&rt), focus(&rt));
    assert!(rt.state.picks.is_empty());
    assert_eq!(rt.state.submits, 0);
}

#[test]
fn poll_can_focus_a_control_mounted_by_its_update_but_cannot_query_current_focus() {
    let mut rt = runtime(Form::default());
    rt.poll = Some(|s, _, tx| {
        s.poll_focus.push(tx.focused().map(str::to_owned));
        if !s.poll_mount { return false; }
        s.poll_mount = false;
        s.question = true;
        tx.focus("question-0/options");
        true
    });
    rt.state.poll_mount = true;
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("second"));
    assert_eq!(ax_focus(&rt), focus(&rt));
    assert_eq!(rt.state.poll_focus, [None]);
    assert!(rt.state.picks.is_empty());
    rt.update(|_, tx| tx.focus("outside"));
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("outside"));
    assert!(rt.state.poll_focus.iter().all(Option::is_none),
        "Tx::focused is a key-handler snapshot, not a poll focus query");
}

#[test]
fn conditional_poll_mount_focuses_only_without_an_existing_control_and_never_replays() {
    for existing in [false, true] {
        let mut rt = runtime(Form::default());
        if existing {
            rt.update(|_, tx| tx.focus("outside"));
            rt.frame(0.0);
        }
        rt.poll = Some(|s, _, tx| {
            s.poll_focus.push(tx.focused().map(str::to_owned));
            if !s.poll_mount { return false; }
            s.poll_mount = false;
            s.question = true;
            tx.focus_if_unfocused("question-0/options");
            true
        });
        rt.state.poll_mount = true;
        rt.frame(0.0);
        assert_eq!(focus(&rt).as_deref(), Some(if existing { "outside" } else { "second" }));
        assert_eq!(ax_focus(&rt), focus(&rt));
        assert_eq!(rt.state.poll_focus, [None], "poll cannot infer actual focus from Tx::focused");
        assert!(rt.state.picks.is_empty());
        assert_eq!(rt.state.submits, 0);
        rt.update(|_, tx| tx.blur());
        rt.frame(0.0);
        assert_eq!(focus(&rt), None, "ignored and accepted conditional requests are both spent");
    }
}

#[test]
fn conditional_handoff_respects_composer_return_focus_and_last_explicit_request() {
    let mut state = Form::default();
    state.composer.focused = true;
    let mut rt = runtime(state);
    rt.update(|s, tx| { s.question = true; tx.focus_if_unfocused("outside"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("second"), "normal composer return-focus wins before the conditional check");
    rt.update(|_, tx| { tx.focus("outside"); tx.focus_if_unfocused("missing"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("second"), "the later ignored conditional still cancels the earlier target");
    rt.update(|_, tx| tx.focus("outside"));
    rt.update(|_, tx| tx.focus_if_unfocused("missing"));
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("second"), "conditional ordering also spans update transactions");
    rt.update(|_, tx| { tx.focus_if_unfocused("outside"); tx.focus("first"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("first"));
    rt.update(|_, tx| { tx.focus_if_unfocused("outside"); tx.blur(); });
    rt.frame(0.0);
    assert_eq!(focus(&rt), None);
    rt.update(|_, tx| { tx.blur(); tx.focus_if_unfocused("options"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("second"));
    assert!(rt.state.picks.is_empty());
}

#[test]
fn conditional_requests_reject_ineligible_targets_without_suppressing_normal_modal_focus() {
    let mut rt = runtime(Form::default());
    for target in ["missing", "disabled", "inert-child", "hidden-child", "ax-hidden-child", "zero"] {
        rt.update(|_, tx| tx.focus_if_unfocused(target));
        rt.frame(0.0);
        assert_eq!(focus(&rt), None, "rejected {target}");
    }
    rt.update(|s, tx| { s.modal = true; tx.focus_if_unfocused("outside"); });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("modal-child"));
    assert_eq!(ax_focus(&rt), focus(&rt));
}

#[test]
fn conditional_focus_runs_after_a_new_declarative_editor_request() {
    let mut rt = runtime(Form { question: true, ..Form::default() });
    rt.update(|s, tx| {
        s.editor = true;
        s.custom.focused = true;
        tx.focus_if_unfocused("outside");
    });
    rt.frame(0.0);
    assert_eq!(focus(&rt).as_deref(), Some("custom"));
    assert_eq!(ax_focus(&rt), focus(&rt));
    assert!(rt.state.picks.is_empty());
    assert_eq!(rt.state.submits, 0);
}

#[test]
fn conditional_binding_replacement_ignores_removed_focus_and_uses_only_the_new_tree() {
    fn bindings(s: &Form, _: &mut Cx<Form>) -> El {
        col().key(format!("binding-{}", s.binding)).size(200.0, 100.0)
            .child(control("choice").on_press(|s: &mut Form| s.picks.push(7)))
    }
    let mut rt = Runtime::new(Form::default(), bindings, (200.0, 100.0), Env::default());
    rt.frame(0.0);
    rt.update(|_, tx| tx.focus("binding-0/choice"));
    rt.frame(0.0);
    rt.update(|s, tx| { s.binding = 1; tx.focus_if_unfocused("binding-1/choice"); });
    rt.frame(0.0);
    let focused = rt.elements().into_iter().find(|e| e.focused).expect("new binding focus");
    assert!(focused.path.contains("/binding-1/") || focused.path.starts_with("binding-1/"));
    assert!(!focused.path.contains("binding-0"));
    assert_eq!(ax_focus(&rt).as_deref(), Some("choice"));
    assert!(rt.state.picks.is_empty());
    key(&mut rt, Key::Text(" ".into()));
    assert_eq!(rt.state.picks, [7]);
}

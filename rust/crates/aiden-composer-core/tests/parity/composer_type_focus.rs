//! port-of: renderer/lib/composer-type-focus.test.ts

use std::cell::RefCell;

use aiden_composer_core::type_focus::{
    ApprovalFocusContext, EscapeStopContext, TypeFocusContext, TypeFocusDecision, TypeFocusEvent, TypeFocusFacts,
    approval_should_take_focus, composer_insert_text_from_key, decide_composer_type_focus, escape_stops_generation,
};

fn writable() -> TypeFocusFacts {
    TypeFocusFacts { composer_available: true, composer_writable: true, ..TypeFocusFacts::default() }
}

fn event(key: &str) -> TypeFocusEvent {
    TypeFocusEvent { key: key.to_owned(), ..TypeFocusEvent::default() }
}

fn insert(text: &str) -> TypeFocusDecision {
    TypeFocusDecision::FocusAndInsert(text.to_owned())
}

fn key(event: TypeFocusEvent) -> TypeFocusDecision {
    decide_composer_type_focus(&event, &writable())
}

/// ts: printable characters outside another field focus the composer and insert
#[test]
fn printable_characters_outside_another_field_focus_the_composer_and_insert() {
    for text in ["h", "/", " ", "é"] {
        assert_eq!(key(event(text)), insert(text));
    }
}

/// ts: navigation, submit, and modifier chords never steal into the composer
#[test]
fn navigation_submit_and_modifier_chords_never_steal_into_the_composer() {
    for value in ["Enter", "Tab", "Escape", "Backspace", "ArrowDown", "F5", "Dead", "Meta"] {
        assert_eq!(key(event(value)), TypeFocusDecision::Ignore, "{value}");
    }
    assert_eq!(key(TypeFocusEvent { meta_key: true, ..event("k") }), TypeFocusDecision::Ignore);
    assert_eq!(key(TypeFocusEvent { ctrl_key: true, ..event("k") }), TypeFocusDecision::Ignore);
    assert_eq!(key(TypeFocusEvent { alt_key: true, ..event("k") }), TypeFocusDecision::Ignore);
    assert_eq!(key(TypeFocusEvent { default_prevented: true, ..event("k") }), TypeFocusDecision::Ignore);
    assert_eq!(key(TypeFocusEvent { is_composing: true, ..event("k") }), TypeFocusDecision::Ignore);
    assert_eq!(key(TypeFocusEvent { key_code: Some(229), ..event("k") }), TypeFocusDecision::Ignore);
}

/// ts: Space stays with focused buttons while other printable keys still enter the composer
#[test]
fn space_stays_with_focused_buttons_while_other_printable_keys_still_enter_the_composer() {
    let button = TypeFocusFacts { activation_control: true, ..writable() };
    assert_eq!(decide_composer_type_focus(&event(" "), &button), TypeFocusDecision::Ignore);
    assert_eq!(decide_composer_type_focus(&event("a"), &button), insert("a"));
}

/// ts: AltGr printable characters can still type-to-focus
#[test]
fn altgr_printable_characters_can_still_type_to_focus() {
    assert_eq!(key(TypeFocusEvent { ctrl_key: true, alt_key: true, ..event("{") }), insert("{"));
    let mac = TypeFocusFacts { mac_os: true, ..writable() };
    assert_eq!(
        decide_composer_type_focus(
            &TypeFocusEvent { ctrl_key: true, alt_key: true, alt_graph: true, ..event("@") },
            &mac
        ),
        insert("@")
    );
}

/// ts: Control+Option chords on macOS stay with the command system
#[test]
fn control_option_chords_on_macos_stay_with_the_command_system() {
    let mac = TypeFocusFacts { mac_os: true, ..writable() };
    assert_eq!(
        decide_composer_type_focus(&TypeFocusEvent { ctrl_key: true, alt_key: true, ..event("k") }, &mac),
        TypeFocusDecision::Ignore
    );
}

/// ts: type-to-focus stays out of overlays, other editors, and an already focused composer
#[test]
fn type_to_focus_stays_out_of_overlays_other_editors_and_an_already_focused_composer() {
    for facts in [
        TypeFocusFacts { composer_focused: true, ..writable() },
        TypeFocusFacts { editable: true, ..writable() },
        TypeFocusFacts { overlay_open: true, ..writable() },
        TypeFocusFacts { reserved_surface: true, ..writable() },
        TypeFocusFacts { composer_available: false, ..writable() },
    ] {
        assert_eq!(decide_composer_type_focus(&event("a"), &facts), TypeFocusDecision::Ignore);
    }
}

/// ts: a read-only composer still receives focus so the user can see why typing is blocked
#[test]
fn a_read_only_composer_still_receives_focus_so_the_user_can_see_why_typing_is_blocked() {
    let facts = TypeFocusFacts { composer_writable: false, ..writable() };
    assert_eq!(decide_composer_type_focus(&event("a"), &facts), TypeFocusDecision::Focus);
}

/// ts: function keys and empty insert text are rejected
#[test]
fn function_keys_and_empty_insert_text_are_rejected() {
    assert_eq!(composer_insert_text_from_key("F12"), None);
    assert_eq!(composer_insert_text_from_key("Enter"), None);
    assert_eq!(composer_insert_text_from_key("a"), Some("a".to_owned()));
}

/// ts: a new approval takes focus only when the user is not typing or in an overlay
#[test]
fn a_new_approval_takes_focus_only_when_the_user_is_not_typing_or_in_an_overlay() {
    assert!(approval_should_take_focus(ApprovalFocusContext { typing: false, overlay_open: false }));
    assert!(!approval_should_take_focus(ApprovalFocusContext { typing: true, overlay_open: false }));
    assert!(!approval_should_take_focus(ApprovalFocusContext { typing: false, overlay_open: true }));
}

/// ts: Escape stops a running response only from an empty composer
#[test]
fn escape_stops_a_running_response_only_from_an_empty_composer() {
    let running =
        EscapeStopContext { key: "Escape".to_owned(), can_stop: true, draft_empty: true, ..Default::default() };
    assert!(escape_stops_generation(&running));
    assert!(!escape_stops_generation(&EscapeStopContext { draft_empty: false, ..running.clone() }));
    assert!(!escape_stops_generation(&EscapeStopContext { can_stop: false, ..running.clone() }));
    assert!(!escape_stops_generation(&EscapeStopContext { default_prevented: true, ..running.clone() }));
    assert!(!escape_stops_generation(&EscapeStopContext { is_composing: true, ..running.clone() }));
    assert!(!escape_stops_generation(&EscapeStopContext { repeat: true, ..running.clone() }));
    assert!(!escape_stops_generation(&EscapeStopContext { key: "Enter".to_owned(), ..running }));
}

/// Records which page facts were asked for.
struct Watched {
    facts: TypeFocusFacts,
    reads: RefCell<Vec<&'static str>>,
}

impl Watched {
    fn read(&self, name: &'static str, value: bool) -> bool {
        self.reads.borrow_mut().push(name);
        value
    }
}

impl TypeFocusContext for Watched {
    fn composer_focused(&self) -> bool {
        self.read("composerFocused", self.facts.composer_focused)
    }
    fn composer_available(&self) -> bool {
        self.read("composerAvailable", self.facts.composer_available)
    }
    fn composer_writable(&self) -> bool {
        self.read("composerWritable", self.facts.composer_writable)
    }
    fn editable(&self) -> bool {
        self.read("editable", self.facts.editable)
    }
    fn overlay_open(&self) -> bool {
        self.read("overlayOpen", self.facts.overlay_open)
    }
    fn reserved_surface(&self) -> bool {
        self.read("reservedSurface", self.facts.reserved_surface)
    }
    fn composing(&self) -> bool {
        self.read("composing", self.facts.composing)
    }
    fn activation_control(&self) -> bool {
        self.read("activationControl", self.facts.activation_control)
    }
    fn mac_os(&self) -> bool {
        self.read("macOS", self.facts.mac_os)
    }
}

/// ts: keys already settled by the event never run the page checks
#[test]
fn keys_already_settled_by_the_event_never_run_the_page_checks() {
    let context = Watched { facts: writable(), reads: RefCell::new(Vec::new()) };
    for event in [
        TypeFocusEvent { meta_key: true, ..event("k") },
        TypeFocusEvent { ctrl_key: true, ..event("k") },
        TypeFocusEvent { default_prevented: true, ..event("k") },
        event("Enter"),
        event("ArrowDown"),
    ] {
        assert_eq!(decide_composer_type_focus(&event, &context), TypeFocusDecision::Ignore);
    }
    assert!(context.reads.borrow().is_empty(), "{:?}", context.reads.borrow());
    let focused =
        Watched { facts: TypeFocusFacts { composer_focused: true, ..writable() }, reads: RefCell::new(Vec::new()) };
    assert_eq!(decide_composer_type_focus(&event("a"), &focused), TypeFocusDecision::Ignore);
    assert!(!focused.reads.borrow().contains(&"overlayOpen"));
    assert!(!focused.reads.borrow().contains(&"composerAvailable"));
}

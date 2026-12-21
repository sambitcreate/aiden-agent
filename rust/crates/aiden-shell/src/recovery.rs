//! Recovery-first faults (W3-4): one typed vocabulary for "what can I do about this", and the
//! card every fault surface draws it with.
//!
//! A fault that reaches a person always says three things: what went wrong (`cause`), what was kept
//! (`preserved`), and the next step as a button ([`RecoveryAction`]). A [`RecoveryNotice`] cannot be
//! built without all three, so a surface can't show a dead-end banner by leaving one out.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, Icon, Tx, col, icon, row, text};

/// What a person can do about a fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Connect to the other computer again.
    Reconnect,
    /// Run the failed step again.
    Retry,
    /// Prove who this device is again (pair again, sign in again).
    SignIn,
    /// Open Settings on a section, named by its id (`SettingsSection::id()`; this crate does not
    /// depend on `aiden-settings-core`).
    OpenSettings(&'static str),
    /// Start a failed download again. `resumed_bytes` is what is already on disk and will not be
    /// fetched again; `0` when the download starts over.
    RetryDownload { resumed_bytes: u64 },
    /// Copy the fault's technical details.
    CopyDetails,
}

impl RecoveryAction {
    /// Stable id, used for element keys.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Reconnect => "reconnect",
            Self::Retry => "retry",
            Self::SignIn => "sign-in",
            Self::OpenSettings(_) => "open-settings",
            Self::RetryDownload { .. } => "retry-download",
            Self::CopyDetails => "copy-details",
        }
    }

    /// The button's words when the surface has nothing more specific.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Reconnect => "Reconnect".to_owned(),
            Self::Retry => "Try again".to_owned(),
            Self::SignIn => "Sign in again".to_owned(),
            Self::OpenSettings(_) => "Open Settings".to_owned(),
            Self::RetryDownload { resumed_bytes: 0 } => "Download again".to_owned(),
            Self::RetryDownload { resumed_bytes } => format!("Resume from {}", bytes_label(resumed_bytes)),
            Self::CopyDetails => "Copy details".to_owned(),
        }
    }
}

/// `512 KB`, `48.2 MB`, `1.3 GB` (binary units, as the update toast counts its download).
fn bytes_label(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if value >= KB * KB * KB {
        format!("{:.1} GB", value / (KB * KB * KB))
    } else if value >= KB * KB {
        format!("{:.1} MB", value / (KB * KB))
    } else {
        format!("{} KB", (value / KB).ceil() as u64)
    }
}

/// One button on the card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryStep {
    pub action: RecoveryAction,
    pub label: String,
    /// Element key; `None` uses `{card key}-{action id}`.
    pub key: Option<String>,
    /// The step is already running, or cannot run now.
    pub disabled: bool,
}

impl RecoveryStep {
    #[must_use]
    pub fn new(action: RecoveryAction) -> Self {
        Self { action, label: action.label(), key: None, disabled: false }
    }

    /// Words that name the thing acted on ("Reconnect to Studio").
    #[must_use]
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    #[must_use]
    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

/// How much the fault stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoverySeverity {
    /// It may clear by itself (offline). Announced politely.
    Waiting,
    /// It needs the person (re-pair, crash). Announced at once.
    Blocked,
}

/// A fault with its cause, what was kept, and the next step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryNotice {
    pub key: String,
    pub title: String,
    pub cause: String,
    pub preserved: String,
    /// The main step, drawn first.
    pub primary: RecoveryStep,
    pub more: Vec<RecoveryStep>,
    pub severity: RecoverySeverity,
    /// Element key for the `preserved` line, when the surface needs to address it.
    pub preserved_key: Option<String>,
}

impl RecoveryNotice {
    #[must_use]
    pub fn new(
        key: impl Into<String>,
        title: impl Into<String>,
        cause: impl Into<String>,
        preserved: impl Into<String>,
        primary: RecoveryStep,
    ) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
            cause: cause.into(),
            preserved: preserved.into(),
            primary,
            more: Vec::new(),
            severity: RecoverySeverity::Waiting,
            preserved_key: None,
        }
    }

    #[must_use]
    pub fn blocked(mut self) -> Self {
        self.severity = RecoverySeverity::Blocked;
        self
    }

    #[must_use]
    pub fn also(mut self, step: RecoveryStep) -> Self {
        self.more.push(step);
        self
    }

    #[must_use]
    pub fn preserved_key(mut self, key: impl Into<String>) -> Self {
        self.preserved_key = Some(key.into());
        self
    }

    /// Everything Copy details puts on the clipboard.
    #[must_use]
    pub fn details(&self) -> String {
        format!("{}\n{}\n{}", self.title, self.cause, self.preserved)
    }

    fn glyph(&self) -> &'static Icon {
        match (self.severity, self.primary.action) {
            (_, RecoveryAction::SignIn) => &lucide::KEY_ROUND,
            (_, RecoveryAction::Reconnect) => &lucide::CLOUD_OFF,
            _ => &lucide::CIRCLE_ALERT,
        }
    }
}

/// Draws a [`RecoveryNotice`]: a tinted card (no outline) with the title, the cause, what was
/// kept, and one button per step. Blocked faults are an `alert`, the rest a `status`.
pub fn recovery_card<S: 'static>(
    notice: &RecoveryNotice,
    on_action: impl Fn(&mut S, RecoveryAction, &mut Tx) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let (tone, role) = match notice.severity {
        RecoverySeverity::Waiting => (p.status(Tone::Warning), "status"),
        RecoverySeverity::Blocked => (p.status(Tone::Red), "alert"),
    };
    let on_action = Rc::new(on_action);
    let mut actions = row().gap(6.0).items_center().wrap();
    for (index, step) in std::iter::once(&notice.primary).chain(&notice.more).enumerate() {
        let key = step.key.clone().unwrap_or_else(|| format!("{}-{}", notice.key, step.action.id()));
        let on_action = Rc::clone(&on_action);
        let action = step.action;
        actions = actions.child(
            Button::<S>::new(key, step.label.clone())
                .variant(if index == 0 { Variant::Filled } else { Variant::Transparent })
                .size(Size::Small)
                .disabled(step.disabled)
                .on_press(move |s: &mut S, tx: &mut Tx| on_action(s, action, tx))
                .build(p, t),
        );
    }
    let mut kept = text(notice.preserved.clone()).font(t.small).color(p.text2).wrap();
    if let Some(key) = &notice.preserved_key {
        kept = kept.key(key.clone());
    }
    row()
        .key(notice.key.clone())
        .role(role)
        .label(notice.title.clone())
        .w_full()
        .items_start()
        .gap(8.0)
        .radius(RADII.control)
        .fill(tone.surface)
        .px(10.0)
        .py(8.0)
        .child(col().pt(2.0).child(icon(notice.glyph(), 14.0).color(tone.ink).a11y_hidden()))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(text(notice.title.clone()).font(t.small_strong).color(p.text).wrap())
                .child(text(notice.cause.clone()).font(t.small).color(p.text2).wrap())
                .child(kept)
                .child(actions.pt(4.0)),
        )
}

#[cfg(test)]
mod tests {
    use aiden_rune_test::Harness;
    use rune::Cx;

    use super::*;
    use crate::look::Look;

    const ALL: [RecoveryAction; 6] = [
        RecoveryAction::Reconnect,
        RecoveryAction::Retry,
        RecoveryAction::SignIn,
        RecoveryAction::OpenSettings("storage"),
        RecoveryAction::RetryDownload { resumed_bytes: 0 },
        RecoveryAction::CopyDetails,
    ];

    struct Page {
        notice: RecoveryNotice,
        pressed: Vec<RecoveryAction>,
    }

    fn view(page: &Page, _: &mut Cx<Page>) -> El {
        let look = Look::new(false, aiden_ui::platform::Host::MacOs, false, true);
        recovery_card(&page.notice, |s: &mut Page, action, _| s.pressed.push(action), &look.p, &look.t)
    }

    fn mount(notice: RecoveryNotice) -> Harness<Page> {
        Harness::mount(Page { notice, pressed: Vec::new() }, view, (480.0, 320.0), false)
    }

    fn notice(primary: RecoveryStep) -> RecoveryNotice {
        RecoveryNotice::new("fault", "Studio is offline", "It stopped answering.", "Your messages are kept.", primary)
    }

    #[test]
    fn every_action_is_one_press_away_and_reports_itself() {
        for action in ALL {
            let mut h = mount(notice(RecoveryStep::new(action)));
            let button = h.by_role("button", &action.label()).unwrap_or_else(|| panic!("no button for {action:?}"));
            h.click_node(&button);
            assert_eq!(h.state().pressed, [action]);
        }
    }

    #[test]
    fn action_ids_and_default_labels_are_distinct() {
        let ids: std::collections::BTreeSet<_> = ALL.iter().map(|a| a.id()).collect();
        let labels: std::collections::BTreeSet<_> = ALL.iter().map(|a| a.label()).collect();
        assert_eq!((ids.len(), labels.len()), (ALL.len(), ALL.len()));
    }

    #[test]
    fn a_download_says_resume_only_when_bytes_are_kept() {
        let label = |resumed_bytes| RecoveryAction::RetryDownload { resumed_bytes }.label();
        assert_eq!(label(0), "Download again");
        assert_eq!(label(1), "Resume from 1 KB");
        assert_eq!(label(48 * 1024 * 1024 + 210 * 1024), "Resume from 48.2 MB");
        assert_eq!(label(3 * 1024 * 1024 * 1024 / 2), "Resume from 1.5 GB");
    }

    #[test]
    fn the_card_shows_cause_and_what_was_kept_and_announces_by_severity() {
        let h = mount(notice(RecoveryStep::new(RecoveryAction::Reconnect)).preserved_key("kept"));
        assert!(h.by_role("status", "Studio is offline").is_some());
        assert!(h.by_label("It stopped answering.").is_some());
        assert!(h.by_label("Your messages are kept.").is_some());
        assert!(h.elements().iter().any(|e| e.key.as_deref() == Some("kept")));

        let h = mount(notice(RecoveryStep::new(RecoveryAction::SignIn)).blocked());
        assert!(h.by_role("alert", "Studio is offline").is_some());
        assert!(h.by_role("status", "Studio is offline").is_none());
    }

    #[test]
    fn a_running_step_is_inert_and_a_second_step_still_works() {
        let mut h = mount(
            notice(RecoveryStep::new(RecoveryAction::Reconnect).label("Reconnect to Studio").disabled(true))
                .also(RecoveryStep::new(RecoveryAction::CopyDetails).key("copy")),
        );
        let reconnect = h.by_role("button", "Reconnect to Studio").expect("reconnect");
        h.click_node(&reconnect);
        assert!(h.state().pressed.is_empty());
        h.click("copy");
        assert_eq!(h.state().pressed, [RecoveryAction::CopyDetails]);
    }

    #[test]
    fn the_keyboard_reaches_every_step_in_order() {
        let mut h = mount(
            notice(RecoveryStep::new(RecoveryAction::Retry).key("first"))
                .also(RecoveryStep::new(RecoveryAction::CopyDetails).key("second")),
        );
        h.press("Tab");
        h.press("Space");
        h.press("Tab");
        h.press("Space");
        assert_eq!(h.state().pressed, [RecoveryAction::Retry, RecoveryAction::CopyDetails]);
    }

    #[test]
    fn copied_details_carry_all_three_lines() {
        let details = notice(RecoveryStep::new(RecoveryAction::CopyDetails)).details();
        assert_eq!(details, "Studio is offline\nIt stopped answering.\nYour messages are kept.");
    }
}

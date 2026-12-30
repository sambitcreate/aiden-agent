//! Jumping to one setting row: open its tab, open the disclosure that hides it, bring it to the
//! middle of the page and light it for a moment.
//!
//! The light is a wash the shell draws over the row from its laid-out rect, so no page has to
//! know about it. It starts when the row is on screen, which may be a few frames after the jump
//! on a page that is still loading.

use std::borrow::Cow;
use std::time::Duration;

use aiden_settings_core::SettingsSearchEntry;
use aiden_theme::generated::RADII;
use rune::{Anim, Curve, El, Tx, el};

use crate::Look;
use crate::host::SettingsHost;
use crate::shell::PAGE_KEY;

/// How long the row stays fully lit before the light fades.
pub const LIT_MS: i64 = 50;
/// How long the light takes to fade.
pub const FADE_MS: i64 = 1_800;
/// How long a jump waits for a row its page hasn't drawn yet.
pub const ARRIVE_MS: i64 = 5_000;

/// Where the light is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RevealPhase {
    #[default]
    Idle,
    /// Fully lit until `fade_at_ms`.
    Lit { row_key: Cow<'static, str>, fade_at_ms: i64 },
    /// Fading (static under Reduce Motion) until `end_at_ms`.
    Fading { row_key: Cow<'static, str>, end_at_ms: i64 },
}

/// The row being pointed out, one at a time.
#[derive(Clone, Debug, Default)]
pub struct Reveal {
    phase: RevealPhase,
    fallback_key: Option<&'static str>,
    /// Tells one jump's wash from the next, so the same row can light twice.
    serial: u64,
    /// The row is on screen; until then a lit row waits instead of fading unseen.
    arrived: bool,
    /// The jump changed the page, so the scroll lands at once instead of gliding.
    jumped: bool,
}

impl Reveal {
    /// Where the light is.
    pub fn phase(&self) -> &RevealPhase {
        &self.phase
    }

    /// Whether nothing is lit.
    pub fn is_idle(&self) -> bool {
        self.phase == RevealPhase::Idle
    }

    fn row_key(&self) -> Option<&str> {
        match &self.phase {
            RevealPhase::Idle => None,
            RevealPhase::Lit { row_key, .. } | RevealPhase::Fading { row_key, .. } => Some(row_key),
        }
    }

    /// Lights `row_key`, replacing whatever was lit.
    pub fn start(&mut self, row_key: Cow<'static, str>, fallback_key: Option<&'static str>, jumped: bool, now_ms: i64) {
        self.phase = RevealPhase::Lit { row_key, fade_at_ms: now_ms + LIT_MS };
        self.fallback_key = fallback_key;
        self.serial += 1;
        self.arrived = false;
        self.jumped = jumped;
    }

    /// Puts the light out.
    pub fn clear(&mut self) {
        self.phase = RevealPhase::Idle;
    }

    /// The row came on screen: the light runs from now.
    fn arrive(&mut self, now_ms: i64) {
        if let RevealPhase::Lit { fade_at_ms, .. } = &mut self.phase
            && !self.arrived
        {
            *fade_at_ms = now_ms + LIT_MS;
            self.arrived = true;
        }
    }

    /// When the phase next changes by itself.
    fn due_ms(&self) -> Option<i64> {
        match self.phase {
            RevealPhase::Idle => None,
            RevealPhase::Lit { fade_at_ms, .. } if self.arrived => Some(fade_at_ms),
            RevealPhase::Lit { fade_at_ms, .. } => Some(fade_at_ms - LIT_MS + ARRIVE_MS),
            RevealPhase::Fading { end_at_ms, .. } => Some(end_at_ms),
        }
    }

    /// Moves on when the current phase is over. Returns whether it did.
    pub fn advance(&mut self, now_ms: i64) -> bool {
        if self.due_ms().is_none_or(|due| now_ms < due) {
            return false;
        }
        self.phase = match std::mem::take(&mut self.phase) {
            RevealPhase::Lit { row_key, .. } if self.arrived => {
                RevealPhase::Fading { row_key, end_at_ms: now_ms + FADE_MS }
            }
            _ => RevealPhase::Idle,
        };
        true
    }
}

fn schedule(host: &dyn SettingsHost, tx: &mut Tx) {
    if let Some(due) = host.settings_ui().reveal.due_ms() {
        tx.wake_after(Duration::from_millis(u64::try_from(due - host.now_ms()).unwrap_or(0).max(1)));
    }
}

/// Steps the light from the app's poll. Returns whether the view changed.
pub fn poll(host: &mut dyn SettingsHost, tx: &mut Tx) -> bool {
    if host.settings_ui().reveal.is_idle() {
        return false;
    }
    let now = host.now_ms();
    let changed = host.settings_ui_mut().reveal.advance(now);
    schedule(host, tx);
    changed
}

/// Opens `entry`'s tab and disclosure, scrolls its row to the middle and lights it. Settings must
/// be the open route.
pub fn reveal_row<H: SettingsHost + 'static>(host: &mut H, entry: &SettingsSearchEntry, tx: &mut Tx) {
    let jumped = host.settings_ui().section != entry.section;
    crate::shell::enter_section(host, entry.section);
    if let Some(parent) = entry.collapsible_parent {
        open_disclosure(host, parent);
    }
    let now = host.now_ms();
    let ui = host.settings_ui_mut();
    if entry.section == aiden_settings_core::SettingsSection::Shortcut {
        // The page's own search could be hiding the row.
        ui.shortcut_search.clear();
    }
    ui.reveal.start(entry.row_key.clone(), entry.fallback_key, jumped, now);
    tx.announce(format!("{}, {}", entry.title, entry.breadcrumb), rune::LiveRegion::Polite);
    schedule(host, tx);
}

/// Opens the disclosure keyed `key`, whichever feature owns it.
fn open_disclosure<H: SettingsHost>(host: &mut H, key: &str) {
    if let Some(open) = host.page_registry().and_then(|registry| registry.disclosure(key)) {
        return open(host);
    }
    let ui = host.settings_ui_mut();
    match key {
        crate::limits::BUDGETS_KEY => ui.limits.budgets_open = Some(true),
        "subagent-models-roles" => ui.subagents.roles_fold.set_open(true),
        "subagent-models-allowed" => ui.subagents.allowed_fold.set_open(true),
        "subagent-models-advanced" => ui.subagents.advanced_fold.set_open(true),
        crate::subagents_watchdog::GUIDANCE_KEY => ui.subagents.guidance_fold.set_open(true),
        crate::approvals::ADVANCED_GROUP_KEY => ui.approval_rules.advanced_fold.set_open(true),
        "approval-rules-trust-links" => ui.approval_rules.trust_links_fold.set_open(true),
        // One fold holds every group while no rule stands; another holds the empty ones after.
        "approval-rules-empty-fold" => {
            ui.approval_rules.empty_rules_fold.set_open(true);
            ui.approval_rules.other_groups_fold.set_open(true);
        }
        "remote-computer-disclosure" => ui.remote.computer_disclosure_open = true,
        "remote-connection-disclosure" => ui.remote.connection_disclosure.set_open(true),
        "remote-workspace-disclosure" => ui.remote.workspace_disclosure_open = true,
        _ => ui.folds.open(key),
    }
}

/// The wash's key for the current jump.
pub fn wash_key(host: &dyn SettingsHost) -> String {
    format!("settings-reveal-{}", host.settings_ui().reveal.serial)
}

/// The light over the row, for the page column ([`PAGE_KEY`]) to draw last; empty when idle or
/// while the row isn't laid out yet.
pub(crate) fn light<H: SettingsHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    let reveal = &host.settings_ui().reveal;
    let Some(row_key) = reveal.row_key() else { return Vec::new() };
    let laid_out = |key: &str| rune::memo::layout(key).filter(|rect| rect[2] > 0.0 && rect[3] > 0.0);
    let Some(page) = laid_out(PAGE_KEY) else { return Vec::new() };
    let row = laid_out(row_key).map(|rect| (row_key, rect));
    let Some((key, rect)) = row.or_else(|| reveal.fallback_key.and_then(|key| laid_out(key).map(|rect| (key, rect))))
    else {
        return Vec::new();
    };
    let (x, y) = (rect[0] - page[0], rect[1] - page[1]);
    let fading = matches!(reveal.phase, RevealPhase::Fading { .. });
    let wash = el()
        .key(wash_key(host))
        .absolute(x, y)
        .size(rect[2], rect[3])
        .radius(RADII.control)
        .fill(look.p.list_selection)
        .opacity(if fading && !look.m.reduced { 0.0 } else { 1.0 })
        .opacity_motion(Anim::new(Curve::tween(FADE_MS as f32 / 1_000.0, aiden_ui::motion::STANDARD)))
        .inert()
        .a11y_hidden()
        .on_mount(|s: &mut H, tx: &mut Tx| {
            let now = s.now_ms();
            s.settings_ui_mut().reveal.arrive(now);
            schedule(s, tx);
        });
    // A page that finishes loading can push the row away; a new spot is a new marker, so the row
    // is brought back.
    let (target, instant) = (key.to_owned(), look.m.reduced || reveal.jumped);
    let marker = el()
        .key(format!("{}-at-{key}-{}", wash_key(host), y.round()))
        .absolute(x, y)
        .size(0.0, 0.0)
        .a11y_hidden()
        .on_mount(move |_: &mut H, tx: &mut Tx| {
            aiden_ui::scroll_into_view::glide_into_view(tx, &target, instant);
        });
    vec![wash, marker]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started() -> Reveal {
        let mut reveal = Reveal::default();
        reveal.start("row".into(), None, true, 1_000);
        reveal
    }

    #[test]
    fn a_row_on_screen_is_lit_then_fades_then_goes_out() {
        let mut reveal = started();
        reveal.arrive(1_000);
        assert_eq!(*reveal.phase(), RevealPhase::Lit { row_key: "row".into(), fade_at_ms: 1_050 });
        assert!(!reveal.advance(1_049));
        assert!(reveal.advance(1_050));
        assert_eq!(*reveal.phase(), RevealPhase::Fading { row_key: "row".into(), end_at_ms: 2_850 });
        assert!(!reveal.advance(2_849));
        assert!(reveal.advance(2_850));
        assert!(reveal.is_idle());
        assert!(!reveal.advance(9_000));
    }

    #[test]
    fn a_row_that_loads_late_still_gets_its_full_light() {
        let mut reveal = started();
        assert!(!reveal.advance(3_000), "nothing to fade before the row shows");
        reveal.arrive(3_000);
        assert_eq!(*reveal.phase(), RevealPhase::Lit { row_key: "row".into(), fade_at_ms: 3_050 });
        reveal.arrive(3_040);
        assert_eq!(*reveal.phase(), RevealPhase::Lit { row_key: "row".into(), fade_at_ms: 3_050 });
    }

    #[test]
    fn a_row_that_never_shows_is_given_up_on() {
        let mut reveal = started();
        assert!(!reveal.advance(1_000 + ARRIVE_MS - 1));
        assert!(reveal.advance(1_000 + ARRIVE_MS));
        assert!(reveal.is_idle());
        reveal.arrive(9_000);
        assert!(reveal.is_idle(), "a late row must not light by surprise");
    }
}

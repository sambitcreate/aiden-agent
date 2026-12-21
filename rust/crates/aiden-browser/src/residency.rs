//! How much of a browser tab stays in memory while nobody looks at it (ported from opencode-rune,
//! MIT). A tab moves down one step at a time:
//!
//! `Active` → `Hidden` (after [`DROP_SNAPSHOT_AFTER`] its last painted frame goes) → `Frozen`
//! (after [`FREEZE_AFTER`]: Chromium runs none of its script, everything in memory stays) →
//! `Hibernated` (after [`HIBERNATE_AFTER`]: its page is closed; the tab keeps its address, title
//! and place, and opens the address again when it is next wanted).
//!
//! This is the decision alone: time and facts in, the next step out. The browser service gathers
//! the facts and carries the steps out (`engine/tab_residency.rs`). Freezing loses nothing, so only
//! work in progress stops it. Closing a page can lose something, so anything that might matter
//! stops that, and so does not knowing: the tab then stays frozen.

use std::time::Duration;

/// How long a hidden tab keeps its last painted frame.
pub const DROP_SNAPSHOT_AFTER: Duration = Duration::from_secs(60);
/// How long a hidden tab with nothing going on keeps running.
pub const FREEZE_AFTER: Duration = Duration::from_secs(120);
/// How long a tab with nothing going on keeps its page.
pub const HIBERNATE_AFTER: Duration = Duration::from_secs(15 * 60);

/// Something that keeps a tab where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResidencyBlocker {
    /// The page is loading, or a navigation waits to start.
    Loading,
    /// The page made a sound since it loaded.
    Audio,
    /// The page is a sign-in, or waits for one it opened.
    SignIn,
    /// Element Grab or an annotation is at work on the page.
    PageTool,
    /// A live frame of a design canvas.
    DesignCanvas,
    /// A person holds the tab, or it guards what they typed there from a Bot.
    CredentialHold,
    /// A download from this page is running.
    Download,
    /// The page is being recorded.
    Recording,
    /// An agent is working in the page.
    AgentWork,
    /// The page crashed: its recovery comes first.
    Crashed,
    /// The page's developer tools are open.
    DevTools,
    /// The page is on screen after all.
    Visible,
    /// Closing it could end the private session.
    Private,
    /// A Bot's own tab: its page remembers which fields held credentials.
    BotTab,
    /// Somebody typed into the page and has not left it since.
    TypedText,
    /// There is no address to come back to.
    NoAddress,
    /// The engine did not say, or named something this version does not know.
    Unknown,
}

impl ResidencyBlocker {
    /// Whether it also keeps the page running. The rest only keep it open.
    pub fn stops_freezing(self) -> bool {
        !matches!(self, Self::Private | Self::BotTab | Self::TypedText | Self::NoAddress | Self::Unknown)
    }

    /// A reason the engine gave for refusing a step.
    pub fn from_engine(name: &str) -> Self {
        match name {
            "visible" => Self::Visible,
            "loading" => Self::Loading,
            "crashed" => Self::Crashed,
            "audio" => Self::Audio,
            "download" => Self::Download,
            "recording" => Self::Recording,
            "dev_tools" => Self::DevTools,
            "typed_text" => Self::TypedText,
            "design_canvas" => Self::DesignCanvas,
            _ => Self::Unknown,
        }
    }
}

/// Something to do to a tab's page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResidencyStep {
    /// Forget its last painted frame.
    DropSnapshot,
    /// Stop its script.
    Freeze,
    /// Let it run again.
    Thaw,
    /// Close it, keeping the tab.
    Hibernate,
    /// Open a hibernated tab's address again.
    Wake,
}

/// Where a tab is. Times are the monotonic clock's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabResidency {
    /// On screen, or an operation holds it awake.
    #[default]
    Active,
    /// Running, not shown.
    Hidden {
        /// When it was hidden.
        since: Duration,
        /// Since when nothing has been going on in it.
        idle_since: Duration,
        /// Its last painted frame is still kept.
        painted: bool,
    },
    /// Its script is stopped.
    Frozen {
        /// Since when nothing has been going on in it.
        idle_since: Duration,
    },
    /// Its page is closed.
    Hibernated {
        /// The last try to open it again failed. It waits for the person to ask again.
        failed: bool,
    },
}

impl TabResidency {
    /// Whether the tab has no page at the moment.
    pub fn is_hibernated(self) -> bool {
        matches!(self, Self::Hibernated { .. })
    }

    /// The next step for the tab at `now`, moving along where no engine is needed. `Freeze`,
    /// `Hibernate` and `Wake` are proposals: the state follows with [`Self::done`] or
    /// [`Self::refused`] once the engine answered.
    pub fn step(&mut self, now: Duration, awake: bool, blockers: &[ResidencyBlocker]) -> Option<ResidencyStep> {
        let busy = blockers.iter().any(|blocker| blocker.stops_freezing());
        match self {
            Self::Hibernated { failed } => {
                if !awake {
                    *failed = false;
                }
                (awake && !*failed).then_some(ResidencyStep::Wake)
            }
            Self::Frozen { .. } if awake => {
                *self = Self::Active;
                Some(ResidencyStep::Thaw)
            }
            _ if awake => {
                *self = Self::Active;
                None
            }
            Self::Active => {
                *self = Self::Hidden { since: now, idle_since: now, painted: true };
                None
            }
            Self::Hidden { idle_since, .. } if busy => {
                *idle_since = now;
                None
            }
            Self::Hidden { since, painted, .. } if *painted && now.saturating_sub(*since) >= DROP_SNAPSHOT_AFTER => {
                *painted = false;
                Some(ResidencyStep::DropSnapshot)
            }
            Self::Hidden { idle_since, .. } => {
                (now.saturating_sub(*idle_since) >= FREEZE_AFTER).then_some(ResidencyStep::Freeze)
            }
            Self::Frozen { .. } if busy => {
                *self = Self::Hidden { since: now, idle_since: now, painted: false };
                Some(ResidencyStep::Thaw)
            }
            Self::Frozen { idle_since } => (blockers.is_empty() && now.saturating_sub(*idle_since) >= HIBERNATE_AFTER)
                .then_some(ResidencyStep::Hibernate),
        }
    }

    /// The engine carried `step` out.
    pub fn done(&mut self, step: ResidencyStep) {
        *self = match (step, *self) {
            (ResidencyStep::Freeze, Self::Hidden { idle_since, .. }) => Self::Frozen { idle_since },
            (ResidencyStep::Hibernate, _) => Self::Hibernated { failed: false },
            (ResidencyStep::Wake, _) => Self::Active,
            (_, state) => state,
        };
    }

    /// The engine refused `step` or failed at it: the tab stays, and its idle time starts over.
    pub fn refused(&mut self, step: ResidencyStep, now: Duration) {
        match self {
            Self::Hidden { idle_since, .. } | Self::Frozen { idle_since } => *idle_since = now,
            Self::Hibernated { failed } => *failed = step == ResidencyStep::Wake,
            Self::Active => {}
        }
    }

    /// How long until [`Self::step`] may have something to say, if nothing else changes.
    pub fn next_step_in(self, now: Duration) -> Option<Duration> {
        let left = |since: Duration, after: Duration| (since + after).saturating_sub(now);
        match self {
            Self::Active | Self::Hibernated { .. } => None,
            Self::Hidden { since, painted: true, .. } => Some(left(since, DROP_SNAPSHOT_AFTER)),
            Self::Hidden { idle_since, .. } => Some(left(idle_since, FREEZE_AFTER)),
            Self::Frozen { idle_since } => Some(left(idle_since, HIBERNATE_AFTER)),
        }
    }
}

/// Whether `url` looks like a step of a sign-in: closing or stopping that page would lose the
/// attempt. It errs on the side of yes.
pub fn is_sign_in_url(url: &str) -> bool {
    let Ok(url) = url::Url::parse(url) else { return false };
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let first_label = host.split('.').next().unwrap_or_default();
    if matches!(first_label, "accounts" | "account" | "login" | "signin" | "auth" | "sso" | "idp" | "appleid" | "id") {
        return true;
    }
    let steps = [
        "oauth",
        "oauth2",
        "authorize",
        "authorise",
        "auth",
        "login",
        "logon",
        "signin",
        "sign-in",
        "sign_in",
        "sso",
        "saml",
        "saml2",
        "openid",
        "openid-connect",
        "2fa",
        "mfa",
        "otp",
        "callback",
    ];
    if url.path_segments().is_some_and(|mut path| {
        path.any(|part| {
            let part = part.to_ascii_lowercase();
            steps.contains(&part.split('.').next().unwrap_or_default())
        })
    }) {
        return true;
    }
    url.query_pairs().any(|(name, _)| {
        ["client_id", "redirect_uri", "response_type", "code_challenge", "samlrequest", "samlresponse", "relaystate"]
            .contains(&name.to_ascii_lowercase().as_str())
    })
}

#[cfg(test)]
mod tests {
    use aiden_core::{Clock as _, FakeClock};

    use super::*;

    const ALL: [ResidencyBlocker; 17] = [
        ResidencyBlocker::Loading,
        ResidencyBlocker::Audio,
        ResidencyBlocker::SignIn,
        ResidencyBlocker::PageTool,
        ResidencyBlocker::DesignCanvas,
        ResidencyBlocker::CredentialHold,
        ResidencyBlocker::Download,
        ResidencyBlocker::Recording,
        ResidencyBlocker::AgentWork,
        ResidencyBlocker::Crashed,
        ResidencyBlocker::DevTools,
        ResidencyBlocker::Visible,
        ResidencyBlocker::Private,
        ResidencyBlocker::BotTab,
        ResidencyBlocker::TypedText,
        ResidencyBlocker::NoAddress,
        ResidencyBlocker::Unknown,
    ];

    /// One tab under a clock, with an engine that carries out every step.
    struct Tab {
        clock: FakeClock,
        state: TabResidency,
    }

    impl Tab {
        fn hidden() -> Self {
            let mut tab = Self { clock: FakeClock::new(0), state: TabResidency::Active };
            assert_eq!(tab.look(false, &[]), None);
            tab
        }

        fn frozen() -> Self {
            let mut tab = Self::hidden();
            assert_eq!(tab.after(60, &[]), Some(ResidencyStep::DropSnapshot));
            assert_eq!(tab.after(60, &[]), Some(ResidencyStep::Freeze));
            tab
        }

        fn look(&mut self, awake: bool, blockers: &[ResidencyBlocker]) -> Option<ResidencyStep> {
            let step = self.state.step(self.clock.monotonic(), awake, blockers);
            if let Some(step) = step {
                self.state.done(step);
            }
            step
        }

        fn after(&mut self, seconds: u64, blockers: &[ResidencyBlocker]) -> Option<ResidencyStep> {
            self.clock.advance(seconds * 1000);
            self.look(false, blockers)
        }
    }

    #[test]
    fn an_idle_tab_drops_its_frame_then_freezes_then_hibernates() {
        let mut tab = Tab::hidden();
        assert_eq!(tab.after(59, &[]), None);
        assert_eq!(tab.after(1, &[]), Some(ResidencyStep::DropSnapshot));
        assert_eq!(tab.after(59, &[]), None);
        assert_eq!(tab.after(1, &[]), Some(ResidencyStep::Freeze));
        assert!(matches!(tab.state, TabResidency::Frozen { .. }));
        assert_eq!(tab.after(15 * 60 - 121, &[]), None);
        assert_eq!(tab.after(1, &[]), Some(ResidencyStep::Hibernate));
        assert!(tab.state.is_hibernated());
        assert_eq!(tab.after(60 * 60, &[]), None);
    }

    #[test]
    fn a_long_pause_still_takes_one_step_at_a_time() {
        let mut tab = Tab::hidden();
        assert_eq!(tab.after(24 * 60 * 60, &[]), Some(ResidencyStep::DropSnapshot));
        assert_eq!(tab.look(false, &[]), Some(ResidencyStep::Freeze));
        assert_eq!(tab.look(false, &[]), Some(ResidencyStep::Hibernate));
    }

    #[test]
    fn showing_a_tab_brings_it_back_from_every_state() {
        let mut hidden = Tab::hidden();
        hidden.after(119, &[]);
        assert_eq!(hidden.look(true, &[]), None);
        assert_eq!(hidden.state, TabResidency::Active);
        // Its time starts over.
        hidden.look(false, &[]);
        assert_eq!(hidden.after(59, &[]), None);

        let mut frozen = Tab::frozen();
        assert_eq!(frozen.look(true, &[]), Some(ResidencyStep::Thaw));
        assert_eq!(frozen.state, TabResidency::Active);

        let mut hibernated = Tab::frozen();
        hibernated.after(15 * 60, &[]);
        assert_eq!(hibernated.look(true, &[]), Some(ResidencyStep::Wake));
        assert_eq!(hibernated.state, TabResidency::Active);
    }

    #[test]
    fn work_in_progress_keeps_a_tab_running_and_its_idle_time_starts_after_it() {
        for blocker in ALL.into_iter().filter(|b| b.stops_freezing()) {
            let mut tab = Tab::hidden();
            for _ in 0..40 {
                assert_eq!(tab.after(60, &[blocker]), None, "{blocker:?}");
            }
            assert!(matches!(tab.state, TabResidency::Hidden { painted: true, .. }), "{blocker:?}");
            assert_eq!(tab.after(60, &[]), Some(ResidencyStep::DropSnapshot), "{blocker:?}");
            assert_eq!(tab.after(59, &[]), None, "{blocker:?}");
            assert_eq!(tab.after(1, &[]), Some(ResidencyStep::Freeze), "{blocker:?}");
        }
    }

    #[test]
    fn work_that_starts_on_a_frozen_tab_sets_it_running() {
        for blocker in ALL.into_iter().filter(|b| b.stops_freezing()) {
            let mut tab = Tab::frozen();
            assert_eq!(tab.after(1, &[blocker]), Some(ResidencyStep::Thaw), "{blocker:?}");
            assert_eq!(tab.after(119, &[]), None, "{blocker:?}");
            assert_eq!(tab.after(1, &[]), Some(ResidencyStep::Freeze), "{blocker:?}");
        }
    }

    #[test]
    fn what_closing_could_lose_leaves_the_tab_frozen() {
        for blocker in ALL.into_iter().filter(|b| !b.stops_freezing()) {
            let mut tab = Tab::hidden();
            assert_eq!(tab.after(60, &[blocker]), Some(ResidencyStep::DropSnapshot), "{blocker:?}");
            assert_eq!(tab.after(60, &[blocker]), Some(ResidencyStep::Freeze), "{blocker:?}");
            for _ in 0..60 {
                assert_eq!(tab.after(60, &[blocker]), None, "{blocker:?}");
            }
            assert!(matches!(tab.state, TabResidency::Frozen { .. }), "{blocker:?}");
            assert_eq!(tab.after(0, &[]), Some(ResidencyStep::Hibernate), "{blocker:?}");
        }
    }

    #[test]
    fn a_refused_step_is_not_tried_again_right_away() {
        let mut tab = Tab::hidden();
        tab.after(60, &[]);
        tab.clock.advance(60_000);
        let now = tab.clock.monotonic();
        assert_eq!(tab.state.step(now, false, &[]), Some(ResidencyStep::Freeze));
        tab.state.refused(ResidencyStep::Freeze, now);
        assert_eq!(tab.after(119, &[]), None);
        assert_eq!(tab.after(1, &[]), Some(ResidencyStep::Freeze));

        tab.clock.advance(15 * 60_000);
        let now = tab.clock.monotonic();
        assert_eq!(tab.state.step(now, false, &[]), Some(ResidencyStep::Hibernate));
        tab.state.refused(ResidencyStep::Hibernate, now);
        assert_eq!(tab.after(15 * 60 - 1, &[]), None);
        assert!(matches!(tab.state, TabResidency::Frozen { .. }));
        assert_eq!(tab.after(1, &[]), Some(ResidencyStep::Hibernate));
    }

    #[test]
    fn a_page_that_does_not_come_back_waits_until_it_is_shown_again() {
        let mut state = TabResidency::Hibernated { failed: false };
        let now = Duration::from_secs(1);
        assert_eq!(state.step(now, true, &[]), Some(ResidencyStep::Wake));
        state.refused(ResidencyStep::Wake, now);
        assert_eq!(state.step(now, true, &[]), None);
        assert_eq!(state.step(now, false, &[]), None);
        assert_eq!(state.step(now, true, &[]), Some(ResidencyStep::Wake));
    }

    #[test]
    fn the_next_step_is_due_when_the_state_says_so() {
        let mut tab = Tab::hidden();
        for step in [ResidencyStep::DropSnapshot, ResidencyStep::Freeze, ResidencyStep::Hibernate] {
            let wait = tab.state.next_step_in(tab.clock.monotonic()).unwrap();
            assert_eq!(tab.after(wait.as_secs() - 1, &[]), None);
            assert_eq!(tab.after(1, &[]), Some(step));
        }
        assert_eq!(tab.state.next_step_in(tab.clock.monotonic()), None);
        assert_eq!(TabResidency::Active.next_step_in(Duration::ZERO), None);
    }

    #[test]
    fn an_engine_reason_nobody_knows_counts_as_not_knowing() {
        assert_eq!(ResidencyBlocker::from_engine("audio"), ResidencyBlocker::Audio);
        assert_eq!(ResidencyBlocker::from_engine("holograms"), ResidencyBlocker::Unknown);
        assert!(!ResidencyBlocker::Unknown.stops_freezing());
    }

    #[test]
    fn sign_in_pages_are_recognised() {
        for url in [
            "https://accounts.google.com/v3/signin/identifier",
            "https://login.microsoftonline.com/common",
            "https://github.com/login/oauth/authorize?client_id=1",
            "https://example.com/sso/start",
            "https://idp.example.com/",
            "https://example.com/x?SAMLRequest=abc",
            "https://app.example.com/auth/callback?code=1",
            "https://example.com/login.php",
        ] {
            assert!(is_sign_in_url(url), "{url}");
        }
        for url in [
            "https://example.com/",
            "https://example.com/authors/login-history-of-unix",
            "https://news.example.com/?id=3",
            "about:blank",
            "",
        ] {
            assert!(!is_sign_in_url(url), "{url}");
        }
    }
}

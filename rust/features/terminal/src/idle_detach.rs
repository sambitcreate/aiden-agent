//! Which terminal tabs keep their drawn rows. The tabs on screen and the last few used are kept,
//! so switching back to one is instant; any other tab hidden for a while is detached: its built
//! rows and spare buffers go, and its shell, screen and scrollback stay.

use std::collections::HashMap;

use crate::grid::GridRowCache;

/// Hidden tabs that are never detached, the most recently shown first.
pub const KEPT_HIDDEN_TABS: usize = 4;
/// How long any other tab stays hidden before it is detached.
pub const IDLE_DETACH_MS: i64 = 90_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Residency {
    Visible,
    Hidden { since_ms: i64 },
    Detached,
}

/// Every open tab, the most recently shown first.
#[derive(Clone, Debug, Default)]
pub struct IdleDetach {
    tabs: Vec<(usize, Residency)>,
}

impl IdleDetach {
    /// Takes the open tabs as `(id, visible)` and returns the ones to detach now, once each.
    pub fn update(&mut self, open: impl Iterator<Item = (usize, bool)> + Clone, now_ms: i64) -> Vec<usize> {
        self.tabs.retain(|(id, _)| open.clone().any(|(other, _)| other == *id));
        for (id, visible) in open {
            let at = self.tabs.iter().position(|(other, _)| *other == id);
            let old = at.and_then(|at| self.tabs.get(at)).map(|(_, state)| *state);
            let state = match old {
                _ if visible => Residency::Visible,
                Some(Residency::Visible) | None => Residency::Hidden { since_ms: now_ms },
                Some(hidden) => hidden,
            };
            if old == Some(state) {
                continue;
            }
            // Shown or just hidden: the most recently used tab.
            if let Some(at) = at {
                self.tabs.remove(at);
            }
            self.tabs.insert(0, (id, state));
        }
        let mut detached = Vec::new();
        for (id, state) in self.cold_tabs() {
            if let Residency::Hidden { since_ms } = *state
                && now_ms - since_ms >= IDLE_DETACH_MS
            {
                *state = Residency::Detached;
                detached.push(*id);
            }
        }
        detached
    }

    /// Milliseconds until the next tab is to be detached, if one is waiting.
    pub fn wake_in_ms(&self, now_ms: i64) -> Option<i64> {
        let hidden = self.tabs.iter().filter(|(_, state)| *state != Residency::Visible);
        let due = hidden.skip(KEPT_HIDDEN_TABS).filter_map(|(_, state)| match state {
            Residency::Hidden { since_ms } => Some((since_ms + IDLE_DETACH_MS - now_ms).max(0)),
            Residency::Visible | Residency::Detached => None,
        });
        due.min()
    }

    fn cold_tabs(&mut self) -> impl Iterator<Item = &mut (usize, Residency)> {
        self.tabs.iter_mut().filter(|(_, state)| *state != Residency::Visible).skip(KEPT_HIDDEN_TABS)
    }
}

/// The built rows of every tab, dropped for tabs [`IdleDetach`] detaches.
#[derive(Debug, Default)]
pub struct TabRowCaches {
    rows: HashMap<usize, GridRowCache>,
    idle: IdleDetach,
}

impl TabRowCaches {
    /// The rows last built for `tab`.
    pub fn tab(&mut self, tab: usize) -> &mut GridRowCache {
        self.rows.entry(tab).or_default()
    }

    /// Drops the rows of closed and detached tabs. Returns the tabs detached now, whose screens
    /// may give back spare memory too.
    pub fn sweep(&mut self, open: impl Iterator<Item = (usize, bool)> + Clone, now_ms: i64) -> Vec<usize> {
        self.rows.retain(|id, _| open.clone().any(|(tab, _)| tab == *id));
        let detached = self.idle.update(open, now_ms);
        self.rows.retain(|id, _| !detached.contains(id));
        detached
    }

    /// Milliseconds until [`Self::sweep`] has a tab to detach, if one is waiting.
    pub fn wake_in_ms(&self, now_ms: i64) -> Option<i64> {
        self.idle.wake_in_ms(now_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shows `tab` alone out of `open` tabs.
    fn show(idle: &mut IdleDetach, open: usize, tab: usize, now_ms: i64) -> Vec<usize> {
        idle.update((1..=open).map(|id| (id, id == tab)), now_ms)
    }

    /// rust-only: the shown tab and the four before it stay; older ones go after 90 s hidden.
    #[test]
    fn only_tabs_beyond_the_four_most_recent_are_detached() {
        let mut idle = IdleDetach::default();
        for tab in 1..=7 {
            assert!(show(&mut idle, tab, tab, tab as i64 * 1_000).is_empty());
        }
        // Tab 1 was hidden at 2 s, tab 2 at 3 s; 3 to 6 are the four most recent.
        assert_eq!(idle.wake_in_ms(10_000), Some(82_000));
        assert!(show(&mut idle, 7, 7, 91_999).is_empty());
        assert_eq!(show(&mut idle, 7, 7, 92_000), [1]);
        assert_eq!(idle.wake_in_ms(92_000), Some(1_000));
        assert_eq!(show(&mut idle, 7, 7, 1_000_000), [2]);
        assert_eq!(idle.wake_in_ms(1_000_000), None);
        assert!(show(&mut idle, 7, 7, 2_000_000).is_empty(), "each is detached once");
    }

    /// rust-only: showing a detached tab makes it the most recent one again, and the tab it
    /// pushes out of the four goes if it was hidden for 90 s.
    #[test]
    fn a_shown_tab_is_kept_again() {
        let mut idle = IdleDetach::default();
        for tab in 1..=6 {
            show(&mut idle, 6, tab, 0);
        }
        assert_eq!(show(&mut idle, 6, 6, 90_000), [1]);
        assert_eq!(show(&mut idle, 6, 1, 100_000), [2], "2 is now the fifth hidden tab, hidden since 0");
        assert!(show(&mut idle, 6, 6, 200_000).is_empty(), "1 is among the four most recent");
        assert!(idle.update([(6, true), (1, false)].into_iter(), 900_000).is_empty(), "closed tabs are forgotten");
    }

    /// rust-only: a closed drawer hides every tab; its most recent four still stay.
    #[test]
    fn a_closed_drawer_detaches_all_but_four() {
        let mut idle = IdleDetach::default();
        for tab in 1..=6 {
            show(&mut idle, 6, tab, 0);
        }
        assert!(show(&mut idle, 6, 0, 10_000).is_empty());
        assert_eq!(show(&mut idle, 6, 0, 500_000), [2, 1]);
    }
}

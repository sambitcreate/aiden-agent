//! 3-tier memory reclaim state machine (`W4-4`): `Active` (30 s) -> `Maintenance` (5 min) ->
//! `FullRest` (10 s zero-redraw).
//!
//! Coordinates cache/database/allocator reclamation (`PalCache`, `aiden-memory` SQLite
//! `PRAGMA shrink_memory`, image cache hooks, and Linux allocator purge) without ever marking
//! the Rune view dirty or scheduling repeated wakes once `FullRest` has settled.

pub mod linux_alloc;

use std::cell::Cell;
use std::time::Duration;

use rune::{Runtime, Tx};

use crate::app::App;

/// Tier 1 (`Active`): periodic light trim cadence while the app is active (30 s).
pub const ACTIVE_RECLAIM_INTERVAL_MS: i64 = 30_000;
/// Tier 2 (`Maintenance`): deeper periodic trim cadence (5 min).
pub const MAINTENANCE_RECLAIM_INTERVAL_MS: i64 = 300_000;
/// Tier 3 (`FullRest`): quiet zero-redraw threshold before full rest reclaim (10 s).
pub const FULL_REST_QUIET_MS: i64 = 10_000;

/// Reclaim tier fired by [`MemoryReclaimMachine::step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReclaimTier {
    /// 30 s active light trim (image budget pressure only).
    Active,
    /// 5 min maintenance trim (images + `PalCache` + SQLite `PRAGMA shrink_memory` + Linux purge).
    Maintenance,
    /// 10 s zero-redraw full rest trim (runs once per quiet episode; zero wakes thereafter).
    FullRest,
}

/// Snapshot of runtime signals fed into [`MemoryReclaimMachine::step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReclaimInput {
    pub now_ms: i64,
    pub window_visible: bool,
    pub active_turn: bool,
}

/// Pure reclaim decision returned by [`MemoryReclaimMachine::step`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReclaimAction {
    pub tier: Option<ReclaimTier>,
    pub trim_images: bool,
    pub trim_pal_cache: bool,
    pub shrink_sqlite: bool,
    pub purge_linux_allocator: bool,
    /// Delay until the next reclaim tier becomes eligible, or `None` when settled at `FullRest`.
    pub next_wake_ms: Option<u64>,
}

/// Pure 3-tier reclaim state machine stored on `WindowState` (0 new fields on `struct App`).
#[derive(Debug, Clone)]
pub struct MemoryReclaimMachine {
    /// Last frame-drawn timestamp (uses interior `Cell` so `on_frame_drawn(&Runtime<App>)`
    /// records redraws with zero state mutation or dirtying).
    last_frame_ms: Cell<i64>,
    last_activity_ms: i64,
    last_active_reclaim_ms: i64,
    last_maintenance_reclaim_ms: i64,
    full_rest_done_anchor_ms: Option<i64>,
    window_visible: bool,
    initialized: bool,
    pub active_runs: u64,
    pub maintenance_runs: u64,
    pub full_rest_runs: u64,
}

impl Default for MemoryReclaimMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryReclaimMachine {
    /// Creates an uninitialized machine; the first [`Self::step`] or [`Self::record_frame`]
    /// anchors clocks to the app's injected `Clock` (never wall clock).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            last_frame_ms: Cell::new(0),
            last_activity_ms: 0,
            last_active_reclaim_ms: 0,
            last_maintenance_reclaim_ms: 0,
            full_rest_done_anchor_ms: None,
            window_visible: true,
            initialized: false,
            active_runs: 0,
            maintenance_runs: 0,
            full_rest_runs: 0,
        }
    }

    fn ensure_initialized(&mut self, now_ms: i64) {
        if !self.initialized {
            self.initialized = true;
            if self.last_frame_ms.get() == 0 {
                self.last_frame_ms.set(now_ms);
            }
            self.last_activity_ms = now_ms;
            self.last_active_reclaim_ms = now_ms;
            self.last_maintenance_reclaim_ms = now_ms;
        }
    }

    /// Records a drawn frame without marking the app dirty.
    pub fn record_frame(&self, now_ms: i64) {
        if now_ms > self.last_frame_ms.get() {
            self.last_frame_ms.set(now_ms);
        }
    }

    /// Records user/app visibility change.
    pub fn set_visible(&mut self, visible: bool, now_ms: i64) {
        self.ensure_initialized(now_ms);
        self.window_visible = visible;
        if visible {
            self.last_activity_ms = self.last_activity_ms.max(now_ms);
            if self.full_rest_done_anchor_ms.take().is_some() {
                self.last_active_reclaim_ms = now_ms;
                self.last_maintenance_reclaim_ms = now_ms;
            }
        }
    }

    /// Advances the 3-tier reclaim state machine for `input`.
    pub fn step(&mut self, input: ReclaimInput) -> ReclaimAction {
        self.ensure_initialized(input.now_ms);
        self.window_visible = input.window_visible;
        let quiet_anchor = self.last_frame_ms.get().max(self.last_activity_ms);
        let quiet_ms = input.now_ms.saturating_sub(quiet_anchor);

        // If a new frame/activity arrived since the previous FullRest run, re-arm FullRest and
        // re-anchor periodic timers so waking from rest never stalls the first interactive frame
        // with an immediate Maintenance reclaim.
        if self.full_rest_done_anchor_ms.is_some_and(|done| quiet_anchor > done) {
            self.full_rest_done_anchor_ms = None;
            self.last_active_reclaim_ms = input.now_ms;
            self.last_maintenance_reclaim_ms = input.now_ms;
        }

        // Tier 3: FullRest — 10 s of zero redraws while no turn is active. Runs once per quiet
        // episode and schedules ZERO further wakeups until new activity/redraw occurs.
        if !input.active_turn && quiet_ms >= FULL_REST_QUIET_MS {
            if self.full_rest_done_anchor_ms == Some(quiet_anchor) {
                return ReclaimAction::default();
            }
            self.full_rest_done_anchor_ms = Some(quiet_anchor);
            self.last_active_reclaim_ms = input.now_ms;
            self.last_maintenance_reclaim_ms = input.now_ms;
            self.full_rest_runs = self.full_rest_runs.saturating_add(1);
            return ReclaimAction {
                tier: Some(ReclaimTier::FullRest),
                trim_images: true,
                trim_pal_cache: true,
                shrink_sqlite: true,
                purge_linux_allocator: true,
                next_wake_ms: None,
            };
        }

        // Tier 2: Maintenance — 5 min periodic deeper reclaim.
        let since_maint = input.now_ms.saturating_sub(self.last_maintenance_reclaim_ms);
        if since_maint >= MAINTENANCE_RECLAIM_INTERVAL_MS {
            self.last_maintenance_reclaim_ms = input.now_ms;
            self.last_active_reclaim_ms = input.now_ms;
            self.maintenance_runs = self.maintenance_runs.saturating_add(1);
            let next_wake_ms = self.compute_next_wake_ms(input, quiet_ms);
            return ReclaimAction {
                tier: Some(ReclaimTier::Maintenance),
                trim_images: true,
                trim_pal_cache: true,
                shrink_sqlite: true,
                purge_linux_allocator: true,
                next_wake_ms,
            };
        }

        // Tier 1: Active — 30 s periodic light reclaim.
        let since_active = input.now_ms.saturating_sub(self.last_active_reclaim_ms);
        if since_active >= ACTIVE_RECLAIM_INTERVAL_MS {
            self.last_active_reclaim_ms = input.now_ms;
            self.active_runs = self.active_runs.saturating_add(1);
            let next_wake_ms = self.compute_next_wake_ms(input, quiet_ms);
            return ReclaimAction {
                tier: Some(ReclaimTier::Active),
                trim_images: true,
                trim_pal_cache: false,
                shrink_sqlite: false,
                purge_linux_allocator: false,
                next_wake_ms,
            };
        }

        ReclaimAction { next_wake_ms: self.compute_next_wake_ms(input, quiet_ms), ..ReclaimAction::default() }
    }

    fn compute_next_wake_ms(&self, input: ReclaimInput, quiet_ms: i64) -> Option<u64> {
        let mut soonest: Option<i64> = None;
        let mut consider = |delta: i64| {
            let clamped = delta.max(1);
            soonest = Some(soonest.map_or(clamped, |cur| cur.min(clamped)));
        };

        if !input.active_turn {
            let quiet_anchor = self.last_frame_ms.get().max(self.last_activity_ms);
            if self.full_rest_done_anchor_ms != Some(quiet_anchor) {
                consider(FULL_REST_QUIET_MS.saturating_sub(quiet_ms));
            }
        } else {
            let active_rem =
                ACTIVE_RECLAIM_INTERVAL_MS.saturating_sub(input.now_ms.saturating_sub(self.last_active_reclaim_ms));
            let maint_rem = MAINTENANCE_RECLAIM_INTERVAL_MS
                .saturating_sub(input.now_ms.saturating_sub(self.last_maintenance_reclaim_ms));
            consider(active_rem);
            consider(maint_rem);
        }

        soonest.map(|ms| u64::try_from(ms).unwrap_or(1))
    }
}

/// Frame-drawn hook (`on_frame_drawn`): records frame timestamp without dirtying the view.
pub fn on_frame_drawn(rt: &Runtime<App>) {
    rt.state.window_state.reclaim.record_frame(rt.state.now());
}

/// Window-visibility hook (`on_visibility`).
pub fn on_visibility(s: &mut App, visible: bool) {
    let now = s.now();
    s.window_state.reclaim.set_visible(visible, now);
}

/// Runs one silent reclaim step during `App::poll`.
///
/// Never triggers a redraw (so `FullRest` stays strictly zero-redraw and zero-wake once settled).
pub fn poll(s: &mut App, tx: &mut Tx) {
    let input = ReclaimInput {
        now_ms: s.now(),
        window_visible: s.window_state.reclaim.window_visible,
        active_turn: !s.turns.live.is_empty(),
    };
    let action = s.window_state.reclaim.step(input);
    execute(s, &action);
    if let Some(delay_ms) = action.next_wake_ms {
        tx.wake_after(Duration::from_millis(delay_ms));
    }
}

/// Applies the side-effects selected by `action`.
pub fn execute(s: &mut App, action: &ReclaimAction) {
    if action.trim_pal_cache {
        aiden_ui::pal::trim_pal_cache();
    }
    if action.shrink_sqlite {
        s.services.memory.shrink_memory();
        s.services.design.studio_assets.shrink_memory();
        // Follow-up: the other 3 W1-5b SQLite stores (`aiden-create-images::RunLedger`,
        // `aiden-bot-runtime::DurableJobStore`, `aiden-bot-runtime::DurableHarnessStore`) are
        // private inside `DesktopImages` / `DesktopBotRuntime`; wire here once those modules
        // expose `shrink_memory(&self)`.
    }
    if action.trim_images {
        let budget_tier = match action.tier {
            Some(ReclaimTier::FullRest) => aiden_ui::image_budget::BudgetTier::Rest,
            Some(ReclaimTier::Active | ReclaimTier::Maintenance) | None => aiden_ui::image_budget::BudgetTier::Active,
        };
        s.shell_cores.trim_images(budget_tier);
    }
    if action.purge_linux_allocator {
        let _ = linux_alloc::purge_linux_allocator();
    }
}

#[cfg(test)]
mod tests {
    use aiden_core::{Clock, FakeClock};

    use super::{
        ACTIVE_RECLAIM_INTERVAL_MS, FULL_REST_QUIET_MS, MAINTENANCE_RECLAIM_INTERVAL_MS, MemoryReclaimMachine,
        ReclaimInput, ReclaimTier,
    };

    #[test]
    fn full_rest_fires_once_after_10s_zero_redraw_with_zero_subsequent_wakes() {
        let clock = FakeClock::new(1_000_000);
        let mut machine = MemoryReclaimMachine::new();

        // Initial poll anchors clocks and schedules FullRest in 10 s.
        let a0 = machine.step(ReclaimInput { now_ms: clock.now_ms(), window_visible: true, active_turn: false });
        assert_eq!(a0.tier, None);
        assert_eq!(a0.next_wake_ms, Some(FULL_REST_QUIET_MS as u64));

        // At 9.9 s: still waiting, 100 ms remaining.
        clock.advance((FULL_REST_QUIET_MS - 100) as u64);
        let a1 = machine.step(ReclaimInput { now_ms: clock.now_ms(), window_visible: true, active_turn: false });
        assert_eq!(a1.tier, None);
        assert_eq!(a1.next_wake_ms, Some(100));

        // At 10.0 s: FullRest fires with all reclaim actions and NO next wake.
        clock.advance(100);
        let a2 = machine.step(ReclaimInput { now_ms: clock.now_ms(), window_visible: true, active_turn: false });
        assert_eq!(a2.tier, Some(ReclaimTier::FullRest));
        assert!(a2.trim_images && a2.trim_pal_cache && a2.shrink_sqlite && a2.purge_linux_allocator);
        assert_eq!(a2.next_wake_ms, None);
        assert_eq!(machine.full_rest_runs, 1);

        // Staying idle for another 10 minutes triggers ZERO extra runs and ZERO wakes.
        clock.advance(600_000);
        let a3 = machine.step(ReclaimInput { now_ms: clock.now_ms(), window_visible: true, active_turn: false });
        assert_eq!(a3.tier, None);
        assert_eq!(a3.next_wake_ms, None);
        assert_eq!(machine.full_rest_runs, 1);

        // A new frame resets the quiet anchor so the next 10 s quiet episode fires FullRest again.
        machine.record_frame(clock.now_ms());
        let a4 = machine.step(ReclaimInput { now_ms: clock.now_ms(), window_visible: true, active_turn: false });
        assert_eq!(a4.tier, None);
        assert_eq!(a4.next_wake_ms, Some(FULL_REST_QUIET_MS as u64));
        clock.advance(FULL_REST_QUIET_MS as u64);
        let a5 = machine.step(ReclaimInput { now_ms: clock.now_ms(), window_visible: true, active_turn: false });
        assert_eq!(a5.tier, Some(ReclaimTier::FullRest));
        assert_eq!(machine.full_rest_runs, 2);
    }

    #[test]
    fn active_30s_and_maintenance_5min_fire_during_long_active_turns_without_full_rest() {
        let clock = FakeClock::new(2_000_000);
        let mut machine = MemoryReclaimMachine::new();

        // Anchor during an active streaming turn.
        let a0 = machine.step(ReclaimInput { now_ms: clock.now_ms(), window_visible: true, active_turn: true });
        assert_eq!(a0.tier, None);
        assert_eq!(a0.next_wake_ms, Some(ACTIVE_RECLAIM_INTERVAL_MS as u64));

        // 15 s of silence during an active turn must NOT fire FullRest.
        clock.advance(15_000);
        let a1 = machine.step(ReclaimInput { now_ms: clock.now_ms(), window_visible: true, active_turn: true });
        assert_eq!(a1.tier, None);
        assert_eq!(a1.next_wake_ms, Some(15_000));

        // 30 s: Active light trim fires (images only, no SQLite/PalCache/Linux purge).
        clock.advance(15_000);
        let a2 = machine.step(ReclaimInput { now_ms: clock.now_ms(), window_visible: true, active_turn: true });
        assert_eq!(a2.tier, Some(ReclaimTier::Active));
        assert!(a2.trim_images);
        assert!(!a2.trim_pal_cache && !a2.shrink_sqlite && !a2.purge_linux_allocator);
        assert_eq!(machine.active_runs, 1);

        // Advance to 5 min total while still streaming: Maintenance fires with full caches + SQLite + Linux purge.
        clock.advance((MAINTENANCE_RECLAIM_INTERVAL_MS - ACTIVE_RECLAIM_INTERVAL_MS) as u64);
        let a3 = machine.step(ReclaimInput { now_ms: clock.now_ms(), window_visible: true, active_turn: true });
        assert_eq!(a3.tier, Some(ReclaimTier::Maintenance));
        assert!(a3.trim_images && a3.trim_pal_cache && a3.shrink_sqlite && a3.purge_linux_allocator);
        assert_eq!(machine.maintenance_runs, 1);
        assert_eq!(machine.full_rest_runs, 0);
    }
}

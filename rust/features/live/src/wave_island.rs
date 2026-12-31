//! The ribbon's wave as an island of its own. The wave moves on every frame while Live runs, and
//! nothing else on the pill does, so a frame of it redraws the wave alone and leaves the rest of
//! the window as it was drawn.

use std::sync::{Arc, Mutex};

use rune::{El, RetainedRegion, Tx, canvas, el};

use crate::live_ribbon::lock;
use crate::live_ribbon::{
    LiveRibbonMotion, LiveRibbonState, LiveRibbonWaveInfo, LiveRibbonWaveProps, LiveRibbonWaveState,
};

/// The wave's island in the pill.
pub const LIVE_RIBBON_WAVE_ISLAND_KEY: &str = "live-ribbon-wave-island";

/// Renders the wave (`LiveRibbonWave`) as it stands, both ends fading into the pill.
pub fn live_ribbon_wave(wave: &LiveRibbonWaveState) -> El {
    let LiveRibbonWaveProps { motion, colors, width, height, .. } = wave.props();
    let fade = width * 0.22;
    // Rune fades what is inside an element, not the shape the element itself draws.
    el().size(width, height).a11y_hidden().clip_fade_linear(fade, 0.0, fade, 0.0).child(
        canvas(wave.shape())
            .key("live-ribbon-wave")
            .size(width, height)
            .a11y_hidden()
            .data(LiveRibbonWaveInfo { motion, colors }),
    )
}

/// The level the wave follows: Live's voice while it speaks, yours while it listens.
fn wave_level(state: &LiveRibbonState, motion: LiveRibbonMotion) -> f64 {
    match motion {
        LiveRibbonMotion::Speaking => state.output_level,
        LiveRibbonMotion::Listening if !state.muted => state.mic_level,
        _ => 0.0,
    }
}

/// Feeds the mounted wave what the pill shows now and draws it in its island.
pub(crate) fn ribbon_wave<S: 'static>(state: &LiveRibbonState, props: LiveRibbonWaveProps) -> El {
    {
        let mut mounted = lock(&state.wave);
        let wave = mounted.get_or_insert_with(|| LiveRibbonWaveState::new(props, Some(state.reduce_motion), false));
        wave.set_props(props);
        wave.set_reduce_motion(Some(state.reduce_motion), false);
        wave.set_visible(!state.hidden);
        wave.set_level(wave_level(state, props.motion));
    }
    let wave: Arc<Mutex<Option<LiveRibbonWaveState>>> = Arc::clone(&state.wave);
    // The island keeps the wave's size, so a frame of it never lays out the pill again.
    state
        .wave_island
        .view(LIVE_RIBBON_WAVE_ISLAND_KEY, move |_: &S, _| lock(&wave).as_ref().map_or_else(el, live_ribbon_wave))
        .size(props.width, props.height)
}

impl LiveRibbonState {
    /// A fresh island for a ribbon's wave.
    pub(crate) fn new_wave_island() -> Arc<RetainedRegion> {
        Arc::new(RetainedRegion::new())
    }

    /// Steps the wave as [`Self::animate_wave`] does and redraws only the wave. Returns whether
    /// the whole view must run instead, which is until the wave is on screen.
    pub fn step_wave(&self, tx: &mut Tx) -> bool {
        if !self.animate_wave(tx) {
            return false;
        }
        // The view feeds the wave its level; a frame that skips the view feeds the next one here.
        if let Some(wave) = lock(&self.wave).as_mut() {
            wave.set_level(wave_level(self, wave.props().motion));
        }
        if !self.wave_island.is_mounted() {
            return true;
        }
        tx.invalidate_region(self.wave_island.token());
        false
    }
}

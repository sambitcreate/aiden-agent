//! Rust-only: the ordered preference saver behind the ribbon menu and Settings. The ported cases
//! of `use-aiden-live-preferences.ts` are in `live_ribbon.rs`, beside the menu that drives it.

use aiden_feature_live::live_preferences::{LivePreferenceSaver, LivePreferencesPatch};
use aiden_live::aiden_live_settings::AidenLiveSettingsFields;

#[test]
fn a_failed_newest_save_falls_back_to_the_older_one_that_reached_the_file() {
    let stored = AidenLiveSettingsFields { aiden_live_voice: Some("Puck".to_owned()), ..Default::default() };
    let mut saver = LivePreferenceSaver::new(stored.clone());
    saver.save(LivePreferencesPatch::voice("Kore"));
    saver.save(LivePreferencesPatch::voice("Charon"));
    let first = saver.take_next().expect("the first save");
    assert!(saver.take_next().is_none(), "saves run one at a time");
    let kore = AidenLiveSettingsFields { aiden_live_voice: Some("Kore".to_owned()), ..stored };
    saver.finish(first.generation, Ok(kore.clone()));
    assert_eq!(saver.shown().aiden_live_voice.as_deref(), Some("Charon"), "an older reply never shows");
    let second = saver.take_next().expect("the second save");
    saver.finish(second.generation, Err("disk full".to_owned()));
    assert_eq!(saver.shown(), &kore, "the file holds Kore, so the menu must not say Puck");
    assert_eq!((saver.errors(), saver.reloads()), (1, 1));
}

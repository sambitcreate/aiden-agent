//! port-of: main/services/local-speech-idle-unload.test.ts

use aiden_voice::local_speech::idle_unload::LocalSpeechIdleUnloader;

/// ts: the model unloads once after the idle period that follows its last use
#[test]
fn model_unloads_once_after_idle_period_following_last_use() {
    let mut u = LocalSpeechIdleUnloader::new();
    let mut lease = u.begin();
    assert!(!u.armed());
    let rev = u.end(&mut lease).unwrap();
    u.finish_arm(rev, Some(5 * 60_000));
    assert_eq!(u.armed_delay_ms(), Some(5 * 60_000));
    assert!(u.fire_timer());
    assert!(u.begin_reconfigure().is_none());
    assert!(!u.armed());
}

/// ts: new use cancels a pending unload and restarts the countdown afterwards
#[test]
fn new_use_cancels_pending_unload_and_restarts_countdown_afterwards() {
    let mut u = LocalSpeechIdleUnloader::new();
    let mut l1 = u.begin();
    let rev1 = u.end(&mut l1).unwrap();
    u.finish_arm(rev1, Some(60_000));
    assert!(u.armed());
    let mut l2 = u.begin();
    assert!(!u.armed());
    let rev2 = u.end(&mut l2).unwrap();
    u.finish_arm(rev2, Some(60_000));
    assert!(u.armed());
    assert!(u.fire_timer());
}

/// ts: overlapping work keeps the model loaded until the last lease ends
#[test]
fn overlapping_work_keeps_model_loaded_until_last_lease_ends() {
    let mut u = LocalSpeechIdleUnloader::new();
    let mut warm = u.begin();
    let mut transcribe = u.begin();
    assert!(u.end(&mut warm).is_none());
    assert!(!u.armed());
    // Ending the same lease twice is a no-op.
    assert!(u.end(&mut warm).is_none());
    assert!(!u.armed());
    let rev = u.end(&mut transcribe).unwrap();
    u.finish_arm(rev, Some(60_000));
    assert!(u.armed());
}

/// ts: a lease that starts while the idle period is being read wins
#[test]
fn lease_starting_while_idle_period_is_being_read_wins() {
    let mut u = LocalSpeechIdleUnloader::new();
    let mut first = u.begin();
    let stale_rev = u.end(&mut first).unwrap();
    let mut next = u.begin();
    u.finish_arm(stale_rev, Some(1_000));
    assert!(!u.armed());
    let _ = u.end(&mut next);
}

/// ts: 'never' keeps the model loaded and a Settings change re-arms the countdown
#[test]
fn never_keeps_model_loaded_and_settings_change_rearms_countdown() {
    let mut u = LocalSpeechIdleUnloader::new();
    let mut l = u.begin();
    let rev = u.end(&mut l).unwrap();
    u.finish_arm(rev, None);
    assert!(!u.armed());
    let rev2 = u.begin_reconfigure().unwrap();
    u.finish_arm(rev2, Some(2 * 60_000));
    assert_eq!(u.armed_delay_ms(), Some(2 * 60_000));
    let rev3 = u.begin_reconfigure().unwrap();
    u.finish_arm(rev3, None);
    assert!(!u.armed());
}

/// ts: an externally released model is not unloaded again
#[test]
fn externally_released_model_is_not_unloaded_again() {
    let mut u = LocalSpeechIdleUnloader::new();
    let mut l = u.begin();
    let rev = u.end(&mut l).unwrap();
    u.finish_arm(rev, Some(60_000));
    u.forget();
    assert!(!u.armed());
    assert!(u.begin_reconfigure().is_none());
    assert!(!u.fire_timer());
}

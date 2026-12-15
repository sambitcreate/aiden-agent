//! port-of: main/services/gemini-live/feature-flag.test.ts

use std::collections::HashMap;

use aiden_live::gemini_live::feature_flag::{
    experimental_gemini_live_model, gemini_live_enabled, gemini_live_screen_enabled,
};

fn env(entries: &[(&str, &str)]) -> HashMap<String, String> {
    entries.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

/// ts: voice-only Gemini 4 Live ships on with an explicit kill switch
#[test]
fn voice_only_gemini_4_live_ships_on_with_an_explicit_kill_switch() {
    assert!(gemini_live_enabled(&env(&[])));
    assert!(gemini_live_enabled(&env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "true")])));
    assert!(gemini_live_enabled(&env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "1")])));
    assert!(gemini_live_enabled(&env(&[("AIDEN_GEMINI_LIVE_REAL_ACCEPTANCE", "1")])));
    assert_eq!(
        experimental_gemini_live_model(&env(&[
            ("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "1"),
            ("AIDEN_EXPERIMENTAL_GEMINI_LIVE_MODEL", "model")
        ])),
        Some("gemini-4-live")
    );
    let disabled = env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "0")]);
    assert!(!gemini_live_enabled(&disabled));
    assert_eq!(experimental_gemini_live_model(&disabled), None);
    let disabled_by_name = env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE", " false ")]);
    assert!(!gemini_live_enabled(&disabled_by_name));
    assert_eq!(experimental_gemini_live_model(&disabled_by_name), None);
    assert!(!gemini_live_enabled(&env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "")])));
    assert!(!gemini_live_enabled(&env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "   ")])));
    assert!(!gemini_live_enabled(&env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "enabled")])));
    assert_eq!(
        experimental_gemini_live_model(&env(&[
            ("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "true"),
            ("AIDEN_EXPERIMENTAL_GEMINI_LIVE_MODEL", "bad model")
        ])),
        Some("gemini-4-live")
    );
}

/// ts: screen sharing ships on with its own kill switch and cannot outlive the Live gate
#[test]
fn screen_sharing_ships_on_with_its_own_kill_switch_and_cannot_outlive_the_live_gate() {
    assert!(gemini_live_screen_enabled(&env(&[])));
    assert!(gemini_live_screen_enabled(&env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "1")])));
    assert!(gemini_live_screen_enabled(&env(&[
        ("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "1"),
        ("AIDEN_EXPERIMENTAL_GEMINI_LIVE_SCREEN", " TRUE ")
    ])));
    assert!(!gemini_live_screen_enabled(&env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE_SCREEN", "0")])));
    assert!(!gemini_live_screen_enabled(&env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE_SCREEN", "")])));
    assert!(!gemini_live_screen_enabled(&env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE_SCREEN", "enabled")])));
    assert!(!gemini_live_screen_enabled(&env(&[("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "0")])));
    assert!(!gemini_live_screen_enabled(&env(&[
        ("AIDEN_EXPERIMENTAL_GEMINI_LIVE", "0"),
        ("AIDEN_EXPERIMENTAL_GEMINI_LIVE_SCREEN", "1")
    ])));
}

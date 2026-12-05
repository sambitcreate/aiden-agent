//! port-of: main/services/analytics/analytics-consent.test.ts

use aiden_analytics::consent::{
    DEFAULT_ANALYTICS_STATE, analytics_send_status, disable_analytics, enable_analytics, ensure_install_id,
    env_disables_analytics, mark_notice_shown, parse_analytics_state,
};
use aiden_analytics::{AnalyticsState, BlockReason, SendStatus};
use aiden_core::{EnvSnapshot, IdSource};
use aiden_json::json;

const INSTALL_ID: &str = "0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b";
/// 2026-10-30T12:00:00.000Z
const NOW: i64 = 1_793_361_600_000;

struct Fixed(&'static str);
impl IdSource for Fixed {
    fn uuid(&self) -> String {
        self.0.to_owned()
    }
}

fn ready() -> AnalyticsState {
    AnalyticsState { notice_shown_at: Some("2026-10-30T12:00:00.000Z".into()), ..DEFAULT_ANALYTICS_STATE }
}

fn empty() -> EnvSnapshot {
    EnvSnapshot::from_pairs(Vec::<(String, String)>::new())
}

/// ts: analytics is on by default but nothing is sent before the notice
#[test]
fn analytics_is_on_by_default_but_nothing_is_sent_before_the_notice() {
    let state = parse_analytics_state(None);
    assert!(state.enabled);
    assert_eq!(analytics_send_status(&state, &empty(), true), SendStatus::Blocked(BlockReason::NoticePending));
    assert_eq!(analytics_send_status(&mark_notice_shown(state, NOW), &empty(), true), SendStatus::CanSend);
}

/// ts: builds without a key never send
#[test]
fn builds_without_a_key_never_send() {
    assert_eq!(analytics_send_status(&ready(), &empty(), false), SendStatus::Blocked(BlockReason::NoKey));
}

/// ts: the environment overrides the saved setting
#[test]
fn the_environment_overrides_the_saved_setting() {
    for (name, value) in
        [("DO_NOT_TRACK", "1"), ("DO_NOT_TRACK", "true"), ("AIDEN_ANALYTICS", "0"), ("AIDEN_ANALYTICS", "off")]
    {
        let env = EnvSnapshot::from_pairs([(name, value)]);
        assert!(env_disables_analytics(&env), "{name}={value}");
        assert_eq!(analytics_send_status(&ready(), &env, true), SendStatus::Blocked(BlockReason::Environment));
    }
    assert!(!env_disables_analytics(&empty()));
    for (name, value) in [("DO_NOT_TRACK", "0"), ("DO_NOT_TRACK", ""), ("AIDEN_ANALYTICS", "1")] {
        assert!(!env_disables_analytics(&EnvSnapshot::from_pairs([(name, value)])), "{name}={value}");
    }
}

/// ts: turning analytics off deletes the install id, and back on starts a new one
#[test]
fn turning_analytics_off_deletes_the_install_id_and_back_on_starts_a_new_one() {
    let with_id = ensure_install_id(ready(), &Fixed(INSTALL_ID)).unwrap();
    assert_eq!(with_id.install_id.as_deref(), Some(INSTALL_ID));

    let off = disable_analytics(with_id);
    assert!(!off.enabled);
    assert_eq!(off.install_id, None);
    assert_eq!(analytics_send_status(&off, &empty(), true), SendStatus::Blocked(BlockReason::Disabled));
    assert_eq!(ensure_install_id(off.clone(), &Fixed(INSTALL_ID)).unwrap().install_id, None);

    let on = ensure_install_id(enable_analytics(off), &Fixed("6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d")).unwrap();
    assert_eq!(on.install_id.as_deref(), Some("6a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d"));
}

/// ts: re-enabling an already enabled state keeps its install id
#[test]
fn re_enabling_an_already_enabled_state_keeps_its_install_id() {
    let with_id = ensure_install_id(ready(), &Fixed(INSTALL_ID)).unwrap();
    assert_eq!(enable_analytics(with_id).install_id.as_deref(), Some(INSTALL_ID));
}

/// ts: an install id must be a random UUID v4
#[test]
fn an_install_id_must_be_a_random_uuid_v4() {
    assert!(ensure_install_id(ready(), &Fixed("jane-macbook")).is_err());
}

/// ts: a damaged settings record falls back field by field
#[test]
fn a_damaged_settings_record_falls_back_field_by_field() {
    let parsed = parse_analytics_state(Some(&json!({
        "enabled": "nope",
        "installId": "not-a-uuid",
        "noticeShownAt": "yesterday-ish",
        "lastActiveDay": "2026-10-30",
        "lastVersion": "1.2.3"
    })));
    assert_eq!(
        parsed,
        AnalyticsState {
            enabled: true,
            install_id: None,
            notice_shown_at: None,
            last_active_day: Some("2026-10-30".into()),
            last_version: Some("1.2.3".into()),
        }
    );
    assert_eq!(parse_analytics_state(Some(&json!([]))), DEFAULT_ANALYTICS_STATE);
}

/// ts: a disabled record never yields an install id
#[test]
fn a_disabled_record_never_yields_an_install_id() {
    assert_eq!(parse_analytics_state(Some(&json!({ "enabled": false, "installId": INSTALL_ID }))).install_id, None);
}

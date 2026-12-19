//! The recap parsers this process gives the generation timeline: an answered questionnaire, the
//! values a `web_fetch` read, and a check-back's time (`main/services/generation-timeline.ts`).

use aiden_generation_core::recaps::{StepRecaps, install_step_recaps};
use aiden_json::Value;
use aiden_remote_host::recaps::HostRecaps;

struct ProcessRecaps;

impl StepRecaps for ProcessRecaps {
    fn questionnaire(&self, value: &Value) -> Option<Value> {
        HostRecaps.questionnaire(value)
    }
    fn extraction(&self, value: &Value) -> Option<Value> {
        HostRecaps.extraction(value)
    }
    fn check_back_when(&self, fire_at: f64, now: f64) -> Option<String> {
        Some(crate::follow_through_chips::check_back_when(
            fire_at as i64,
            now as i64,
            &aiden_schedule::tz::system_timezone(),
        ))
    }
}

/// Installs them. Call before opening a chat store: stored timelines are parsed with them too.
pub fn install() {
    install_step_recaps(&ProcessRecaps);
}

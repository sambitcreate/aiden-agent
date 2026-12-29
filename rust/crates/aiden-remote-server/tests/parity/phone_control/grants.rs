//! rust-only: `progressCapabilitySupported` for a phone that was paired before it knew a feature
//! (`POST /device/capabilities`, main/services/aiden-remote-router.ts:4846): it may take a grant
//! that this host serves, and only that.

use aiden_json::json;

use crate::support::{App, Options, error_code, strings};

#[tokio::test]
async fn a_phone_paired_earlier_can_ask_for_chat_skills_where_they_are_served() {
    for served in [true, false] {
        let app = App::new(Options { skills: served, ..Options::with(&["server:read", "chat:read"]) }).await;
        let asked = App::authed("POST", "/device/capabilities").json(&json!({ "accepts": ["skills:invoke"] }));
        let reply = app.send(asked).await;
        if served {
            let granted = strings(reply.json().unwrap().get("capabilities"));
            assert_eq!((reply.status, granted.contains(&"skills:invoke".to_owned())), (200, true), "{granted:?}");
        } else {
            assert_eq!((reply.status, error_code(&reply).as_str()), (404, "not_found"));
        }
    }
}

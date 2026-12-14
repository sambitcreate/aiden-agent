//! port-of: main/services/chat-orchestration/audience.test.ts

use aiden_chat_orchestration::child_chats::audience::{
    AudienceDeviceRecord, audience_reports_analytics, chat_audience, chat_audience_lead, is_chat_audience,
};

/// ts: a lead chat's audience names its lead and nothing else does
#[test]
fn a_lead_chats_audience_names_its_lead_and_nothing_else_does() {
    let audience = chat_audience("lead-1").unwrap();
    assert!(is_chat_audience(&audience));
    assert_eq!(chat_audience_lead(&audience), Some("lead-1"));
    assert_eq!(chat_audience_lead("device-1"), None);
    assert_eq!(chat_audience_lead("chat:../escape"), None);
    assert!(chat_audience("../escape").is_err());
}

/// ts: a chat audience reports no analytics even with no device record; apps never do; phones do
#[test]
fn a_chat_audience_reports_no_analytics_even_with_no_device_record() {
    let devices = vec![
        AudienceDeviceRecord { id: "phone-1".to_owned(), device_type: Some("iphone".to_owned()), revoked: false },
        AudienceDeviceRecord { id: "app-1".to_owned(), device_type: Some("agent".to_owned()), revoked: false },
    ];
    assert!(!audience_reports_analytics(&chat_audience("lead-1").unwrap(), &devices));
    assert!(!audience_reports_analytics(
        &chat_audience("lead-1").unwrap(),
        &[AudienceDeviceRecord {
            id: "chat:lead-1".to_owned(),
            device_type: Some("iphone".to_owned()),
            revoked: false,
        }]
    ));
    assert!(!audience_reports_analytics("app-1", &devices));
    assert!(audience_reports_analytics("phone-1", &devices));
}

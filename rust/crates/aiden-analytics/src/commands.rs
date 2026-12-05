//! The usage-data commands (`main/handlers/analytics.ts`): status, the Settings switch, the
//! one-time notice and the "What's sent" list, which is rendered from the same registry the code
//! sends from so it cannot drift from what actually leaves the machine.

use aiden_json::{Object, Value};

use crate::events::{AnalyticsEventName, EXCEPTION_PROPERTIES, PropKind, PropsSpec, SUPER_PROPERTIES};
use crate::service::AnalyticsService;

/// `analytics:status`.
pub const STATUS: &str = "analytics:status";
/// `analytics:setEnabled`.
pub const SET_ENABLED: &str = "analytics:setEnabled";
/// `analytics:markNoticeShown`.
pub const MARK_NOTICE_SHOWN: &str = "analytics:markNoticeShown";
/// `analytics:registry`.
pub const REGISTRY: &str = "analytics:registry";

/// Every command channel this module answers.
pub const CHANNELS: &[&str] = &[STATUS, SET_ENABLED, MARK_NOTICE_SHOWN, REGISTRY];

/// A command was refused; the message is safe to show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct CommandError(pub String);

fn properties(specs: PropsSpec) -> Value {
    Value::Array(
        specs
            .iter()
            .map(|(name, spec)| {
                let mut o = Object::new();
                o.insert("name", (*name).into());
                o.insert("kind", spec.kind_name().into());
                if let PropKind::Enum(values) = spec.kind {
                    o.insert("values", Value::Array(values.iter().map(|v| (*v).into()).collect()));
                }
                o.insert("optional", spec.optional.into());
                Value::Object(o)
            })
            .collect(),
    )
}

/// `analyticsRegistryView`.
pub fn analytics_registry_view() -> Value {
    let events = AnalyticsEventName::ALL
        .iter()
        .map(|event| {
            let mut o = Object::new();
            o.insert("name", event.as_str().into());
            o.insert("properties", properties(event.props()));
            Value::Object(o)
        })
        .collect();
    let mut view = Object::new();
    view.insert("events", Value::Array(events));
    view.insert("exceptionProperties", properties(EXCEPTION_PROPERTIES));
    view.insert("superProperties", properties(SUPER_PROPERTIES));
    Value::Object(view)
}

/// Answer one command. `is_current` is the asking window's ownership; a replaced document cannot
/// change the switch or answer the notice.
pub fn handle(
    service: &AnalyticsService,
    channel: &str,
    args: &[Value],
    is_current: &dyn Fn() -> bool,
) -> Result<Value, CommandError> {
    let consent = |result: Result<crate::AnalyticsStatus, crate::service::ConsentError>| {
        result.map(|status| status.to_value()).map_err(|error| CommandError(error.0.to_owned()))
    };
    match channel {
        STATUS => Ok(service.status().to_value()),
        SET_ENABLED => match args.first() {
            Some(Value::Bool(enabled)) => consent(service.set_enabled(*enabled, Some(is_current))),
            _ => Err(CommandError("Invalid usage data setting.".to_owned())),
        },
        MARK_NOTICE_SHOWN => {
            let choice = match args.first() {
                Some(Value::String(s)) if s.as_str() == "ok" => None,
                Some(Value::String(s)) if s.as_str() == "turn-off" => Some(false),
                _ => return Err(CommandError("Invalid usage data notice choice.".to_owned())),
            };
            consent(service.mark_notice_shown(choice, Some(is_current)))
        }
        REGISTRY => Ok(analytics_registry_view()),
        _ => Err(CommandError(format!("No handler for {channel}."))),
    }
}

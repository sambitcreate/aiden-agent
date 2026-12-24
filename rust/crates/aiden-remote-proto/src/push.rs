//! Mobile push registration bodies (contract revision 76): `PUT /device/push` and
//! `PUT /device/push/live-activities/{runId}`.

use std::fmt;

use aiden_json::guards::has_exact_keys;
use aiden_json::{Object, Value};
use base64::Engine as _;

use crate::error::{ProtoError, fail};

/// Which push service reaches the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushPlatform {
    /// APNs.
    Ios,
    /// Firebase Cloud Messaging.
    Android,
}

impl PushPlatform {
    /// The wire spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ios => "ios",
            Self::Android => "android",
        }
    }
}

/// `apnsEnvironment`: which APNs an iOS build's token belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApnsEnvironment {
    /// App Store and TestFlight builds.
    Production,
    /// Development builds.
    Development,
}

impl ApnsEnvironment {
    /// The wire spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Development => "development",
        }
    }
}

/// `AidenRemotePushPreferences`: which alerts this phone wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushPreferences {
    /// An approval or a question waits.
    pub needs_answer: bool,
    /// A response finished.
    pub response_ready: bool,
    /// A response failed.
    pub run_failed: bool,
    /// A Bot is stuck or handed something over.
    pub bot_needs_me: bool,
    /// A Bot routine or scheduled task finished.
    pub scheduled_tasks: bool,
    /// Alerts carry the message instead of fixed words.
    pub show_message_text: bool,
}

const PREFERENCE_KEYS: [&str; 6] =
    ["needsAnswer", "responseReady", "runFailed", "botNeedsMe", "scheduledTasks", "showMessageText"];

/// `AidenRemotePushRegistration`: where a phone's alerts go and the key its previews are sealed
/// with.
#[derive(Clone, PartialEq, Eq)]
pub struct PushRegistration {
    /// Platform.
    pub platform: PushPlatform,
    /// The APNs or FCM device token.
    pub token: String,
    /// APNs environment (iOS only).
    pub apns_environment: Option<ApnsEnvironment>,
    /// Base64 of the 32-byte key the phone made.
    pub preview_key: String,
    /// Preferences.
    pub preferences: PushPreferences,
}

impl fmt::Debug for PushRegistration {
    /// The token and preview key are secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PushRegistration({})", self.platform.as_str())
    }
}

/// `/^[0-9a-fA-F]{32,512}$/`.
fn is_ios_token(token: &str) -> bool {
    (32..=512).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `Buffer.from(key, "base64")` of a 32-byte key: 43 characters and one `=`, whose unused trailing
/// bits may be set.
fn decode_preview_key(key: &str) -> Option<[u8; 32]> {
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
    );
    (key.len() == 44).then(|| engine.decode(key).ok())??.try_into().ok()
}

impl PushRegistration {
    /// `parseAidenRemotePushRegistration(value)`.
    pub fn parse(value: &Value) -> Result<Self, ProtoError> {
        let Some(record) = value.as_object() else { return fail("Push registration must be a JSON object.") };
        let text = |key: &str| record.get(key).and_then(Value::as_str);
        let platform = match text("platform") {
            Some("ios") => PushPlatform::Ios,
            Some("android") => PushPlatform::Android,
            _ => return fail("Push registration platform must be ios or android."),
        };
        let ios = platform == PushPlatform::Ios;
        let environment: &[&str] = if ios { &["apnsEnvironment"] } else { &[] };
        let required = ["platform", "token", "previewKey", "preferences"].into_iter();
        if !has_exact_keys(record, required.chain(environment.iter().copied()), []) {
            return fail("Push registration has missing or unexpected fields.");
        }
        let token = match text("token") {
            Some(token) if (16..=4_096).contains(&token.encode_utf16().count()) => token.to_owned(),
            _ => return fail("Push token must be a string between 16 and 4096 characters."),
        };
        if ios && !is_ios_token(&token) {
            return fail("iOS push token must be a hexadecimal string.");
        }
        let apns_environment = match (ios, text("apnsEnvironment")) {
            (false, _) => None,
            (true, Some("production")) => Some(ApnsEnvironment::Production),
            (true, Some("development")) => Some(ApnsEnvironment::Development),
            (true, _) => return fail("iOS push registration requires apnsEnvironment production or development."),
        };
        let Some(preview_key) = text("previewKey").filter(|key| decode_preview_key(key).is_some()) else {
            return fail("Push previewKey must be base64 encoding of 32 bytes.");
        };
        let Some(preferences) = record
            .get("preferences")
            .and_then(Value::as_object)
            .filter(|preferences| has_exact_keys(preferences, PREFERENCE_KEYS, []))
        else {
            return fail("Push preferences must contain the exact boolean flags.");
        };
        let flag = |key: &str| match preferences.get(key).and_then(Value::as_bool) {
            Some(value) => Ok(value),
            None => fail(format!("Push preference {key} must be a boolean.")),
        };
        Ok(Self {
            platform,
            token,
            apns_environment,
            preview_key: preview_key.to_owned(),
            preferences: PushPreferences {
                needs_answer: flag("needsAnswer")?,
                response_ready: flag("responseReady")?,
                run_failed: flag("runFailed")?,
                bot_needs_me: flag("botNeedsMe")?,
                scheduled_tasks: flag("scheduledTasks")?,
                show_message_text: flag("showMessageText")?,
            },
        })
    }

    /// The wire object, as the TS parser returns it.
    pub fn to_object(&self) -> Object {
        let mut out = Object::new();
        out.insert("platform", self.platform.as_str().into());
        out.insert("token", self.token.as_str().into());
        if let Some(environment) = self.apns_environment {
            out.insert("apnsEnvironment", environment.as_str().into());
        }
        out.insert("previewKey", self.preview_key.as_str().into());
        let mut preferences = Object::new();
        let chosen = &self.preferences;
        for (key, value) in PREFERENCE_KEYS.into_iter().zip([
            chosen.needs_answer,
            chosen.response_ready,
            chosen.run_failed,
            chosen.bot_needs_me,
            chosen.scheduled_tasks,
            chosen.show_message_text,
        ]) {
            preferences.insert(key, value.into());
        }
        out.insert("preferences", Value::Object(preferences));
        out
    }

    /// The preview key's 32 bytes.
    pub fn preview_key_bytes(&self) -> Option<[u8; 32]> {
        decode_preview_key(&self.preview_key)
    }
}

/// `parseAidenRemoteLiveActivityToken(value)`: exactly `{ token }`, an ActivityKit push token.
pub fn parse_live_activity_token(value: &Value) -> Result<String, ProtoError> {
    let Some(record) = value.as_object().filter(|record| has_exact_keys(record, ["token"], [])) else {
        return fail("Live Activity token payload must contain only token.");
    };
    match record.get("token").and_then(Value::as_str) {
        Some(token) if is_ios_token(token) => Ok(token.to_owned()),
        _ => fail("Live Activity token must be a hexadecimal string."),
    }
}

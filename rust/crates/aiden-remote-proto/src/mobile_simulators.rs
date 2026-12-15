//! Mobile simulator fixtures (`main/services/aiden-remote-protocol.ts`,
//! `parseMobileSimulatorsFixture`, revision 26): the phone simulator viewer's listing, input,
//! screen and MJPEG shapes.

use std::sync::LazyLock;

use aiden_json::{Object, Value};
use base64::Engine;
use regex::Regex;

use crate::error::{ProtoError, fail};
use crate::fixture::fixture_record;
use crate::text::bounded_js_text;

/// `AIDEN_REMOTE_MOBILE_SIMULATORS_FEATURE`.
pub const MOBILE_SIMULATORS_FEATURE: &str = "mobile-simulators-v1";
/// `AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES[0]`.
pub const MOBILE_SIMULATOR_CAPABILITY: &str = "simulators:mobile";
/// `MOBILE_SIMULATOR_HUB_ROUTE_PREFIX`.
pub const MOBILE_SIMULATOR_HUB_ROUTE_PREFIX: &str = "/simulators/hub/vendor/serve-sim/helper/";
/// `MOBILE_SIMULATOR_INPUT_TAGS`: touch, button, orientation and hardware keyboard.
pub const MOBILE_SIMULATOR_INPUT_TAGS: [u8; 4] = [0x03, 0x04, 0x07, 0x0d];

static DEVICE_ID_PATTERN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$").ok());
static BASE64_PATTERN: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/]+={0,2}$").ok());
static MJPEG_CONTENT_TYPE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^multipart/x-mixed-replace;\s*boundary=frame$").ok());

fn bounded_string(record: &Object, key: &str, maximum: usize, label: &str) -> Result<String, ProtoError> {
    let text = bounded_js_text(record.get(key), &format!("{label} {key}"), maximum, false)?;
    Ok(text.to_owned())
}

fn required_string(record: &Object, key: &str) -> Result<String, ProtoError> {
    match record.get(key) {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.to_string()),
        _ => fail(format!("Aiden Remote fixture field {key} must be a non-empty string.")),
    }
}

fn parse_listing(value: &Value, label: &str) -> Result<(), ProtoError> {
    let listing = fixture_record(
        Some(value),
        label,
        &["sharing", "status", "devices"],
        &["detail", "chatDeviceIds", "toolVersions"],
    )?;
    if listing.get("sharing").and_then(Value::as_bool).is_none() {
        return fail(format!("{label} sharing must be boolean."));
    }
    bounded_string(listing, "status", 32, label)?;
    if listing.contains_key("detail") {
        bounded_string(listing, "detail", 2_000, label)?;
    }
    let Some(devices) = listing.get("devices").and_then(Value::as_array) else {
        return fail(format!("{label} devices must be an array."));
    };
    let mut ids: Vec<String> = Vec::with_capacity(devices.len());
    for (index, entry) in devices.iter().enumerate() {
        let device_label = format!("{label} device {index}");
        if !entry.is_object() {
            return fail(format!("{device_label} is invalid."));
        }
        let device =
            fixture_record(Some(entry), &device_label, &["id", "name", "platform", "version", "booted", "kind"], &[])?;
        let id = required_string(device, "id")?;
        if !DEVICE_ID_PATTERN.as_ref().is_some_and(|regex| regex.is_match(&id)) {
            return fail(format!("{device_label} id is invalid."));
        }
        bounded_string(device, "name", 256, &device_label)?;
        if !matches!(device.get("platform").and_then(Value::as_str), Some("ios" | "android")) {
            return fail(format!("{device_label} platform must be ios or android."));
        }
        bounded_string(device, "version", 64, &device_label)?;
        bounded_string(device, "kind", 32, &device_label)?;
        if device.get("booted").and_then(Value::as_bool).is_none() {
            return fail(format!("{device_label} booted must be boolean."));
        }
        ids.push(id);
    }
    let sharing = listing.get("sharing").and_then(Value::as_bool) == Some(true);
    if !sharing && !ids.is_empty() {
        return fail(format!("{label} lists no devices while sharing is off."));
    }
    if let Some(chat_device_ids) = listing.get("chatDeviceIds") {
        let Some(entries) = chat_device_ids.as_array() else {
            return fail(format!("{label} chatDeviceIds must name listed devices."));
        };
        if entries.iter().any(|entry| !entry.as_str().is_some_and(|id| ids.iter().any(|listed| listed == id))) {
            return fail(format!("{label} chatDeviceIds must name listed devices."));
        }
    }
    if let Some(tool_versions) = listing.get("toolVersions") {
        let versions_label = format!("{label} toolVersions");
        let versions = fixture_record(Some(tool_versions), &versions_label, &["hub", "agent"], &[])?;
        bounded_string(versions, "hub", 64, &versions_label)?;
        bounded_string(versions, "agent", 64, &versions_label)?;
    }
    Ok(())
}

fn decoded_bytes(value: Option<&Value>, label: &str) -> Result<Vec<u8>, ProtoError> {
    let Some(text) = value.and_then(Value::as_str) else {
        return fail(format!("{label} must be base64."));
    };
    if !BASE64_PATTERN.as_ref().is_some_and(|regex| regex.is_match(text)) {
        return fail(format!("{label} must be base64."));
    }
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|_| ProtoError::new(format!("{label} must be base64.")))
}

/// `parseMobileSimulatorsFixture`: validates the revision-26 section and returns it in TS key order.
pub fn parse_mobile_simulators_fixture(value: &Value) -> Result<Value, ProtoError> {
    let Some(section_value) = value.as_object() else {
        return fail("Mobile simulators fixture is invalid.");
    };
    fixture_record(
        Some(value),
        "Mobile simulators fixture",
        &[
            "feature",
            "capability",
            "listing",
            "sharingOff",
            "openResponse",
            "shutdownResponse",
            "hubRoutes",
            "inputMessages",
            "screenConfigs",
            "mjpeg",
            "refusal",
        ],
        &[],
    )?;
    if section_value.get("feature").and_then(Value::as_str) != Some(MOBILE_SIMULATORS_FEATURE) {
        return fail("Mobile simulators fixture must name mobile-simulators-v1.");
    }
    if section_value.get("capability").and_then(Value::as_str) != Some(MOBILE_SIMULATOR_CAPABILITY) {
        return fail("Mobile simulators fixture must name simulators:mobile.");
    }
    parse_listing(section_value.get("listing").unwrap_or(&Value::Null), "Mobile simulators listing")?;
    let sharing_off = section_value.get("sharingOff").unwrap_or(&Value::Null);
    parse_listing(sharing_off, "Mobile simulators sharingOff")?;
    if sharing_off.get("sharing").and_then(Value::as_bool) != Some(false) {
        return fail("Mobile simulators sharingOff must report sharing off.");
    }
    let open = fixture_record(section_value.get("openResponse"), "Mobile simulators openResponse", &["device"], &[])?;
    let mut open_listing = Object::new();
    open_listing.insert("sharing", true.into());
    open_listing.insert("status", "ready".into());
    open_listing.insert("devices", Value::Array(vec![open.get("device").cloned().unwrap_or(Value::Null)]));
    parse_listing(&Value::Object(open_listing), "Mobile simulators openResponse")?;
    let shutdown =
        fixture_record(section_value.get("shutdownResponse"), "Mobile simulators shutdownResponse", &["ok"], &[])?;
    if shutdown.get("ok").and_then(Value::as_bool) != Some(true) {
        return fail("Mobile simulators shutdownResponse must be ok.");
    }
    let routes = fixture_record(
        section_value.get("hubRoutes"),
        "Mobile simulators hubRoutes",
        &["mjpeg", "config", "input"],
        &[],
    )?;
    for name in ["mjpeg", "config", "input"] {
        let route = routes.get(name).and_then(Value::as_str).unwrap_or_default();
        if !route.starts_with(MOBILE_SIMULATOR_HUB_ROUTE_PREFIX) || !route.contains("{deviceId}") {
            return fail(format!("Mobile simulators hubRoutes.{name} is invalid."));
        }
    }
    let Some(inputs) = section_value.get("inputMessages").and_then(Value::as_array).filter(|inputs| !inputs.is_empty())
    else {
        return fail("Mobile simulators inputMessages must be a non-empty array.");
    };
    for (index, entry) in inputs.iter().enumerate() {
        let label = format!("Mobile simulators input {index}");
        let vector = fixture_record(Some(entry), &label, &["command", "tag", "payload"], &["screen"])?;
        let Some(command) = vector.get("command").and_then(Value::as_object) else {
            return fail(format!("{label} command is invalid."));
        };
        if command.get("kind").and_then(Value::as_str).is_none() {
            return fail(format!("{label} command is invalid."));
        }
        let tag = vector.get("tag").and_then(Value::as_f64);
        if !tag.is_some_and(|tag| MOBILE_SIMULATOR_INPUT_TAGS.iter().any(|known| f64::from(*known) == tag)) {
            return fail(format!("{label} uses a tag phones never send."));
        }
        if vector.get("payload").and_then(Value::as_object).is_none() {
            return fail(format!("{label} payload is invalid."));
        }
    }
    let Some(screen_configs) = section_value.get("screenConfigs").and_then(Value::as_array) else {
        return fail("Mobile simulators screenConfigs must be an array.");
    };
    for (index, entry) in screen_configs.iter().enumerate() {
        let label = format!("Mobile simulators screen config {index}");
        let config = fixture_record(Some(entry), &label, &["tag", "payload", "screen"], &[])?;
        if config.get("tag").and_then(Value::as_f64).is_none()
            || config.get("payload").and_then(Value::as_object).is_none()
        {
            return fail(format!("{label} is invalid."));
        }
        if config.get("screen").is_some_and(|screen| screen != &Value::Null && screen.as_object().is_none()) {
            return fail(format!("{label} screen is invalid."));
        }
    }
    let mjpeg = fixture_record(
        section_value.get("mjpeg"),
        "Mobile simulators mjpeg",
        &["contentType", "streamBase64", "framesBase64", "unlengthedStreamBase64", "unlengthedFramesBase64"],
        &[],
    )?;
    let content_type = match mjpeg.get("contentType").and_then(Value::as_str) {
        Some(text) => text.to_owned(),
        None => match mjpeg.get("contentType") {
            Some(Value::Null) => "null".to_owned(),
            _ => String::new(),
        },
    };
    if !MJPEG_CONTENT_TYPE.as_ref().is_some_and(|regex| regex.is_match(&content_type)) {
        return fail("Mobile simulators mjpeg contentType is invalid.");
    }
    for (stream_key, frames_key) in
        [("streamBase64", "framesBase64"), ("unlengthedStreamBase64", "unlengthedFramesBase64")]
    {
        let stream = decoded_bytes(mjpeg.get(stream_key), &format!("Mobile simulators mjpeg {stream_key}"))?;
        let frames = mjpeg
            .get(frames_key)
            .and_then(Value::as_array)
            .filter(|frames| !frames.is_empty())
            .ok_or_else(|| ProtoError::new(format!("Mobile simulators mjpeg {frames_key} is empty.")))?;
        for frame in frames {
            let bytes = decoded_bytes(Some(frame), &format!("Mobile simulators mjpeg {frames_key}"))?;
            if bytes.len() < 4
                || bytes[0] != 0xff
                || bytes[1] != 0xd8
                || bytes[bytes.len() - 2] != 0xff
                || bytes[bytes.len() - 1] != 0xd9
            {
                return fail(format!("Mobile simulators mjpeg {frames_key} must hold complete JPEGs."));
            }
            if !stream.windows(bytes.len()).any(|window| window == bytes.as_slice()) {
                return fail(format!("Mobile simulators mjpeg {stream_key} must carry each frame."));
            }
        }
    }
    let refusal = crate::contract::parse_error_envelope(section_value.get("refusal"), "Mobile simulators refusal")?;
    if refusal.error.code != crate::tokens::ErrorCode::CapabilityDenied {
        return fail("Mobile simulators refusal must be capability_denied.");
    }

    // `{ ...section, listing, sharingOff, refusal }` with exact key order preserved.
    let mut out = section_value.clone();
    out.insert("listing", section_value.get("listing").cloned().unwrap_or(Value::Null));
    out.insert("sharingOff", sharing_off.clone());
    if let Ok(value) = aiden_json::to_value(&refusal) {
        out.insert("refusal", value);
    }
    Ok(Value::Object(out))
}

//! In-memory fake `cua-driver` 0.84.1 catalog and host/session fixture for deterministic tests
//! (`main/services/computer-use/fixtures/cua-driver-catalog.mjs`). Never controls the real macOS
//! screen or requests real TCC permissions.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use async_trait::async_trait;
use base64::Engine as _;
use tokio_util::sync::CancellationToken;

use crate::contract::{
    CUA_DRIVER_CAPABILITY_VERSION, CUA_DRIVER_TCC_HOST_BUNDLE_ID, CUA_DRIVER_TOOL_SCHEMA, CUA_DRIVER_VERSION,
    CuaDriverError, CuaDriverToolInfo, parse_cua_driver_tools,
};
use crate::driver::{CuaDriverCallOptions, CuaDriverHostFactory, CuaDriverHostLike, CuaDriverSessionLike};
use crate::state_machine::TargetPlatform;

/// Minimal valid 16x16 PNG encoded as base64 (matches the minimum 8x8 driver screenshot rule).
#[must_use]
pub fn fake_png_base64(width: u32, height: u32) -> String {
    let mut bytes = vec![137u8, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Minimal JPEG (SOI, SOF0 and EOI) of this size, encoded as base64 (`jpegHeaderBase64`).
#[must_use]
pub fn fake_jpeg_base64(width: u16, height: u16) -> String {
    let [h1, h0] = height.to_be_bytes();
    let [w1, w0] = width.to_be_bytes();
    let bytes = [0xff, 0xd8, 0xff, 0xc0, 0, 11, 8, h1, h0, w1, w0, 1, 1, 0x11, 0, 0xff, 0xd9];
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Every tool entry the pinned 0.84.1 driver lists, in the exact `tools/list` wire shape of
/// `toolListEntries` in `cua-driver-catalog.mjs` (generated from `TOOL_DEFINITIONS`), including the
/// batch, script, guide and browser tools the broker drops ([`UNFORWARDED_TOOLS`]).
const TOOL_LIST_ENTRIES_JSON: &str = r##"[{"name":"start_session","description":"Fake start_session","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"cursor_badge":{"type":"object","additionalProperties":false,"properties":{"show_session_label":{"type":"boolean"}},"required":[]},"cursor_motion":{"type":"object","additionalProperties":false,"properties":{"arc_flow":{"type":"number"},"arc_size":{"type":"number"},"dwell_after_click_ms":{"type":"number"},"effects":{"type":"object","additionalProperties":false,"properties":{"glow":{"type":"string","enum":["on","off","default"]},"magnet":{"type":"string","enum":["on","off","default"]},"ripple":{"type":"string","enum":["on","off","default"]},"squish":{"type":"string","enum":["on","off","default"]},"trail":{"type":"string","enum":["on","off","default"]}},"required":[]},"end_handle":{"type":"number"},"glide_duration_ms":{"type":"number"},"idle_hide_ms":{"type":"number"},"spring":{"type":"number"},"start_handle":{"type":"number"},"style":{"type":"string","enum":["signature_arc","spring_settle","magnetic","comet_swoop","adaptive","classic"]},"timing":{"type":"string","enum":["native","fitts","fixed","relaxed","steady","calm","deliberate"]},"turn_radius":{"type":"number"}},"required":[]},"cursor_theme":{"type":"object","additionalProperties":true,"properties":{"reduced_motion":{"type":"string","enum":["auto","on","off"],"default":"auto"},"theme_id":{"type":"string"}},"required":["theme_id"]}},"required":[],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["session.lifecycle.start"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"end_session","description":"Fake end_session","inputSchema":{"type":"object","properties":{"session":{"type":"string"}},"required":[],"additionalProperties":true},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["session.lifecycle.end"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"health_report","description":"Fake health_report","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"include":{"type":"array","items":{"type":"string"}},"skip":{"type":"array","items":{"type":"string"}}},"required":[],"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false},"capabilities":[],"risk":{"class":"observe","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"check_permissions","description":"Fake check_permissions","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"prompt":{"type":"boolean","default":false},"probe_direct_capture":{"type":"boolean"}},"required":[],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false},"capabilities":["system.permissions.tcc","system.permissions.tcc.accessibility","system.permissions.tcc.screen_recording"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"list_apps","description":"Fake list_apps","inputSchema":{"type":"object","properties":{"session":{"type":"string"}},"required":[],"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false},"capabilities":["app.list"],"risk":{"class":"observe","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"list_windows","description":"Fake list_windows","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"app":{"type":"string"},"on_screen_only":{"type":"boolean"}},"required":[],"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false},"capabilities":["window.list"],"risk":{"class":"observe","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"get_window_state","description":"Fake get_window_state","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"window_id":{"type":"integer"},"query":{"type":"string"},"include_accessibility_tree":{"type":"boolean"},"include_screenshot":{"type":"boolean"},"screenshot_out_file":{"type":"string"},"screenshot_format":{"type":"string","enum":["png","jpeg"]},"screenshot_quality":{"type":"integer","minimum":1,"maximum":95},"max_elements":{"type":"integer","minimum":1},"max_depth":{"type":"integer","minimum":1},"timeout_ms":{"type":"integer","minimum":100,"maximum":120000,"default":1000},"max_image_dimension":{"type":"integer","minimum":0},"tree_format":{"type":"string","enum":["markdown","elements","both"]},"since":{"type":"string"},"verbose":{"type":"boolean"},"full_output":{"type":"boolean"},"display_only":{"type":"boolean"}},"required":["pid","window_id"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false},"capabilities":["accessibility.window_state","accessibility.tree","accessibility.tree.structured","accessibility.tree.bounded","accessibility.element_tokens","screen.capture","screen.capture.window"],"risk":{"class":"observe","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"verify_state","description":"Fake verify_state","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer","minimum":1},"window_id":{"type":"integer"},"expect":{"type":"array","minItems":1,"maxItems":8,"items":{"type":"object","additionalProperties":false,"properties":{"element":{"type":"object","additionalProperties":false,"properties":{"enabled":{"type":"boolean"},"exists":{"type":"boolean"},"selected":{"type":"boolean"},"selector":{"type":"object","additionalProperties":false,"properties":{"label_contains":{"type":"string","minLength":1},"role":{"type":"string","minLength":1}},"required":[]},"value_equals":{"type":"string"}},"required":["selector"]},"window":{"type":"object","additionalProperties":false,"properties":{"bounds":{"type":"object","additionalProperties":false,"properties":{"height":{"type":"number"},"tolerance_px":{"type":"number","minimum":0,"maximum":100},"width":{"type":"number"},"x":{"type":"number"},"y":{"type":"number"}},"required":["x","y","width","height"]},"exists":{"type":"boolean"}},"required":[]}},"required":[]}},"include_screenshot":{"type":"boolean"},"stable_samples":{"type":"integer","minimum":1,"maximum":5,"default":2},"timeout_ms":{"type":"integer","minimum":0,"maximum":10000,"default":5000}},"required":["pid","window_id","expect"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false},"capabilities":["state.verify","state.verify.window","state.verify.element","state.observe.visual_evidence"],"risk":{"class":"observe","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"bring_to_front","description":"Fake bring_to_front","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"window_id":{"type":"integer"}},"required":["pid"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["window.activate"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"click","description":"Fake click","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"window_id":{"type":"integer"},"element_token":{"type":"string","pattern":"^s[0-9a-f]{8}:[0-9]+$"},"capture_id":{"type":"string"},"x":{"type":"number"},"y":{"type":"number"},"action":{"type":"string"},"button":{"type":"string","enum":["left","right","middle"]},"count":{"type":"integer"},"modifier":{"type":"array","items":{"type":"string"}},"from_zoom":{"type":"boolean"},"debug_image_out":{"type":"string"},"delivery_mode":{"type":"string","enum":["background","foreground"]},"scope":{"type":"string","enum":["window","desktop"]},"post_action_wait":{"type":"string","enum":["default","none"]},"ui_tree_revision":{"type":"integer","minimum":0},"target":{"type":"object","additionalProperties":true,"properties":{"kind":{"type":"string","enum":["window","desktop"]},"pid":{"type":"integer","minimum":0},"window_id":{"type":"integer","minimum":0},"display_id":{"type":"string"}},"required":["kind"]}},"required":[],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["input.pointer.click","input.pointer.click.left","accessibility.element_tokens","input.delivery_mode"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1},"outputSchema":{"type":"object","anyOf":[{"type":"object","additionalProperties":false,"properties":{"committed":{"anyOf":[{"oneOf":[{"const":"committed","type":"string"},{"const":"not_committed","type":"string"},{"const":"unproven","type":"string"}]},{"type":"null"}]},"effect":{"type":"string","enum":["confirmed","partial","unverifiable","suspected_noop","refused"]},"route":{"type":"string"},"delivery":{"type":"object"},"evidence":{"type":"array"},"escalation":{"type":"object"},"summary":{"type":"string"},"error":{"type":"object"},"fast_path":{"type":"object"},"hint":{"type":"string"},"next_call":{"type":"object"}},"required":["effect","route"]},{"type":"object","additionalProperties":true,"anyOf":[{"required":["refusal"]},{"required":["status"]},{"required":["code"]}]}]}},
{"name":"double_click","description":"Fake double_click","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"x":{"type":"number"},"y":{"type":"number"},"window_id":{"type":"integer"},"element_token":{"type":"string","pattern":"^s[0-9a-f]{8}:[0-9]+$"},"delivery_mode":{"type":"string","enum":["background","foreground"]},"post_action_wait":{"type":"string","enum":["default","none"]},"ui_tree_revision":{"type":"integer","minimum":0}},"required":[],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["input.pointer.click","input.pointer.click.left","input.pointer.click.double","accessibility.element_tokens","input.delivery_mode"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1},"outputSchema":{"type":"object","anyOf":[{"type":"object","additionalProperties":false,"properties":{"committed":{"anyOf":[{"oneOf":[{"const":"committed","type":"string"},{"const":"not_committed","type":"string"},{"const":"unproven","type":"string"}]},{"type":"null"}]},"effect":{"type":"string","enum":["confirmed","partial","unverifiable","suspected_noop","refused"]},"route":{"type":"string"},"delivery":{"type":"object"},"evidence":{"type":"array"},"escalation":{"type":"object"},"summary":{"type":"string"},"error":{"type":"object"},"fast_path":{"type":"object"},"hint":{"type":"string"},"next_call":{"type":"object"}},"required":["effect","route"]},{"type":"object","additionalProperties":true,"anyOf":[{"required":["refusal"]},{"required":["status"]},{"required":["code"]}]}]}},
{"name":"right_click","description":"Fake right_click","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"element_token":{"type":"string","pattern":"^s[0-9a-f]{8}:[0-9]+$"},"window_id":{"type":"integer"},"x":{"type":"number"},"y":{"type":"number"},"modifier":{"type":"array","items":{"type":"string"}},"delivery_mode":{"type":"string","enum":["background","foreground"]},"post_action_wait":{"type":"string","enum":["default","none"]},"ui_tree_revision":{"type":"integer","minimum":0}},"required":[],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["input.pointer.click","input.pointer.click.right","accessibility.element_tokens","input.delivery_mode"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1},"outputSchema":{"type":"object","anyOf":[{"type":"object","additionalProperties":false,"properties":{"committed":{"anyOf":[{"oneOf":[{"const":"committed","type":"string"},{"const":"not_committed","type":"string"},{"const":"unproven","type":"string"}]},{"type":"null"}]},"effect":{"type":"string","enum":["confirmed","partial","unverifiable","suspected_noop","refused"]},"route":{"type":"string"},"delivery":{"type":"object"},"evidence":{"type":"array"},"escalation":{"type":"object"},"summary":{"type":"string"},"error":{"type":"object"},"fast_path":{"type":"object"},"hint":{"type":"string"},"next_call":{"type":"object"}},"required":["effect","route"]},{"type":"object","additionalProperties":true,"anyOf":[{"required":["refusal"]},{"required":["status"]},{"required":["code"]}]}]}},
{"name":"drag","description":"Fake drag","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"window_id":{"type":"integer"},"from_x":{"type":"number"},"from_y":{"type":"number"},"to_x":{"type":"number"},"to_y":{"type":"number"},"duration_ms":{"type":"integer","minimum":0,"maximum":10000},"steps":{"type":"integer","minimum":1,"maximum":200},"modifier":{"type":"array","items":{"type":"string"}},"button":{"type":"string","enum":["left","right","middle"]},"from_zoom":{"type":"boolean"},"scope":{"type":"string","enum":["window","desktop"],"default":"window"},"delivery_mode":{"type":"string","enum":["background","foreground"]},"post_action_wait":{"type":"string","enum":["default","none"]},"ui_tree_revision":{"type":"integer","minimum":0},"target":{"type":"object","additionalProperties":true,"properties":{"kind":{"type":"string","enum":["window","desktop"]},"pid":{"type":"integer","minimum":0},"window_id":{"type":"integer","minimum":0},"display_id":{"type":"string"}},"required":["kind"]}},"required":["from_x","from_y","to_x","to_y"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["input.pointer.drag","input.delivery_mode"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1},"outputSchema":{"type":"object","anyOf":[{"type":"object","additionalProperties":false,"properties":{"committed":{"anyOf":[{"oneOf":[{"const":"committed","type":"string"},{"const":"not_committed","type":"string"},{"const":"unproven","type":"string"}]},{"type":"null"}]},"effect":{"type":"string","enum":["confirmed","partial","unverifiable","suspected_noop","refused"]},"route":{"type":"string"},"delivery":{"type":"object"},"evidence":{"type":"array"},"escalation":{"type":"object"},"summary":{"type":"string"},"error":{"type":"object"},"fast_path":{"type":"object"},"hint":{"type":"string"},"next_call":{"type":"object"}},"required":["effect","route"]},{"type":"object","additionalProperties":true,"anyOf":[{"required":["refusal"]},{"required":["status"]},{"required":["code"]}]}]}},
{"name":"scroll","description":"Fake scroll","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"direction":{"type":"string","enum":["up","down","left","right"]},"by":{"type":"string","enum":["line","page"]},"amount":{"type":"integer","minimum":1,"maximum":50},"window_id":{"type":"integer"},"element_token":{"type":"string","pattern":"^s[0-9a-f]{8}:[0-9]+$"},"x":{"type":"number"},"y":{"type":"number"},"scope":{"type":"string","enum":["window","desktop"],"default":"window"},"delivery_mode":{"type":"string","enum":["background","foreground"]},"post_action_wait":{"type":"string","enum":["default","none"]},"ui_tree_revision":{"type":"integer","minimum":0},"target":{"type":"object","additionalProperties":true,"properties":{"kind":{"type":"string","enum":["window","desktop"]},"pid":{"type":"integer","minimum":0},"window_id":{"type":"integer","minimum":0},"display_id":{"type":"string"}},"required":["kind"]}},"required":["direction"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["input.pointer.scroll","accessibility.element_tokens","input.delivery_mode","input.scroll.coordinates"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1},"outputSchema":{"type":"object","anyOf":[{"type":"object","additionalProperties":false,"properties":{"committed":{"anyOf":[{"oneOf":[{"const":"committed","type":"string"},{"const":"not_committed","type":"string"},{"const":"unproven","type":"string"}]},{"type":"null"}]},"effect":{"type":"string","enum":["confirmed","partial","unverifiable","suspected_noop","refused"]},"route":{"type":"string"},"delivery":{"type":"object"},"evidence":{"type":"array"},"escalation":{"type":"object"},"summary":{"type":"string"},"error":{"type":"object"},"fast_path":{"type":"object"},"hint":{"type":"string"},"next_call":{"type":"object"}},"required":["effect","route"]},{"type":"object","additionalProperties":true,"anyOf":[{"required":["refusal"]},{"required":["status"]},{"required":["code"]}]}]}},
{"name":"type_text","description":"Fake type_text","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"text":{"type":"string"},"literal":{"type":"boolean"},"window_id":{"type":"integer"},"element_token":{"type":"string","pattern":"^s[0-9a-f]{8}:[0-9]+$"},"x":{"type":"number"},"y":{"type":"number"},"delay_ms":{"type":"integer","minimum":0,"maximum":200},"scope":{"type":"string","enum":["window","desktop"],"default":"window"},"delivery_mode":{"type":"string","enum":["background","foreground"]},"locked_input":{"type":"boolean"},"post_action_wait":{"type":"string","enum":["default","none"]},"ui_tree_revision":{"type":"integer","minimum":0},"target":{"type":"object","additionalProperties":true,"properties":{"kind":{"type":"string","enum":["window","desktop"]},"pid":{"type":"integer","minimum":0},"window_id":{"type":"integer","minimum":0},"display_id":{"type":"string"}},"required":["kind"]}},"required":["text"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["input.keyboard.type","input.keyboard.type.terminal_safe","accessibility.element_tokens","input.delivery_mode"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1},"outputSchema":{"type":"object","anyOf":[{"type":"object","additionalProperties":false,"properties":{"committed":{"anyOf":[{"oneOf":[{"const":"committed","type":"string"},{"const":"not_committed","type":"string"},{"const":"unproven","type":"string"}]},{"type":"null"}]},"effect":{"type":"string","enum":["confirmed","partial","unverifiable","suspected_noop","refused"]},"route":{"type":"string"},"delivery":{"type":"object"},"evidence":{"type":"array"},"escalation":{"type":"object"},"summary":{"type":"string"},"error":{"type":"object"},"fast_path":{"type":"object"},"hint":{"type":"string"},"next_call":{"type":"object"}},"required":["effect","route"]},{"type":"object","additionalProperties":true,"anyOf":[{"required":["refusal"]},{"required":["status"]},{"required":["code"]}]}]}},
{"name":"press_key","description":"Fake press_key","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"key":{"type":"string"},"modifiers":{"type":"array","items":{"type":"string"}},"window_id":{"type":"integer"},"element_token":{"type":"string","pattern":"^s[0-9a-f]{8}:[0-9]+$"},"x":{"type":"number"},"y":{"type":"number"},"scope":{"type":"string","enum":["window","desktop"],"default":"window"},"delivery_mode":{"type":"string","enum":["background","foreground"]},"locked_input":{"type":"boolean"},"post_action_wait":{"type":"string","enum":["default","none"]},"ui_tree_revision":{"type":"integer","minimum":0},"target":{"type":"object","additionalProperties":true,"properties":{"kind":{"type":"string","enum":["window","desktop"]},"pid":{"type":"integer","minimum":0},"window_id":{"type":"integer","minimum":0},"display_id":{"type":"string"}},"required":["kind"]}},"required":["key"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["input.keyboard.press","accessibility.element_tokens","input.delivery_mode"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1},"outputSchema":{"type":"object","anyOf":[{"type":"object","additionalProperties":false,"properties":{"committed":{"anyOf":[{"oneOf":[{"const":"committed","type":"string"},{"const":"not_committed","type":"string"},{"const":"unproven","type":"string"}]},{"type":"null"}]},"effect":{"type":"string","enum":["confirmed","partial","unverifiable","suspected_noop","refused"]},"route":{"type":"string"},"delivery":{"type":"object"},"evidence":{"type":"array"},"escalation":{"type":"object"},"summary":{"type":"string"},"error":{"type":"object"},"fast_path":{"type":"object"},"hint":{"type":"string"},"next_call":{"type":"object"}},"required":["effect","route"]},{"type":"object","additionalProperties":true,"anyOf":[{"required":["refusal"]},{"required":["status"]},{"required":["code"]}]}]}},
{"name":"hotkey","description":"Fake hotkey","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"keys":{"type":"array","items":{"type":"string"},"minItems":2},"x":{"type":"number"},"y":{"type":"number"},"window_id":{"type":"integer"},"element_token":{"type":"string","pattern":"^s[0-9a-f]{8}:[0-9]+$"},"scope":{"type":"string","enum":["window","desktop"],"default":"window"},"delivery_mode":{"type":"string","enum":["background","foreground"]},"post_action_wait":{"type":"string","enum":["default","none"]},"ui_tree_revision":{"type":"integer","minimum":0},"target":{"type":"object","additionalProperties":true,"properties":{"kind":{"type":"string","enum":["window","desktop"]},"pid":{"type":"integer","minimum":0},"window_id":{"type":"integer","minimum":0},"display_id":{"type":"string"}},"required":["kind"]}},"required":["keys"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["input.keyboard.hotkey","input.delivery_mode"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1},"outputSchema":{"type":"object","anyOf":[{"type":"object","additionalProperties":false,"properties":{"committed":{"anyOf":[{"oneOf":[{"const":"committed","type":"string"},{"const":"not_committed","type":"string"},{"const":"unproven","type":"string"}]},{"type":"null"}]},"effect":{"type":"string","enum":["confirmed","partial","unverifiable","suspected_noop","refused"]},"route":{"type":"string"},"delivery":{"type":"object"},"evidence":{"type":"array"},"escalation":{"type":"object"},"summary":{"type":"string"},"error":{"type":"object"},"fast_path":{"type":"object"},"hint":{"type":"string"},"next_call":{"type":"object"}},"required":["effect","route"]},{"type":"object","additionalProperties":true,"anyOf":[{"required":["refusal"]},{"required":["status"]},{"required":["code"]}]}]}},
{"name":"set_value","description":"Fake set_value","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer"},"window_id":{"type":"integer"},"element_token":{"type":"string","pattern":"^s[0-9a-f]{8}:[0-9]+$"},"value":{"type":"string"},"post_action_wait":{"type":"string","enum":["default","none"]},"ui_tree_revision":{"type":"integer","minimum":0}},"required":["value"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["input.keyboard.type","accessibility.element_tokens"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1},"outputSchema":{"type":"object","anyOf":[{"type":"object","additionalProperties":false,"properties":{"committed":{"anyOf":[{"oneOf":[{"const":"committed","type":"string"},{"const":"not_committed","type":"string"},{"const":"unproven","type":"string"}]},{"type":"null"}]},"effect":{"type":"string","enum":["confirmed","partial","unverifiable","suspected_noop","refused"]},"route":{"type":"string"},"delivery":{"type":"object"},"evidence":{"type":"array"},"escalation":{"type":"object"},"summary":{"type":"string"},"error":{"type":"object"},"fast_path":{"type":"object"},"hint":{"type":"string"},"next_call":{"type":"object"}},"required":["effect","route"]},{"type":"object","additionalProperties":true,"anyOf":[{"required":["refusal"]},{"required":["status"]},{"required":["code"]}]}]}},
{"name":"invoke_menu","description":"Fake invoke_menu","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer","minimum":1},"window_id":{"type":"integer","minimum":1},"delivery_mode":{"type":"string","enum":["background","foreground"]},"path":{"type":"array","minItems":1,"maxItems":16,"items":{"type":"string","minLength":1,"maxLength":200}}},"required":["pid","window_id","path"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["menu.path.invoke","accessibility.menu.native","input.delivery_mode"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1},"outputSchema":{"type":"object","anyOf":[{"type":"object","additionalProperties":false,"properties":{"committed":{"anyOf":[{"oneOf":[{"const":"committed","type":"string"},{"const":"not_committed","type":"string"},{"const":"unproven","type":"string"}]},{"type":"null"}]},"effect":{"type":"string","enum":["confirmed","partial","unverifiable","suspected_noop","refused"]},"route":{"type":"string"},"delivery":{"type":"object"},"evidence":{"type":"array"},"escalation":{"type":"object"},"summary":{"type":"string"},"error":{"type":"object"},"fast_path":{"type":"object"},"hint":{"type":"string"},"next_call":{"type":"object"}},"required":["effect","route"]},{"type":"object","additionalProperties":true,"anyOf":[{"required":["refusal"]},{"required":["status"]},{"required":["code"]}]}]}},
{"name":"set_window_frame","description":"Fake set_window_frame","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"pid":{"type":"integer","minimum":1},"window_id":{"type":"integer","minimum":1},"x":{"type":"number"},"y":{"type":"number"},"width":{"type":"number","minimum":1},"height":{"type":"number","minimum":1}},"required":["pid","window_id","x","y","width","height"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["window.frame.set"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1},"outputSchema":{"type":"object","anyOf":[{"type":"object","additionalProperties":false,"properties":{"committed":{"anyOf":[{"oneOf":[{"const":"committed","type":"string"},{"const":"not_committed","type":"string"},{"const":"unproven","type":"string"}]},{"type":"null"}]},"effect":{"type":"string","enum":["confirmed","partial","unverifiable","suspected_noop","refused"]},"route":{"type":"string"},"delivery":{"type":"object"},"evidence":{"type":"array"},"escalation":{"type":"object"},"summary":{"type":"string"},"error":{"type":"object"},"fast_path":{"type":"object"},"hint":{"type":"string"},"next_call":{"type":"object"}},"required":["effect","route"]},{"type":"object","additionalProperties":true,"anyOf":[{"required":["refusal"]},{"required":["status"]},{"required":["code"]}]}]}},
{"name":"run_steps","description":"Fake run_steps","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"steps":{"type":"array","minItems":1,"maxItems":64,"items":{"type":"object","additionalProperties":true,"properties":{"tool":{"type":"string","enum":["click","double_click","right_click","set_value","type_text","press_key","hotkey","scroll","drag","move_cursor"]},"args":{"type":"object"},"wait_for":{"type":"object"},"expect":{"type":"array","maxItems":4,"items":{"type":"object"}},"timeout_ms":{"type":"integer","minimum":0,"maximum":10000}}}},"delay_ms":{"type":"integer","minimum":0,"maximum":2000},"pid":{"type":"integer"},"window_id":{"type":"integer"},"app":{"type":"string"},"window":{"type":"string"},"delivery_mode":{"type":"string","enum":["background","foreground"]},"foreground_fallback":{"type":"boolean"},"observe":{"type":"object"}},"required":["steps"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["input.batch","input.delivery_mode"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"run_script","description":"Fake run_script","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"script":{"type":"string","minLength":1,"maxLength":65536},"timeout_ms":{"type":"integer","minimum":100,"maximum":120000},"max_calls":{"type":"integer","minimum":1,"maximum":500}},"required":["script"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["input.script"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"get_guide","description":"Fake get_guide","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"topic":{"type":"string"}},"required":[],"additionalProperties":true},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":[],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"browser_select","description":"Fake browser_select","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"target_id":{"type":"string"},"tab_id":{"type":"string"},"ref":{"type":"string"},"label":{"type":"string"},"value":{"type":"string"}},"required":["target_id","tab_id","ref"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":[],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"browser_motion_policy","description":"Fake browser_motion_policy","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"mode":{"type":"string"}},"required":[],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":[],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"agent_display","description":"Fake agent_display","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"action":{"type":"string"}},"required":["action"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":[],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1}},
{"name":"set_agent_cursor_badge","description":"Fake set_agent_cursor_badge","inputSchema":{"type":"object","properties":{"session":{"type":"string"},"show_session_label":{"type":"boolean"}},"required":[],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false},"capabilities":["agent_cursor.set_badge"],"risk":{"class":"act","enforcement":"reviewed","operation_sensitive":false,"version":1}}]"##;

/// Tools 0.84.1 lists that Aiden's broker allowlist drops (`UNFORWARDED_TOOLS`): a batch or script
/// call would run many actions past Aiden's per-action approval, `get_guide` is replaced by Aiden's
/// own guidance, and the browser, virtual-display and cursor-badge tools stay off the desktop allowlist. `run_actions` is
/// never listed.
pub const UNFORWARDED_TOOLS: [&str; 8] = [
    "run_steps",
    "run_actions",
    "run_script",
    "get_guide",
    "browser_select",
    "browser_motion_policy",
    "agent_display",
    "set_agent_cursor_badge",
];

/// The 0.84.1 `tools/list` entries for `names` (`toolListEntries`); unknown names are skipped.
#[must_use]
pub fn tool_list_entries(names: &[&str]) -> Vec<Value> {
    let all = aiden_json::parse(TOOL_LIST_ENTRIES_JSON).unwrap_or_else(|e| panic!("valid pinned catalog JSON: {e}"));
    let all = all.as_array().cloned().unwrap_or_default();
    names
        .iter()
        .filter_map(|name| {
            all.iter()
                .find(|entry| entry.as_object().and_then(|o| o.get("name")).and_then(Value::as_str) == Some(name))
                .cloned()
        })
        .collect()
}

/// The full 0.84.1 `tools/list` result for `names` (`toolListResult`).
#[must_use]
pub fn tool_list_result(names: &[&str]) -> Value {
    json!({
        "tools": tool_list_entries(names),
        "capability_version": CUA_DRIVER_CAPABILITY_VERSION,
        "schema_version": CUA_DRIVER_TOOL_SCHEMA,
        "enforcement_adapters": [{ "id": "os_permission_prompt", "state": "enforced" }],
    })
}

/// Every tool name in the pinned 0.84.1 fixture catalog (`Object.keys(TOOL_DEFINITIONS)`).
pub const ALL_FIXTURE_TOOLS: [&str; 27] = [
    "start_session",
    "end_session",
    "health_report",
    "check_permissions",
    "list_apps",
    "list_windows",
    "get_window_state",
    "verify_state",
    "bring_to_front",
    "click",
    "double_click",
    "right_click",
    "drag",
    "scroll",
    "type_text",
    "press_key",
    "hotkey",
    "set_value",
    "invoke_menu",
    "set_window_frame",
    "run_steps",
    "run_script",
    "get_guide",
    "browser_select",
    "browser_motion_policy",
    "agent_display",
    "set_agent_cursor_badge",
];

/// Returns the pinned 0.84.1 `tools/list` envelope the broker forwards: exactly the allowlisted tools
/// (`toolListResult([...CUA_DRIVER_ALLOWED_TOOLS])` in `cua-driver-catalog.mjs`).
#[must_use]
pub fn pinned_tools_list_envelope() -> Value {
    tool_list_result(&crate::contract::CUA_DRIVER_ALLOWED_TOOLS)
}

/// Returns the parsed pinned tool catalog.
#[must_use]
pub fn pinned_tool_catalog() -> BTreeMap<String, CuaDriverToolInfo> {
    parse_cua_driver_tools(&pinned_tools_list_envelope()).map(|c| c.tools).unwrap_or_default()
}

/// Builds a healthy `health_report` tool result.
#[must_use]
pub fn fake_health_report_result(overrides: Option<&Object>) -> Value {
    let mut sc = json!({
        "overall": "ok",
        "platform": "darwin",
        "schema_version": CUA_DRIVER_TOOL_SCHEMA,
        "driver_version": CUA_DRIVER_VERSION,
        "checks": [
            { "name": "binary_version", "status": "pass" },
            { "name": "platform_supported", "status": "pass" },
            { "name": "session_active", "status": "pass" }
        ]
    });
    if let (Some(base), Some(ovr)) = (sc.as_object_mut(), overrides) {
        for (k, v) in ovr.iter() {
            base.insert(k.as_str(), v.clone());
        }
    }
    json!({ "content": [{ "type": "text", "text": "ok" }], "structuredContent": sc })
}

/// Builds a `check_permissions` tool result attributed to the pinned embedded host.
#[must_use]
pub fn fake_permissions_result(accessibility: bool, screen_recording: bool, overrides: Option<&Object>) -> Value {
    let mut sc = json!({
        "accessibility": accessibility,
        "screen_recording": screen_recording,
        "input_monitoring": false,
        "secure_event_input_enabled": false,
        "screen_recording_capturable": Value::Null,
        "source": {
            "attribution": "host",
            "embedded": true,
            "host_bundle_id": CUA_DRIVER_TCC_HOST_BUNDLE_ID,
            "disclaim_env": false
        }
    });
    if let (Some(base), Some(ovr)) = (sc.as_object_mut(), overrides) {
        for (k, v) in ovr.iter() {
            base.insert(k.as_str(), v.clone());
        }
    }
    json!({ "content": [{ "type": "text", "text": "ok" }], "structuredContent": sc })
}

/// Recorded tool call on [`FakeCuaDriverHost`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedDriverCall {
    /// Driver tool name.
    pub name: String,
    /// Arguments object.
    pub args: Object,
}

type FakeDriverHandler = Arc<dyn Fn(&str, &Object) -> Result<Value, CuaDriverError> + Send + Sync>;

/// Configurable fake driver session & host factory for tests and offline e2e harnesses.
pub struct FakeCuaDriver {
    catalog: BTreeMap<String, CuaDriverToolInfo>,
    calls: Arc<Mutex<Vec<RecordedDriverCall>>>,
    handler: FakeDriverHandler,
    shutdown_count: Arc<Mutex<usize>>,
}

impl FakeCuaDriver {
    /// Creates a fake driver with a custom tool handler.
    #[must_use]
    pub fn with_handler<F>(handler: F) -> Self
    where
        F: Fn(&str, &Object) -> Result<Value, CuaDriverError> + Send + Sync + 'static,
    {
        Self {
            catalog: pinned_tool_catalog(),
            calls: Arc::new(Mutex::new(Vec::new())),
            handler: Arc::new(handler),
            shutdown_count: Arc::new(Mutex::new(0)),
        }
    }

    /// Creates a fake driver pre-populated with a running Finder app/window and granted permissions.
    #[must_use]
    pub fn default_macos_desktop() -> Self {
        let (png, jpeg) = (fake_png_base64(800, 600), fake_jpeg_base64(800, 600));
        Self::with_handler(move |name, args| match name {
            "health_report" => Ok(fake_health_report_result(None)),
            "check_permissions" => Ok(fake_permissions_result(true, true, None)),
            "list_apps" => Ok(json!({
                "content": [{ "type": "text", "text": "ok" }],
                "structuredContent": {
                    "apps": [
                        { "pid": 100, "name": "Finder", "bundle_id": "com.apple.finder", "running": true, "active": true },
                        { "pid": 200, "name": "TextEdit", "bundle_id": "com.apple.TextEdit", "running": true, "active": false }
                    ]
                }
            })),
            "list_windows" => Ok(json!({
                "content": [{ "type": "text", "text": "ok" }],
                "structuredContent": {
                    "windows": [
                        { "pid": 100, "window_id": 1001, "app_name": "Finder", "title": "Desktop", "z_index": 10, "is_on_screen": true, "bounds": { "x": 0, "y": 0, "width": 800, "height": 600 } },
                        { "pid": 200, "window_id": 2001, "app_name": "TextEdit", "title": "Untitled", "z_index": 5, "is_on_screen": true, "bounds": { "x": 40, "y": 40, "width": 640, "height": 480 } }
                    ]
                }
            })),
            "get_window_state" => {
                let include_shot = args.get("include_screenshot") == Some(&Value::Bool(true));
                let mut content = vec![json!({ "type": "text", "text": "ok" })];
                if include_shot {
                    let (data, mime) = if args.get("screenshot_format").and_then(Value::as_str) == Some("jpeg") {
                        (&jpeg, "image/jpeg")
                    } else {
                        (&png, "image/png")
                    };
                    content.push(json!({ "type": "image", "data": data.clone(), "mimeType": mime }));
                }
                Ok(json!({
                    "content": content,
                    "structuredContent": {
                        "snapshot_id": "snap-0001",
                        "screenshot_width": 800,
                        "screenshot_height": 600,
                        "total_element_count": 2,
                        "elements": [
                            { "element_index": 0, "element_token": "s00000001:0", "role": "AXButton", "label": "Save", "enabled": true, "frame": { "x": 10, "y": 10, "width": 80, "height": 30 }, "screenshot_frame": { "x": 10, "y": 10, "width": 80, "height": 30 } },
                            { "element_index": 1, "element_token": "s00000001:1", "role": "AXTextField", "label": "Notes", "value": "", "enabled": true, "frame": { "x": 10, "y": 50, "width": 200, "height": 30 }, "screenshot_frame": { "x": 10, "y": 50, "width": 200, "height": 30 } }
                        ]
                    }
                }))
            }
            "verify_state" => Ok(json!({
                "content": [{ "type": "text", "text": "ok" }],
                "structuredContent": {
                    "status": "satisfied",
                    "stable": true,
                    "samples": 2,
                    "elapsed_ms": 15,
                    "predicates": [{ "index": 0, "status": "satisfied" }]
                }
            })),
            "bring_to_front" => Ok(json!({
                "content": [{ "type": "text", "text": "ok" }],
                "structuredContent": { "activated": true }
            })),
            _ => Ok(json!({
                "content": [{ "type": "text", "text": "ok" }],
                "structuredContent": {
                    "effect": "confirmed",
                    "route": "accessibility",
                    "delivery": { "mode": "background" }
                }
            })),
        })
    }

    /// Invokes the configured handler directly (for in-process bridge fixtures).
    #[must_use]
    pub fn call(&self, name: &str, args: &Object) -> Value {
        (self.handler)(name, args)
            .unwrap_or_else(|err| json!({ "isError": true, "content": [{ "type": "text", "text": err.message }] }))
    }

    /// Overrides the advertised tool catalog.
    #[must_use]
    pub fn with_catalog(mut self, catalog: BTreeMap<String, CuaDriverToolInfo>) -> Self {
        self.catalog = catalog;
        self
    }

    /// Removes a capability from a tool in the catalog (for capability-rejection tests).
    #[must_use]
    pub fn without_capability(mut self, tool: &str, capability: &str) -> Self {
        if let Some(info) = self.catalog.get_mut(tool) {
            info.capabilities.remove(capability);
        }
        self
    }

    /// Returns a snapshot of recorded tool calls.
    #[must_use]
    pub fn calls(&self) -> Vec<RecordedDriverCall> {
        self.calls.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Returns how many times `shutdown()` was called.
    #[must_use]
    pub fn shutdowns(&self) -> usize {
        *self.shutdown_count.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Wraps this fake as a [`CuaDriverHostLike`].
    #[must_use]
    pub fn host(&self) -> Arc<dyn CuaDriverHostLike> {
        Arc::new(FakeHost {
            catalog: self.catalog.clone(),
            calls: Arc::clone(&self.calls),
            handler: Arc::clone(&self.handler),
            shutdown_count: Arc::clone(&self.shutdown_count),
        })
    }

    /// Wraps this fake as a [`CuaDriverHostFactory`].
    #[must_use]
    pub fn factory(&self) -> Arc<dyn CuaDriverHostFactory> {
        let host = self.host();
        Arc::new(FakeFactory { host })
    }
}

struct FakeSession {
    catalog: BTreeMap<String, CuaDriverToolInfo>,
    calls: Arc<Mutex<Vec<RecordedDriverCall>>>,
    handler: FakeDriverHandler,
    closed: Mutex<bool>,
}

#[async_trait]
impl CuaDriverSessionLike for FakeSession {
    /// A desktop fake is a Mac wherever the test runs.
    fn platform(&self) -> Option<TargetPlatform> {
        Some(TargetPlatform::Darwin)
    }

    fn ready(&self) -> bool {
        !*self.closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn tool_catalog(&self) -> BTreeMap<String, CuaDriverToolInfo> {
        self.catalog.clone()
    }

    fn supports(&self, tool: &str, capability: &str) -> bool {
        self.catalog.get(tool).is_some_and(|i| i.capabilities.contains(capability))
    }

    async fn call_tool(
        &self,
        name: &str,
        args: Object,
        options: CuaDriverCallOptions,
    ) -> Result<Value, CuaDriverError> {
        if options.cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(CuaDriverError::new("cancelled", "Computer Use was cancelled."));
        }
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(RecordedDriverCall { name: name.to_owned(), args: args.clone() });
        (self.handler)(name, &args)
    }

    async fn close(&self) -> Result<(), CuaDriverError> {
        *self.closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        Ok(())
    }
}

struct FakeHost {
    catalog: BTreeMap<String, CuaDriverToolInfo>,
    calls: Arc<Mutex<Vec<RecordedDriverCall>>>,
    handler: FakeDriverHandler,
    shutdown_count: Arc<Mutex<usize>>,
}

#[async_trait]
impl CuaDriverHostLike for FakeHost {
    async fn create_session(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverSessionLike>, CuaDriverError> {
        if cancel.is_cancelled() {
            return Err(CuaDriverError::new("cancelled", "Computer Use startup was cancelled."));
        }
        Ok(Arc::new(FakeSession {
            catalog: self.catalog.clone(),
            calls: Arc::clone(&self.calls),
            handler: Arc::clone(&self.handler),
            closed: Mutex::new(false),
        }))
    }

    async fn shutdown(&self) -> Result<(), CuaDriverError> {
        *self.shutdown_count.lock().unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        Ok(())
    }
}

struct FakeFactory {
    host: Arc<dyn CuaDriverHostLike>,
}

#[async_trait]
impl CuaDriverHostFactory for FakeFactory {
    async fn create_host(&self, cancel: CancellationToken) -> Result<Arc<dyn CuaDriverHostLike>, CuaDriverError> {
        if cancel.is_cancelled() {
            return Err(CuaDriverError::new("cancelled", "Computer Use startup was cancelled."));
        }
        Ok(Arc::clone(&self.host))
    }
}

/// Helper to build a single tool entry for custom catalog tests.
#[must_use]
pub fn minimal_tool_info(name: &str, caps: &[&str]) -> CuaDriverToolInfo {
    CuaDriverToolInfo {
        name: name.to_owned(),
        description: None,
        input_schema: Some(
            json!({ "type": "object", "properties": { "session": { "type": "string" } }, "additionalProperties": false }),
        ),
        capabilities: caps.iter().map(|c| (*c).to_owned()).collect::<BTreeSet<_>>(),
        read_only: None,
        destructive: None,
        idempotent: None,
        open_world: None,
    }
}

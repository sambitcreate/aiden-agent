//! port-of: main/handlers/phase2-parse.test.ts
//!
//! The skill half; the MCP server half is in `aiden-mcp`.

use aiden_config::guards::{SAFE_NAME_CHARACTERS, SKILL_INSTRUCTION_BYTES, parse_skill};
use aiden_json::{Value, json};

fn refusal(value: Value) -> String {
    parse_skill(&value).unwrap_err()
}

/// ts: parseSkill parses a complete skill payload
#[test]
fn parse_skill_parses_a_complete_skill_payload() {
    let skill = json!({
        "id": "summarize",
        "name": "Summarize",
        "description": "Summarize text",
        "instructions": "Be concise.",
        "enabled": false
    });
    assert_eq!(parse_skill(&skill), Ok(skill));
}

/// ts: parseSkill applies defaults for optional fields
#[test]
fn parse_skill_applies_defaults_for_optional_fields() {
    assert_eq!(
        parse_skill(&json!({ "id": "x", "name": "X" })),
        Ok(json!({ "id": "x", "name": "X", "description": "", "instructions": "", "enabled": true }))
    );
}

/// ts: parseSkill rejects non-object payloads and missing required fields
#[test]
fn parse_skill_rejects_non_object_payloads_and_missing_required_fields() {
    assert!(refusal(Value::Null).contains("Invalid skill payload"));
    assert!(refusal(json!("hi")).contains("Invalid skill payload"));
    let missing_id = "Expected non-empty string for \"id\"";
    assert!(refusal(json!({})).contains(missing_id));
    assert!(refusal(json!({ "id": "x" })).contains("Expected non-empty string for \"name\""));
    assert!(refusal(json!({ "id": "", "name": "x" })).contains(missing_id));
    assert!(refusal(json!({ "id": "   ", "name": "x" })).contains(missing_id));
}

/// ts: parseSkill rejects oversized configured-skill fields before persistence
#[test]
fn parse_skill_rejects_oversized_configured_skill_fields_before_persistence() {
    let limits = "configured-skill safety limits";
    assert!(refusal(json!({ "id": "x", "name": "n".repeat(SAFE_NAME_CHARACTERS + 1) })).contains(limits));
    let instructions = "i".repeat(SKILL_INSTRUCTION_BYTES + 1);
    assert!(refusal(json!({ "id": "x", "name": "X", "instructions": instructions })).contains(limits));
}

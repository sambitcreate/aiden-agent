//! `main/services/pi-session-migration.ts`: the content-free Pi session migration receipt and
//! the strict parser the store/rollout logic uses before trusting one. The v3→v4 promotion
//! itself lands with the journal repository.

use std::path::Path;

use aiden_json::{Object, Value};

/// `PI_SESSION_MIGRATION_RECEIPT_VERSION`.
pub const PI_SESSION_MIGRATION_RECEIPT_VERSION: f64 = 1.0;
/// The parser's closed failure message.
pub const INVALID_RECEIPT: &str = "Invalid Pi session migration receipt.";

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn non_empty(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty() && s.encode_utf16().count() <= 4_096)
}

fn count(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && n.fract() == 0.0 && *n >= 0.0 && *n <= 9_007_199_254_740_991.0)
}

fn number_of(object: &Object, key: &str) -> f64 {
    object.get(key).and_then(Value::as_f64).unwrap_or(f64::NAN)
}

/// `Date.parse` for the ISO forms journals and receipts carry (finite epoch milliseconds).
///
/// Deviation: `Date.parse` also accepts implementation-defined legacy date strings; only the
/// ECMAScript date-time form (optional fraction, `Z` or `±HH:MM`) is accepted here.
pub(crate) fn parse_js_date(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        let slice = bytes.get(range)?;
        if !slice.iter().all(u8::is_ascii_digit) {
            return None;
        }
        Some(slice.iter().fold(0i64, |acc, b| acc * 10 + i64::from(b - b'0')))
    };
    let year = digits(0..4)?;
    let month = digits(5..7)?;
    let day = digits(8..10)?;
    let hour = digits(11..13)?;
    let minute = digits(14..16)?;
    let second = digits(17..19)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut position = 19;
    let mut millis = 0.0;
    if bytes.get(position) == Some(&b'.') {
        position += 1;
        let start = position;
        while bytes.get(position).is_some_and(u8::is_ascii_digit) {
            position += 1;
        }
        if position == start || position - start > 9 {
            return None;
        }
        let fraction: String = String::from_utf8_lossy(&bytes[start..position]).to_string();
        let scaled = format!("{fraction:0<3}");
        millis = scaled[..3].parse::<f64>().ok()?;
    }
    let offset_ms = match bytes.get(position) {
        Some(b'Z' | b'z') if position + 1 == bytes.len() => 0.0,
        Some(b'+' | b'-') if position + 6 == bytes.len() && bytes[position + 3] == b':' => {
            let sign = if bytes[position] == b'-' { -1.0 } else { 1.0 };
            let hours = digits(position + 1..position + 3)? as f64;
            let minutes = digits(position + 4..position + 6)? as f64;
            sign * (hours * 3_600_000.0 + minutes * 60_000.0)
        }
        _ => return None,
    };
    let days = days_from_civil(year, month as u32, day as u32);
    Some(days as f64 * 86_400_000.0 + (hour * 3_600 + minute * 60 + second) as f64 * 1_000.0 + millis - offset_ms)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn invalid<T>() -> Result<T, String> {
    Err(INVALID_RECEIPT.to_owned())
}

/// `parsePiSessionMigrationReceipt`: the content-free receipt, cloned, or the closed error.
pub fn parse_pi_session_migration_receipt(value: &Value) -> Result<Value, String> {
    let Some(receipt) = value.as_object() else { return invalid() };
    const EXPECTED_KEYS: [&str; 10] = [
        "backupPath",
        "chatId",
        "counts",
        "createdAt",
        "newFormat",
        "oldFormat",
        "promotedPath",
        "sourceSha256",
        "validation",
        "version",
    ];
    let mut keys: Vec<&str> = receipt.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut expected = EXPECTED_KEYS;
    expected.sort_unstable();
    if keys != expected {
        return invalid();
    }
    let Some(counts) = receipt.get("counts").and_then(Value::as_object) else { return invalid() };
    const EXPECTED_COUNT_KEYS: [&str; 5] = ["abandonedEntries", "compactions", "customEntries", "entries", "messages"];
    let mut count_keys: Vec<&str> = counts.keys().map(String::as_str).collect();
    count_keys.sort_unstable();
    let mut expected_counts = EXPECTED_COUNT_KEYS;
    expected_counts.sort_unstable();
    if count_keys != expected_counts {
        return invalid();
    }
    let promoted = non_empty(receipt.get("promotedPath")).unwrap_or("");
    let backup = non_empty(receipt.get("backupPath")).unwrap_or("");
    let categorized =
        number_of(counts, "messages") + number_of(counts, "compactions") + number_of(counts, "customEntries");
    let entries = count(counts.get("entries"));
    let valid = receipt.get("version").and_then(Value::as_f64) == Some(PI_SESSION_MIGRATION_RECEIPT_VERSION)
        && non_empty(receipt.get("chatId")).is_some()
        && receipt.get("oldFormat").and_then(Value::as_str) == Some("pi-session-v3")
        && receipt.get("newFormat").and_then(Value::as_str) == Some("pi-session-v4")
        && receipt.get("sourceSha256").and_then(Value::as_str).is_some_and(is_sha256)
        && !promoted.is_empty()
        && !backup.is_empty()
        && count(counts.get("entries")).is_some()
        && count(counts.get("messages")).is_some()
        && count(counts.get("compactions")).is_some()
        && count(counts.get("customEntries")).is_some()
        && count(counts.get("abandonedEntries")).is_some()
        && categorized <= entries.unwrap_or(f64::NAN)
        && number_of(counts, "abandonedEntries") <= entries.unwrap_or(f64::NAN)
        && Path::new(promoted).is_absolute()
        && Path::new(backup).is_absolute()
        && promoted != backup
        && matches!(receipt.get("validation").and_then(Value::as_str), Some("passed" | "failed"))
        && non_empty(receipt.get("createdAt")).is_some_and(|text| parse_js_date(text).is_some());
    if !valid {
        return invalid();
    }
    Ok(Value::Object(receipt.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_json::json;

    fn valid() -> Value {
        json!({
            "version": 1,
            "chatId": "chat-1",
            "oldFormat": "pi-session-v3",
            "newFormat": "pi-session-v4",
            "sourceSha256": "a".repeat(64),
            "promotedPath": "/private/new.jsonl",
            "backupPath": "/private/old.jsonl.backup",
            "counts": { "entries": 5, "messages": 2, "compactions": 1, "customEntries": 2, "abandonedEntries": 0 },
            "validation": "passed",
            "createdAt": "2026-08-31T12:00:00.000Z",
        })
    }

    #[test]
    fn accepts_the_receipt_and_rejects_transcript_shaped_fields() {
        assert_eq!(parse_pi_session_migration_receipt(&valid()).unwrap(), valid());
        let mut extra = valid();
        extra.as_object_mut().unwrap().insert("transcript", Value::from("private"));
        assert_eq!(parse_pi_session_migration_receipt(&extra), Err(INVALID_RECEIPT.to_owned()));
        let mut short = valid();
        short
            .as_object_mut()
            .unwrap()
            .get_mut("counts")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("entries", Value::from(1.0));
        assert_eq!(parse_pi_session_migration_receipt(&short), Err(INVALID_RECEIPT.to_owned()));
    }
}

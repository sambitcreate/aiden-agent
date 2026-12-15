//! Routines that run when something happens: `renderer/shared/bot-routine-trigger.ts`.
//!
//! The strict trigger parser, its card labels, and the file-name pattern a file watch uses.

use aiden_schedule::trigger::format_watch_interval;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::{Host, Url};

use crate::json_file::slice_utf16;

/// `BOT_WATCH_LIMITS.minMinutes`.
pub const BOT_WATCH_MIN_MINUTES: u32 = 5;
/// `BOT_WATCH_LIMITS.maxMinutes`.
pub const BOT_WATCH_MAX_MINUTES: u32 = 1_440;
const WATCH_URL_CHARS: usize = 2_048;
const WATCH_SCRIPT_CHARS: usize = 200;
const FOLDER_CHARS: usize = 200;
const PATTERN_CHARS: usize = 64;
const INVALID: &str = "Invalid routine trigger.";

/// What a watch checks (`BotWatchSource`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BotWatchSource {
    /// A bounded GET of one address.
    Url {
        /// The canonical address.
        url: String,
    },
    /// A script in the Bot's folder.
    Script {
        /// Path relative to the Bot's folder.
        script: String,
    },
    /// A connector watch.
    Connector {
        /// The connector watch's id.
        #[serde(rename = "watchId")]
        watch_id: String,
    },
}

/// What starts an event routine (`BotRoutineTrigger`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotRoutineTrigger {
    /// A file changes in the Bot's folder.
    FileChange {
        /// Folder relative to the Bot's folder.
        folder: String,
        /// Optional `*.ext`-style file name pattern.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<String>,
    },
    /// The routine's own link is called.
    Webhook,
    /// A page, script or connector is checked on an interval.
    Watch {
        /// What is checked.
        source: BotWatchSource,
        /// Minutes between checks.
        #[serde(rename = "everyMinutes")]
        every_minutes: u32,
        /// Present (and true) when a Bot proposed this URL watch.
        #[serde(default, rename = "agentProposed", skip_serializing_if = "Option::is_none")]
        agent_proposed: Option<bool>,
    },
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Trimmed, `/`-separated, with any leading `./` dropped.
fn relative_text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim().replace('\\', "/");
    let mut rest = text.as_str();
    if let Some(after) = rest.strip_prefix('.')
        && after.starts_with('/')
    {
        rest = after.trim_start_matches('/');
    }
    Some(rest.to_owned())
}

fn absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/') || (bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

/// A relative path inside the Bot's folder: never absolute, never `..`, never the Bot's own
/// `.aiden/` state.
fn inside_relative(value: &Value, limit: usize) -> Option<String> {
    let relative = relative_text(value)?;
    let refused = relative.is_empty()
        || utf16_len(&relative) > limit
        || absolute(&relative)
        || relative.split('/').any(|part| matches!(part, ".." | "" | "."))
        || relative.split('/').next() == Some(".aiden")
        || relative.contains('\0');
    (!refused).then_some(relative)
}

/// A watch address: https, or http only to this Mac (`parseBotWatchUrl`). The result is canonical,
/// so a host spelled another way (`0x7f.1`) is judged by what it really is.
pub fn parse_bot_watch_url(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || utf16_len(trimmed) > WATCH_URL_CHARS {
        return None;
    }
    let mut url = Url::parse(trimmed).ok()?;
    if !url.username().is_empty() || url.password().is_some_and(|password| !password.is_empty()) {
        return None;
    }
    let loopback = match url.host()? {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(address) => address == std::net::Ipv4Addr::LOCALHOST,
        Host::Ipv6(address) => address == std::net::Ipv6Addr::LOCALHOST,
    };
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return None;
    }
    url.set_fragment(None);
    Some(url.to_string())
}

fn only_keys(record: &Map<String, Value>, allowed: &[&str]) -> bool {
    record.keys().all(|key| allowed.contains(&key.as_str()))
}

fn parse_watch(record: &Map<String, Value>) -> Option<BotRoutineTrigger> {
    if !only_keys(record, &["kind", "source", "everyMinutes", "agentProposed"]) {
        return None;
    }
    let agent_proposed = match record.get("agentProposed") {
        None => None,
        Some(Value::Bool(true)) => Some(true),
        Some(_) => return None,
    };
    let every = record.get("everyMinutes")?.as_f64().filter(|minutes| minutes.fract() == 0.0)?;
    if every < f64::from(BOT_WATCH_MIN_MINUTES) || every > f64::from(BOT_WATCH_MAX_MINUTES) {
        return None;
    }
    let every_minutes = every as u32;
    let fields = record.get("source")?.as_object()?;
    if fields.len() != 2 {
        return None;
    }
    let source = match fields.get("type")?.as_str()? {
        "url" => BotWatchSource::Url { url: parse_bot_watch_url(fields.get("url")?.as_str()?)? },
        _ if agent_proposed.is_some() => return None,
        "connector" => {
            let watch_id = fields.get("watchId")?.as_str()?;
            let uuid_like = watch_id.len() == 36 && watch_id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
            if !uuid_like || !matches!(every_minutes, 15 | 30 | 60) {
                return None;
            }
            BotWatchSource::Connector { watch_id: watch_id.to_owned() }
        }
        "script" => BotWatchSource::Script { script: inside_relative(fields.get("script")?, WATCH_SCRIPT_CHARS)? },
        _ => return None,
    };
    Some(BotRoutineTrigger::Watch { source, every_minutes, agent_proposed })
}

fn parse_file_change(record: &Map<String, Value>) -> Option<BotRoutineTrigger> {
    if !only_keys(record, &["kind", "folder", "pattern"]) {
        return None;
    }
    let folder = relative_text(record.get("folder")?)?;
    if folder.is_empty()
        || utf16_len(&folder) > FOLDER_CHARS
        || absolute(&folder)
        || folder.split('/').any(|part| matches!(part, ".." | ""))
        || folder.split('/').next() == Some(".aiden")
    {
        return None;
    }
    let pattern = match record.get("pattern") {
        None => None,
        Some(value) => {
            let pattern = value.as_str()?;
            if pattern.trim().is_empty() || utf16_len(pattern) > PATTERN_CHARS {
                return None;
            }
            Some(pattern.trim().to_owned())
        }
    };
    Some(BotRoutineTrigger::FileChange { folder, pattern })
}

/// Strict parser (`parseBotRoutineTrigger`): only these shapes, and a folder never climbs out of
/// the Bot's folder.
pub fn parse_bot_routine_trigger(value: &Value) -> Result<BotRoutineTrigger, String> {
    let parsed = value.as_object().and_then(|record| match record.get("kind").and_then(Value::as_str)? {
        "watch" => parse_watch(record),
        "webhook" => (record.len() == 1).then_some(BotRoutineTrigger::Webhook),
        "file_change" => parse_file_change(record),
        _ => None,
    });
    parsed.ok_or_else(|| INVALID.to_owned())
}

fn shortened(text: &str, limit: usize) -> String {
    if utf16_len(text) > limit { format!("{}…", slice_utf16(text, limit - 1)) } else { text.to_owned() }
}

/// The whole host, always, and only the path shortened, so an approval card can't hide where an
/// address points (`watchAddressLabel`).
pub fn watch_address_label(value: &str, scheme: bool, query: bool, path_chars: usize) -> String {
    let Some((url, host)) = Url::parse(value).ok().and_then(|url| {
        let host = url.host_str()?.to_owned();
        Some((url, host))
    }) else {
        return shortened(value, 120);
    };
    let mut path = if url.path() == "/" { String::new() } else { url.path().to_owned() };
    if query && let Some(query) = url.query().filter(|query| !query.is_empty()) {
        path.push('?');
        path.push_str(query);
    }
    let scheme = if scheme { format!("{}://", url.scheme()) } else { String::new() };
    let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
    format!("{scheme}{host}{port}{}", shortened(&path, path_chars))
}

/// The card's "when" line (`formatBotRoutineTriggerLabel`).
pub fn format_bot_routine_trigger_label(trigger: &BotRoutineTrigger) -> String {
    match trigger {
        BotRoutineTrigger::Webhook => "When this routine's link is called".to_owned(),
        BotRoutineTrigger::Watch { source, every_minutes, .. } => {
            let every = format_watch_interval(*every_minutes);
            match source {
                BotWatchSource::Connector { .. } => format!("Every {every}, when its connector watch changes"),
                BotWatchSource::Url { url } => {
                    format!("Every {every}, when {} changes", watch_address_label(url, true, true, 60))
                }
                BotWatchSource::Script { script } => {
                    format!("Every {every}, when the output of {} changes", shortened(script, 60))
                }
            }
        }
        BotRoutineTrigger::FileChange { folder, pattern: Some(pattern) } => {
            format!("When {pattern} files change in {folder}")
        }
        BotRoutineTrigger::FileChange { folder, pattern: None } => format!("When files change in {folder}"),
    }
}

/// Whether a changed path's file name matches a simple `*.ext`-style pattern
/// (`matchesTriggerPattern`).
pub fn matches_trigger_pattern(file_name: &str, pattern: Option<&str>) -> bool {
    let Some(pattern) = pattern.filter(|pattern| !pattern.is_empty()) else { return true };
    let expression = regex::escape(pattern).replace(r"\*", ".*").replace(r"\?", ".");
    RegexBuilder::new(&format!("^{expression}$"))
        .case_insensitive(true)
        .build()
        .is_ok_and(|expression| expression.is_match(file_name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Rust-only: every shape round-trips in the TS key order.
    #[test]
    fn valid_triggers_round_trip() {
        for trigger in [
            json!({ "kind": "webhook" }),
            json!({ "kind": "file_change", "folder": "inbox" }),
            json!({ "kind": "file_change", "folder": "inbox/new", "pattern": "*.pdf" }),
            json!({ "kind": "watch", "source": { "type": "url", "url": "https://example.com/" }, "everyMinutes": 30, "agentProposed": true }),
            json!({ "kind": "watch", "source": { "type": "script", "script": "check.sh" }, "everyMinutes": 5 }),
            json!({ "kind": "watch", "source": { "type": "connector", "watchId": "0b0f3b52-6f2f-4d5c-9c65-0b1f6c1d2e3f" }, "everyMinutes": 15 }),
        ] {
            let parsed = parse_bot_routine_trigger(&trigger).unwrap();
            assert_eq!(serde_json::to_string(&parsed).unwrap(), trigger.to_string());
        }
    }

    /// Rust-only: nothing climbs out of the Bot's folder, and unknown keys are refused.
    #[test]
    fn unsafe_or_unknown_triggers_are_refused() {
        for trigger in [
            json!({ "kind": "webhook", "extra": 1 }),
            json!({ "kind": "link" }),
            json!({ "kind": "file_change", "folder": "../x" }),
            json!({ "kind": "file_change", "folder": "/etc" }),
            json!({ "kind": "file_change", "folder": "C:\\x" }),
            json!({ "kind": "file_change", "folder": "./.aiden/state" }),
            json!({ "kind": "watch", "source": { "type": "script", "script": "a/../../b" }, "everyMinutes": 30 }),
            json!({ "kind": "watch", "source": { "type": "script", "script": "a.sh" }, "everyMinutes": 30, "agentProposed": true }),
            json!({ "kind": "watch", "source": { "type": "url", "url": "https://example.com" }, "everyMinutes": 4 }),
            json!({ "kind": "watch", "source": { "type": "url", "url": "https://example.com" } }),
            json!({ "kind": "watch", "source": { "type": "url", "url": "http://example.com" }, "everyMinutes": 30 }),
            json!({ "kind": "watch", "source": { "type": "url", "url": "https://a:b@example.com" }, "everyMinutes": 30 }),
            json!({ "kind": "watch", "source": { "type": "connector", "watchId": "0b0f3b52-6f2f-4d5c-9c65-0b1f6c1d2e3f" }, "everyMinutes": 20 }),
        ] {
            assert_eq!(parse_bot_routine_trigger(&trigger), Err(INVALID.to_owned()), "{trigger}");
        }
    }

    /// Rust-only: an address is canonical, loses its fragment, and always shows its host.
    #[test]
    fn addresses_are_canonical_and_labels_keep_the_host() {
        assert_eq!(parse_bot_watch_url(" https://Example.com/a#frag ").as_deref(), Some("https://example.com/a"));
        assert_eq!(parse_bot_watch_url("https://0x7f.1/").as_deref(), Some("https://127.0.0.1/"));
        assert_eq!(parse_bot_watch_url("http://127.0.0.2/"), None);
        let long = format!("https://example.com:8443/{}?q=1", "a".repeat(80));
        assert_eq!(watch_address_label(&long, true, true, 60), format!("https://example.com:8443/{}…", "a".repeat(58)));
    }

    /// Rust-only: `*` and `?` are the only wildcards.
    #[test]
    fn patterns_match_file_names() {
        assert!(matches_trigger_pattern("Report.PDF", Some("*.pdf")));
        assert!(!matches_trigger_pattern("reportxpdf", Some("*.pdf")));
        assert!(matches_trigger_pattern("a1.txt", Some("a?.txt")));
        assert!(matches_trigger_pattern("anything", None));
    }
}

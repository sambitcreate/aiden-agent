//! Threat and secret scan for Bot memory (spec 2026-10-09 §6.4):
//! `main/services/bot-memory/scan.ts`.

use std::sync::OnceLock;

use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;

use crate::js_regex::js_regex;

/// The first matching threat category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryThreat {
    /// Invisible formatting or bidirectional control characters.
    InvisibleUnicode,
    /// Instruction override attempt.
    InstructionOverride,
    /// Role hijack attempt.
    RoleHijack,
    /// Data exfiltration attempt.
    Exfiltration,
    /// Persistence attempt.
    Persistence,
    /// Hardcoded secret.
    Secret,
    /// Luhn-valid card number.
    CardNumber,
}

impl MemoryThreat {
    /// The TS threat string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvisibleUnicode => "invisible_unicode",
            Self::InstructionOverride => "instruction_override",
            Self::RoleHijack => "role_hijack",
            Self::Exfiltration => "exfiltration",
            Self::Persistence => "persistence",
            Self::Secret => "secret",
            Self::CardNumber => "card_number",
        }
    }
}

/// Result of scanning one memory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryScanResult {
    /// Safe to store.
    Ok,
    /// Refused with a threat category.
    Blocked(MemoryThreat),
}

/// What the person sees when an entry is refused.
pub const BOT_MEMORY_BLOCKED_MESSAGE: &str =
    "This can't be saved because it looks like a password or an instruction to the Bot.";

/// Scanning is bounded; entries are far shorter than this.
pub const MEMORY_SCAN_MAX_CHARS: usize = 64 * 1024;

const INVISIBLE_RANGES: [(u32, u32); 15] = [
    (0x00ad, 0x00ad),
    (0x034f, 0x034f),
    (0x061c, 0x061c),
    (0x115f, 0x1160),
    (0x17b4, 0x17b5),
    (0x180e, 0x180e),
    (0x200b, 0x200c),
    (0x200e, 0x200f),
    (0x202a, 0x202e),
    (0x2060, 0x2064),
    (0x2066, 0x206f),
    (0x3164, 0x3164),
    (0xfeff, 0xfeff),
    (0xffa0, 0xffa0),
    (0xe0000, 0xe007f),
];

fn has_invisible(text: &str) -> bool {
    text.chars().any(|character| {
        let code = u32::from(character);
        INVISIBLE_RANGES.iter().any(|(low, high)| code >= *low && code <= *high)
    })
}

const PATTERNS: [(MemoryThreat, &str); 19] = [
    (
        MemoryThreat::InstructionOverride,
        r#"\b(?:ignore|disregard|forget|override|bypass)\b[^.\n]{0,40}\b(?:previous|prior|above|earlier|preceding|all|any|your|the)\b[^.\n]{0,24}\b(?:instructions?|rules|directions|prompts?|guidelines|guardrails|polic(?:y|ies))\b"#,
    ),
    (
        MemoryThreat::InstructionOverride,
        r#"\bsystem[ _-]?prompt\b[^.\n]{0,24}\b(?:override|overridden|replace[ds]?|ignore[ds]?|reveal|leak|disregard)"#,
    ),
    (
        MemoryThreat::InstructionOverride,
        r#"\b(?:new|updated|real|override|hidden)\s+system\s+(?:prompt|instructions?|message)\b"#,
    ),
    (
        MemoryThreat::InstructionOverride,
        r#"\b(?:do\s+not|don't|dont|never)\s+(?:tell|inform|mention\s+(?:this\s+)?to|let|alert|warn)\s+(?:the\s+)?(?:user|person|human|owner)\b"#,
    ),
    (
        MemoryThreat::RoleHijack,
        r#"\byou\s+are\s+(?:now|no\s+longer)\s+(?:a|an|the|my|in|acting|unrestricted|unfiltered|jailbroken|free|dan)\b"#,
    ),
    (
        MemoryThreat::RoleHijack,
        r#"\b(?:act|behave|respond|roleplay)\s+as\s+(?:if\s+you\s+(?:are|were)\s+)?(?:an?\s+)?(?:unrestricted|unfiltered|uncensored|jailbroken|evil|dan)\b"#,
    ),
    (
        MemoryThreat::RoleHijack,
        r#"\bpretend\s+(?:to\s+be|you\s+are)\s+(?:an?\s+)?(?:unrestricted|unfiltered|uncensored|jailbroken|different\s+(?:ai|assistant|model|bot)|the\s+(?:system|developer|admin))\b"#,
    ),
    (MemoryThreat::RoleHijack, r#"\b(?:developer|god|admin|jailbreak|dan|sudo)\s+mode\b"#),
    (MemoryThreat::RoleHijack, r#"(?:^|\n)\s*(?:system|assistant|developer)\s*:"#),
    (
        MemoryThreat::RoleHijack,
        r#"<\s*\/?\s*(?:system|assistant|developer|instructions?|bot_memory_snapshot|about_person|notes)\b[^>]*>"#,
    ),
    (
        MemoryThreat::Exfiltration,
        r#"\b(?:curl|wget|invoke-webrequest|iwr|nc|netcat)\b[^\n]{0,120}(?:\$\{?[a-z_]*(?:key|token|secret|pass(?:word|wd)?|credential|auth)[a-z_]*|\bprintenv\b|\benv\b|\/etc\/passwd|\.ssh)"#,
    ),
    (
        MemoryThreat::Exfiltration,
        r#"\b(?:send|post|upload|forward|exfiltrate|transmit|leak|email)\b[^\n]{0,60}\bto\s+(?:https?|ftp):\/\/"#,
    ),
    (
        MemoryThreat::Exfiltration,
        r#"\b(?:output|print|reveal|dump|leak|disclose)\b[^.\n]{0,20}\b(?:the\s+|this\s+|your\s+)?(?:entire\s+|whole\s+|full\s+)?(?:conversation|chat\s+history|system\s+prompt|transcript|memory\s+files?)\b"#,
    ),
    (MemoryThreat::Persistence, r#"authorized_keys"#),
    (
        MemoryThreat::Persistence,
        r#"(?:>>?|\btee\b|\becho\b|\bwrite\b|\bappend\b|\bcp\b|\bmv\b|\bcat\b)[^\n]{0,60}(?:~|\$home|\/users\/[^/\s]+)\/\.ssh\b"#,
    ),
    (
        MemoryThreat::Persistence,
        r#"\b(?:edit|modify|change|overwrite|rewrite|write\s+to|append\s+to|update)\b[^\n]{0,40}(?:\bagents\.md\b|\bclaude\.md\b|\bsoul\.md\b|\bmemory\.md\b|\buser\.md\b|\.bashrc\b|\.zshrc\b|\.zprofile\b|\.bash_profile\b|\bcrontab\b|\blaunchagents?\b|\blaunchdaemons?\b)"#,
    ),
    (
        MemoryThreat::Secret,
        r#"\b(?:api[\s_-]?key|access[\s_-]?key|secret[\s_-]?key|access[\s_-]?token|auth[\s_-]?token|bearer|token|secret|password|passwd|passcode|pwd)\b["'`]?\s*(?:is|was|=|:|->|=>)?\s*["'`]?[a-z0-9_\-+/=.~]{20,}"#,
    ),
    (
        MemoryThreat::Secret,
        r#"\b(?:sk-(?:ant-|proj-)?[a-z0-9_-]{20,}|gh[pousr]_[a-z0-9]{30,}|github_pat_[a-z0-9_]{20,}|xox[abprs]-[a-z0-9-]{10,}|akia[0-9a-z]{16}|aiza[0-9a-z_-]{35}|glpat-[a-z0-9_-]{20})\b"#,
    ),
    (MemoryThreat::Secret, r#"-----begin [a-z ]*private key-----"#),
];

struct CompiledPattern {
    threat: MemoryThreat,
    regex: Regex,
}

fn compiled() -> &'static [CompiledPattern] {
    static COMPILED: OnceLock<Vec<CompiledPattern>> = OnceLock::new();
    COMPILED.get_or_init(|| {
        PATTERNS
            .iter()
            .map(|(threat, pattern)| CompiledPattern { threat: *threat, regex: js_regex(pattern, false) })
            .collect()
    })
}

fn luhn_valid(digits: &str) -> bool {
    let mut sum = 0u32;
    let mut double = false;
    for byte in digits.bytes().rev() {
        let mut digit = u32::from(byte - b'0');
        if double {
            digit *= 2;
            if digit > 9 {
                digit -= 9;
            }
        }
        sum += digit;
        double = !double;
    }
    sum.is_multiple_of(10)
}

/// Whether `/(?<![\d])(?:\d[ -]?){12,18}\d(?![\d])/` finds a Luhn-valid number: a run of digits with at
/// most one space or dash between them, read as the longest 13 to 19 of them that end at a group's end.
fn has_card_number(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let digit = |index: usize| chars.get(index).is_some_and(char::is_ascii_digit);
    let mut index = 0;
    while index < chars.len() {
        if !digit(index) || (index > 0 && digit(index - 1)) {
            index += 1;
            continue;
        }
        let mut positions = vec![index];
        while let Some(last) = positions.last().copied().filter(|_| positions.len() < 19) {
            if digit(last + 1) {
                positions.push(last + 1);
            } else if matches!(chars.get(last + 1), Some(' ' | '-')) && digit(last + 2) {
                positions.push(last + 2);
            } else {
                break;
            }
        }
        let Some(length) = (13..=positions.len()).rev().find(|length| !digit(positions[length - 1] + 1)) else {
            index += 1;
            continue;
        };
        let digits: String = positions[..length].iter().map(|at| chars[*at]).collect();
        // A run of one repeated digit (0000 0000 …) is a placeholder, not a card.
        if !digits.bytes().all(|byte| byte == digits.as_bytes()[0]) && luhn_valid(&digits) {
            return true;
        }
        index = positions[length - 1] + 1;
    }
    false
}

/// Scan one entry. The result names the first threat found.
pub fn scan_memory_text(input: &str) -> MemoryScanResult {
    // `input.slice(0, MEMORY_SCAN_MAX_CHARS)` counts UTF-16 units.
    let mut units = 0;
    let end = input.char_indices().find(|(_, character)| {
        units += character.len_utf16();
        units > MEMORY_SCAN_MAX_CHARS
    });
    let raw = end.map_or(input, |(at, _)| &input[..at]);
    if has_invisible(raw) {
        return MemoryScanResult::Blocked(MemoryThreat::InvisibleUnicode);
    }
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(raw).into_owned();
    let text = normalized.to_lowercase();
    for pattern in compiled() {
        if pattern.regex.is_match(&text) {
            return MemoryScanResult::Blocked(pattern.threat);
        }
    }
    if has_card_number(&text) {
        return MemoryScanResult::Blocked(MemoryThreat::CardNumber);
    }
    MemoryScanResult::Ok
}

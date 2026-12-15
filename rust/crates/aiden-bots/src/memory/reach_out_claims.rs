//! A Bot that can schedule its own future turns must not remember that it can't:
//! `main/services/bot-memory/reach-out-claims.ts`.

use std::sync::OnceLock;

use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;

use super::types::BotMemoryTarget;
use crate::js_regex::js_regex;

/// Shown to the Bot when such an entry is refused.
pub const BOT_MEMORY_REACH_OUT_CLAIM_ERROR: &str = "Not saved: it isn't true. You can arrange future turns in this chat with the routines tool (load it with load_tools if it isn't declared yet) and set wake-ups, so you can message the person first at a scheduled time. If a saved entry says otherwise, remove it.";

const NEGATION: &str = r#"(?:can't|cant|cannot|can not|unable to|not able to|(?:have|has) no (?:way|ability|means) to|(?:don't|doesn't|do not|does not) have (?:a way|the ability|any way|the means) to|won't be able to|will not be able to)"#;

const BOT_SUBJECT: &str = r#"\b(?:i|bot|the bot|this bot|assistant|the assistant)(?:'m|'s|'ll| am| is| will)? "#;
const NOTE_SUBJECT: &str =
    r#"(?:\b(?:i|bot|the bot|this bot|assistant|the assistant)(?:'m|'s|'ll| am| is| will)? |^|[.!?;:•*-] )"#;

const ABILITIES: [&str; 10] = [
    r#"self[- ]?schedule"#,
    r#"schedule (?:myself|my own|(?:a |any )?(?:future |follow[- ]up )?(?:turns?|messages?|check[- ]ins?|wake[- ]ups?|runs?|routines?|reminders? for myself))"#,
    r#"run (?:on a (?:timer|schedule|clock)|automatically|by myself|on my own|unprompted)"#,
    r#"(?:start|initiate|begin) (?:a |the |any |new |a new )?(?:conversations?|chats?|contact)"#,
    r#"initiate (?:a |any )?messages?"#,
    r#"(?:message|ping|contact|text|write to|notify|reach out to|talk to|speak to|nudge) (?:\w+ ){0,2}first"#,
    r#"(?:reach out|speak|talk|post|act|message|ping) (?:first|on my own|unprompted|proactively)"#,
    r#"send (?:a |any )?messages? (?:first|on my own|unprompted|proactively|without being (?:asked|pinged|prompted))"#,
    r#"wake myself(?: up)?"#,
    r#"set (?:a |any )?(?:wake[- ]ups?|timers?) for myself"#,
];

fn claim_pattern(subject: &str) -> Regex {
    let abilities = ABILITIES.join("|");
    let source = format!(r#"{subject}(?:really |actually |still |simply |just )?{NEGATION} (?:{abilities})"#);
    js_regex(&source, false)
}

fn note_claim() -> &'static Regex {
    static COMPILED: OnceLock<Regex> = OnceLock::new();
    COMPILED.get_or_init(|| claim_pattern(NOTE_SUBJECT))
}

fn user_claim() -> &'static Regex {
    static COMPILED: OnceLock<Regex> = OnceLock::new();
    COMPILED.get_or_init(|| claim_pattern(BOT_SUBJECT))
}

/// Whether `text` says the Bot itself can't schedule, run on a timer or message first.
/// Entries about the person (`user`) take the Bot as subject.
pub fn bot_memory_claims_no_reach_out(text: &str, target: BotMemoryTarget) -> bool {
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(text).into_owned().to_lowercase();
    let normalized =
        normalized.replace(['\u{2018}', '\u{2019}', '\u{02bc}'], "'").split_whitespace().collect::<Vec<_>>().join(" ");
    match target {
        BotMemoryTarget::User => user_claim().is_match(&normalized),
        BotMemoryTarget::Memory => note_claim().is_match(&normalized),
    }
}

/// `botMemoryClaimsNoReachOut` with the default `memory` target.
pub fn bot_memory_claims_no_reach_out_default(text: &str) -> bool {
    bot_memory_claims_no_reach_out(text, BotMemoryTarget::Memory)
}

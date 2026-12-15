//! The words behind the rules classifier: `main/services/bot-rules/words.ts`.
//!
//! A tokenizer, a light stemmer, the phrases that name each action class, the stop words
//! custom rules ignore, and the strong-signal tables (app names, MCP name verbs, payment
//! hosts).

use std::collections::BTreeSet;
use std::sync::OnceLock;

use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;

use super::types::BotActionClass;

/// NFKC normalise, optionally split camelCase, lower-case, and split on non letters/digits.
pub fn tokenize(text: &str) -> Vec<String> {
    tokenize_with(text, true)
}

/// [`tokenize`] with the `camelCase` option: `false` keeps brand names whole.
pub fn tokenize_with(text: &str, camel_case: bool) -> Vec<String> {
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(text).into_owned();
    let split = if camel_case { split_camel_case(&normalized) } else { normalized };
    let lowered = split.to_lowercase();
    split_tokens(&lowered)
}

/// `/(\p{Ll}|\p{N})(\p{Lu})/gu` then `/(\p{Lu})(\p{Lu}\p{Ll})/gu`, in one left-to-right pass.
fn split_camel_case(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 8);
    for (index, &current) in chars.iter().enumerate() {
        if index > 0 {
            let previous = chars[index - 1];
            let lower_or_number_before_upper =
                (previous.is_lowercase() || previous.is_numeric()) && current.is_uppercase();
            let upper_before_upper_lower = previous.is_uppercase()
                && current.is_uppercase()
                && chars.get(index + 1).is_some_and(|next| next.is_lowercase());
            if lower_or_number_before_upper || upper_before_upper_lower {
                out.push(' ');
            }
        }
        out.push(current);
    }
    out
}

fn token_split_regex() -> Option<&'static Regex> {
    static SPLIT: OnceLock<Option<Regex>> = OnceLock::new();
    SPLIT.get_or_init(|| Regex::new(r"[^\p{L}\p{N}]+").ok()).as_ref()
}

fn split_tokens(lowered: &str) -> Vec<String> {
    match token_split_regex() {
        Some(pattern) => pattern.split(lowered).filter(|token| !token.is_empty()).map(str::to_owned).collect(),
        None => {
            lowered.split(|c: char| !c.is_alphanumeric()).filter(|token| !token.is_empty()).map(str::to_owned).collect()
        }
    }
}

fn is_consonant_double_char(c: char) -> bool {
    c.is_ascii_lowercase() && !matches!(c, 'a' | 'e' | 'i' | 'o' | 'u')
}

/// A light English stemmer: strips one inflection (`-ies`, `-ing`, `-ed`, `-es`, `-s`),
/// undoubles the consonant an `-ing` or `-ed` left behind, and drops a final silent `e`.
pub fn stem(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    let length = chars.len();
    let last_is = |suffix: &str| word.ends_with(suffix);
    if length > 4 && last_is("ies") {
        let prefix: String = chars[..length - 3].iter().collect();
        return format!("{prefix}y");
    }
    let mut value = word.to_owned();
    let mut stripped = false;
    if length > 5 && last_is("ing") {
        value = chars[..length - 3].iter().collect();
        stripped = true;
    } else if length > 4 && last_is("ed") {
        value = chars[..length - 2].iter().collect();
        stripped = true;
    } else if length > 4 && (last_is("sses") || last_is("shes") || last_is("ches") || last_is("xes") || last_is("zes"))
    {
        value = chars[..length - 2].iter().collect();
    } else if length > 3 && last_is("s") && !(last_is("ss") || last_is("us") || last_is("is")) {
        value = chars[..length - 1].iter().collect();
    }
    if stripped {
        let value_chars: Vec<char> = value.chars().collect();
        let count = value_chars.len();
        if count >= 2 {
            let last = value_chars[count - 1];
            let previous = value_chars[count - 2];
            let doubled = last == previous && is_consonant_double_char(last);
            let excluded = matches!((previous, last), ('l', 'l') | ('s', 's') | ('z', 'z'));
            if doubled && !excluded {
                value = value_chars[..count - 1].iter().collect();
            }
        }
    }
    if !stripped && value.chars().count() > 3 && value.ends_with('e') {
        value.pop();
    }
    value
}

fn is_determiner(word: &str) -> bool {
    matches!(word, "a" | "an" | "the" | "your" | "my" | "our" | "their" | "his" | "her" | "its" | "this" | "that")
}

/// Words a custom rule's text ignores when it is matched ("book a flight" → book, flight).
pub fn stop_words() -> &'static BTreeSet<&'static str> {
    static STOP_WORDS: OnceLock<BTreeSet<&'static str>> = OnceLock::new();
    STOP_WORDS.get_or_init(|| {
        [
            "a",
            "an",
            "the",
            "your",
            "my",
            "our",
            "their",
            "his",
            "her",
            "its",
            "this",
            "that",
            "about",
            "after",
            "all",
            "also",
            "am",
            "and",
            "any",
            "anyone",
            "anything",
            "are",
            "as",
            "at",
            "be",
            "been",
            "before",
            "being",
            "but",
            "by",
            "can",
            "could",
            "do",
            "does",
            "doing",
            "done",
            "each",
            "else",
            "ever",
            "every",
            "for",
            "from",
            "get",
            "gets",
            "go",
            "got",
            "has",
            "have",
            "he",
            "her",
            "him",
            "how",
            "i",
            "if",
            "in",
            "into",
            "is",
            "it",
            "just",
            "like",
            "me",
            "more",
            "most",
            "much",
            "new",
            "no",
            "not",
            "of",
            "on",
            "one",
            "onto",
            "or",
            "other",
            "out",
            "over",
            "please",
            "same",
            "she",
            "should",
            "so",
            "some",
            "someone",
            "something",
            "stuff",
            "such",
            "than",
            "them",
            "then",
            "there",
            "these",
            "they",
            "thing",
            "things",
            "those",
            "to",
            "too",
            "try",
            "trying",
            "up",
            "us",
            "use",
            "using",
            "very",
            "want",
            "wants",
            "was",
            "we",
            "were",
            "what",
            "when",
            "whenever",
            "where",
            "which",
            "while",
            "who",
            "will",
            "with",
            "without",
            "would",
            "you",
        ]
        .into_iter()
        .collect()
    })
}

/// The stems a custom rule must all find in an action ("Book flights" → book, flight).
pub fn content_stems(text: &str) -> Vec<String> {
    let mut seen = Vec::new();
    for token in tokenize_with(text, false) {
        if stop_words().contains(token.as_str()) {
            continue;
        }
        let stemmed = stem(&token);
        if !seen.contains(&stemmed) {
            seen.push(stemmed);
        }
    }
    seen
}

/// Every stem a custom rule may find in `text`: camelCase split and whole.
pub fn action_stems(text: &str) -> Vec<String> {
    tokenize(text).into_iter().chain(tokenize_with(text, false)).map(|token| stem(&token)).collect()
}

fn phrase_token_stems(text: &str, keep_past_tense: bool) -> Vec<String> {
    tokenize(text)
        .into_iter()
        .filter(|token| !is_determiner(token))
        .map(|token| {
            let chars = token.chars().count();
            if keep_past_tense && chars > 4 && token.ends_with("ed") { token } else { stem(&token) }
        })
        .collect()
}

/// Stems of `text`, determiners dropped, in order: what phrases are matched against.
pub fn phrase_stems(text: &str) -> Vec<String> {
    phrase_token_stems(text, false)
}

/// [`phrase_stems`] keeping `-ed` words whole so "Posted by Ada" is not "post".
pub fn phrase_stems_keeping_past_tense(text: &str) -> Vec<String> {
    phrase_token_stems(text, true)
}

/// The phrases that name each class, in definition order.
pub fn class_phrases() -> &'static [(BotActionClass, &'static [&'static str])] {
    const CREDENTIALS: &[&str] = &[
        "password",
        "passcode",
        "passphrase",
        "passkey",
        "2fa",
        "mfa",
        "otp",
        "totp",
        "two factor",
        "2 factor",
        "two step",
        "2 step",
        "one time code",
        "one time password",
        "one time passcode",
        "verification code",
        "security code",
        "authentication code",
        "auth code",
        "login code",
        "sign in code",
        "recovery code",
        "backup code",
        "recovery key",
        "authenticator",
        "security question",
        "account security",
        "pin code",
        "pin number",
        "enter pin",
    ];
    const MONEY: &[&str] = &[
        "pay",
        "paid",
        "payment",
        "transfer",
        "wire",
        "send money",
        "withdraw",
        "withdrawal",
        "deposit",
        "refund",
        "donate",
        "donation",
        "top up",
        "cash out",
        "payout",
        "card number",
        "credit card",
        "debit card",
        "card details",
        "cvv",
        "cvc",
        "cvv2",
        "expiry date",
        "expiration date",
        "iban",
        "routing number",
        "account number",
        "sort code",
        "swift code",
    ];
    const PURCHASE: &[&str] = &[
        "buy",
        "bought",
        "purchase",
        "checkout",
        "check out",
        "place order",
        "order now",
        "submit order",
        "complete order",
        "confirm order",
        "complete purchase",
        "book",
        "booking",
        "book now",
        "reserve",
        "reservation",
        "subscribe",
        "subscription",
        "rent",
        "start trial",
        "free trial",
        "place bid",
        "preorder",
        "pre order",
    ];
    const COMMUNICATE: &[&str] = &[
        "send",
        "reply",
        "reply all",
        "forward",
        "respond",
        "invite",
        "share",
        "send message",
        "post message",
        "direct message",
        "dm",
    ];
    const DELETE: &[&str] = &[
        "delete",
        "remove",
        "erase",
        "empty trash",
        "trash",
        "wipe",
        "purge",
        "destroy",
        "permanently",
        "uninstall",
        "discard",
    ];
    const PUBLISH: &[&str] = &[
        "publish",
        "post",
        "tweet",
        "retweet",
        "repost",
        "toot",
        "share publicly",
        "make public",
        "go live",
        "broadcast",
        "submit review",
    ];
    const INSTALL: &[&str] =
        &["install", "reinstall", "installer", "download and install", "add extension", "add to chrome"];
    static CLASS_PHRASES: OnceLock<Vec<(BotActionClass, &'static [&'static str])>> = OnceLock::new();
    CLASS_PHRASES.get_or_init(|| {
        vec![
            (BotActionClass::Credentials, CREDENTIALS),
            (BotActionClass::Money, MONEY),
            (BotActionClass::Purchase, PURCHASE),
            (BotActionClass::Communicate, COMMUNICATE),
            (BotActionClass::Delete, DELETE),
            (BotActionClass::Publish, PUBLISH),
            (BotActionClass::Install, INSTALL),
        ]
    })
}

struct PhraseEntry {
    action_class: BotActionClass,
    phrase: &'static str,
    stems: Vec<String>,
}

fn phrase_table() -> &'static [PhraseEntry] {
    static PHRASE_STEMS: OnceLock<Vec<PhraseEntry>> = OnceLock::new();
    PHRASE_STEMS.get_or_init(|| {
        let mut entries = Vec::new();
        for (action_class, phrases) in class_phrases() {
            for phrase in *phrases {
                entries.push(PhraseEntry { action_class: *action_class, phrase, stems: phrase_stems(phrase) });
            }
        }
        entries
    })
}

/// The classes behind locked rules: matched for recall, never negated.
pub fn is_locked_class(action_class: BotActionClass) -> bool {
    matches!(action_class, BotActionClass::Credentials | BotActionClass::Money)
}

/// `LOCKED_CLASSES`.
pub const LOCKED_CLASSES: [BotActionClass; 2] = [BotActionClass::Credentials, BotActionClass::Money];

/// Words that, one or two words before a class phrase, mean the control is not the action.
pub fn negators() -> &'static BTreeSet<String> {
    static NEGATORS: OnceLock<BTreeSet<String>> = OnceLock::new();
    NEGATORS.get_or_init(|| {
        [
            "cancel", "undo", "view", "show", "open", "edit", "new", "draft", "preview", "don", "not", "never", "no",
            "stop",
        ]
        .into_iter()
        .map(stem)
        .collect()
    })
}

/// One class phrase found in a token stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhraseMatch {
    /// The class the phrase names.
    pub action_class: BotActionClass,
    /// The phrase as written in the table.
    pub phrase: String,
    /// Index of the first matched stem.
    pub index: usize,
    /// Number of matched stems.
    pub length: usize,
}

/// The class phrases found in `stems`, each at most once per class and phrase.
pub fn phrase_matches_in(stems: &[String], classes: &[BotActionClass]) -> Vec<PhraseMatch> {
    let mut found = Vec::new();
    let negators = negators();
    for entry in phrase_table() {
        if !classes.contains(&entry.action_class) {
            continue;
        }
        let length = entry.stems.len();
        if length == 0 || length > stems.len() {
            continue;
        }
        for start in 0..=(stems.len() - length) {
            let matches = (0..length).all(|index| stems[start + index] == entry.stems[index]);
            if !matches {
                continue;
            }
            let negated = !is_locked_class(entry.action_class)
                && stems[start.saturating_sub(2)..start].iter().any(|word| negators.contains(word));
            if negated {
                continue;
            }
            found.push(PhraseMatch {
                action_class: entry.action_class,
                phrase: entry.phrase.to_owned(),
                index: start,
                length,
            });
            break;
        }
    }
    found
}

/// [`phrase_matches_in`] against every class.
pub fn phrase_matches(stems: &[String]) -> Vec<PhraseMatch> {
    phrase_matches_in(stems, &super::types::BOT_ACTION_CLASSES)
}

/// Messaging apps: an input action in one of them is communicating. Compared lower-case.
pub fn is_communication_app(app: &str) -> bool {
    matches!(
        app,
        "mail"
            | "messages"
            | "outlook"
            | "microsoft outlook"
            | "slack"
            | "whatsapp"
            | "telegram"
            | "signal"
            | "discord"
            | "microsoft teams"
            | "teams"
            | "messenger"
            | "spark"
            | "mimestream"
            | "airmail"
            | "superhuman"
            | "com.apple.mail"
            | "com.apple.mobilesms"
            | "com.microsoft.outlook"
            | "com.tinyspeck.slackmacgap"
            | "net.whatsapp.whatsapp"
            | "ru.keepcoder.telegram"
            | "org.whispersystems.signal-desktop"
            | "com.hnc.discord"
            | "com.microsoft.teams2"
    )
}

/// Menu items and whole button labels that install software ("Get" in the App Store).
pub fn is_install_leaf(label: &str) -> bool {
    matches!(label, "install" | "get" | "install update" | "install now" | "update and install")
}

/// MCP tool-name verbs (strong signals).
pub struct McpNameVerbs {
    /// The class the verbs name.
    pub action_class: BotActionClass,
    /// Verbs that count at any word of the name.
    pub anywhere: &'static [&'static str],
    /// Verbs that count only as the name's first word.
    pub leading: &'static [&'static str],
    /// Consecutive name words.
    pub phrases: &'static [&'static str],
}

const NO_VERBS: &[&str] = &[];

/// `MCP_NAME_VERBS`.
pub fn mcp_name_verbs() -> &'static [McpNameVerbs] {
    static VERBS: OnceLock<Vec<McpNameVerbs>> = OnceLock::new();
    VERBS.get_or_init(|| {
        vec![
            McpNameVerbs {
                action_class: BotActionClass::Communicate,
                anywhere: &["send", "reply", "forward", "respond", "invite", "share"],
                leading: &["email", "message", "sms", "notify", "dm"],
                phrases: &["post message", "post chat", "post dm", "post reply"],
            },
            McpNameVerbs {
                action_class: BotActionClass::Delete,
                anywhere: &["delete", "remove", "destroy", "erase", "purge", "trash", "wipe"],
                leading: NO_VERBS,
                phrases: NO_VERBS,
            },
            McpNameVerbs {
                action_class: BotActionClass::Publish,
                anywhere: &["post", "publish", "tweet", "repost", "retweet"],
                leading: NO_VERBS,
                phrases: NO_VERBS,
            },
            McpNameVerbs {
                action_class: BotActionClass::Money,
                anywhere: &["transfer", "pay", "refund", "payout", "withdraw", "charge"],
                leading: NO_VERBS,
                phrases: &["create payment", "send money", "send payment"],
            },
            McpNameVerbs {
                action_class: BotActionClass::Purchase,
                anywhere: &["buy", "purchase", "checkout", "subscribe"],
                leading: &["book", "reserve", "order"],
                phrases: &[
                    "place order",
                    "create order",
                    "submit order",
                    "create booking",
                    "make booking",
                    "create reservation",
                    "make reservation",
                ],
            },
            McpNameVerbs {
                action_class: BotActionClass::Install,
                anywhere: &["install", "reinstall"],
                leading: NO_VERBS,
                phrases: NO_VERBS,
            },
        ]
    })
}

/// Name words after `post` that make it a message, not a public post.
pub fn mcp_post_message_words() -> &'static BTreeSet<String> {
    static WORDS: OnceLock<BTreeSet<String>> = OnceLock::new();
    WORDS.get_or_init(|| ["message", "chat", "dm", "reply"].into_iter().map(stem).collect())
}

/// Hosts that take payments: a form posting to one moves money and buys something.
pub const PAYMENT_HOSTS: &[&str] = &[
    "stripe.com",
    "stripe.network",
    "paypal.com",
    "braintreegateway.com",
    "braintree-api.com",
    "adyen.com",
    "adyenpayments.com",
    "squareup.com",
    "square.link",
    "checkout.com",
    "authorize.net",
    "klarna.com",
    "afterpay.com",
    "affirm.com",
    "pay.google.com",
    "razorpay.com",
    "mollie.com",
    "worldpay.com",
    "2checkout.com",
    "paddle.com",
    "payu.com",
    "paystack.co",
    "flutterwave.com",
    "sumup.com",
    "shopifypay.com",
    "pay.shopify.com",
    "checkout.shopify.com",
];

fn host_in(host: &str, hosts: &[&str]) -> bool {
    let normalized = host.trim().to_lowercase();
    let normalized = normalized.strip_suffix('.').unwrap_or(&normalized);
    if normalized.is_empty() {
        return false;
    }
    hosts.iter().any(|candidate| normalized == *candidate || normalized.ends_with(&format!(".{candidate}")))
}

/// Whether `host` is one of the payment hosts or a subdomain of one.
pub fn is_payment_host(host: &str) -> bool {
    host_in(host, PAYMENT_HOSTS)
}

/// Web chat apps, where Enter in the message box sends it.
pub const MESSAGING_HOSTS: &[&str] = &[
    "slack.com",
    "web.whatsapp.com",
    "messenger.com",
    "discord.com",
    "teams.microsoft.com",
    "teams.live.com",
    "web.telegram.org",
    "messages.google.com",
    "chat.google.com",
    "web.skype.com",
    "app.element.io",
];

/// Web mail, where Enter in the body is a new line and Control- or Command-Enter sends.
pub const MAIL_HOSTS: &[&str] = &[
    "mail.google.com",
    "outlook.live.com",
    "outlook.office.com",
    "outlook.office365.com",
    "mail.yahoo.com",
    "mail.proton.me",
    "app.fastmail.com",
];

/// Whether `host` is a web chat host or a subdomain of one.
pub fn is_messaging_host(host: &str) -> bool {
    host_in(host, MESSAGING_HOSTS)
}

/// Whether `host` is a web mail host or a subdomain of one.
pub fn is_mail_host(host: &str) -> bool {
    host_in(host, MAIL_HOSTS)
}

/// Words in a text box's name that make it a message box. Compared as stems.
pub fn composer_words() -> &'static BTreeSet<String> {
    static WORDS: OnceLock<BTreeSet<String>> = OnceLock::new();
    WORDS.get_or_init(|| ["message", "reply", "chat", "dm", "compose"].into_iter().map(stem).collect())
}

/// Words in a text box's name that make it a search or filter box. Compared as stems.
pub fn search_box_words() -> &'static BTreeSet<String> {
    static WORDS: OnceLock<BTreeSet<String>> = OnceLock::new();
    WORDS.get_or_init(|| ["search", "find", "filter", "jump"].into_iter().map(stem).collect())
}

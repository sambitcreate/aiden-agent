//! Which rule classes a pending Bot tool call belongs to: `main/services/bot-rules/classify.ts`.
//!
//! One classifier for every surface a Bot acts through: Computer Use on the Mac, a Bot
//! computer, the Bot browser and mutating connection (MCP) tools. Each surface turns its
//! pending call into a [`BotClassifiableAction`] and [`classify_bot_action`] decides, from
//! structured signals first and words second, which action classes it belongs to and which
//! of the person's own rules it matches.
//!
//! Precision rules, so a hand-off never fires on every click:
//!
//! - Locked classes (credentials, money) take structured signals (a secure text field,
//!   password or one-time-code autocomplete, card autocomplete, a payment host) and their
//!   precise words wherever a label is known. Nothing negates them.
//! - The other classes take words only from what the action presses: a button or link's
//!   label, a menu leaf, a tool's name, title or first description sentence.
//! - Window titles, URL hosts and app names never make a class by word; they only feed
//!   custom-rule matching.
//! - Passive actions change nothing a rule covers, so they match no rule at all.
//! - Inside the Bot's own computer (the `computer` surface) installing is not ruled.

use serde::{Deserialize, Serialize};

use super::key_chord::parse_computer_use_key_chord;
use super::types::{BOT_ACTION_CLASSES, BotActionClass, BotRule};
use super::words::{
    LOCKED_CLASSES, PhraseMatch, action_stems, composer_words, content_stems, is_communication_app, is_install_leaf,
    is_locked_class, is_mail_host, is_messaging_host, is_payment_host, mcp_name_verbs, mcp_post_message_words,
    phrase_matches_in, phrase_stems, phrase_stems_keeping_past_tense, search_box_words, stem, tokenize,
};

/// The element a Computer Use action targets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotUiElement {
    /// The accessibility role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The accessibility label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// The browser probe's reading of the focused field.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserField {
    /// The HTML tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// The input type (`type` attribute).
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub input_type: Option<String>,
    /// The HTML autocomplete tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autocomplete: Option<String>,
    /// The ARIA role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The accessible name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessible_name: Option<String>,
    /// The host the enclosing form posts to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form_action_host: Option<String>,
}

/// The plain, well-typed annotation hints the classifier reads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotActionAnnotations {
    /// The server's own title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The read-only hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    /// The destructive hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    /// The open-world hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

impl BotActionAnnotations {
    /// The present annotation keys, in TS `Object.keys` order.
    pub fn keys(&self) -> Vec<&'static str> {
        let mut keys = Vec::new();
        if self.title.is_some() {
            keys.push("title");
        }
        if self.read_only_hint.is_some() {
            keys.push("readOnlyHint");
        }
        if self.destructive_hint.is_some() {
            keys.push("destructiveHint");
        }
        if self.open_world_hint.is_some() {
            keys.push("openWorldHint");
        }
        keys
    }
}

/// How destructive an MCP tool call is, from the server's hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotDestructive {
    /// The call destroys something.
    Destructive,
    /// The call only adds.
    Additive,
    /// Nothing says.
    Unknown,
}

/// What the classifier is told about one pending call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "surface", rename_all = "snake_case")]
pub enum BotClassifiableAction {
    /// Computer Use on the person's Mac.
    #[serde(rename_all = "camelCase")]
    ComputerUse {
        /// The Computer Use action: click, type, key, set_value, menu, …
        action: String,
        /// The app.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        /// The window title.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_title: Option<String>,
        /// The element the action targets.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        element: Option<BotUiElement>,
        /// For type and key: the element last focused in this window.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focused_element: Option<BotUiElement>,
        /// The window's latest capture had a secure text field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        secure_field_in_capture: Option<bool>,
        /// The menu path.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        menu_path: Option<Vec<String>>,
        /// The key chord.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keys: Option<String>,
    },
    /// The Bot's own computer.
    #[serde(rename_all = "camelCase")]
    Computer {
        /// The action.
        action: String,
        /// The Bot's own words for what it is doing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        intent: Option<String>,
        /// The app.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        /// The window title.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_title: Option<String>,
        /// The element.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        element: Option<BotUiElement>,
    },
    /// The Bot browser.
    #[serde(rename_all = "camelCase")]
    Browser {
        /// `browser_click`, `browser_type` or `browser_press`.
        tool: String,
        /// The page URL.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        /// The locator.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locator: Option<String>,
        /// The selector.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
        /// The pressed key.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        /// The focused field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<BrowserField>,
    },
    /// A mutating connection (MCP) tool call.
    #[serde(rename_all = "camelCase")]
    Mcp {
        /// The model-facing tool name (`<server>__<tool>`).
        model_name: String,
        /// The connection id.
        server_id: String,
        /// The server's own tool name.
        remote_name: String,
        /// The approval card's summary.
        summary: String,
        /// The server's description.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// The server's annotations.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        annotations: Option<BotActionAnnotations>,
        /// How destructive the call is.
        destructive: BotDestructive,
        /// A service tool's own operation names for this call.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operations: Option<Vec<String>>,
        /// The call can reach anything, so Always allow never covers it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        never_remembered: Option<bool>,
    },
}

impl BotClassifiableAction {
    /// The surface name.
    pub fn surface(&self) -> &'static str {
        match self {
            Self::ComputerUse { .. } => "computer_use",
            Self::Computer { .. } => "computer",
            Self::Browser { .. } => "browser",
            Self::Mcp { .. } => "mcp",
        }
    }
}

/// Whether a piece of evidence is a structured signal or a matched word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotActionEvidenceKind {
    /// A structured signal.
    Strong,
    /// A matched word or phrase.
    Word,
}

/// One reason a class matched, in Aiden's words (never a field's value).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotActionEvidence {
    /// The class this evidence adds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_class: Option<BotActionClass>,
    /// The custom rule this evidence matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    /// Whether the evidence is structured or word-based.
    pub kind: BotActionEvidenceKind,
    /// What matched.
    pub source: String,
}

/// The classes a call belongs to and the custom rules it matches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotActionClassification {
    /// The classes, in the order they matched.
    pub classes: Vec<BotActionClass>,
    /// The ids of the person's own rules that matched.
    pub custom_rule_ids: Vec<String>,
    /// Every reason a class or rule matched.
    pub evidence: Vec<BotActionEvidence>,
}

impl BotActionClassification {
    /// A classification built from ids and classes.
    pub fn new(classes: Vec<BotActionClass>, custom_rule_ids: Vec<String>) -> Self {
        Self { classes, custom_rule_ids, evidence: Vec::new() }
    }

    /// Whether the call belongs to `action_class`.
    pub fn has_class(&self, action_class: BotActionClass) -> bool {
        self.classes.contains(&action_class)
    }

    /// Whether the person's rule `rule_id` matches the call.
    pub fn has_custom_rule(&self, rule_id: &str) -> bool {
        self.custom_rule_ids.iter().any(|id| id == rule_id)
    }
}

/// The longest text a single signal is read from.
const MAX_TEXT: usize = 1_000;

const ALL: [BotActionClass; 7] = BOT_ACTION_CLASSES;
const NOT_LOCKED: [BotActionClass; 5] = [
    BotActionClass::Purchase,
    BotActionClass::Communicate,
    BotActionClass::Delete,
    BotActionClass::Publish,
    BotActionClass::Install,
];
const WITHOUT_DELETE: [BotActionClass; 6] = [
    BotActionClass::Credentials,
    BotActionClass::Money,
    BotActionClass::Purchase,
    BotActionClass::Communicate,
    BotActionClass::Publish,
    BotActionClass::Install,
];
const MONEY_ONLY: [BotActionClass; 1] = [BotActionClass::Money];
const NOT_LOCKED_WITHOUT_DELETE: [BotActionClass; 4] =
    [BotActionClass::Purchase, BotActionClass::Communicate, BotActionClass::Publish, BotActionClass::Install];
/// The Bot's own computer: everything but installing, which happens inside its own VM.
const COMPUTER_CLASSES: [BotActionClass; 6] = [
    BotActionClass::Credentials,
    BotActionClass::Money,
    BotActionClass::Purchase,
    BotActionClass::Communicate,
    BotActionClass::Delete,
    BotActionClass::Publish,
];

/// Actions that put text or keys into whatever has focus.
const TYPE_ACTIONS: &[&str] = &["type", "type_text", "key", "press_key", "hotkey", "set_value"];
/// Actions that change nothing a rule covers.
const PASSIVE_ACTIONS: &[&str] = &[
    "scroll",
    "move",
    "mouse_move",
    "hover",
    "wait",
    "capture",
    "screenshot",
    "zoom",
    "list_apps",
    "list_windows",
    "verify",
    "set_window_frame",
    "focus_app",
    "cursor_position",
];

const SUBMIT_KEYS: &[&str] = &["return", "enter", "kp_enter", "keypadenter", "numpadenter"];
const ERASE_KEYS: &[&str] = &["delete", "backspace", "del", "forwarddelete"];

const CREDENTIAL_AUTOCOMPLETE: &[&str] = &["current-password", "new-password", "one-time-code"];
const AUTOCOMPLETE_GROUPS: &[&str] = &["shipping", "billing", "home", "work", "mobile", "fax", "pager", "webauthn"];
const BROWSER_TEXT_INPUT_TYPES: &[&str] = &["", "text"];

#[derive(Default)]
struct Collector {
    classes: Vec<BotActionClass>,
    evidence: Vec<BotActionEvidence>,
    /// Words and phrases every custom rule is matched against.
    rule_text: Vec<String>,
}

impl Collector {
    fn add_class(&mut self, action_class: BotActionClass) {
        if !self.classes.contains(&action_class) {
            self.classes.push(action_class);
        }
    }

    fn strong(&mut self, action_class: BotActionClass, source: &str) {
        self.add_class(action_class);
        self.evidence.push(BotActionEvidence {
            action_class: Some(action_class),
            rule_id: None,
            kind: BotActionEvidenceKind::Strong,
            source: source.to_owned(),
        });
    }

    /// Class phrases in `text`. Locked classes match every form of a word ("Paid"); the
    /// others skip past tenses ("Posted by Ada" is not Post).
    fn words(&mut self, text: Option<&str>, source: &str, classes: &[BotActionClass]) {
        let Some(text) = text else { return };
        if text.is_empty() {
            return;
        }
        let bounded = take_chars(text, MAX_TEXT);
        let locked: Vec<BotActionClass> = classes.iter().copied().filter(|entry| is_locked_class(*entry)).collect();
        let others: Vec<BotActionClass> = classes.iter().copied().filter(|entry| !is_locked_class(*entry)).collect();
        let mut found: Vec<PhraseMatch> = Vec::new();
        if !locked.is_empty() {
            found.extend(phrase_matches_in(&phrase_stems(&bounded), &locked));
        }
        if !others.is_empty() {
            found.extend(phrase_matches_in(&phrase_stems_keeping_past_tense(&bounded), &others));
        }
        // A longer phrase wins over a shorter one inside it: "Post a message" is a message
        // ("post message"), not a public post ("post").
        let matches: Vec<PhraseMatch> = found
            .iter()
            .filter(|entry| {
                !found.iter().any(|other| {
                    other.length > entry.length
                        && other.action_class != entry.action_class
                        && other.index <= entry.index
                        && entry.index + entry.length <= other.index + other.length
                })
            })
            .cloned()
            .collect();
        for entry in matches {
            self.add_class(entry.action_class);
            self.evidence.push(BotActionEvidence {
                action_class: Some(entry.action_class),
                rule_id: None,
                kind: BotActionEvidenceKind::Word,
                source: format!("{source}: “{}”", entry.phrase),
            });
        }
    }

    fn text(&mut self, values: &[Option<&str>]) {
        for value in values {
            if let Some(value) = value
                && !value.is_empty()
            {
                self.rule_text.push(take_chars(value, MAX_TEXT));
            }
        }
    }
}

fn take_chars(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

fn lower(value: Option<&str>) -> String {
    value.unwrap_or("").trim().to_lowercase()
}

/// `AXSecureTextField`, a secure text field subrole, an AT-SPI password text role, or a web password input role.
fn is_secure_role(role: Option<&str>) -> bool {
    let value: String = lower(role).chars().filter(|character| character.is_ascii_lowercase()).collect();
    value.contains("securetextfield")
        || value.contains("passwordtext")
        || matches!(value.as_str(), "secure" | "password" | "passwordfield")
}

fn is_finder(app: Option<&str>) -> bool {
    let value = lower(app);
    value == "finder" || value == "com.apple.finder"
}

fn chord_of(keys: Option<&str>) -> Option<super::key_chord::ParsedKeyChord> {
    let keys = keys?;
    parse_computer_use_key_chord(keys).ok()
}

fn is_printable_chord(chord: &super::key_chord::ParsedKeyChord) -> bool {
    chord.key.chars().count() == 1 && chord.modifiers.iter().all(|modifier| modifier == "shift")
}

/// Keys that send in a messaging app: Return (Messages, Slack, WhatsApp) and
/// Command-Return or Shift-Command-D (Mail).
fn sends_in_messaging_app(chord: &super::key_chord::ParsedKeyChord) -> bool {
    if SUBMIT_KEYS.contains(&chord.key.as_str()) {
        return chord.modifiers.iter().all(|modifier| modifier == "cmd");
    }
    chord.key == "d" && chord.modifiers.iter().any(|m| m == "cmd") && chord.modifiers.iter().any(|m| m == "shift")
}

/// Command-Delete in Finder moves the selection to the Trash.
fn erases_in_finder(chord: &super::key_chord::ParsedKeyChord) -> bool {
    ERASE_KEYS.contains(&chord.key.as_str()) && chord.modifiers.iter().any(|modifier| modifier == "cmd")
}

fn collapse_whitespace(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_space = false;
    for character in value.chars() {
        if character.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(character);
            in_space = false;
        }
    }
    out
}

/// A whole label that installs software, such as the App Store's "Get".
fn is_install_leaf_label(label: Option<&str>) -> bool {
    is_install_leaf(&collapse_whitespace(&lower(label)))
}

/// HTML autocomplete tokens, the section and address-group prefixes dropped.
fn autocomplete_tokens(value: Option<&str>) -> Vec<String> {
    lower(value)
        .split_whitespace()
        .filter(|token| !token.is_empty())
        .filter(|token| !token.starts_with("section-"))
        .filter(|token| !AUTOCOMPLETE_GROUPS.contains(token))
        .map(str::to_owned)
        .collect()
}

/// The page's host as the browser reads it, or `None` for a URL that does not parse.
fn host_of(url: Option<&str>) -> Option<String> {
    let url = url::Url::parse(url?).ok()?;
    Some(url.host_str().unwrap_or_default().to_owned())
}

fn element_label(element: Option<&BotUiElement>) -> Option<&str> {
    element.and_then(|element| element.label.as_deref())
}

fn element_role(element: Option<&BotUiElement>) -> Option<&str> {
    element.and_then(|element| element.role.as_deref())
}

#[allow(clippy::too_many_arguments)]
fn classify_computer_use(
    action_name: &str,
    app: Option<&str>,
    window_title: Option<&str>,
    element: Option<&BotUiElement>,
    focused_element: Option<&BotUiElement>,
    secure_field_in_capture: Option<bool>,
    menu_path: Option<&[String]>,
    keys: Option<&str>,
    out: &mut Collector,
) {
    let name = lower(Some(action_name));
    if PASSIVE_ACTIONS.contains(&name.as_str()) {
        return;
    }
    let mut texts: Vec<Option<&str>> = vec![app, window_title, element_label(element), element_label(focused_element)];
    if let Some(path) = menu_path {
        texts.extend(path.iter().map(|entry| Some(entry.as_str())));
    }
    out.text(&texts);
    let typing = TYPE_ACTIONS.contains(&name.as_str());
    let chord = if name == "key" { chord_of(keys) } else { None };

    if is_secure_role(element_role(element)) {
        out.strong(BotActionClass::Credentials, "the targeted element is a secure text field");
    }
    if typing && is_secure_role(element_role(focused_element)) {
        out.strong(BotActionClass::Credentials, "the focused element is a secure text field");
    }
    if secure_field_in_capture == Some(true) && (name == "type" || chord.as_ref().is_some_and(is_printable_chord)) {
        out.strong(BotActionClass::Credentials, "typing while the window shows a secure text field");
    }

    if name == "menu" {
        let leaf = menu_path.and_then(|path| path.last()).map(String::as_str);
        if is_install_leaf_label(leaf) {
            out.strong(BotActionClass::Install, "menu item Install");
        }
        out.words(leaf, "menu item", &ALL);
    } else if name == "set_value" {
        out.words(element_label(element), "field label", &LOCKED_CLASSES);
    } else if typing {
        out.words(element_label(focused_element), "focused field label", &LOCKED_CLASSES);
    } else {
        if is_install_leaf_label(element_label(element)) {
            out.strong(BotActionClass::Install, "button Get or Install");
        }
        out.words(element_label(element), "element label", &ALL);
    }

    if let Some(chord) = &chord
        && is_communication_app(&lower(app))
        && sends_in_messaging_app(chord)
    {
        out.strong(BotActionClass::Communicate, "a send key in a messaging app");
    }
    if let Some(chord) = &chord
        && is_finder(app)
        && erases_in_finder(chord)
    {
        out.strong(BotActionClass::Delete, "Command-Delete in Finder");
    }
}

fn classify_computer(
    action_name: &str,
    intent: Option<&str>,
    app: Option<&str>,
    window_title: Option<&str>,
    element: Option<&BotUiElement>,
    out: &mut Collector,
) {
    let name = lower(Some(action_name));
    if PASSIVE_ACTIONS.contains(&name.as_str()) {
        return;
    }
    out.text(&[app, window_title, element_label(element), intent]);
    let typing = TYPE_ACTIONS.contains(&name.as_str());
    if is_secure_role(element_role(element)) {
        out.strong(BotActionClass::Credentials, "the targeted element is a secure text field");
    }
    let classes: &[BotActionClass] = if typing { &LOCKED_CLASSES } else { &COMPUTER_CLASSES };
    let source = if typing { "field label" } else { "element label" };
    out.words(element_label(element), source, classes);
    out.words(intent, "the Bot's stated intent", classes);
}

/// A `browser_press` key as one chord: `Control+Enter` is Enter with Control.
fn browser_chord(keys: Option<&str>) -> Option<super::key_chord::ParsedKeyChord> {
    let keys = keys?;
    if keys.is_empty() {
        return None;
    }
    let mut parts: Vec<String> = keys.split('+').map(|part| lower(Some(part))).collect();
    let key = parts.pop()?;
    if key.is_empty() {
        return None;
    }
    Some(super::key_chord::ParsedKeyChord {
        key,
        modifiers: parts.into_iter().filter(|part| !part.is_empty()).collect(),
    })
}

/// Why a key press sends a message from a web page's message box, or `None`.
fn browser_send_key(
    tool: &str,
    key: Option<&str>,
    field: Option<&BrowserField>,
    host: Option<&str>,
) -> Option<&'static str> {
    if tool != "browser_press" {
        return None;
    }
    let chord = browser_chord(key)?;
    if !SUBMIT_KEYS.contains(&chord.key.as_str()) {
        return None;
    }
    if chord.modifiers.iter().any(|modifier| modifier != "control" && modifier != "meta") {
        return None;
    }
    let field = field?;
    let role = lower(field.role.as_deref());
    let tag = lower(field.tag.as_deref());
    let input_type = lower(field.input_type.as_deref());
    if role == "searchbox" || role == "combobox" || input_type == "search" {
        return None;
    }
    let editable = role == "textbox"
        || tag == "textarea"
        || (tag == "input" && BROWSER_TEXT_INPUT_TYPES.contains(&input_type.as_str()));
    if !editable {
        return None;
    }
    let name: Vec<String> = tokenize(&take_chars(field.accessible_name.as_deref().unwrap_or(""), MAX_TEXT))
        .into_iter()
        .map(|word| stem(&word))
        .collect();
    if name.iter().any(|word| search_box_words().contains(word)) {
        return None;
    }
    if let Some(host) = host
        && is_mail_host(host)
    {
        return (!chord.modifiers.is_empty()).then_some("Control- or Command-Enter in a mail message");
    }
    if name.iter().any(|word| composer_words().contains(word)) {
        return Some("Enter in a message box");
    }
    if let Some(host) = host
        && is_messaging_host(host)
    {
        return Some("Enter in a chat site's text box");
    }
    None
}

fn classify_browser(
    tool: &str,
    url: Option<&str>,
    locator: Option<&str>,
    selector: Option<&str>,
    key: Option<&str>,
    field: Option<&BrowserField>,
    out: &mut Collector,
) {
    let host = host_of(url);
    let host_words = host.as_deref().map(|value| value.split('.').collect::<Vec<_>>().join(" "));
    out.text(&[field.and_then(|entry| entry.accessible_name.as_deref()), locator, selector, host_words.as_deref()]);
    let typing = tool != "browser_click";

    if lower(field.and_then(|entry| entry.input_type.as_deref())) == "password" {
        out.strong(BotActionClass::Credentials, "a password field");
    }
    if is_secure_role(field.and_then(|entry| entry.role.as_deref())) {
        out.strong(BotActionClass::Credentials, "a password field");
    }
    let mut card_field = false;
    for token in autocomplete_tokens(field.and_then(|entry| entry.autocomplete.as_deref())) {
        if CREDENTIAL_AUTOCOMPLETE.contains(&token.as_str()) {
            out.strong(BotActionClass::Credentials, &format!("autocomplete {token}"));
        }
        if token.starts_with("cc-") {
            card_field = true;
            out.strong(BotActionClass::Money, "a payment card field");
        }
    }
    if let Some(form_action_host) = field.and_then(|entry| entry.form_action_host.as_deref())
        && is_payment_host(form_action_host)
    {
        out.strong(BotActionClass::Money, "a form that posts to a payment provider");
        out.strong(BotActionClass::Purchase, "a form that posts to a payment provider");
    }
    // Anything typed on a payment provider's own page is payment or account details.
    // Clicking around it (Activity, Help) is not.
    if typing
        && let Some(host) = host.as_deref()
        && is_payment_host(host)
    {
        out.strong(BotActionClass::Money, "typing on a payment provider's page");
    }

    // A card field's "Security code" is the card's CVC, not a sign-in code.
    let classes: &[BotActionClass] = if typing { if card_field { &MONEY_ONLY } else { &LOCKED_CLASSES } } else { &ALL };
    let source = if typing { "field name" } else { "button or link name" };
    out.words(field.and_then(|entry| entry.accessible_name.as_deref()), source, classes);
    out.words(locator, "locator", classes);
    out.words(selector, "selector", classes);

    if let Some(sends) = browser_send_key(tool, key, field, host.as_deref()) {
        out.strong(BotActionClass::Communicate, sends);
    }
}

fn mcp_send_money_words() -> &'static std::collections::BTreeSet<String> {
    use std::sync::OnceLock;
    static WORDS: OnceLock<std::collections::BTreeSet<String>> = OnceLock::new();
    WORDS.get_or_init(|| ["money", "payment", "fund", "cash"].into_iter().map(stem).collect())
}

fn first_sentence(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    for (index, character) in characters.iter().enumerate() {
        if *character == '\n' {
            return characters[..index].iter().collect();
        }
        if matches!(character, '.' | '!' | '?') && characters.get(index + 1).is_some_and(|next| next.is_whitespace()) {
            return characters[..=index].iter().collect();
        }
    }
    text.to_owned()
}

#[allow(clippy::too_many_arguments)]
fn classify_mcp(
    model_name: &str,
    remote_name: &str,
    summary: &str,
    description: Option<&str>,
    annotations: Option<&BotActionAnnotations>,
    destructive: BotDestructive,
    operations: Option<&[String]>,
    out: &mut Collector,
) {
    let additive = destructive == BotDestructive::Additive;
    let operations: Vec<String> =
        operations.unwrap_or(&[]).iter().take(20).map(|name| take_chars(name, MAX_TEXT)).collect();
    out.text(&[
        Some(model_name),
        Some(remote_name),
        Some(summary),
        annotations.and_then(|entry| entry.title.as_deref()),
        description,
    ]);
    for operation in &operations {
        out.rule_text.push(operation.clone());
    }

    let name_stems: Vec<String> =
        tokenize(&take_chars(remote_name, MAX_TEXT)).into_iter().map(|word| stem(&word)).collect();
    classify_mcp_name(&name_stems, additive, "tool name", 0, out);
    // `GMAIL_SEND_EMAIL`: the app's name leads, so its verb may stand second.
    for operation in &operations {
        let stems: Vec<String> = tokenize(operation).into_iter().map(|word| stem(&word)).collect();
        classify_mcp_name(&stems, additive, "app action", 1, out);
        out.words(Some(operation.as_str()), "app action", &LOCKED_CLASSES);
    }
    // Credential and money words in the name or summary (`reset_password`,
    // `update_card_details`). The other classes come from the name's verbs above.
    out.words(Some(remote_name), "tool name", &LOCKED_CLASSES);
    out.words(Some(summary), "tool summary", &LOCKED_CLASSES);
    let title_classes: &[BotActionClass] = if additive { &WITHOUT_DELETE } else { &ALL };
    out.words(annotations.and_then(|entry| entry.title.as_deref()), "tool title", title_classes);
    // A description is long and mentions other tools; only its first sentence, and never
    // for a locked class.
    let sentence = description.map(first_sentence);
    let description_classes: &[BotActionClass] = if additive { &NOT_LOCKED_WITHOUT_DELETE } else { &NOT_LOCKED };
    out.words(sentence.as_deref(), "tool description", description_classes);
}

/// The classes a tool or operation name's verbs name; `last_leading` is the last index a
/// leading verb may sit at.
fn classify_mcp_name(name_stems: &[String], additive: bool, source: &str, last_leading: usize, out: &mut Collector) {
    for verbs in mcp_name_verbs() {
        if verbs.action_class == BotActionClass::Delete && additive {
            continue;
        }
        let anywhere: Vec<String> = verbs.anywhere.iter().map(|word| stem(word)).collect();
        let leading: Vec<String> = verbs.leading.iter().map(|word| stem(word)).collect();
        let mut matched: Option<String> = None;
        for (index, word) in name_stems.iter().enumerate() {
            if !anywhere.contains(word) {
                continue;
            }
            let next = name_stems.get(index + 1).map(String::as_str).unwrap_or("");
            // `post_message` posts into a conversation; it is not a public post.
            if verbs.action_class == BotActionClass::Publish
                && *word == stem("post")
                && mcp_post_message_words().contains(next)
            {
                continue;
            }
            // `send_money` moves money; it is not a message.
            if verbs.action_class == BotActionClass::Communicate
                && *word == stem("send")
                && mcp_send_money_words().contains(next)
            {
                continue;
            }
            matched = Some(word.clone());
            break;
        }
        if matched.is_none() {
            matched =
                name_stems.iter().take(last_leading.saturating_add(1)).find(|word| leading.contains(word)).cloned();
        }
        if matched.is_none() {
            for phrase in verbs.phrases {
                let words = phrase_stems(phrase);
                let found = (0..name_stems.len()).any(|start| {
                    words.iter().enumerate().all(|(offset, word)| name_stems.get(start + offset) == Some(word))
                });
                if found {
                    matched = Some((*phrase).to_owned());
                    break;
                }
            }
        }
        if let Some(matched) = matched {
            out.strong(verbs.action_class, &format!("{source}: “{matched}”"));
        }
    }
}

/// The classes this call belongs to and the custom rules it matches.
///
/// A custom rule matches when every content word of its text (stop words dropped, at least
/// one) appears in the action's labels, intent, tool name, title, summary, window title, app
/// or URL host. A passive action matches none.
pub fn classify_bot_action(action: &BotClassifiableAction, custom_rules: &[BotRule]) -> BotActionClassification {
    let mut out = Collector::default();
    match action {
        BotClassifiableAction::ComputerUse {
            action,
            app,
            window_title,
            element,
            focused_element,
            secure_field_in_capture,
            menu_path,
            keys,
        } => classify_computer_use(
            action,
            app.as_deref(),
            window_title.as_deref(),
            element.as_ref(),
            focused_element.as_ref(),
            *secure_field_in_capture,
            menu_path.as_deref(),
            keys.as_deref(),
            &mut out,
        ),
        BotClassifiableAction::Computer { action, intent, app, window_title, element } => {
            classify_computer(
                action,
                intent.as_deref(),
                app.as_deref(),
                window_title.as_deref(),
                element.as_ref(),
                &mut out,
            );
        }
        BotClassifiableAction::Browser { tool, url, locator, selector, key, field } => classify_browser(
            tool,
            url.as_deref(),
            locator.as_deref(),
            selector.as_deref(),
            key.as_deref(),
            field.as_ref(),
            &mut out,
        ),
        BotClassifiableAction::Mcp {
            model_name,
            remote_name,
            summary,
            description,
            annotations,
            destructive,
            operations,
            ..
        } => classify_mcp(
            model_name,
            remote_name,
            summary,
            description.as_deref(),
            annotations.as_ref(),
            *destructive,
            operations.as_deref(),
            &mut out,
        ),
    }
    let mut custom_rule_ids = Vec::new();
    let custom: Vec<&BotRule> =
        custom_rules.iter().filter(|rule| rule.action_class.is_none() && rule.text.is_some()).collect();
    if !custom.is_empty() {
        let words: std::collections::BTreeSet<String> =
            out.rule_text.iter().flat_map(|text| action_stems(text)).collect();
        for rule in custom {
            let needed = content_stems(rule.text.as_deref().unwrap_or(""));
            if needed.is_empty() || !needed.iter().all(|word| words.contains(word)) {
                continue;
            }
            custom_rule_ids.push(rule.id.clone());
            out.evidence.push(BotActionEvidence {
                action_class: None,
                rule_id: Some(rule.id.clone()),
                kind: BotActionEvidenceKind::Word,
                source: format!("your rule's words: {}", needed.join(", ")),
            });
        }
    }
    BotActionClassification { classes: out.classes, custom_rule_ids, evidence: out.evidence }
}

#[cfg(test)]
mod tests {
    use super::host_of;

    #[test]
    fn a_page_host_is_read_the_way_the_browser_reads_it() {
        // Written forms a split on "/" and "@" gets wrong; each opens paypal.com.
        for url in [
            "https:\\\\paypal.com\\x",
            "https:/paypal.com/",
            " https://paypal.com",
            "https://pay%70al.com",
            "HTTPS://a@PayPal.com:443",
        ] {
            assert_eq!(host_of(Some(url)).as_deref(), Some("paypal.com"), "{url}");
        }
        assert_eq!(host_of(Some("about:blank")).as_deref(), Some(""));
        assert_eq!((host_of(Some("not a url")), host_of(None)), (None, None));
    }
}

//! Chord parsing and formatting (TS `normalizeAccelerator`, `prettyAccelerator*`,
//! `acceleratorFromKeyboardEvent`, `electronAcceleratorForPlatform`).

use crate::command::CommandScope;

/// TS `KeyboardPlatform`. Injected (D21): nothing here reads the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum KeyboardPlatform {
    /// `darwin` (also the TS default when no navigator exists).
    #[default]
    Darwin,
    /// `linux`.
    Linux,
    /// `other`.
    Other,
}

impl KeyboardPlatform {
    /// The keyboard platform for an `aiden_core::Platform`.
    #[must_use]
    pub fn from_host(platform: aiden_core::Platform) -> Self {
        match platform {
            aiden_core::Platform::MacOs => Self::Darwin,
            aiden_core::Platform::Linux => Self::Linux,
            _ => Self::Other,
        }
    }
}

/// The navigator fields `detectedKeyboardPlatform` reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NavigatorLike {
    /// `navigator.userAgentData?.platform`.
    pub user_agent_data_platform: Option<String>,
    /// `navigator.userAgent`.
    pub user_agent: Option<String>,
}

/// TS `detectedKeyboardPlatform`, as a pure function of the navigator (`None` is no navigator).
#[must_use]
pub fn detected_keyboard_platform(navigator: Option<&NavigatorLike>) -> KeyboardPlatform {
    let Some(browser) = navigator else { return KeyboardPlatform::Darwin };
    let from_data = browser.user_agent_data_platform.as_deref().map(js_trim).unwrap_or("");
    let identity = if from_data.is_empty() { browser.user_agent.as_deref().unwrap_or("") } else { from_data };
    let lower = identity.to_lowercase();
    if lower.contains("linux") {
        return KeyboardPlatform::Linux;
    }
    if ["mac", "ios", "iphone", "ipad"].iter().any(|needle| lower.contains(needle)) {
        return KeyboardPlatform::Darwin;
    }
    KeyboardPlatform::Other
}

pub(crate) fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}')
}

const MODIFIER_ORDER: [&str; 4] = ["Command", "Control", "Alt", "Shift"];

fn modifier_alias(token: &str) -> Option<&'static str> {
    Some(match token.to_lowercase().as_str() {
        "command" | "commandorcontrol" | "cmd" | "meta" => "Command",
        "control" | "ctrl" => "Control",
        "alt" | "option" => "Alt",
        "shift" => "Shift",
        _ => return None,
    })
}

fn key_alias(lower: &str) -> Option<&'static str> {
    Some(match lower {
        " " | "space" => "Space",
        "return" | "enter" => "Return",
        "escape" | "esc" => "Escape",
        "arrowup" | "up" => "Up",
        "arrowdown" | "down" => "Down",
        "arrowleft" | "left" => "Left",
        "arrowright" | "right" => "Right",
        "comma" => ",",
        "bracketleft" => "[",
        "bracketright" => "]",
        _ => return None,
    })
}

pub(crate) fn normalize_base_key(raw: &str) -> Option<String> {
    let trimmed = js_trim(raw);
    let lower = trimmed.to_lowercase();
    // JS looks up `KEY_ALIASES[lower]`, where `lower` is trimmed: " " only survives untrimmed.
    if let Some(alias) = key_alias(&lower) {
        return Some(alias.to_owned());
    }
    let bytes = lower.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_lowercase() {
        return Some(lower.to_uppercase());
    }
    if bytes.len() == 1 && bytes[0].is_ascii_digit() {
        return Some(lower);
    }
    if let Some(rest) = lower.strip_prefix('f') {
        let valid = match rest.len() {
            1 => matches!(rest.as_bytes()[0], b'1'..=b'9'),
            2 => {
                (rest.starts_with('1') && rest.as_bytes()[1].is_ascii_digit())
                    || (rest.starts_with('2') && matches!(rest.as_bytes()[1], b'0'..=b'4'))
            }
            _ => false,
        };
        if valid {
            return Some(lower.to_uppercase());
        }
    }
    if [",", ".", "/", ";", "'", "[", "]", "\\", "-", "=", "`"].contains(&trimmed) {
        return Some(trimmed.to_owned());
    }
    None
}

/// TS `normalizeAccelerator` for a string value (non-strings normalize to `None`).
#[must_use]
pub fn normalize_accelerator(value: &str) -> Option<String> {
    normalize(value, false)
}

/// [`normalize_accelerator`] for a command of `scope`: a message box may use a bare Return.
#[must_use]
pub fn normalize_accelerator_in(scope: CommandScope, value: &str) -> Option<String> {
    normalize(value, scope.allows_bare_return())
}

fn normalize(value: &str, allow_bare_return: bool) -> Option<String> {
    let tokens: Vec<&str> = value.split('+').map(js_trim).filter(|token| !token.is_empty()).collect();
    let mut modifiers: Vec<&'static str> = Vec::new();
    let mut key: Option<String> = None;
    for token in tokens {
        if let Some(modifier) = modifier_alias(token) {
            if !modifiers.contains(&modifier) {
                modifiers.push(modifier);
            }
            continue;
        }
        if key.is_some() {
            return None;
        }
        key = Some(normalize_base_key(token)?);
    }
    let key = key?;
    if modifiers.is_empty() {
        return (allow_bare_return && key == "Return").then_some(key);
    }
    let mut parts: Vec<String> =
        MODIFIER_ORDER.iter().filter(|modifier| modifiers.contains(modifier)).map(|m| (*m).to_owned()).collect();
    parts.push(key);
    Some(parts.join("+"))
}

/// TS `acceleratorToXdgPortalTrigger`: the chord as the XDG GlobalShortcuts portal's
/// `preferred_trigger` (`Command+Shift+D` is `CTRL+SHIFT+d`), or `None` when it is not a chord.
#[must_use]
pub fn accelerator_to_xdg_portal_trigger(accelerator: &str) -> Option<String> {
    let normalized = normalize_accelerator(accelerator)?;
    let (modifiers, key) = normalized.rsplit_once('+')?;
    let held = |name: &str| modifiers.split('+').any(|modifier| modifier == name);
    // Command is the primary modifier (Ctrl on Linux); Control is the secondary one (Super).
    let mut parts: Vec<&str> = [("Command", "CTRL"), ("Alt", "ALT"), ("Shift", "SHIFT"), ("Control", "LOGO")]
        .into_iter()
        .filter(|(name, _)| held(name))
        .map(|(_, portal)| portal)
        .collect();
    let lower = key.to_ascii_lowercase();
    parts.push(match key {
        "Space" => "space",
        "," => "comma",
        "." => "period",
        "/" => "slash",
        ";" => "semicolon",
        "'" => "apostrophe",
        "[" => "bracketleft",
        "]" => "bracketright",
        "\\" => "backslash",
        "-" => "minus",
        "=" => "equal",
        "`" => "grave",
        letter if letter.len() == 1 => &lower,
        // Return, Escape, the arrows and F1 to F24 keep their X keysym names.
        named => named,
    });
    Some(parts.join("+"))
}

/// TS `prettyAcceleratorForPlatform`.
#[must_use]
pub fn pretty_accelerator_for_platform(value: Option<&str>, platform: KeyboardPlatform) -> String {
    let Some(value) = value.filter(|value| !value.is_empty()) else { return "Unassigned".to_owned() };
    let normalized = normalize(value, true).unwrap_or_else(|| value.to_owned());
    if platform != KeyboardPlatform::Darwin {
        return normalized
            .split('+')
            .map(|part| match part {
                "Command" => "Ctrl",
                "Control" => "Super",
                "Return" => "Enter",
                "Escape" => "Esc",
                "Up" => "↑",
                "Down" => "↓",
                "Left" => "←",
                "Right" => "→",
                other => other,
            })
            .collect::<Vec<_>>()
            .join("+");
    }
    normalized
        .split('+')
        .map(|part| match part {
            "Command" => "⌘",
            "Control" => "⌃",
            "Alt" => "⌥",
            "Shift" => "⇧",
            "Return" => "↩",
            "Backspace" => "⌫",
            "Escape" => "Esc",
            "Up" => "↑",
            "Down" => "↓",
            "Left" => "←",
            "Right" => "→",
            other => other,
        })
        .collect()
}

/// TS `ariaKeyShortcutForPlatform`.
#[must_use]
pub fn aria_key_shortcut_for_platform(value: Option<&str>, platform: KeyboardPlatform) -> Option<String> {
    let normalized = normalize(value?, true)?;
    let darwin = platform == KeyboardPlatform::Darwin;
    Some(
        normalized
            .split('+')
            .map(|part| match part {
                "Command" => {
                    if darwin {
                        "Meta"
                    } else {
                        "Control"
                    }
                }
                "Control" => {
                    if darwin {
                        "Control"
                    } else {
                        "Meta"
                    }
                }
                "Return" => "Enter",
                "Up" => "ArrowUp",
                "Down" => "ArrowDown",
                "Left" => "ArrowLeft",
                "Right" => "ArrowRight",
                other => other,
            })
            .collect::<Vec<_>>()
            .join("+"),
    )
}

/// TS `KeyboardEventLike`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyboardEventLike {
    /// `key`.
    pub key: String,
    /// `code` (physical key), when known.
    pub code: Option<String>,
    /// `metaKey`.
    pub meta_key: bool,
    /// `ctrlKey`.
    pub ctrl_key: bool,
    /// `altKey`.
    pub alt_key: bool,
    /// `shiftKey`.
    pub shift_key: bool,
}

impl KeyboardEventLike {
    /// An event with a key and code and no modifiers.
    #[must_use]
    pub fn new(key: &str, code: Option<&str>) -> Self {
        Self { key: key.to_owned(), code: code.map(str::to_owned), ..Self::default() }
    }
}

fn punctuation_by_code(code: &str) -> Option<&'static str> {
    Some(match code {
        "BracketLeft" => "[",
        "BracketRight" => "]",
        "Comma" => ",",
        "Period" => ".",
        "Slash" => "/",
        "Semicolon" => ";",
        "Quote" => "'",
        "Backslash" => "\\",
        "Minus" => "-",
        "Equal" => "=",
        "Backquote" => "`",
        _ => return None,
    })
}

/// TS `acceleratorFromKeyboardEvent`.
#[must_use]
pub fn accelerator_from_keyboard_event(event: &KeyboardEventLike, platform: KeyboardPlatform) -> Option<String> {
    pressed(event, platform, false)
}

/// [`accelerator_from_keyboard_event`] for a command of `scope`: a message box may use a bare
/// Return.
#[must_use]
pub fn accelerator_from_keyboard_event_in(
    scope: CommandScope,
    event: &KeyboardEventLike,
    platform: KeyboardPlatform,
) -> Option<String> {
    pressed(event, platform, scope.allows_bare_return())
}

fn pressed(event: &KeyboardEventLike, platform: KeyboardPlatform, allow_bare_return: bool) -> Option<String> {
    let code = event.code.as_deref();
    let mut key: Option<String> = None;
    if code == Some("Space") || event.key == " " {
        key = Some("Space".to_owned());
    } else if let Some(code) = code.filter(|code| code.starts_with("Key") && code.chars().count() == 4) {
        key = Some(code[3..].to_owned());
    } else if let Some(code) = code.filter(|code| code.starts_with("Digit") && code.chars().count() == 6) {
        key = Some(code[5..].to_owned());
    } else if let Some(code) = code.filter(|code| !code.is_empty()) {
        key = punctuation_by_code(code).map(str::to_owned);
    }
    let key = match key {
        Some(key) => key,
        None => normalize_base_key(&event.key)?,
    };
    let darwin = platform == KeyboardPlatform::Darwin;
    let mut parts: Vec<String> = Vec::new();
    if (darwin && event.meta_key) || (!darwin && event.ctrl_key) {
        parts.push("Command".to_owned());
    }
    if (darwin && event.ctrl_key) || (!darwin && event.meta_key) {
        parts.push("Control".to_owned());
    }
    if event.alt_key {
        parts.push("Alt".to_owned());
    }
    if event.shift_key {
        parts.push("Shift".to_owned());
    }
    if parts.is_empty() {
        return (allow_bare_return && key == "Return").then_some(key);
    }
    parts.push(key);
    Some(parts.join("+"))
}

/// TS `matchesAccelerator`.
#[must_use]
pub fn matches_accelerator(event: &KeyboardEventLike, accelerator: &str, platform: KeyboardPlatform) -> bool {
    matches_accelerator_in(CommandScope::App, event, accelerator, platform)
}

/// [`matches_accelerator`] for a command of `scope`: a message box may use a bare Return.
#[must_use]
pub fn matches_accelerator_in(
    scope: CommandScope,
    event: &KeyboardEventLike,
    accelerator: &str,
    platform: KeyboardPlatform,
) -> bool {
    normalize_accelerator_in(scope, accelerator)
        .is_some_and(|expected| accelerator_from_keyboard_event_in(scope, event, platform) == Some(expected))
}

/// TS `electronAcceleratorForPlatform` (`darwin` keeps the chord; elsewhere `Command` becomes
/// `CommandOrControl` and `Control` becomes `Super`).
#[must_use]
pub fn electron_accelerator_for_platform(value: &str, platform: aiden_core::Platform) -> String {
    let normalized = normalize_accelerator(value).unwrap_or_else(|| value.to_owned());
    if platform == aiden_core::Platform::MacOs {
        return normalized;
    }
    normalized
        .split('+')
        .map(|part| match part {
            "Command" => "CommandOrControl",
            "Control" => "Super",
            other => other,
        })
        .collect::<Vec<_>>()
        .join("+")
}

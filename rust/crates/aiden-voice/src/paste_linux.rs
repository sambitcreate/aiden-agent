//! Linux dictation paste (`main/services/dictation-paste-linux-core.ts`):
//! session detection, PATH executable scanning, xdotool/wtype/dotool/ydotool
//! command generation, delayed clipboard restore, and status reporting.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use crate::paste::{CHECK_FIELD_MESSAGE, DictationCopiedReason, PasteDeliveryResult, PasteOutcome};
use crate::preferences::DictationLinuxPasteMethod;

/// All supported Linux keystroke paste tools in canonical listing order.
pub const LINUX_PASTE_TOOLS: [LinuxPasteTool; 4] =
    [LinuxPasteTool::Xdotool, LinuxPasteTool::Wtype, LinuxPasteTool::Dotool, LinuxPasteTool::Ydotool];

/// Delay before synthetic paste keys (ms): the clipboard write settles, and the modifiers of a hold
/// shortcut released at stop are up before the synthetic chord lands.
pub const PRE_KEYSTROKE_DELAY_MS: u64 = 60;
/// Delay before restoring the previous clipboard (ms).
pub const RESTORE_DELAY_MS: u64 = 500;
/// Timeout for a single keystroke tool invocation (ms).
pub const KEY_TOOL_TIMEOUT_MS: u64 = 3_000;
/// Timeout for `ydotool key --help` probe (ms).
pub const HELP_PROBE_TIMEOUT_MS: u64 = 1_500;
/// PATH scan cache TTL (ms).
pub const TOOL_CACHE_MS: u64 = 30_000;

/// Linux display session type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxSessionType {
    /// X11.
    X11,
    /// Wayland.
    Wayland,
    /// Unknown/TTY.
    Unknown,
}

/// Recognized Linux desktop environment family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxDesktop {
    /// KDE / Plasma.
    Kde,
    /// GNOME.
    Gnome,
    /// wlroots / XFCE / other.
    Other,
}

/// Detected Linux display session and desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinuxSession {
    /// Display protocol.
    pub session_type: LinuxSessionType,
    /// Desktop environment.
    pub desktop: LinuxDesktop,
}

/// Supported Linux keystroke tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LinuxPasteTool {
    /// X11 `xdotool`.
    Xdotool,
    /// Wayland virtual-keyboard `wtype`.
    Wtype,
    /// uinput `dotool`.
    Dotool,
    /// uinput `ydotool`.
    Ydotool,
}

impl LinuxPasteTool {
    /// Executable binary name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Xdotool => "xdotool",
            Self::Wtype => "wtype",
            Self::Dotool => "dotool",
            Self::Ydotool => "ydotool",
        }
    }
}

/// Synthetic key chord for clipboard paste.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxKeyChord {
    /// Ctrl+V.
    CtrlV,
    /// Ctrl+Shift+V.
    CtrlShiftV,
    /// Shift+Insert.
    ShiftInsert,
    /// Super+V (Omarchy universal paste).
    SuperV,
}

impl LinuxKeyChord {
    const fn label(self) -> &'static str {
        match self {
            Self::CtrlV => "Ctrl+V",
            Self::CtrlShiftV => "Ctrl+Shift+V",
            Self::ShiftInsert => "Shift+Insert",
            Self::SuperV => "Super+V",
        }
    }
}

/// Detected `ydotool key` argument syntax.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YdotoolKeySyntax {
    /// Symbolic names (`ctrl+v`).
    Symbolic,
    /// Raw Linux input event keycodes (`29:1 47:1 47:0 29:0`).
    Raw,
}

/// Result of running a Linux paste tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinuxRunResult {
    /// Process exited.
    Exit {
        /// Exit code (`Some(0)` is success).
        code: Option<i32>,
        /// Captured stdout.
        stdout: String,
        /// Captured stderr.
        stderr: String,
    },
    /// Killed by timeout.
    Timeout,
    /// Failed to spawn.
    SpawnError(String),
}

/// Options for running a Linux paste tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinuxRunOptions {
    /// Optional stdin payload.
    pub stdin: Option<String>,
    /// Extra environment variables.
    pub env: Option<BTreeMap<String, String>>,
    /// Execution timeout (ms).
    pub timeout_ms: u64,
}

/// Clipboard buffer selection on Linux.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardKind {
    /// Standard CLIPBOARD.
    Clipboard,
    /// X11 PRIMARY selection.
    Selection,
}

/// Reported status of Linux paste tooling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinuxPasteStatus {
    /// Detected session type.
    pub session: LinuxSessionType,
    /// Detected desktop environment.
    pub desktop: LinuxDesktop,
    /// Every installed paste tool found on PATH.
    pub installed: Vec<LinuxPasteTool>,
    /// First tool that will be tried for this session, or `None`.
    pub tool: Option<LinuxPasteTool>,
    /// Suggested tool to install when `tool` is `None`.
    pub install_hint: Option<LinuxPasteTool>,
}

/// Pacing timeout for typing `text` via a keystroke tool.
#[must_use]
pub fn typing_timeout_ms(text: &str) -> u64 {
    let chars = text.encode_utf16().count() as u64;
    (5_000u64.saturating_add(25u64.saturating_mul(chars))).min(60_000)
}

fn lower_tokens(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or("")
        .to_ascii_lowercase()
        .split([':', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Detect Linux session type and desktop environment from environment variables.
#[must_use]
pub fn detect_linux_session(env: &BTreeMap<String, String>) -> LinuxSession {
    let declared = env.get("XDG_SESSION_TYPE").map_or("", String::as_str).trim().to_ascii_lowercase();
    let session_type = match declared.as_str() {
        "wayland" => LinuxSessionType::Wayland,
        "x11" => LinuxSessionType::X11,
        _ if env.get("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) => LinuxSessionType::Wayland,
        _ if env.get("DISPLAY").is_some_and(|v| !v.is_empty()) => LinuxSessionType::X11,
        _ => LinuxSessionType::Unknown,
    };
    let mut desktops = lower_tokens(env.get("XDG_CURRENT_DESKTOP").map(String::as_str));
    desktops.extend(lower_tokens(env.get("XDG_SESSION_DESKTOP").map(String::as_str)));
    let desktop = if desktops.iter().any(|n| n == "kde" || n == "plasma") {
        LinuxDesktop::Kde
    } else if desktops.iter().any(|n| n == "gnome" || n.starts_with("gnome-")) {
        LinuxDesktop::Gnome
    } else {
        LinuxDesktop::Other
    };
    LinuxSession { session_type, desktop }
}

/// Preferred tool order for `session`.
#[must_use]
pub fn linux_tool_order(session: LinuxSession) -> Vec<LinuxPasteTool> {
    match session.session_type {
        LinuxSessionType::X11 => vec![LinuxPasteTool::Xdotool, LinuxPasteTool::Ydotool],
        LinuxSessionType::Wayland => {
            if session.desktop == LinuxDesktop::Other {
                vec![LinuxPasteTool::Wtype, LinuxPasteTool::Dotool, LinuxPasteTool::Ydotool]
            } else {
                vec![LinuxPasteTool::Dotool, LinuxPasteTool::Ydotool]
            }
        }
        LinuxSessionType::Unknown => vec![LinuxPasteTool::Ydotool],
    }
}

/// Suggested tool to install when no supported tool is present.
#[must_use]
pub fn linux_install_hint(session: LinuxSession) -> LinuxPasteTool {
    linux_tool_order(session).first().copied().unwrap_or(LinuxPasteTool::Ydotool)
}

/// Map a paste method to its key chord, or `None` for `type`/`copy`.
#[must_use]
pub const fn chord_for_method(method: DictationLinuxPasteMethod) -> Option<LinuxKeyChord> {
    match method {
        DictationLinuxPasteMethod::Auto => Some(LinuxKeyChord::CtrlV),
        DictationLinuxPasteMethod::CtrlShiftV => Some(LinuxKeyChord::CtrlShiftV),
        DictationLinuxPasteMethod::ShiftInsert => Some(LinuxKeyChord::ShiftInsert),
        DictationLinuxPasteMethod::SuperV => Some(LinuxKeyChord::SuperV),
        DictationLinuxPasteMethod::Type | DictationLinuxPasteMethod::Copy => None,
    }
}

/// Classify `ydotool key --help` output into raw or symbolic key syntax.
#[must_use]
pub fn classify_ydotool_key_syntax(help: &str) -> Option<YdotoolKeySyntax> {
    let text = help.to_ascii_lowercase();
    if text.contains("syntax: <keycode>:<pressed>")
        || text.contains("[keycodes]")
        || text.contains("using raw keycodes")
    {
        return Some(YdotoolKeySyntax::Raw);
    }
    if text.contains("separated by plus (+)") || (text.contains("<key sequence>") && text.contains("alt+r")) {
        return Some(YdotoolKeySyntax::Symbolic);
    }
    None
}

/// Build arguments (and optional stdin) to send one paste chord with `tool`.
#[must_use]
pub fn paste_key_command(
    tool: LinuxPasteTool,
    chord: LinuxKeyChord,
    ydotool_syntax: YdotoolKeySyntax,
) -> (Vec<String>, Option<String>) {
    match tool {
        LinuxPasteTool::Xdotool => {
            let key = match chord {
                LinuxKeyChord::CtrlV => "ctrl+v",
                LinuxKeyChord::CtrlShiftV => "ctrl+shift+v",
                LinuxKeyChord::ShiftInsert => "shift+Insert",
                LinuxKeyChord::SuperV => "super+v",
            };
            (vec!["key".into(), "--clearmodifiers".into(), key.into()], None)
        }
        LinuxPasteTool::Wtype => {
            let args: &[&str] = match chord {
                LinuxKeyChord::CtrlV => &["-M", "ctrl", "-k", "v", "-m", "ctrl"],
                LinuxKeyChord::CtrlShiftV => &["-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl"],
                LinuxKeyChord::ShiftInsert => &["-M", "shift", "-k", "Insert", "-m", "shift"],
                LinuxKeyChord::SuperV => &["-M", "logo", "-k", "v", "-m", "logo"],
            };
            (args.iter().map(|s| (*s).to_owned()).collect(), None)
        }
        LinuxPasteTool::Dotool => {
            let key = match chord {
                LinuxKeyChord::CtrlV => "ctrl+v",
                LinuxKeyChord::CtrlShiftV => "ctrl+shift+v",
                LinuxKeyChord::ShiftInsert => "shift+insert",
                LinuxKeyChord::SuperV => "super+v",
            };
            (Vec::new(), Some(format!("key {key}\n")))
        }
        LinuxPasteTool::Ydotool => match ydotool_syntax {
            YdotoolKeySyntax::Symbolic => {
                let key = match chord {
                    LinuxKeyChord::CtrlV => "ctrl+v",
                    LinuxKeyChord::CtrlShiftV => "ctrl+shift+v",
                    LinuxKeyChord::ShiftInsert => "shift+insert",
                    LinuxKeyChord::SuperV => "super+v",
                };
                (vec!["key".into(), key.into()], None)
            }
            YdotoolKeySyntax::Raw => {
                // Linux input event codes: 29 LEFTCTRL, 42 LEFTSHIFT, 47 V, 110 INSERT, 125 LEFTMETA.
                let codes: &[&str] = match chord {
                    LinuxKeyChord::CtrlV => &["29:1", "47:1", "47:0", "29:0"],
                    LinuxKeyChord::CtrlShiftV => &["29:1", "42:1", "47:1", "47:0", "42:0", "29:0"],
                    LinuxKeyChord::ShiftInsert => &["42:1", "110:1", "110:0", "42:0"],
                    LinuxKeyChord::SuperV => &["125:1", "47:1", "47:0", "125:0"],
                };
                let mut args = vec!["key".into()];
                args.extend(codes.iter().map(|s| (*s).to_owned()));
                (args, None)
            }
        },
    }
}

/// Build arguments (and optional stdin) for `wl-copy` (`wlCopyCommand`).
/// Transcript text is always piped on stdin, never placed in argv.
#[must_use]
pub fn wl_copy_command(text: &str, primary_selection: bool) -> (Vec<String>, Option<String>) {
    let mut args = Vec::new();
    if primary_selection {
        args.push("--primary".to_owned());
    }
    if text.is_empty() {
        args.push("--clear".to_owned());
        (args, None)
    } else {
        (args, Some(text.to_owned()))
    }
}

/// Build a safe `dotool` stdin script that types each line as text (`type <line>`) and breaks with `key enter`.
#[must_use]
pub fn dotool_type_script(text: &str) -> String {
    let mut script = String::new();
    for (idx, raw_line) in text.split('\n').enumerate() {
        if idx > 0 {
            script.push_str("key enter\n");
        }
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if !line.is_empty() {
            script.push_str("type ");
            script.push_str(line);
            script.push('\n');
        }
    }
    script
}

/// Build arguments and stdin for typing `text` with `tool` (transcript never enters argv).
#[must_use]
pub fn type_command(tool: LinuxPasteTool, text: &str) -> (Vec<String>, String) {
    match tool {
        LinuxPasteTool::Xdotool => {
            (vec!["type".into(), "--clearmodifiers".into(), "--file".into(), "-".into()], text.to_owned())
        }
        LinuxPasteTool::Wtype => (vec!["-".into()], text.to_owned()),
        LinuxPasteTool::Dotool => (Vec::new(), dotool_type_script(text)),
        LinuxPasteTool::Ydotool => (vec!["type".into(), "--file".into(), "-".into()], text.to_owned()),
    }
}

/// Modifier release args run after `xdotool type --clearmodifiers`.
pub const XDOTOOL_MODIFIER_RELEASE: [&str; 9] =
    ["keyup", "Control_L", "Control_R", "Shift_L", "Shift_R", "Alt_L", "Alt_R", "Super_L", "Super_R"];

/// Scan absolute `PATH` entries in order, deduplicating directories and ignoring relative paths.
pub fn find_executables<F>(path_value: Option<&str>, names: &[&str], mut is_executable: F) -> BTreeMap<String, String>
where
    F: FnMut(&str) -> bool,
{
    let mut seen_dirs = HashSet::new();
    let mut dirs = Vec::new();
    for dir in path_value.unwrap_or("").split(':') {
        if dir.starts_with('/') && seen_dirs.insert(dir) {
            dirs.push(dir);
        }
    }
    let mut found = BTreeMap::new();
    for &name in names {
        for &dir in &dirs {
            let candidate = if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") };
            if is_executable(&candidate) {
                found.insert(name.to_owned(), candidate);
                break;
            }
        }
    }
    found
}

/// Dependencies for [`LinuxPaster`].
pub trait LinuxPasteDeps {
    /// Current environment map.
    fn env(&self) -> BTreeMap<String, String>;
    /// Whether `file_path` is an existing executable regular file.
    fn is_executable_file(&mut self, file_path: &str) -> bool;
    /// Run a binary directly with args and options.
    fn run(&mut self, file: &str, args: &[String], options: LinuxRunOptions) -> LinuxRunResult;
    /// Read clipboard or primary selection.
    fn read_clipboard(&self, kind: ClipboardKind) -> String;
    /// Write clipboard or primary selection. Returns whether something took the text.
    fn write_clipboard(&mut self, text: &str, kind: ClipboardKind) -> bool;
    /// Wait before the next step (`sleep`).
    fn sleep(&mut self, delay_ms: u64);
    /// Return owner UID of a Unix socket, or `None` if absent.
    fn socket_owner(&self, socket_path: &str) -> Option<u32>;
    /// Current user's UID.
    fn uid(&self) -> u32;
    /// Current epoch milliseconds.
    fn now(&self) -> u64;
}

/// Shown when no clipboard took the transcript, so there is nothing to paste. Electron always has
/// its own clipboard; here the desktop may refuse Aiden's.
pub const CLIPBOARD_UNAVAILABLE_MESSAGE: &str =
    "Aiden couldn’t copy the transcript. Install wl-clipboard or xclip, then try again.";
/// The Copy only method's answer, also used when only the clipboard took a Shift+Insert paste.
const COPIED_MESSAGE: &str = "Copied — press Ctrl+V to paste.";

#[derive(Clone, Debug)]
struct PendingRestore {
    transcript: String,
    previous: String,
    previous_selection: Option<String>,
    delay_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Attempt {
    Ok,
    Failed,
    Ambiguous,
}

/// Linux dictation paster with PATH caching, tool fallback, ydotool socket discovery,
/// and delayed clipboard restoration.
pub struct LinuxPaster<D> {
    deps: D,
    tool_cache: Option<(u64, BTreeMap<LinuxPasteTool, String>)>,
    ydotool_syntax: Option<YdotoolKeySyntax>,
    pending_restore: Option<PendingRestore>,
}

impl<D: LinuxPasteDeps> LinuxPaster<D> {
    /// Create a Linux paster over `deps`.
    #[must_use]
    pub const fn new(deps: D) -> Self {
        Self { deps, tool_cache: None, ydotool_syntax: None, pending_restore: None }
    }

    /// Borrow dependencies (useful in tests).
    #[must_use]
    pub const fn deps(&self) -> &D {
        &self.deps
    }

    /// Mutably borrow dependencies.
    pub fn deps_mut(&mut self) -> &mut D {
        &mut self.deps
    }

    /// Delay in ms of a pending clipboard restore timer, if any.
    #[must_use]
    pub fn pending_restore_delay_ms(&self) -> Option<u64> {
        self.pending_restore.as_ref().map(|p| p.delay_ms)
    }

    /// Fire any pending delayed clipboard restore timer (only restores if transcript is still on clipboard).
    pub fn flush_pending_restore(&mut self) {
        let Some(entry) = self.pending_restore.take() else {
            return;
        };
        if !entry.previous.is_empty() && self.deps.read_clipboard(ClipboardKind::Clipboard) == entry.transcript {
            self.deps.write_clipboard(&entry.previous, ClipboardKind::Clipboard);
        }
        if let Some(prev_sel) = entry.previous_selection
            && !prev_sel.is_empty()
            && self.deps.read_clipboard(ClipboardKind::Selection) == entry.transcript
        {
            self.deps.write_clipboard(&prev_sel, ClipboardKind::Selection);
        }
    }

    fn invalidate(&mut self) {
        self.tool_cache = None;
        self.ydotool_syntax = None;
    }

    fn tools(&mut self) -> BTreeMap<LinuxPasteTool, String> {
        let now = self.deps.now();
        if let Some((at, found)) = &self.tool_cache
            && now.saturating_sub(*at) < TOOL_CACHE_MS
        {
            return found.clone();
        }
        let env = self.deps.env();
        let names: Vec<&str> = LINUX_PASTE_TOOLS.iter().map(|t| t.as_str()).collect();
        let raw = find_executables(env.get("PATH").map(String::as_str), &names, |p| self.deps.is_executable_file(p));
        let mut map = BTreeMap::new();
        for tool in LINUX_PASTE_TOOLS {
            if let Some(path) = raw.get(tool.as_str()) {
                map.insert(tool, path.clone());
            }
        }
        self.tool_cache = Some((now, map.clone()));
        map
    }

    fn candidates(&mut self, session: LinuxSession) -> Vec<(LinuxPasteTool, String)> {
        let found = self.tools();
        linux_tool_order(session)
            .into_iter()
            .filter_map(|tool| found.get(&tool).map(|file| (tool, file.clone())))
            .collect()
    }

    fn ydotool_env(&self) -> Option<BTreeMap<String, String>> {
        let env = self.deps.env();
        if env.get("YDOTOOL_SOCKET").is_some_and(|v| !v.is_empty()) {
            return None;
        }
        let mut places = Vec::new();
        if let Some(runtime) = env.get("XDG_RUNTIME_DIR")
            && Path::new(runtime).is_absolute()
        {
            places.push(format!("{}/.ydotool_socket", runtime.trim_end_matches('/')));
        }
        places.push("/tmp/.ydotool_socket".into());
        places.push("/run/ydotoold/socket".into());
        let uid = self.deps.uid();
        for place in places {
            if let Some(owner) = self.deps.socket_owner(&place)
                && (owner == 0 || owner == uid)
            {
                let mut extra = BTreeMap::new();
                extra.insert("YDOTOOL_SOCKET".into(), place);
                return Some(extra);
            }
        }
        None
    }

    fn ydotool_key_syntax(&mut self, file: &str, env: Option<BTreeMap<String, String>>) -> YdotoolKeySyntax {
        if let Some(cached) = self.ydotool_syntax {
            return cached;
        }
        let result = self.deps.run(
            file,
            &["key".into(), "--help".into()],
            LinuxRunOptions { stdin: None, env, timeout_ms: HELP_PROBE_TIMEOUT_MS },
        );
        let help = match result {
            LinuxRunResult::Exit { stdout, stderr, .. } => format!("{stdout}\n{stderr}"),
            _ => String::new(),
        };
        if let Some(syntax) = classify_ydotool_key_syntax(&help) {
            self.ydotool_syntax = Some(syntax);
            syntax
        } else {
            YdotoolKeySyntax::Raw
        }
    }

    fn attempt(&mut self, file: &str, args: &[String], options: LinuxRunOptions) -> Attempt {
        let result = self.deps.run(file, args, options);
        if matches!(result, LinuxRunResult::Exit { code: Some(0), .. }) {
            return Attempt::Ok;
        }
        self.invalidate();
        if matches!(result, LinuxRunResult::Timeout) { Attempt::Ambiguous } else { Attempt::Failed }
    }

    /// Leaves `text` on the clipboard for the person to paste, saying `message`.
    fn copy(&mut self, text: &str, message: String) -> Result<PasteDeliveryResult, String> {
        if self.deps.write_clipboard(text, ClipboardKind::Clipboard) {
            Ok(Self::copied(message))
        } else {
            Err(CLIPBOARD_UNAVAILABLE_MESSAGE.to_owned())
        }
    }

    fn copied(message: String) -> PasteDeliveryResult {
        PasteDeliveryResult {
            outcome: PasteOutcome::Copied,
            reason: Some(DictationCopiedReason::PasteUnavailable),
            message: Some(message),
        }
    }

    fn no_tool_message(session: LinuxSession) -> String {
        format!("Copied — install {} to paste automatically.", linux_install_hint(session).as_str())
    }

    fn failed_message(tried: &[LinuxPasteTool], action: &str, keys: &str) -> String {
        let joined = tried.iter().map(|t| t.as_str()).collect::<Vec<_>>().join(" and ");
        format!("Copied — {joined} couldn’t {action}. Press {keys} to paste.")
    }

    fn previous_of(&self, kind: ClipboardKind, earlier: Option<&PendingRestore>) -> String {
        let current = self.deps.read_clipboard(kind);
        let Some(prev) = earlier else {
            return current;
        };
        let earlier_previous = match kind {
            ClipboardKind::Clipboard => Some(prev.previous.as_str()),
            ClipboardKind::Selection => prev.previous_selection.as_deref(),
        };
        if current == prev.transcript
            && let Some(orig) = earlier_previous
        {
            orig.to_owned()
        } else {
            current
        }
    }

    fn type_transcript(&mut self, text: &str, session: LinuxSession) -> Result<PasteDeliveryResult, String> {
        let available = self.candidates(session);
        if available.is_empty() {
            return self.copy(text, Self::no_tool_message(session));
        }
        let mut tried = Vec::new();
        for (tool, file) in available {
            tried.push(tool);
            let (args, stdin) = type_command(tool, text);
            let env = if tool == LinuxPasteTool::Ydotool { self.ydotool_env() } else { None };
            let outcome = self.attempt(
                &file,
                &args,
                LinuxRunOptions { stdin: Some(stdin), env, timeout_ms: typing_timeout_ms(text) },
            );
            if tool == LinuxPasteTool::Xdotool {
                let release_args: Vec<String> = XDOTOOL_MODIFIER_RELEASE.iter().map(|s| (*s).to_owned()).collect();
                let _ = self.deps.run(
                    &file,
                    &release_args,
                    LinuxRunOptions { stdin: None, env: None, timeout_ms: KEY_TOOL_TIMEOUT_MS },
                );
            }
            match outcome {
                Attempt::Ok => {
                    return Ok(PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None });
                }
                Attempt::Ambiguous => {
                    return self.copy(text, CHECK_FIELD_MESSAGE.into());
                }
                Attempt::Failed => {}
            }
        }
        self.copy(text, Self::failed_message(&tried, "type", "Ctrl+V"))
    }

    fn paste_transcript(
        &mut self,
        text: &str,
        session: LinuxSession,
        chord: LinuxKeyChord,
    ) -> Result<PasteDeliveryResult, String> {
        let earlier = self.pending_restore.take();
        let available = self.candidates(session);
        if available.is_empty() {
            return self.copy(text, Self::no_tool_message(session));
        }
        let previous = self.previous_of(ClipboardKind::Clipboard, earlier.as_ref());
        let previous_selection =
            (chord == LinuxKeyChord::ShiftInsert).then(|| self.previous_of(ClipboardKind::Selection, earlier.as_ref()));
        // The keys paste whatever is there: without the transcript that is the old clipboard,
        // perhaps a password.
        if !self.deps.write_clipboard(text, ClipboardKind::Clipboard) {
            return Err(CLIPBOARD_UNAVAILABLE_MESSAGE.to_owned());
        }
        if chord == LinuxKeyChord::ShiftInsert && !self.deps.write_clipboard(text, ClipboardKind::Selection) {
            return Ok(Self::copied(COPIED_MESSAGE.into()));
        }
        self.deps.sleep(PRE_KEYSTROKE_DELAY_MS);

        let mut tried = Vec::new();
        for (tool, file) in available {
            tried.push(tool);
            let env = if tool == LinuxPasteTool::Ydotool { self.ydotool_env() } else { None };
            let syntax = if tool == LinuxPasteTool::Ydotool {
                self.ydotool_key_syntax(&file, env.clone())
            } else {
                YdotoolKeySyntax::Raw
            };
            let (args, stdin) = paste_key_command(tool, chord, syntax);
            let outcome = self.attempt(&file, &args, LinuxRunOptions { stdin, env, timeout_ms: KEY_TOOL_TIMEOUT_MS });
            match outcome {
                Attempt::Ok => {
                    self.pending_restore = Some(PendingRestore {
                        transcript: text.to_owned(),
                        previous,
                        previous_selection,
                        delay_ms: RESTORE_DELAY_MS,
                    });
                    return Ok(PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None });
                }
                Attempt::Ambiguous => return Ok(Self::copied(CHECK_FIELD_MESSAGE.into())),
                Attempt::Failed => {}
            }
        }
        Ok(Self::copied(Self::failed_message(&tried, "paste", chord.label())))
    }

    /// Deliver `text` using `method` on Linux.
    ///
    /// # Errors
    /// [`CLIPBOARD_UNAVAILABLE_MESSAGE`] when the text had to go through the clipboard and nothing
    /// took it. No paste keys were sent then.
    pub fn deliver(&mut self, text: &str, method: DictationLinuxPasteMethod) -> Result<PasteDeliveryResult, String> {
        let session = detect_linux_session(&self.deps.env());
        match method {
            DictationLinuxPasteMethod::Copy => self.copy(text, COPIED_MESSAGE.into()),
            DictationLinuxPasteMethod::Type => self.type_transcript(text, session),
            _ => self.paste_transcript(text, session, chord_for_method(method).unwrap_or(LinuxKeyChord::CtrlV)),
        }
    }

    /// Report current Linux paste session and tool status.
    pub fn status(&mut self) -> LinuxPasteStatus {
        let session = detect_linux_session(&self.deps.env());
        let found = self.tools();
        let tool = linux_tool_order(session).into_iter().find(|t| found.contains_key(t));
        LinuxPasteStatus {
            session: session.session_type,
            desktop: session.desktop,
            installed: LINUX_PASTE_TOOLS.iter().copied().filter(|t| found.contains_key(t)).collect(),
            tool,
            install_hint: if tool.is_none() { Some(linux_install_hint(session)) } else { None },
        }
    }
}

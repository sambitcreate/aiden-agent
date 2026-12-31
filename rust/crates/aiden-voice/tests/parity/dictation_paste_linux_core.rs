//! port-of: main/services/dictation-paste-linux-core.test.ts

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use aiden_voice::paste::{CHECK_FIELD_MESSAGE, DictationCopiedReason, PasteDeliveryResult, PasteOutcome};
use aiden_voice::paste_linux::{
    CLIPBOARD_UNAVAILABLE_MESSAGE, ClipboardKind, LinuxDesktop, LinuxPasteDeps, LinuxPasteStatus, LinuxPasteTool,
    LinuxPaster, LinuxRunOptions, LinuxRunResult, LinuxSession, LinuxSessionType, RESTORE_DELAY_MS, TOOL_CACHE_MS,
    detect_linux_session, dotool_type_script, find_executables,
};
use aiden_voice::preferences::DictationLinuxPasteMethod;

const TRANSCRIPT: &str = "secret meeting notes — ship Friday";
const SYMBOLIC_HELP: &str = "Usage: key [OPTION]... <key sequence> ...\nKeys are separated by plus (+), e.g. alt+r";
const RAW_HELP: &str = "Usage: key [OPTION]... [KEYCODES]...\nSyntax: <keycode>:<pressed>";

fn env_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

fn x11() -> BTreeMap<String, String> {
    env_map(&[("XDG_SESSION_TYPE", "x11"), ("DISPLAY", ":0"), ("XDG_CURRENT_DESKTOP", "XFCE")])
}

fn wlroots() -> BTreeMap<String, String> {
    env_map(&[("XDG_SESSION_TYPE", "wayland"), ("WAYLAND_DISPLAY", "wayland-1"), ("XDG_CURRENT_DESKTOP", "sway")])
}

fn gnome_wayland() -> BTreeMap<String, String> {
    env_map(&[
        ("XDG_SESSION_TYPE", "wayland"),
        ("WAYLAND_DISPLAY", "wayland-0"),
        ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"),
    ])
}

fn kde_wayland() -> BTreeMap<String, String> {
    env_map(&[("XDG_SESSION_TYPE", "wayland"), ("WAYLAND_DISPLAY", "wayland-0"), ("XDG_CURRENT_DESKTOP", "KDE")])
}

fn ok(stdout: &str, stderr: &str) -> LinuxRunResult {
    LinuxRunResult::Exit { code: Some(0), stdout: stdout.into(), stderr: stderr.into() }
}

fn fail(stderr: &str) -> LinuxRunResult {
    LinuxRunResult::Exit { code: Some(1), stdout: String::new(), stderr: stderr.into() }
}

#[derive(Clone, Debug)]
struct Call {
    tool: String,
    args: Vec<String>,
    options: LinuxRunOptions,
}

type ToolResponder = Box<dyn FnMut(&[String], &LinuxRunOptions) -> LinuxRunResult>;

struct FakeLinuxDeps {
    env: BTreeMap<String, String>,
    installed: HashSet<String>,
    responders: BTreeMap<String, ToolResponder>,
    clipboard: String,
    selection: String,
    /// The buffers nothing takes text for.
    refused: Vec<ClipboardKind>,
    /// What happened in order: clipboard writes, waits and tools.
    steps: Vec<String>,
    sockets: BTreeMap<String, u32>,
    uid: u32,
    now: u64,
    calls: Vec<Call>,
    probes: Vec<String>,
}

impl FakeLinuxDeps {
    fn new(env: BTreeMap<String, String>, installed: &[&str]) -> Self {
        let mut full_env = env_map(&[("PATH", "relative/bin:/usr/local/bin:/usr/bin")]);
        full_env.extend(env);
        let installed_set =
            installed.iter().map(|n| if n.contains('/') { (*n).to_owned() } else { format!("/usr/bin/{n}") }).collect();
        Self {
            env: full_env,
            installed: installed_set,
            responders: BTreeMap::new(),
            clipboard: String::new(),
            selection: String::new(),
            refused: Vec::new(),
            steps: Vec::new(),
            sockets: BTreeMap::new(),
            uid: 1000,
            now: 1_000,
            calls: Vec::new(),
            probes: Vec::new(),
        }
    }

    fn key_calls(&self) -> Vec<&Call> {
        self.calls
            .iter()
            .filter(|c| {
                !(c.args.first().map(String::as_str) == Some("key")
                    && c.args.get(1).map(String::as_str) == Some("--help"))
            })
            .collect()
    }
}

impl LinuxPasteDeps for FakeLinuxDeps {
    fn env(&self) -> BTreeMap<String, String> {
        self.env.clone()
    }
    fn is_executable_file(&mut self, file_path: &str) -> bool {
        self.probes.push(file_path.to_owned());
        self.installed.contains(file_path)
    }
    fn run(&mut self, file: &str, args: &[String], options: LinuxRunOptions) -> LinuxRunResult {
        let tool = Path::new(file).file_name().and_then(|s| s.to_str()).unwrap_or(file).to_owned();
        self.steps.push(tool.clone());
        self.calls.push(Call { tool: tool.clone(), args: args.to_vec(), options: options.clone() });
        if let Some(resp) = self.responders.get_mut(&tool) {
            return resp(args, &options);
        }
        if tool == "ydotool"
            && args.first().map(String::as_str) == Some("key")
            && args.get(1).map(String::as_str) == Some("--help")
        {
            return ok("", RAW_HELP);
        }
        ok("", "")
    }
    fn read_clipboard(&self, kind: ClipboardKind) -> String {
        match kind {
            ClipboardKind::Clipboard => self.clipboard.clone(),
            ClipboardKind::Selection => self.selection.clone(),
        }
    }
    fn write_clipboard(&mut self, text: &str, kind: ClipboardKind) -> bool {
        if self.refused.contains(&kind) {
            return false;
        }
        self.steps.push(format!("write {kind:?}"));
        match kind {
            ClipboardKind::Clipboard => self.clipboard = text.to_owned(),
            ClipboardKind::Selection => self.selection = text.to_owned(),
        }
        true
    }
    fn sleep(&mut self, delay_ms: u64) {
        self.steps.push(format!("wait {delay_ms}"));
    }
    fn socket_owner(&self, socket_path: &str) -> Option<u32> {
        self.sockets.get(socket_path).copied()
    }
    fn uid(&self) -> u32 {
        self.uid
    }
    fn now(&self) -> u64 {
        self.now
    }
}

/// ts: session detection reads the session type, then the display variables, and names KDE and GNOME
#[test]
fn session_detection_reads_session_type_then_display_vars_and_names_kde_and_gnome() {
    assert_eq!(
        detect_linux_session(&kde_wayland()),
        LinuxSession { session_type: LinuxSessionType::Wayland, desktop: LinuxDesktop::Kde }
    );
    assert_eq!(
        detect_linux_session(&gnome_wayland()),
        LinuxSession { session_type: LinuxSessionType::Wayland, desktop: LinuxDesktop::Gnome }
    );
    assert_eq!(
        detect_linux_session(&env_map(&[("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")])),
        LinuxSession { session_type: LinuxSessionType::Wayland, desktop: LinuxDesktop::Other }
    );
    assert_eq!(
        detect_linux_session(&env_map(&[("DISPLAY", ":1"), ("XDG_CURRENT_DESKTOP", "X-Cinnamon")])),
        LinuxSession { session_type: LinuxSessionType::X11, desktop: LinuxDesktop::Other }
    );
    assert_eq!(
        detect_linux_session(&env_map(&[("XDG_SESSION_TYPE", "tty")])),
        LinuxSession { session_type: LinuxSessionType::Unknown, desktop: LinuxDesktop::Other }
    );
}

/// ts: X11 pastes with xdotool, clearing the shortcut's held modifiers
#[test]
fn x11_pastes_with_xdotool_clearing_held_modifiers() {
    let mut paster = LinuxPaster::new(FakeLinuxDeps::new(x11(), &["xdotool", "ydotool", "wtype", "dotool"]));
    assert_eq!(
        paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap(),
        PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None }
    );
    let calls: Vec<_> = paster.deps().key_calls().into_iter().map(|c| (c.tool.clone(), c.args.clone())).collect();
    assert_eq!(calls, vec![("xdotool".into(), vec!["key".into(), "--clearmodifiers".into(), "ctrl+v".into()])]);
}

/// rust-only: main waits `PRE_KEYSTROKE_DELAY_MS` between the clipboard and the keys
/// (`dictation-paste-linux-core.ts`), with no test for it. Typing never touches the clipboard first.
#[test]
fn the_paste_keys_wait_until_the_clipboard_has_settled() {
    let mut paster = LinuxPaster::new(FakeLinuxDeps::new(x11(), &["xdotool"]));
    paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::ShiftInsert).unwrap();
    assert_eq!(paster.deps().steps, ["write Clipboard", "write Selection", "wait 60", "xdotool"]);

    let mut typed = LinuxPaster::new(FakeLinuxDeps::new(wlroots(), &["wtype"]));
    typed.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Type).unwrap();
    assert_eq!(typed.deps().steps, ["wtype"]);
}

/// rust-only: Electron always has a clipboard of its own; here nothing may take the transcript.
/// The keys would then paste the old clipboard, and "Copied" would not be true.
#[test]
fn a_transcript_that_no_clipboard_took_is_neither_pasted_nor_called_copied() {
    for (tools, method) in [
        (&["xdotool"][..], DictationLinuxPasteMethod::Auto),
        (&[][..], DictationLinuxPasteMethod::Auto),
        (&[][..], DictationLinuxPasteMethod::Type),
        (&["xdotool"][..], DictationLinuxPasteMethod::Copy),
    ] {
        let mut deps = FakeLinuxDeps::new(x11(), tools);
        deps.clipboard = "password123".into();
        deps.refused = vec![ClipboardKind::Clipboard, ClipboardKind::Selection];
        let mut paster = LinuxPaster::new(deps);
        assert_eq!(paster.deliver(TRANSCRIPT, method), Err(CLIPBOARD_UNAVAILABLE_MESSAGE.to_owned()));
        assert!(paster.deps().calls.is_empty(), "{method:?} sent no keys");
        assert_eq!(paster.pending_restore_delay_ms(), None);
    }

    // A terminal reads Shift+Insert from the primary selection, which would still hold the old text.
    let mut deps = FakeLinuxDeps::new(x11(), &["xdotool"]);
    deps.refused = vec![ClipboardKind::Selection];
    let mut paster = LinuxPaster::new(deps);
    let result = paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::ShiftInsert).unwrap();
    assert_eq!(result.message.as_deref(), Some("Copied — press Ctrl+V to paste."));
    assert!(paster.deps().calls.is_empty());
    assert_eq!(paster.deps().clipboard, TRANSCRIPT);
}

/// ts: Wayland outside KDE and GNOME tries wtype first
#[test]
fn wayland_outside_kde_and_gnome_tries_wtype_first() {
    let mut paster = LinuxPaster::new(FakeLinuxDeps::new(wlroots(), &["xdotool", "ydotool", "wtype", "dotool"]));
    paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::CtrlShiftV).unwrap();
    let calls: Vec<_> = paster.deps().key_calls().into_iter().map(|c| (c.tool.clone(), c.args.clone())).collect();
    assert_eq!(
        calls,
        vec![(
            "wtype".into(),
            vec!["-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        )]
    );
}

/// ts: GNOME and KDE Wayland skip wtype for the uinput tools
#[test]
fn gnome_and_kde_wayland_skip_wtype_for_uinput_tools() {
    for env in [gnome_wayland(), kde_wayland()] {
        let mut paster = LinuxPaster::new(FakeLinuxDeps::new(env, &["wtype", "dotool", "ydotool"]));
        assert_eq!(
            paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap(),
            PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None }
        );
        let calls: Vec<_> = paster
            .deps()
            .key_calls()
            .into_iter()
            .map(|c| (c.tool.clone(), c.args.clone(), c.options.stdin.clone()))
            .collect();
        assert_eq!(calls, vec![("dotool".into(), vec![], Some("key ctrl+v\n".into()))]);
    }
}

/// ts: an installed tool that fails hands over to the next one
#[test]
fn installed_tool_that_fails_hands_over_to_next_one() {
    let mut deps = FakeLinuxDeps::new(gnome_wayland(), &["dotool", "ydotool"]);
    deps.responders.insert("dotool".into(), Box::new(|_, _| fail("permission denied: /dev/uinput")));
    let mut paster = LinuxPaster::new(deps);
    assert_eq!(
        paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap(),
        PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None }
    );
    let key_calls = paster.deps().key_calls();
    assert_eq!(key_calls.iter().map(|c| c.tool.as_str()).collect::<Vec<_>>(), vec!["dotool", "ydotool"]);
    assert_eq!(key_calls[1].args, vec!["key", "29:1", "47:1", "47:0", "29:0"]);
}

/// ts: the transcript never reaches argv or the environment, only stdin when typing
#[test]
fn transcript_never_reaches_argv_or_env_only_stdin_when_typing() {
    let methods = [
        DictationLinuxPasteMethod::Auto,
        DictationLinuxPasteMethod::CtrlShiftV,
        DictationLinuxPasteMethod::ShiftInsert,
        DictationLinuxPasteMethod::Type,
    ];
    for env in [x11(), wlroots(), gnome_wayland()] {
        for method in methods {
            let mut deps = FakeLinuxDeps::new(env.clone(), &["xdotool", "ydotool", "wtype", "dotool"]);
            deps.responders.insert("xdotool".into(), Box::new(|_, _| fail("boom")));
            deps.responders.insert("wtype".into(), Box::new(|_, _| fail("boom")));
            deps.responders.insert("dotool".into(), Box::new(|_, _| fail("boom")));
            deps.responders.insert(
                "ydotool".into(),
                Box::new(|args, _| {
                    if args.get(1).map(String::as_str) == Some("--help") { ok(RAW_HELP, "") } else { fail("boom") }
                }),
            );
            let mut paster = LinuxPaster::new(deps);
            paster.deliver(TRANSCRIPT, method).unwrap();
            assert!(!paster.deps().calls.is_empty());
            for call in &paster.deps().calls {
                for a in &call.args {
                    assert!(!a.contains("secret"));
                }
                if let Some(env_vars) = &call.options.env {
                    for v in env_vars.values() {
                        assert!(!v.contains("secret"));
                    }
                }
            }
            let typed =
                paster.deps().calls.iter().any(|c| c.options.stdin.as_deref().is_some_and(|s| s.contains("secret")));
            assert_eq!(typed, method == DictationLinuxPasteMethod::Type);
        }
    }
}

/// ts: the previous clipboard text comes back only while the transcript is still there
#[test]
fn previous_clipboard_text_comes_back_only_while_transcript_is_still_there() {
    let mut deps = FakeLinuxDeps::new(x11(), &["xdotool"]);
    deps.clipboard = "what I copied before".into();
    let mut restored = LinuxPaster::new(deps);
    restored.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    assert_eq!(restored.deps().clipboard, TRANSCRIPT);
    assert_eq!(restored.pending_restore_delay_ms(), Some(RESTORE_DELAY_MS));
    restored.flush_pending_restore();
    assert_eq!(restored.deps().clipboard, "what I copied before");

    let mut deps2 = FakeLinuxDeps::new(x11(), &["xdotool"]);
    deps2.clipboard = "what I copied before".into();
    let mut copied_since = LinuxPaster::new(deps2);
    copied_since.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    copied_since.deps_mut().clipboard = "copied during the paste".into();
    copied_since.flush_pending_restore();
    assert_eq!(copied_since.deps().clipboard, "copied during the paste");
}

/// ts: a dictation that starts before the last restore keeps the original clipboard as previous
#[test]
fn dictation_starting_before_last_restore_keeps_original_clipboard() {
    let mut deps = FakeLinuxDeps::new(x11(), &["xdotool"]);
    deps.clipboard = "original".into();
    let mut paster = LinuxPaster::new(deps);
    paster.deliver("first transcript", DictationLinuxPasteMethod::Auto).unwrap();
    paster.deliver("second transcript", DictationLinuxPasteMethod::Auto).unwrap();
    paster.flush_pending_restore();
    assert_eq!(paster.deps().clipboard, "original");
}

/// ts: a failed paste leaves the transcript on the clipboard and never restores
#[test]
fn failed_paste_leaves_transcript_on_clipboard_and_never_restores() {
    let mut deps = FakeLinuxDeps::new(x11(), &["xdotool", "ydotool"]);
    deps.clipboard = "password123".into();
    deps.responders.insert("xdotool".into(), Box::new(|_, _| fail("Can't open display")));
    deps.responders.insert(
        "ydotool".into(),
        Box::new(|args, _| {
            if args.get(1).map(String::as_str) == Some("--help") {
                ok(RAW_HELP, "")
            } else {
                fail("failed to connect socket")
            }
        }),
    );
    let mut paster = LinuxPaster::new(deps);
    let result = paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    assert_eq!(result.outcome, PasteOutcome::Copied);
    assert_eq!(result.reason, Some(DictationCopiedReason::PasteUnavailable));
    assert!(result.message.unwrap().contains("xdotool and ydotool"));
    assert_eq!(paster.pending_restore_delay_ms(), None);
    paster.flush_pending_restore();
    assert_eq!(paster.deps().clipboard, TRANSCRIPT);
}

/// ts: with no tool installed the transcript is copied and the message names one for the session
#[test]
fn with_no_tool_installed_transcript_is_copied_and_message_names_one_for_session() {
    let cases = [
        (x11(), LinuxPasteTool::Xdotool),
        (wlroots(), LinuxPasteTool::Wtype),
        (gnome_wayland(), LinuxPasteTool::Dotool),
        (BTreeMap::new(), LinuxPasteTool::Ydotool),
    ];
    for (env, hint) in cases {
        let mut paster = LinuxPaster::new(FakeLinuxDeps::new(env, &[]));
        let result = paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
        assert_eq!(
            result,
            PasteDeliveryResult {
                outcome: PasteOutcome::Copied,
                reason: Some(DictationCopiedReason::PasteUnavailable),
                message: Some(format!("Copied — install {} to paste automatically.", hint.as_str())),
            }
        );
        assert!(paster.deps().calls.is_empty());
        assert_eq!(paster.deps().clipboard, TRANSCRIPT);
        assert_eq!(paster.status().install_hint, Some(hint));
    }
}

/// ts: copy-only never runs a tool
#[test]
fn copy_only_never_runs_a_tool() {
    let mut paster = LinuxPaster::new(FakeLinuxDeps::new(x11(), &["xdotool"]));
    let result = paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Copy).unwrap();
    assert_eq!(result.outcome, PasteOutcome::Copied);
    assert!(paster.deps().calls.is_empty());
    assert_eq!(paster.deps().clipboard, TRANSCRIPT);
}

/// ts: every tool runs with a timeout, and a timed-out paste stops without trying another or restoring
#[test]
fn every_tool_runs_with_timeout_and_timed_out_paste_stops_without_trying_another() {
    let mut deps = FakeLinuxDeps::new(x11(), &["xdotool", "ydotool"]);
    deps.clipboard = "before".into();
    deps.responders.insert("xdotool".into(), Box::new(|_, _| LinuxRunResult::Timeout));
    let mut paster = LinuxPaster::new(deps);
    let result = paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    assert_eq!(
        result,
        PasteDeliveryResult {
            outcome: PasteOutcome::Copied,
            reason: Some(DictationCopiedReason::PasteUnavailable),
            message: Some(CHECK_FIELD_MESSAGE.into()),
        }
    );
    assert_eq!(paster.deps().calls.iter().map(|c| c.tool.as_str()).collect::<Vec<_>>(), vec!["xdotool"]);
    assert!(paster.deps().calls.iter().all(|c| c.options.timeout_ms > 0));
    paster.flush_pending_restore();
    assert_eq!(paster.deps().clipboard, TRANSCRIPT);
}

/// ts: ydotool key syntax follows its help text, and an unrecognized answer is asked again
#[test]
fn ydotool_key_syntax_follows_help_text_and_unrecognized_answer_is_asked_again() {
    let mut d1 = FakeLinuxDeps::new(gnome_wayland(), &["ydotool"]);
    d1.responders.insert(
        "ydotool".into(),
        Box::new(
            |args, _| {
                if args.get(1).map(String::as_str) == Some("--help") { ok(SYMBOLIC_HELP, "") } else { ok("", "") }
            },
        ),
    );
    let mut symbolic = LinuxPaster::new(d1);
    symbolic.deliver(TRANSCRIPT, DictationLinuxPasteMethod::ShiftInsert).unwrap();
    symbolic.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    let key_args: Vec<_> = symbolic.deps().key_calls().into_iter().map(|c| c.args.clone()).collect();
    assert_eq!(key_args, vec![vec!["key", "shift+insert"], vec!["key", "ctrl+v"]]);
    assert_eq!(symbolic.deps().calls.len() - symbolic.deps().key_calls().len(), 1);

    let mut d2 = FakeLinuxDeps::new(gnome_wayland(), &["ydotool"]);
    d2.responders.insert(
        "ydotool".into(),
        Box::new(|args, _| {
            if args.get(1).map(String::as_str) == Some("--help") {
                LinuxRunResult::Exit { code: Some(1), stdout: String::new(), stderr: RAW_HELP.into() }
            } else {
                ok("", "")
            }
        }),
    );
    let mut raw = LinuxPaster::new(d2);
    raw.deliver(TRANSCRIPT, DictationLinuxPasteMethod::CtrlShiftV).unwrap();
    assert_eq!(raw.deps().key_calls()[0].args, vec!["key", "29:1", "42:1", "47:1", "47:0", "42:0", "29:0"]);

    let mut d3 = FakeLinuxDeps::new(gnome_wayland(), &["ydotool"]);
    d3.responders.insert(
        "ydotool".into(),
        Box::new(
            |args, _| {
                if args.get(1).map(String::as_str) == Some("--help") { ok("something new", "") } else { ok("", "") }
            },
        ),
    );
    let mut unknown = LinuxPaster::new(d3);
    unknown.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    unknown.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    assert_eq!(unknown.deps().key_calls()[0].args, vec!["key", "29:1", "47:1", "47:0", "29:0"]);
    assert_eq!(unknown.deps().calls.len() - unknown.deps().key_calls().len(), 2);
}

/// ts: ydotool finds ydotoold's socket only when root or this user owns it
#[test]
fn ydotool_finds_ydotoold_socket_only_when_root_or_this_user_owns_it() {
    let mut env = gnome_wayland();
    env.insert("XDG_RUNTIME_DIR".into(), "/run/user/1000".into());
    let mut deps = FakeLinuxDeps::new(env, &["ydotool"]);
    deps.sockets.insert("/tmp/.ydotool_socket".into(), 1001);
    deps.sockets.insert("/run/ydotoold/socket".into(), 0);
    let mut paster = LinuxPaster::new(deps);
    paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    assert!(paster.deps().calls.iter().all(|c| {
        c.options.env.as_ref().and_then(|e| e.get("YDOTOOL_SOCKET")).map(String::as_str) == Some("/run/ydotoold/socket")
    }));

    let mut env2 = gnome_wayland();
    env2.insert("YDOTOOL_SOCKET".into(), "/custom/socket".into());
    let mut deps2 = FakeLinuxDeps::new(env2, &["ydotool"]);
    deps2.sockets.insert("/run/ydotoold/socket".into(), 0);
    let mut preset = LinuxPaster::new(deps2);
    preset.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    assert!(preset.deps().calls.iter().all(|c| c.options.env.is_none()));
}

/// ts: PATH is scanned in order, relative entries are ignored, and the result is cached until a tool fails
#[test]
fn path_scanned_in_order_relative_entries_ignored_and_cached_until_tool_fails() {
    let found = find_executables(Some("bin:/opt/a:/opt/b::/opt/a"), &["xdotool"], |file| {
        file == "/opt/b/xdotool" || file == "bin/xdotool"
    });
    assert_eq!(found, BTreeMap::from([("xdotool".into(), "/opt/b/xdotool".into())]));

    let works = std::rc::Rc::new(std::cell::Cell::new(true));
    let w = std::rc::Rc::clone(&works);
    let mut deps = FakeLinuxDeps::new(x11(), &["xdotool"]);
    deps.responders.insert("xdotool".into(), Box::new(move |_, _| if w.get() { ok("", "") } else { fail("boom") }));
    let mut paster = LinuxPaster::new(deps);
    paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    let scans = paster.deps().probes.len();
    assert!(paster.deps().probes.iter().all(|p| p.starts_with('/')));
    paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    assert_eq!(paster.deps().probes.len(), scans);
    works.set(false);
    paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    assert_eq!(paster.deps().probes.len(), scans * 2);
    works.set(true);
    paster.deps_mut().now += TOOL_CACHE_MS;
    paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    assert_eq!(paster.deps().probes.len(), scans * 3);
}

/// ts: typing sends the text on stdin, leaves the clipboard alone and releases xdotool's modifiers
#[test]
fn typing_sends_text_on_stdin_leaves_clipboard_alone_and_releases_xdotool_modifiers() {
    let mut deps = FakeLinuxDeps::new(x11(), &["xdotool"]);
    deps.clipboard = "keep me".into();
    let mut paster = LinuxPaster::new(deps);
    assert_eq!(
        paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Type).unwrap(),
        PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None }
    );
    let summary: Vec<_> = paster
        .deps()
        .calls
        .iter()
        .map(|c| (c.args.iter().take(2).cloned().collect::<Vec<_>>(), c.options.stdin.clone().unwrap_or_default()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (vec!["type".into(), "--clearmodifiers".into()], TRANSCRIPT.into()),
            (vec!["keyup".into(), "Control_L".into()], String::new()),
        ]
    );
    assert_eq!(paster.deps().clipboard, "keep me");
    assert_eq!(paster.pending_restore_delay_ms(), None);
}

/// ts: typing that fails everywhere copies the transcript instead
#[test]
fn typing_that_fails_everywhere_copies_transcript_instead() {
    let mut deps = FakeLinuxDeps::new(kde_wayland(), &["dotool"]);
    deps.responders.insert("dotool".into(), Box::new(|_, _| fail("boom")));
    let mut paster = LinuxPaster::new(deps);
    let result = paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Type).unwrap();
    assert_eq!(result.outcome, PasteOutcome::Copied);
    assert_eq!(paster.deps().clipboard, TRANSCRIPT);
}

/// ts: dotool types each line as text, so a transcript cannot inject dotool commands
#[test]
fn dotool_types_each_line_as_text_so_transcript_cannot_inject_commands() {
    assert_eq!(
        dotool_type_script("hello\r\nkey super+l\n\nend"),
        "type hello\nkey enter\ntype key super+l\nkey enter\nkey enter\ntype end\n"
    );
}

/// ts: Shift+Insert also offers the transcript on the primary selection and restores it
#[test]
fn shift_insert_offers_transcript_on_primary_selection_and_restores_it() {
    let mut deps = FakeLinuxDeps::new(x11(), &["xdotool"]);
    deps.clipboard = "clip".into();
    deps.selection = "highlighted".into();
    let mut paster = LinuxPaster::new(deps);
    paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::ShiftInsert).unwrap();
    assert_eq!(paster.deps().selection, TRANSCRIPT);
    assert_eq!(paster.deps().key_calls()[0].args, vec!["key", "--clearmodifiers", "shift+Insert"]);
    paster.flush_pending_restore();
    assert_eq!(paster.deps().clipboard, "clip");
    assert_eq!(paster.deps().selection, "highlighted");

    let mut deps2 = FakeLinuxDeps::new(x11(), &["xdotool"]);
    deps2.selection = "highlighted".into();
    let mut ctrl_v = LinuxPaster::new(deps2);
    ctrl_v.deliver(TRANSCRIPT, DictationLinuxPasteMethod::Auto).unwrap();
    assert_eq!(ctrl_v.deps().selection, "highlighted");
}

/// ts: status reports the session, every tool found and the one tried first
#[test]
fn status_reports_session_every_tool_found_and_one_tried_first() {
    let mut paster = LinuxPaster::new(FakeLinuxDeps::new(kde_wayland(), &["wtype", "ydotool"]));
    assert_eq!(
        paster.status(),
        LinuxPasteStatus {
            session: LinuxSessionType::Wayland,
            desktop: LinuxDesktop::Kde,
            installed: vec![LinuxPasteTool::Wtype, LinuxPasteTool::Ydotool],
            tool: Some(LinuxPasteTool::Ydotool),
            install_hint: None,
        }
    );
}

/// ts: super-v emits the expected paste chords across wtype, dotool, ydotool, and xdotool
#[test]
fn super_v_paste_method_drives_wtype_logo_ydotool_raw_and_wl_copy_command() {
    use aiden_voice::paste_linux::wl_copy_command;

    let deps = FakeLinuxDeps::new(wlroots(), &["wtype"]);
    let mut paster = LinuxPaster::new(deps);
    let outcome = paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::SuperV).unwrap();
    assert_eq!(outcome.outcome, PasteOutcome::Pasted);
    assert_eq!(paster.deps().key_calls()[0].args, vec!["-M", "logo", "-k", "v", "-m", "logo"]);

    let mut ydotool_deps = FakeLinuxDeps::new(kde_wayland(), &["ydotool"]);
    ydotool_deps.responders.insert(
        "ydotool".into(),
        Box::new(
            |args, _| {
                if args.get(1).map(String::as_str) == Some("--help") { ok(RAW_HELP, "") } else { ok("", "") }
            },
        ),
    );
    let mut yd_paster = LinuxPaster::new(ydotool_deps);
    let yd_outcome = yd_paster.deliver(TRANSCRIPT, DictationLinuxPasteMethod::SuperV).unwrap();
    assert_eq!(yd_outcome.outcome, PasteOutcome::Pasted);
    assert_eq!(yd_paster.deps().key_calls()[0].args, vec!["key", "125:1", "47:1", "47:0", "125:0"]);

    assert_eq!(wl_copy_command("hello", false), (vec![], Some("hello".to_owned())));
    assert_eq!(wl_copy_command("hello", true), (vec!["--primary".to_owned()], Some("hello".to_owned())));
    assert_eq!(wl_copy_command("", false), (vec!["--clear".to_owned()], None));
}

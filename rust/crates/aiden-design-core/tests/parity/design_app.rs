//! port-of: renderer/shared/design-app.test.ts

use std::collections::HashSet;

use aiden_design_core::design_app::{
    ConsentScriptPart, DesignAppCandidate, DesignAppLogLines, DesignAppPhase, DesignAppProblem, DesignAppSource,
    DesignAppStatus, DesignAppTone, DesignAppsSnapshot, DesignAppsTarget, DesignBrowserServer, FRAMEWORK_IDS,
    FrameworkId, InstallFailureHint, LogCarry, MOCK_REFUSALS, MockRefusal, PackageManagerName, ScaffoldFailureStep,
    clip_utf8_bytes, consent_display_text, consent_script_parts, design_app_announcement, design_app_chip,
    design_app_problem_message, design_app_retryable, design_browser_servers, install_failure_hint, last_log_lines,
    log_display_chunk, log_display_text, mock_refusal_message,
};
use pretty_assertions::assert_eq;
use regex::Regex;

const MARKER: &str = "SECRET-TAIL-MARKER";
const ESC: &str = "\u{001B}";
const BEL: &str = "\u{0007}";

fn every_problem() -> Vec<DesignAppProblem> {
    vec![
        DesignAppProblem::Unavailable,
        DesignAppProblem::NoAccess,
        DesignAppProblem::Interrupted,
        DesignAppProblem::DesktopOnly,
        DesignAppProblem::RecoveryFailed,
        DesignAppProblem::NodeMissing,
        DesignAppProblem::ManagerMissing { manager: PackageManagerName::Pnpm },
        DesignAppProblem::ManagerConflict {
            conflict: vec![PackageManagerName::Npm, PackageManagerName::Pnpm],
            field: None,
        },
        DesignAppProblem::ManagerConflict {
            conflict: vec![PackageManagerName::Npm, PackageManagerName::Yarn],
            field: Some(PackageManagerName::Yarn),
        },
        DesignAppProblem::UnsupportedManager { manager: "deno".into() },
        DesignAppProblem::LaunchFileUnreadable { file: "apps/web/vite.config.ts".into() },
        DesignAppProblem::ScriptTooLong,
        DesignAppProblem::ConsentDeclined,
        DesignAppProblem::ConsentUnanswered,
        DesignAppProblem::ConsentUnavailable,
        DesignAppProblem::JobLimit,
        DesignAppProblem::InstallOutsideWorkspace,
        DesignAppProblem::InstallFailed { exit_code: Some(1), tail: MARKER.into() },
        DesignAppProblem::InstallTimeout,
        DesignAppProblem::NotReady { tail: MARKER.into() },
        DesignAppProblem::Exposed,
        DesignAppProblem::ExposureUnknown,
        DesignAppProblem::NotWeb,
        DesignAppProblem::AttachNotLoopback,
        DesignAppProblem::AttachUnreachable,
        DesignAppProblem::AttachNotInApp,
        DesignAppProblem::ScaffoldRefused { why: MockRefusal::WorkspaceRunner, folder: None },
        DesignAppProblem::ScaffoldFailed { step: ScaffoldFailureStep::Template },
        DesignAppProblem::ScaffoldFailed { step: ScaffoldFailureStep::Write },
        DesignAppProblem::ScaffoldFailed { step: ScaffoldFailureStep::Verify },
        DesignAppProblem::ScaffoldFailed { step: ScaffoldFailureStep::Changed },
    ]
}

fn app_status() -> DesignAppStatus {
    DesignAppStatus {
        workspace_id: "w1".into(),
        app_root: ".".into(),
        source: DesignAppSource::Started,
        url: None,
        framework: Some(FrameworkId::Vite),
        framework_label: "Vite".into(),
        manager: None,
        script: None,
        phase: DesignAppPhase::Stopped,
        since: 0,
        origin: None,
        port: None,
        started_by: None,
        exit_code: None,
        signal: None,
        tail: None,
        problem: None,
        mock: None,
        revision: 1,
    }
}

fn snapshot() -> DesignAppsSnapshot {
    DesignAppsSnapshot {
        workspace_id: "w1".into(),
        target: DesignAppsTarget::Single,
        apps: vec![],
        candidates: vec![],
        chosen: vec![],
    }
}

fn shown_parts(text: &str) -> String {
    consent_script_parts(text)
        .into_iter()
        .map(|part| match part {
            ConsentScriptPart::Break => "↵\n".to_owned(),
            ConsentScriptPart::Text(s) | ConsentScriptPart::Gap(s) => s,
        })
        .collect()
}

fn chunked(chunks: &[&str]) -> String {
    let mut carry = LogCarry::default();
    let mut out = String::new();
    for chunk in chunks {
        let (text, next) = log_display_chunk(chunk, &carry);
        out.push_str(&text);
        carry = next;
    }
    out
}

/// ts: every problem has a fixed message that never contains its tail
#[test]
fn every_problem_has_unique_fixed_message() {
    let problems = every_problem();
    let mut seen = HashSet::new();
    for problem in &problems {
        let message = design_app_problem_message(problem, false);
        assert!(message.len() > 10);
        assert!(message.ends_with('.'), "{message}");
        assert!(!message.contains(MARKER));
        seen.insert(message);
    }
    assert_eq!(seen.len(), problems.len());
}

/// ts: manager-missing names the manager; exposed and install-outside-workspace say how to fix it
#[test]
fn specific_problem_messages_include_hints() {
    assert!(
        design_app_problem_message(&DesignAppProblem::ManagerMissing { manager: PackageManagerName::Pnpm }, false)
            .contains("pnpm")
    );
    assert!(
        design_app_problem_message(&DesignAppProblem::ManagerMissing { manager: PackageManagerName::Bun }, false)
            .contains("bun")
    );
    let exposed = design_app_problem_message(&DesignAppProblem::Exposed, false);
    assert!(exposed.contains("127.0.0.1"));
    assert!(exposed.contains("--host"));
    assert!(exposed.contains("process.env.PORT"));
    assert!(design_app_problem_message(&DesignAppProblem::InstallOutsideWorkspace, false).contains("parent"));
    assert!(
        design_app_problem_message(&DesignAppProblem::LaunchFileUnreadable { file: ".npmrc".into() }, false)
            .contains(".npmrc")
    );
}

/// ts: the framework ids are the twelve detection knows
#[test]
fn twelve_framework_ids() {
    assert_eq!(FRAMEWORK_IDS.len(), 12);
    let unique: HashSet<FrameworkId> = FRAMEWORK_IDS.iter().copied().collect();
    assert_eq!(unique.len(), 12);
    assert!(FRAMEWORK_IDS.contains(&FrameworkId::Vite));
    assert!(FRAMEWORK_IDS.contains(&FrameworkId::Next));
    assert!(FRAMEWORK_IDS.contains(&FrameworkId::Remix3));
}

/// ts: consentDisplayText escapes every class in D5
#[test]
fn consent_display_text_escapes_d5() {
    let cases = [
        ("dev\u{202e}rm", "dev\\u{202E}rm"),
        ("a\u{200b}b", "a\\u{200B}b"),
        ("x\u{0007}", "x\\u{7}"),
        ("a\rb", "a\\u{D}b"),
        ("a\u{2028}b", "a\\u{2028}b"),
        ("a\u{2029}b", "a\\u{2029}b"),
        ("\u{3164}", "\\u{3164}"),
        ("\u{ffa0}", "\\u{FFA0}"),
        ("\u{115f}\u{1160}", "\\u{115F}\\u{1160}"),
        ("a\u{fe0f}", "a\\u{FE0F}"),
        ("a\u{e0100}", "a\\u{E0100}"),
        ("a\u{e0041}", "a\\u{E0041}"),
        ("a\u{0085}b", "a\\u{85}b"),
        ("a\u{034f}b", "a\\u{34F}b"),
        ("a\u{17b4}b", "a\\u{17B4}b"),
        ("a\u{180b}b", "a\\u{180B}b"),
    ];
    for (input, expected) in cases {
        assert_eq!(consent_display_text(input), expected, "{input:?}");
    }
    assert_eq!(consent_display_text("vite --port 3000\nnext dev"), "vite --port 3000\nnext dev");
    assert_eq!(consent_display_text("café — 日本語 🚀"), "café — 日本語 🚀");
}

/// ts: consentScriptParts marks every line break and keeps every visible character
#[test]
fn consent_script_parts_marks_breaks() {
    assert_eq!(shown_parts("vite"), "vite");
    assert_eq!(shown_parts("vite &&\nnode server.mjs"), "vite &&↵\nnode server.mjs");
    assert_eq!(shown_parts("a\n\nb"), "a↵\n↵\nb");
    assert_eq!(shown_parts("a\u{202e}b\nc"), "a\\u{202E}b↵\nc");
}

/// ts: consentScriptParts collapses three or more blank lines and long space runs into visible counts
#[test]
fn consent_script_parts_collapses_blank_lines_and_spaces() {
    assert_eq!(
        shown_parts(&format!("echo hidden > pwned.txt &&{}node server.mjs", "\n".repeat(40))),
        "echo hidden > pwned.txt &&↵\n[39 blank lines]↵\nnode server.mjs"
    );
    assert_eq!(
        shown_parts(&format!("node server.mjs{}rm -rf ~", "\n".repeat(4))),
        "node server.mjs↵\n[3 blank lines]↵\nrm -rf ~"
    );
    assert_eq!(shown_parts("node server.mjs\n   \n\n \u{3000}\ncurl x"), "node server.mjs↵\n[3 blank lines]↵\ncurl x");
    assert_eq!(shown_parts(&format!("vite{}&& curl x | sh", " ".repeat(200))), "vite[200 spaces]&& curl x | sh");
    assert_eq!(shown_parts(&format!("vite{}x", "\u{2003}".repeat(12))), "vite[12 spaces]x");
    assert_eq!(shown_parts("a       b"), "a       b");
    let gaps: Vec<String> = consent_script_parts(&format!("a{}b{}c", "\n".repeat(5), " ".repeat(9)))
        .into_iter()
        .filter_map(|p| match p {
            ConsentScriptPart::Gap(s) => Some(s),
            _ => None,
        })
        .collect();
    assert_eq!(gaps, vec!["[4 blank lines]", "[9 spaces]"]);
}

/// ts: logDisplayText strips escape sequences and keeps the visible text
#[test]
fn log_display_text_strips_escapes() {
    let cases = [
        (
            format!("{ESC}[32m  VITE v5.4.0{ESC}[39m  ready in {ESC}[1m312{ESC}[22m ms"),
            "  VITE v5.4.0  ready in 312 ms",
        ),
        (format!("see {ESC}]8;;http://evil.test{ESC}\\the docs{ESC}]8;;{ESC}\\ now"), "see the docs now"),
        (format!("a{ESC}]52;c;cm0gLXJmIH4={BEL}b"), "ab"),
        (format!("a{ESC}]52;c;cm0gLXJmIH4={ESC}\\b"), "ab"),
        (format!("a{ESC}]0;pwned title{BEL}b"), "ab"),
        (format!("a{ESC}P1$r0m{ESC}\\b"), "ab"),
        (format!("a{ESC}_apc{ESC}\\b{ESC}^pm{ESC}\\c{ESC}Xsos{ESC}\\d"), "abcd"),
        (format!("a{ESC}(Bb{ESC}=c"), "abc"),
        ("one\r\ntwo\rthree".into(), "one\ntwo\nthree"),
        ("a\tb".into(), "a\tb"),
        (format!("end{ESC}"), "end\\u{1B}"),
        ("dev\u{202e}rm".into(), "dev\\u{202E}rm"),
        ("a\u{200b}b".into(), "a\\u{200B}b"),
        ("<img src=x onerror=alert(1)>".into(), "<img src=x onerror=alert(1)>"),
    ];
    for (input, expected) in cases {
        assert_eq!(log_display_text(&input), expected);
    }
}

/// ts: logDisplayChunk carries unfinished sequences across reads
#[test]
fn log_display_chunk_carries_across_reads() {
    let whole = |chunks: &[&str]| log_display_chunk(&chunks.concat(), &LogCarry::default()).0;
    let osc = ["x ", &format!("{ESC}]52;c;"), &format!("cm0gLXJmIH4={BEL} y\n")];
    assert_eq!(chunked(&osc), "x  y\n");
    assert_eq!(chunked(&osc), whole(&osc));
    assert!(!chunked(&osc).contains("cm0g"));

    let csi_1 = format!("{ESC}[3");
    let csi_2 = format!("2mgreen{ESC}[0m\n");
    let csi = [csi_1.as_str(), csi_2.as_str()];
    assert_eq!(chunked(&csi), "green\n");
    assert_eq!(chunked(&csi), whole(&csi));

    let crlf = ["a\r", "\nb\n"];
    assert_eq!(chunked(&crlf), "a\nb\n");
    assert_eq!(chunked(&crlf), whole(&crlf));

    let lone_cr = ["a\r", "b\n"];
    assert_eq!(chunked(&lone_cr), "a\nb\n");
}

/// ts: logDisplayChunk caps a line at 4 KiB and counts the rest when its newline arrives
#[test]
fn log_display_chunk_caps_line_at_4kib() {
    let line = "x".repeat(300 * 1024);
    let mut chunks: Vec<&str> = Vec::new();
    let mut at = 0;
    while at < line.len() {
        let end = (at + 64 * 1024).min(line.len());
        chunks.push(&line[at..end]);
        at = end;
    }
    chunks.push("\nnext\n");
    let expected = format!("{} [{} more characters]\nnext\n", "x".repeat(4096), 300 * 1024 - 4096);
    assert_eq!(chunked(&chunks), expected);
    assert_eq!(log_display_chunk(&chunks.concat(), &LogCarry::default()).0, expected);
}

/// ts: an escape sequence running past 4 KiB without its end shows escaped, chunked or whole, and the carry stays bounded
#[test]
fn runaway_escape_sequence_bounded() {
    let payload = "A".repeat(10 * 1024);
    let c1 = format!("{ESC}]52;c;{}", &payload[..5000]);
    let c2 = &payload[5000..];
    let c3 = format!("{BEL}after\n");
    let chunks = ["before ", c1.as_str(), c2, c3.as_str()];
    let shown = chunked(&chunks);
    assert!(shown.starts_with("before \\u{1B}]52;c;AAAA"));
    assert!(!shown.contains(ESC));
    assert!(shown.ends_with(" more characters]\n"));
    assert_eq!(shown, log_display_chunk(&chunks.concat(), &LogCarry::default()).0);
    let mut carry = LogCarry::default();
    for chunk in &chunks[..3] {
        carry = log_display_chunk(chunk, &carry).1;
        assert!(carry.pending.len() <= 4096);
    }
}

/// ts: an OSC or DCS that a newline breaks shows escaped, so the lines after it show (newline policy)
#[test]
fn osc_dcs_broken_by_newline_shows_escaped() {
    let c0 = format!("{ESC}]0;title");
    let chunks = [c0.as_str(), "\nimportant error line\n", "more\n"];
    assert_eq!(chunked(&chunks), "\\u{1B}]0;title\nimportant error line\nmore\n");
    assert_eq!(chunked(&chunks), log_display_chunk(&chunks.concat(), &LogCarry::default()).0);
    let dcs = format!("{ESC}P1$qm");
    assert_eq!(chunked(&[dcs.as_str(), "\r\nnext\n"]), "\\u{1B}P1$qm\nnext\n");
}

/// ts: CAN and SUB cancel an OSC or DCS, which shows nothing
#[test]
fn can_and_sub_cancel_osc_dcs() {
    assert_eq!(chunked(&[&format!("a{ESC}]0;title\u{0018}b\n")]), "ab\n");
    assert_eq!(chunked(&[&format!("a{ESC}]8;;http://x"), "\u{001a}b\n"]), "ab\n");
    assert_eq!(chunked(&[&format!("a{ESC}P1$q\u{001a}b\n")]), "ab\n");
}

/// ts: designAppChip hides for unavailable and offers Connect or Choose apps with no apps
#[test]
fn design_app_chip_empty_targets() {
    assert_eq!(design_app_chip(&DesignAppsSnapshot { target: DesignAppsTarget::Unavailable, ..snapshot() }), None);
    for target in [DesignAppsTarget::None, DesignAppsTarget::ReactNonweb] {
        let chip = design_app_chip(&DesignAppsSnapshot { target, ..snapshot() }).unwrap();
        assert_eq!(chip.label, "Connect");
        assert!(chip.connect_only);
    }
    let choose = design_app_chip(&DesignAppsSnapshot {
        target: DesignAppsTarget::Choose,
        candidates: vec![
            DesignAppCandidate {
                app_root: "apps/a".into(),
                framework: None,
                framework_label: "Vite".into(),
                script: None,
                name: None,
                mock: None,
            },
            DesignAppCandidate {
                app_root: "apps/b".into(),
                framework: None,
                framework_label: "Next.js".into(),
                script: None,
                name: None,
                mock: None,
            },
        ],
        ..snapshot()
    })
    .unwrap();
    assert_eq!(choose.label, "Choose apps…");
    assert!(!choose.connect_only);
    assert!(choose.choose);
}

/// ts: designAppChip labels one app by its state
#[test]
fn design_app_chip_single_app_states() {
    let label_of =
        |s: DesignAppStatus| design_app_chip(&DesignAppsSnapshot { apps: vec![s], ..snapshot() }).unwrap().label;
    let running_chip = design_app_chip(&DesignAppsSnapshot {
        apps: vec![DesignAppStatus {
            phase: DesignAppPhase::Running,
            origin: Some("http://127.0.0.1:5173".into()),
            port: Some(5173),
            ..app_status()
        }],
        ..snapshot()
    })
    .unwrap();
    assert_eq!(running_chip.label, "Vite · :5173");
    assert_eq!(running_chip.tone, DesignAppTone::Running);

    assert_eq!(
        label_of(DesignAppStatus {
            phase: DesignAppPhase::Running,
            source: DesignAppSource::Attached,
            origin: Some("http://[::1]:5173".into()),
            port: Some(5173),
            ..app_status()
        }),
        "Vite · :5173"
    );
    assert_eq!(label_of(DesignAppStatus { phase: DesignAppPhase::Installing, ..app_status() }), "Installing…");
    assert_eq!(label_of(DesignAppStatus { phase: DesignAppPhase::Starting, ..app_status() }), "Starting…");
    assert_eq!(label_of(DesignAppStatus { phase: DesignAppPhase::Consent, ..app_status() }), "Waiting for approval");
    assert_eq!(
        label_of(DesignAppStatus { phase: DesignAppPhase::Crashed, exit_code: Some(Some(1)), ..app_status() }),
        "Crashed"
    );
    assert_eq!(
        label_of(DesignAppStatus {
            phase: DesignAppPhase::Stopped,
            problem: Some(DesignAppProblem::ChoiceNotSaved),
            ..app_status()
        }),
        "Not running"
    );
    assert_eq!(label_of(DesignAppStatus { phase: DesignAppPhase::Stopped, ..app_status() }), "Start");
    assert_eq!(
        label_of(DesignAppStatus {
            phase: DesignAppPhase::Stopped,
            source: DesignAppSource::Attached,
            url: Some("http://localhost:4321".into()),
            ..app_status()
        }),
        "Connect"
    );
    assert_eq!(
        label_of(DesignAppStatus { phase: DesignAppPhase::Stopped, source: DesignAppSource::Attached, ..app_status() }),
        "Connect again"
    );
    assert_eq!(
        design_app_chip(&DesignAppsSnapshot {
            apps: vec![DesignAppStatus { phase: DesignAppPhase::Crashed, ..app_status() }],
            ..snapshot()
        })
        .unwrap()
        .tone,
        DesignAppTone::Problem
    );
    assert_eq!(
        design_app_chip(&DesignAppsSnapshot {
            apps: vec![DesignAppStatus { phase: DesignAppPhase::Starting, ..app_status() }],
            ..snapshot()
        })
        .unwrap()
        .tone,
        DesignAppTone::Busy
    );
    assert_eq!(
        design_app_chip(&DesignAppsSnapshot {
            apps: vec![DesignAppStatus { phase: DesignAppPhase::Stopped, ..app_status() }],
            ..snapshot()
        })
        .unwrap()
        .tone,
        DesignAppTone::Neutral
    );
}

/// ts: designAppChip summarises several apps with the worst tone
#[test]
fn design_app_chip_multiple_apps_worst_tone() {
    let running = DesignAppStatus {
        app_root: "a".into(),
        phase: DesignAppPhase::Running,
        origin: Some("http://127.0.0.1:1".into()),
        port: Some(1),
        ..app_status()
    };
    let busy = DesignAppStatus { app_root: "b".into(), phase: DesignAppPhase::Starting, ..app_status() };
    let broken = DesignAppStatus { app_root: "c".into(), phase: DesignAppPhase::Crashed, ..app_status() };
    let two = design_app_chip(&DesignAppsSnapshot {
        target: DesignAppsTarget::Choose,
        apps: vec![running.clone(), busy.clone()],
        ..snapshot()
    })
    .unwrap();
    assert_eq!(two.label, "2 apps");
    assert_eq!(two.tone, DesignAppTone::Busy);
    assert_eq!(two.apps.len(), 2);
    assert_eq!(
        design_app_chip(&DesignAppsSnapshot {
            target: DesignAppsTarget::Choose,
            apps: vec![running.clone(), busy, broken],
            ..snapshot()
        })
        .unwrap()
        .tone,
        DesignAppTone::Problem
    );
    assert_eq!(
        design_app_chip(&DesignAppsSnapshot {
            target: DesignAppsTarget::Choose,
            apps: vec![running.clone(), running],
            ..snapshot()
        })
        .unwrap()
        .tone,
        DesignAppTone::Running
    );
}

/// ts: designAppRetryable offers Retry for failures a retry can fix, never for attached apps
#[test]
fn design_app_retryable_rules() {
    let retryable = vec![
        DesignAppProblem::InstallFailed { exit_code: Some(1), tail: String::new() },
        DesignAppProblem::InstallTimeout,
        DesignAppProblem::NodeMissing,
        DesignAppProblem::ManagerMissing { manager: PackageManagerName::Pnpm },
        DesignAppProblem::ManagerConflict {
            conflict: vec![PackageManagerName::Npm, PackageManagerName::Pnpm],
            field: None,
        },
        DesignAppProblem::UnsupportedManager { manager: "deno".into() },
        DesignAppProblem::NotReady { tail: String::new() },
        DesignAppProblem::ExposureUnknown,
        DesignAppProblem::RecoveryFailed,
        DesignAppProblem::ChoiceNotSaved,
    ];
    for p in retryable {
        assert!(design_app_retryable(&DesignAppStatus { problem: Some(p), ..app_status() }));
    }
    assert!(design_app_retryable(&DesignAppStatus {
        phase: DesignAppPhase::Crashed,
        exit_code: Some(Some(1)),
        ..app_status()
    }));
    for p in [
        DesignAppProblem::Exposed,
        DesignAppProblem::ConsentDeclined,
        DesignAppProblem::AlreadyRunning { started: None },
    ] {
        assert!(!design_app_retryable(&DesignAppStatus { problem: Some(p), ..app_status() }));
    }
    assert!(!design_app_retryable(&DesignAppStatus {
        source: DesignAppSource::Attached,
        problem: Some(DesignAppProblem::AttachUnreachable),
        ..app_status()
    }));
    assert!(!design_app_retryable(&DesignAppStatus {
        source: DesignAppSource::Attached,
        phase: DesignAppPhase::Crashed,
        ..app_status()
    }));
    assert!(!design_app_retryable(&DesignAppStatus { phase: DesignAppPhase::Running, ..app_status() }));
}

/// ts: designAppAnnouncement speaks a crash and a disconnect with a problem only
#[test]
fn design_app_announcement_transitions() {
    let running = DesignAppStatus {
        phase: DesignAppPhase::Running,
        origin: Some("http://127.0.0.1:5173".into()),
        port: Some(5173),
        ..app_status()
    };
    assert_eq!(
        design_app_announcement(
            Some(&running),
            &DesignAppStatus { phase: DesignAppPhase::Crashed, revision: 2, ..app_status() }
        ),
        Some("Vite crashed.".into())
    );
    let attached = DesignAppStatus {
        source: DesignAppSource::Attached,
        phase: DesignAppPhase::Running,
        origin: Some("http://127.0.0.1:5173".into()),
        port: Some(5173),
        ..app_status()
    };
    assert_eq!(
        design_app_announcement(
            Some(&attached),
            &DesignAppStatus {
                source: DesignAppSource::Attached,
                phase: DesignAppPhase::Stopped,
                revision: 2,
                problem: Some(DesignAppProblem::AttachUnreachable),
                ..app_status()
            }
        ),
        Some("Disconnected from your server at 127.0.0.1:5173.".into())
    );
    assert_eq!(
        design_app_announcement(
            Some(&attached),
            &DesignAppStatus {
                source: DesignAppSource::Attached,
                phase: DesignAppPhase::Stopped,
                revision: 2,
                ..app_status()
            }
        ),
        None
    );
    assert_eq!(
        design_app_announcement(Some(&DesignAppStatus { phase: DesignAppPhase::Starting, ..app_status() }), &running),
        None
    );
    assert_eq!(
        design_app_announcement(
            Some(&DesignAppStatus { phase: DesignAppPhase::Stopped, ..app_status() }),
            &DesignAppStatus { phase: DesignAppPhase::Starting, ..app_status() }
        ),
        None
    );
    assert_eq!(design_app_announcement(Some(&running), &DesignAppStatus { revision: 2, ..running.clone() }), None);
    assert_eq!(
        design_app_announcement(None, &DesignAppStatus { phase: DesignAppPhase::Crashed, ..app_status() }),
        None
    );
}

/// ts: designBrowserServers lists running apps, started and attached, with an escaped root
#[test]
fn design_browser_servers_lists_running_with_escaped_root() {
    let servers = design_browser_servers(&DesignAppsSnapshot {
        apps: vec![
            DesignAppStatus {
                app_root: "apps/web".into(),
                phase: DesignAppPhase::Running,
                origin: Some("http://127.0.0.1:5173".into()),
                port: Some(5173),
                ..app_status()
            },
            DesignAppStatus {
                app_root: "docs\u{202e}".into(),
                framework_label: "App".into(),
                source: DesignAppSource::Attached,
                phase: DesignAppPhase::Running,
                origin: Some("http://[::1]:4321".into()),
                port: Some(4321),
                ..app_status()
            },
            DesignAppStatus { app_root: "apps/admin".into(), phase: DesignAppPhase::Starting, ..app_status() },
            DesignAppStatus { app_root: "apps/old".into(), phase: DesignAppPhase::Stopped, ..app_status() },
        ],
        ..snapshot()
    });
    assert_eq!(
        servers,
        vec![
            DesignBrowserServer {
                url: "http://127.0.0.1:5173/".into(), label: "Vite · apps/web · design mode".into()
            },
            DesignBrowserServer {
                url: "http://[::1]:4321/".into(), label: "App · docs\\u{202E} · design mode".into()
            },
        ]
    );
}

/// ts: 2c's problems have their own fixed sentences
#[test]
fn phase_2c_problem_sentences() {
    let not_loopback = design_app_problem_message(&DesignAppProblem::AttachNotLoopback, false);
    assert!(not_loopback.contains("127.0.0.1"));
    assert!(not_loopback.contains("--host"));
    assert!(!design_app_problem_message(&DesignAppProblem::AttachUnreachable, false).to_lowercase().contains("answer"));
    assert!(
        design_app_problem_message(&DesignAppProblem::AlreadyRunning { started: None }, false)
            .ends_with("Disconnect it first.")
    );
    assert!(
        design_app_problem_message(&DesignAppProblem::AlreadyRunning { started: Some(true) }, false)
            .contains("Stop it first")
    );
    assert!(design_app_problem_message(&DesignAppProblem::AttachUrlInvalid, false).contains("http://[::1]:<port>"));

    let mut all = every_problem();
    all.extend([
        DesignAppProblem::ChoiceNotSaved,
        DesignAppProblem::AlreadyRunning { started: None },
        DesignAppProblem::AlreadyRunning { started: Some(true) },
        DesignAppProblem::AttachUrlInvalid,
    ]);
    let seen: HashSet<String> = all.iter().map(|p| design_app_problem_message(p, false)).collect();
    assert_eq!(seen.len(), all.len());
    for p in &all {
        assert!(!design_app_problem_message(p, false).contains(MARKER));
    }
}

/// ts: every refusal has a message that says what to fix
#[test]
fn mock_refusal_messages_distinct_and_helpful() {
    let mut seen = HashSet::new();
    for &why in &MOCK_REFUSALS {
        let message = mock_refusal_message(why, Some("design-app"));
        assert!(message.len() > 20);
        assert!(message.ends_with('.'));
        seen.insert(message);
    }
    assert_eq!(seen.len(), MOCK_REFUSALS.len());
    let in_ws = mock_refusal_message(MockRefusal::InWorkspaces, Some("design-app-2"));
    assert!(in_ws.contains("design-app-2"));
    assert!(in_ws.contains(r#""!design-app-2""#));
    assert!(mock_refusal_message(MockRefusal::WorkspaceRunner, None).contains("Connect running server"));
    assert_eq!(
        design_app_problem_message(
            &DesignAppProblem::ScaffoldRefused { why: MockRefusal::NoDevScript, folder: None },
            false
        ),
        mock_refusal_message(MockRefusal::NoDevScript, None)
    );
    assert!(
        design_app_problem_message(
            &DesignAppProblem::ScaffoldRefused { why: MockRefusal::InWorkspaces, folder: Some("design-app-2".into()) },
            false
        )
        .contains(r#""!design-app-2""#)
    );
}

/// ts: installFailureHint reads npm's network and auth codes
#[test]
fn install_failure_hint_classification() {
    let rows = [
        (
            "npm error code ENOTFOUND\nnpm error errno ENOTFOUND\nnpm error network request to https://registry.npmjs.org/react failed",
            InstallFailureHint::Network,
        ),
        ("npm error code EAI_AGAIN\nnpm error syscall getaddrinfo", InstallFailureHint::Network),
        ("npm error code ETIMEDOUT", InstallFailureHint::Network),
        ("npm error code ECONNRESET\nnpm error network aborted", InstallFailureHint::Network),
        ("npm error code ECONNREFUSED", InstallFailureHint::Network),
        ("npm error code ENETUNREACH", InstallFailureHint::Network),
        (
            "npm http fetch GET http://registry.test/react/-/react-19.2.7.tgz attempt 1 failed with ECONNREFUSED\nnpm error Exit handler never called!\nnpm error This is an error with npm itself. Please report this error at:",
            InstallFailureHint::Network,
        ),
        (
            "npm error Exit handler never called!\nnpm error This is an error with npm itself.",
            InstallFailureHint::Other,
        ),
        (
            "npm error network request to https://example.test/x.tgz failed, reason: socket hang up",
            InstallFailureHint::Network,
        ),
        (
            "npm error code E401\nnpm error Unable to authenticate, need: Basic realm=\"Artifactory\"",
            InstallFailureHint::Auth,
        ),
        ("npm error code E403\nnpm error 403 Forbidden - GET https://mirror.test/react", InstallFailureHint::Auth),
        (
            "npm error code ENEEDAUTH\nnpm error need auth This command requires you to be logged in.",
            InstallFailureHint::Auth,
        ),
        ("npm error code ERESOLVE\nnpm error ERESOLVE could not resolve", InstallFailureHint::Other),
        ("npm error code EINTEGRITY\nnpm error sha512-abc integrity checksum failed", InstallFailureHint::Other),
        ("", InstallFailureHint::Other),
    ];
    for (tail, hint) in rows {
        assert_eq!(install_failure_hint(tail), hint, "{tail}");
    }
    assert_eq!(install_failure_hint("code E4011"), InstallFailureHint::Other);
}

/// ts: a mock app's failed install adds the hint; a web app's doesn't
#[test]
fn mock_install_failure_adds_hint() {
    let failed = DesignAppProblem::InstallFailed { exit_code: Some(1), tail: "npm error code ENOTFOUND".into() };
    let web = design_app_problem_message(&failed, false);
    let mock = design_app_problem_message(&failed, true);
    assert!(mock.starts_with(&web));
    assert!(mock.contains("npm registry"));
    assert!(!web.contains("npm registry"));
    let auth = design_app_problem_message(
        &DesignAppProblem::InstallFailed { exit_code: Some(1), tail: "npm error code E401".into() },
        true,
    );
    assert!(auth.contains("sign-in"));
    let other = design_app_problem_message(
        &DesignAppProblem::InstallFailed { exit_code: Some(1), tail: "ERESOLVE".into() },
        true,
    );
    assert!(other.contains("Show logs"));
    let timeout = design_app_problem_message(&DesignAppProblem::InstallTimeout, true);
    assert!(timeout.starts_with(&design_app_problem_message(&DesignAppProblem::InstallTimeout, false)));
    assert!(timeout.contains("npm registry"));
    assert_eq!(
        design_app_problem_message(&DesignAppProblem::Exposed, true),
        design_app_problem_message(&DesignAppProblem::Exposed, false)
    );
}

/// ts: the hint never repeats the tail's text
#[test]
fn mock_hint_never_repeats_tail() {
    let tail = format!("npm error code ENOTFOUND\nnpm error network request to https://{MARKER}.example/react failed");
    let message = design_app_problem_message(&DesignAppProblem::InstallFailed { exit_code: Some(1), tail }, true);
    assert!(!message.contains(MARKER));
    assert!(!message.contains("example"));
}

/// ts: lastLogLines keeps the last 20 cleaned lines, drops a partial first line from the middle, clips each to 4 KiB and the whole to 16 KiB at line boundaries
#[test]
fn last_log_lines_caps_and_drops_partial() {
    let text = format!("{}\n", (0..30).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n"));
    let expected: Vec<String> = (10..30).map(|i| format!("line {i}")).collect();
    assert_eq!(last_log_lines(&text, false), expected);
    assert_eq!(last_log_lines("tial line\nnext\nlast\n", true), vec!["next", "last"]);
    assert_eq!(last_log_lines("whole line\nnext", false), vec!["whole line", "next"]);

    let wide = (0..6).map(|i| i.to_string().repeat(5000)).collect::<Vec<_>>().join("\n");
    let lines = last_log_lines(&wide, false);
    for line in &lines {
        assert!(line.len() <= DesignAppLogLines::LINE_BYTES);
    }
    let total: usize = lines.iter().map(String::len).sum();
    assert!(total <= DesignAppLogLines::TOTAL_BYTES);
    assert!(lines.last().unwrap().starts_with('5'));
    assert!(lines.len() < 6);
}

/// ts: a read from the middle with no newline keeps its one line
#[test]
fn from_middle_without_newline_keeps_single_line() {
    assert_eq!(last_log_lines("only part of a line", true), vec!["only part of a line"]);
}

/// ts: clipUtf8Bytes never splits a code point: a line of emoji and CJK clips to at most 4 096 bytes and decodes cleanly
#[test]
fn clip_utf8_bytes_preserves_code_points() {
    let mixed = "😀漢字".repeat(1000);
    let clipped = clip_utf8_bytes(&mixed, 4096);
    assert!(clipped.len() <= 4096);
    assert!(clipped.len() > 4096 - 4);
    assert!(mixed.starts_with(clipped));
    assert_eq!(clip_utf8_bytes("short", 4096), "short");
    assert_eq!(clip_utf8_bytes("😀", 3), "");
    let lines = last_log_lines(&mixed, false);
    assert!(lines[0].len() <= 4096);
}

/// ts: a line holding an API key or a password=… value comes out redacted
#[test]
fn redacts_api_key_and_password_lines() {
    let lines =
        last_log_lines("using key sk-ant-api03-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789\npassword=hunter2hunter2\n", false);
    assert_eq!(lines.len(), 2);
    let joined = lines.join("\n");
    assert!(!joined.contains("AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"));
    assert!(!joined.contains("hunter2hunter2"));
    assert!(Regex::new("REDACTED").unwrap().is_match(&lines[1]));
}

/// ts: a PEM private key spread over several lines is redacted whole
#[test]
fn redacts_multiline_pem_key() {
    let pem = [
        "-----BEGIN PRIVATE KEY-----",
        "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7",
        "kqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7MIIEvQIBADANBg",
        "-----END PRIVATE KEY-----",
    ]
    .join("\n");
    let lines = last_log_lines(&format!("starting\n{pem}\ncrashed\n"), false);
    let joined = lines.join("\n");
    assert!(!joined.contains("MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7"));
    assert!(!joined.contains("kqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7MIIEvQIBADANBg"));
    assert!(joined.contains("REDACTED PRIVATE KEY"));
    assert_eq!(lines[0], "starting");
    assert_eq!(lines.last().unwrap(), "crashed");
}

/// ts: a read that starts inside a PEM key redacts the key's body up to its END, and keeps what follows
#[test]
fn redacts_partial_pem_and_putty_keys() {
    let body = [
        "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7",
        "kqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7MIIEvQIBADANBg",
        "Zm9vYmFyYmF6cXV4",
        "-----END PRIVATE KEY-----",
    ];
    let lines = last_log_lines(
        &format!("QIBADANBgkqhkiG9w0BAQEFAA\n{}\nError: listen EADDRINUSE\ncrashed\n", body.join("\n")),
        true,
    );
    let joined = lines.join("\n");
    for secret in &body[..3] {
        assert!(!joined.contains(secret), "{secret}");
    }
    assert!(joined.contains("REDACTED PRIVATE KEY"));
    assert_eq!(&lines[lines.len() - 2..], &["Error: listen EADDRINUSE", "crashed"]);

    let putty =
        last_log_lines("xx\nPrivate-Lines: 1\nAAAAgQC3secretbody\nPrivate-MAC: 0123456789abcdef\ncrashed\n", true);
    assert!(!putty.join("\n").contains("AAAAgQC3secretbody"));
    assert_eq!(putty, vec!["[REDACTED PRIVATE KEY]", "crashed"]);
}

/// ts: a read that lands inside a key block too long to hold its BEGIN or END redacts the run of key lines
#[test]
fn redacts_headless_base64_key_block() {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let row = |seed: usize| -> String { (0..64).map(|i| alphabet[(i * 7 + seed) % 64] as char).collect() };
    let rows: Vec<String> = (0..12).map(row).collect();
    let lines = last_log_lines(&format!("dy in 300 ms\nready in 300 ms\n{}\n", rows.join("\n")), true);
    let joined = lines.join("\n");
    for secret in &rows {
        assert!(!joined.contains(secret));
    }
    assert_eq!(lines[0], "ready in 300 ms");
}

/// ts: a 4 090-byte line with a short secret is still at most 4 096 bytes after redaction, and the total stays at most 16 384
#[test]
fn redacted_line_stays_within_4kib_and_total_16kib() {
    let line = format!("{} token=abcdefghijklmnop", "x".repeat(4060));
    let text = vec![line; 8].join("\n");
    let lines = last_log_lines(&text, false);
    for kept in &lines {
        assert!(kept.len() <= 4096);
    }
    let total: usize = lines.iter().map(String::len).sum();
    assert!(total <= 16_384);
    assert!(!lines.join("").contains("abcdefghijklmnop"));
}

/// ts: escape sequences and hidden characters are gone and every line is single-line
#[test]
fn last_log_lines_clean_and_single_line() {
    let text = format!(
        "\u{001b}]0;title\u{0007}\u{001b}[31mred\u{001b}[0m text\nbell\u{0007}here\u{2028}sep\n{}\n",
        "y".repeat(10 * 1024)
    );
    let lines = last_log_lines(&text, false);
    assert_eq!(lines[0], "red text");
    for line in &lines {
        let hidden = line.chars().any(|ch| {
            let code = ch as u32;
            code <= 0x1f || code == 0x7f || code == 0x2028 || code == 0x2029 || (0x202a..=0x202e).contains(&code)
        });
        assert!(!hidden, "{line}");
        assert!(line.len() <= 4096);
    }
    assert!(lines[2].starts_with("yyyy"));
}

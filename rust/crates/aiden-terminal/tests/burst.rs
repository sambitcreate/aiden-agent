//! Output floods from a real shell, and a manual benchmark of one: how long the screen takes to
//! parse it, how often the app is woken for it, and what the kept scrollback costs. The benchmark
//! prints numbers, so it is ignored by default:
//! `cargo test --locked -p aiden-terminal --test burst -- --ignored --nocapture --test-threads=1`.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use aiden_core::{Clock as _, Platform, SystemClock};
use aiden_terminal::{LocalPty, MAX_SCROLLBACK_LINES, PtySpec, TerminalPhase, VtScreen};

const LINES: usize = 100_000;

/// This process's resident memory in KiB.
fn rss_kib() -> u64 {
    let out = Command::new("/bin/ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output();
    out.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(0)
}

fn wait(clock: &SystemClock, time: Duration) {
    let until = clock.monotonic() + time;
    while clock.monotonic() < until {
        std::thread::park_timeout(until.saturating_sub(clock.monotonic()));
    }
}

fn shell(home: &Path, on_wake: impl Fn() + Send + Sync + 'static) -> LocalPty {
    LocalPty::spawn(
        PtySpec {
            id: 1,
            workspace_id: "burst".to_owned(),
            cwd: home,
            platform: if cfg!(target_os = "macos") { Platform::MacOs } else { Platform::Linux },
            shell_env: Some("/bin/sh"),
            env: Some(&[
                ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
                ("HOME".to_owned(), home.display().to_string()),
            ]),
            cols: 120,
            rows: 40,
            history_path: home.join("history.log"),
        },
        Arc::new(SystemClock::new()),
        Arc::new(on_wake),
    )
}

fn log_line(n: usize) -> String {
    let level = n % 7;
    format!("\x1b[2m12:00:{:02}\x1b[0m \x1b[3{level}mINFO\x1b[0m request {n} finished in {} ms\r\n", n % 60, n % 97)
}

#[test]
#[ignore = "prints measurements; run by hand"]
fn parse_flood_and_scrollback_memory() {
    let flood: Vec<u8> = (0..LINES).flat_map(|n| log_line(n).into_bytes()).collect();
    let before = rss_kib();
    let clock = SystemClock::new();
    let mut screens = Vec::new();
    for _ in 0..4 {
        let mut vt = VtScreen::new(160, 40);
        for chunk in flood.chunks(4096) {
            vt.write_bytes(chunk, 0);
        }
        screens.push(vt);
    }
    let elapsed = clock.monotonic();
    let grown = rss_kib().saturating_sub(before);
    assert!(screens.iter().all(|vt| vt.scrollback_len() == MAX_SCROLLBACK_LINES));
    println!("parse: {} lines x4 in {elapsed:?}; 4 full 160-column scrollbacks hold {grown} KiB RSS", LINES);
}

/// rust-only: a slow app that looks at the screen only when it is woken still sees everything a
/// running shell printed, the last line of a flood and the answer to a later key press included.
#[test]
fn an_app_that_only_reads_on_wakes_sees_the_last_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (tx, woken) = std::sync::mpsc::channel();
    let mut pty = shell(dir.path(), move || tx.send(()).unwrap_or_default());
    let clock = SystemClock::new();
    let read_until = |pty: &LocalPty, text: &str| {
        let mut revision = pty.take_revision();
        while !pty.with_screen(VtScreen::visible_text).contains(text) {
            woken.recv_timeout(Duration::from_secs(20)).expect("a wake for output not yet read");
            // A frame slow enough to be paced.
            wait(&clock, Duration::from_millis(30));
            let next = pty.take_revision();
            assert!(next >= revision, "revisions only grow");
            revision = next;
        }
    };
    // The typed line spells the marker another way, so only the shell's answer matches.
    pty.write_input(b"seq 1 50000; echo flood-$((40 + 2))\n");
    read_until(&pty, "flood-42");
    pty.write_input(b"echo typed-$((40 + 3))\n");
    read_until(&pty, "typed-43");
    assert_ne!(pty.phase(), TerminalPhase::Exited, "no wake came from the shell ending");
}

#[test]
#[ignore = "prints measurements; run by hand"]
fn pty_flood_wakes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let wakes = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&wakes);
    let mut pty = shell(dir.path(), move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let clock = SystemClock::new();
    wait(&clock, Duration::from_millis(500));
    let _ = pty.take_revision();
    let start_wakes = wakes.load(Ordering::SeqCst);
    let started = clock.monotonic();
    let flood = format!("for i in 1 2 3 4 5; do seq 1 {LINES}; done; echo flood-over; exit\n");
    pty.write_input(flood.as_bytes());
    // The app: one frame every `frame` that reads the screen when it was woken.
    let frame = Duration::from_millis(25);
    let (mut frames, mut seen, mut worst_gap, mut last) = (0u32, start_wakes, Duration::ZERO, started);
    while pty.phase() != TerminalPhase::Exited && clock.monotonic() - started < Duration::from_secs(60) {
        wait(&clock, frame);
        let now = wakes.load(Ordering::SeqCst);
        if now != seen {
            seen = now;
            let _ = pty.take_revision();
            assert_eq!(pty.with_screen(VtScreen::visible_rows).len(), 40);
            frames += 1;
            let now = clock.monotonic();
            worst_gap = worst_gap.max(now - last);
            last = now;
        }
    }
    let shown = pty.with_screen(VtScreen::visible_text);
    println!(
        "pty: 5 x {LINES} lines in {:?}; {} wakes, {frames} frames read, longest frame gap {worst_gap:?}",
        clock.monotonic() - started,
        wakes.load(Ordering::SeqCst) - start_wakes
    );
    assert!(shown.contains("flood-over"));
}

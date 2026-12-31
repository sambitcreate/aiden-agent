//! Standalone `Aiden Browser Engine` CEF 156.4.0 sidecar (ported from opencode-rune, MIT).
//!
//! Modes:
//! - `--print-cef-dir`: prints the CEF framework directory used by the macOS/Linux bundle script.
//! - `--html-snapshot`: one-shot offline guest HTML visual snapshot worker (reads one JSON line on
//!   stdin, writes one JSON line with `pngBase64`, `width`, `height` on stdout, exits).
//! - Default (stdio NDJSON daemon): reads `SidecarRequest` lines from stdin, executes CEF browser
//!   operations on the main thread, and writes `SidecarResponse` + `SidecarEvent` lines to stdout.

#![allow(
    clippy::disallowed_methods,
    reason = "the CEF sidecar is an app process: it owns its main-loop clock, waits and launch environment"
)]

mod cef_runtime;
mod cookies;
mod design_scheme;
mod dev_tools;
mod diagnostics;
mod engine;
mod handlers;
pub mod helper;
mod html_snapshot;
mod keys;
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "the verdict is tested on every platform"))]
mod linux_sandbox;
mod loopback_gate;
#[cfg(target_os = "macos")]
mod mac_app;
#[cfg(target_os = "macos")]
pub mod mp4_writer;
mod page_reach;
mod popups;
mod preview_headers;
mod profile;
pub mod protocol;

use std::io::{BufRead, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::cef_runtime::CefRuntime;
use crate::engine::EngineManager;
use crate::handlers::EventSink;
use crate::profile::Profile;
use crate::protocol::{SidecarRequest, SidecarResponse};

enum LoopEvent {
    Request(SidecarRequest),
    StdinClosed,
    Pump(i64),
}

pub fn run() -> i32 {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--print-cef-dir") {
        if let Some(dir) = option_env!("AIDEN_CEF_DIR") {
            println!("{dir}");
        } else if let Some(dir) = cef_dll_sys::get_cef_dir() {
            println!("{}", dir.display());
        }
        return 0;
    }

    // Forks, so it runs before anything here starts a thread (CEF, the channels below, a snapshot).
    #[cfg(target_os = "linux")]
    linux_sandbox::probe();

    if args.iter().any(|a| a == "--html-snapshot") {
        return html_snapshot::run_html_snapshot();
    }

    let ephemeral = args.iter().any(|a| a == "--ephemeral");
    // NOTE O-browser14: the test-only control surface; the app never passes this flag.
    let test_hooks = args.iter().any(|a| a == "--test-hooks");
    let (loop_tx, loop_rx) = mpsc::channel::<LoopEvent>();
    let (pump_tx, pump_rx) = mpsc::channel::<i64>();

    // Forward CEF pump notifications into the unified main loop channel.
    {
        let tx = loop_tx.clone();
        std::thread::Builder::new()
            .name("aiden-cef-pump-bridge".into())
            .spawn(move || {
                while let Ok(delay) = pump_rx.recv() {
                    if tx.send(LoopEvent::Pump(delay)).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn pump bridge");
    }

    // Stdout writer thread serializes responses and unsolicited push events cleanly.
    let (out_tx, out_rx) = mpsc::channel::<String>();
    std::thread::Builder::new()
        .name("aiden-cef-stdout".into())
        .spawn(move || {
            let stdout = std::io::stdout();
            let mut lock = stdout.lock();
            while let Ok(line) = out_rx.recv() {
                if writeln!(lock, "{line}").is_err() || lock.flush().is_err() {
                    break;
                }
            }
        })
        .expect("spawn stdout writer");

    // Stdin NDJSON reader thread.
    {
        let tx = loop_tx.clone();
        std::thread::Builder::new()
            .name("aiden-cef-stdin".into())
            .spawn(move || {
                let stdin = std::io::stdin();
                for line in stdin.lock().lines() {
                    let Ok(line) = line else { break };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(req) = serde_json::from_str::<SidecarRequest>(trimmed)
                        && tx.send(LoopEvent::Request(req)).is_err()
                    {
                        break;
                    }
                }
                tx.send(LoopEvent::StdinClosed).ok();
            })
            .expect("spawn stdin reader");
    }

    let profile = Profile::open(ephemeral);
    let profile_root = profile.root.clone();
    let _cef = CefRuntime::initialize(profile, pump_tx);

    let sink = EventSink::new(out_tx.clone());
    let mut manager = EngineManager::new(profile_root, sink);
    if test_hooks {
        manager.enable_test_hooks();
    }
    let mut next_pump = Instant::now();

    'run: loop {
        for _ in 0..32 {
            match loop_rx.try_recv() {
                Ok(LoopEvent::Request(req)) => {
                    let (outcome, keep_running) = manager.handle_rpc(&req.method, req.params);
                    // NOTE O-browser14: a load's reply waits for the load, a DevTools command's for the
                    // command; other requests go on.
                    if let Some(waits_for) = manager.take_deferred() {
                        manager.defer(req.id, waits_for);
                        manager.start_queued_loads();
                        continue;
                    }
                    let resp = match outcome {
                        Ok(result) => SidecarResponse { id: req.id, result: Some(result), error: None },
                        Err(error) => SidecarResponse { id: req.id, result: None, error: Some(error) },
                    };
                    if let Ok(line) = serde_json::to_string(&resp) {
                        out_tx.send(line).ok();
                    }
                    manager.start_queued_loads();
                    if !keep_running {
                        break 'run;
                    }
                }
                Ok(LoopEvent::StdinClosed) => {
                    manager.handle_rpc("shutdown", serde_json::Value::Null).0.ok();
                    break 'run;
                }
                Ok(LoopEvent::Pump(delay_ms)) => {
                    let at = Instant::now() + Duration::from_millis(delay_ms.max(0) as u64);
                    if at < next_pump {
                        next_pump = at;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => break 'run,
            }
        }

        manager.tick_recordings();
        manager.tick_favicons();
        for (id, outcome) in manager.poll_deferred() {
            let resp = match outcome {
                Ok(result) => SidecarResponse { id, result: Some(result), error: None },
                Err(error) => SidecarResponse { id, result: None, error: Some(error) },
            };
            if let Ok(line) = serde_json::to_string(&resp) {
                out_tx.send(line).ok();
            }
        }

        let now = Instant::now();
        if now >= next_pump {
            cef_runtime::pump_chromium();
            let step = if manager.has_tabs() { Duration::from_millis(8) } else { Duration::from_millis(40) };
            next_pump = Instant::now() + step;
        }

        #[cfg(target_os = "macos")]
        mac_app::pump_run_loop(0.004);
        #[cfg(not(target_os = "macos"))]
        {
            let wait = next_pump.saturating_duration_since(Instant::now()).min(Duration::from_millis(16));
            if let Ok(ev) = loop_rx.recv_timeout(wait) {
                match ev {
                    LoopEvent::Request(req) => {
                        let (outcome, keep_running) = manager.handle_rpc(&req.method, req.params);
                        if let Some(waits_for) = manager.take_deferred() {
                            manager.defer(req.id, waits_for);
                            manager.start_queued_loads();
                            continue;
                        }
                        let resp = match outcome {
                            Ok(result) => SidecarResponse { id: req.id, result: Some(result), error: None },
                            Err(error) => SidecarResponse { id: req.id, result: None, error: Some(error) },
                        };
                        if let Ok(line) = serde_json::to_string(&resp) {
                            out_tx.send(line).ok();
                        }
                        manager.start_queued_loads();
                        if !keep_running {
                            break 'run;
                        }
                    }
                    LoopEvent::StdinClosed => {
                        let _ = manager.handle_rpc("shutdown", serde_json::Value::Null);
                        break 'run;
                    }
                    LoopEvent::Pump(delay_ms) => {
                        next_pump = Instant::now() + Duration::from_millis(delay_ms.max(0) as u64);
                    }
                }
            }
        }
    }

    drop(manager);
    drop(_cef);
    0
}

//! rust-only: SIGTERM, SIGINT and SIGHUP take the same way out as the menu's Quit. Main gets this
//! from Chromium, which turns each into an ordinary quit (`before-quit`, main/index.ts:3048).
//!
//! The signals go to a second copy of this test binary, never to the one that runs the suite.

use std::io::{BufRead as _, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use aiden_desktop::app::{AppEvent, UiEvent, UiSender};
use aiden_desktop::kernel_features::quit_signals;
use aiden_e2e::Options;
use rustix::process::{Pid, Signal, kill_process};

use super::closed_window::{QUESTION, with_an_unsaved_file};
#[cfg(target_os = "macos")]
use super::mid_turn::{NOT_SAVED, lock_settings, switch_off_that_is_not_saved};
use super::mid_turn::{assert_cut_off_by_the_quit, last_message, launch, text};

const CHILD: &str = "signalled-child";
const REPLYING: &str = "replying";
const STUCK: &str = "stuck";
const KEPT: &str = "kept";
#[cfg(target_os = "macos")]
const UNSAVED: &str = "unsaved";

struct Signalled {
    child: Child,
    lines: Receiver<String>,
}

impl Drop for Signalled {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

impl Signalled {
    fn start(mode: &str) -> Self {
        let mut child = Command::new(std::env::current_exe().expect("this test binary"))
            .args(["--exact", "quitting::signals::the_copy_that_gets_the_signal", "--test-threads=1", "--nocapture"])
            .args([CHILD, mode])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the copy");
        let stdout = child.stdout.take().expect("its output");
        let (line, lines) = channel();
        std::thread::spawn(move || {
            for text in BufReader::new(stdout).lines().map_while(Result::ok) {
                line.send(text).ok();
            }
        });
        Self { child, lines }
    }

    fn wait_for(&self, word: &str) {
        let mut seen = Vec::new();
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(60)) {
            if line.contains(word) {
                return;
            }
            seen.push(line);
        }
        panic!("the copy never said {word}: {seen:?}");
    }

    fn send(&self, signal: Signal) {
        let pid = Pid::from_raw(i32::try_from(self.child.id()).expect("a pid")).expect("a pid");
        kill_process(pid, signal).expect("send the signal");
    }

    fn exit_code(&mut self) -> Option<i32> {
        self.child.wait().expect("the copy ended").code()
    }
}

#[test]
fn a_signal_quits_in_order_and_keeps_the_reply_it_cut_off() {
    let mut app = Signalled::start(REPLYING);
    app.wait_for("LISTENING");
    app.send(Signal::TERM);
    app.wait_for("SAVED");
    assert_eq!(app.exit_code(), Some(0));
}

#[test]
fn a_second_signal_ends_a_quit_that_does_not_finish() {
    let mut app = Signalled::start(STUCK);
    app.wait_for("LISTENING");
    app.send(Signal::HUP);
    app.wait_for("ASKED TO QUIT");
    // Longer than two signals of one request are apart.
    app.lines.recv_timeout(Duration::from_millis(1_500)).expect_err("the first signal does not end it");
    app.send(Signal::INT);
    assert_eq!(app.exit_code(), Some(130));
}

/// The person answered, so nothing hangs: hours later a signal must not cut a running reply off.
#[test]
fn a_signal_after_the_person_kept_aiden_open_asks_again() {
    let mut app = Signalled::start(KEPT);
    app.wait_for("LISTENING");
    app.send(Signal::TERM);
    app.wait_for("KEPT OPEN");
    // Longer than two signals of one request are apart.
    app.lines.recv_timeout(Duration::from_millis(1_500)).expect_err("Aiden stays open and asks nothing");
    app.send(Signal::TERM);
    app.wait_for("ASKED AGAIN");
    assert_eq!(app.exit_code(), Some(0));
}

/// `prepareComputerUseForQuit`: a quit that could not save Computer Use was called off, so the next
/// signal asks for a quit again; it does not end Aiden in the middle of its work.
#[cfg(target_os = "macos")]
#[test]
fn a_signal_after_a_quit_that_could_not_save_asks_again() {
    let mut app = Signalled::start(UNSAVED);
    app.wait_for("LISTENING");
    app.send(Signal::TERM);
    app.wait_for("STAYED OPEN");
    // Longer than two signals of one request are apart.
    app.lines.recv_timeout(Duration::from_millis(1_500)).expect_err("Aiden stays open");
    app.send(Signal::TERM);
    app.wait_for("QUIT IN ORDER");
    assert_eq!(app.exit_code(), Some(0));
}

/// What the tests above start; on its own it does nothing.
#[test]
fn the_copy_that_gets_the_signal() {
    let args: Vec<String> = std::env::args().collect();
    let Some(marker) = args.iter().position(|arg| arg == CHILD) else { return };
    match args[marker + 1].as_str() {
        REPLYING => {
            let mut app = launch(Options::default());
            let prompt = "Write the long report before the logout";
            let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue");
            app.send(prompt);
            reply.push("The first section of the report");
            app.wait_until("streamed text", |a| a.has_text_containing("The first section of the report"));
            let chat_id = app.state().open_chat_id().expect("the chat is open").to_owned();
            quit_signals::watch(app.state().services.ui.clone());
            println!("LISTENING");
            app.wait_until("the quit", |a| a.state().services.quit.is_committed());
            drop(app.relaunch_with(|profile| {
                let message = last_message(&profile.paths.user_data, &chat_id);
                assert_eq!(text(&message, &["content"]), "The first section of the report");
                assert_cut_off_by_the_quit(&message);
                println!("SAVED");
            }));
        }
        STUCK => {
            let (ui, events) = UiSender::channel(aiden_desktop::app::WakeSlot::default());
            quit_signals::watch(ui);
            println!("LISTENING");
            let asked = events.recv_timeout(Duration::from_secs(60));
            assert!(matches!(asked, Ok(UiEvent::App(AppEvent::QuitRequested))));
            println!("ASKED TO QUIT");
            // Nothing answers, and nothing is ever sent: only the next signal ends this.
            let (_kept, never) = channel::<()>();
            never.recv_timeout(Duration::from_secs(60)).ok();
        }
        KEPT => {
            let mut app = with_an_unsaved_file();
            quit_signals::watch(app.state().services.ui.clone());
            println!("LISTENING");
            app.wait_until("the question", |a| a.h.by_key(QUESTION).is_some());
            app.click_key(&format!("{QUESTION}-cancel"));
            app.wait_until("the question to close", |a| a.h.by_key(QUESTION).is_none());
            assert!(!app.state().services.quit.is_committed());
            println!("KEPT OPEN");
            app.wait_until("the question again", |a| a.h.by_key(QUESTION).is_some());
            println!("ASKED AGAIN");
            app.click_key(&format!("{QUESTION}-confirm"));
            app.wait_until("the quit", |a| a.state().services.quit.is_committed());
        }
        #[cfg(target_os = "macos")]
        UNSAVED => {
            let mut app = launch(Options::default());
            switch_off_that_is_not_saved(&mut app);
            quit_signals::watch(app.state().services.ui.clone());
            println!("LISTENING");
            app.wait_until("the reason", |a| a.has_text(NOT_SAVED));
            lock_settings(&app, "nouchg");
            assert!(!app.state().services.quit.is_committed());
            println!("STAYED OPEN");
            app.wait_until("the quit", |a| a.state().services.quit.is_committed());
            println!("QUIT IN ORDER");
        }
        other => panic!("unknown copy {other}"),
    }
}

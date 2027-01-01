//! Asking Git for the folder's remotes, while a file its settings include does not answer.

use std::process::Command;
use std::sync::Arc;

use aiden_e2e::{AppHarness, Options};

use super::Held;

#[test]
fn the_window_goes_on_while_git_reads_the_remotes() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Remote workspace"));
    app.finish_lm_studio_onboarding();
    let folder = app.workspace_dir().to_path_buf();
    for args in [&["init", "-q"][..], &["remote", "add", "origin", "https://github.com/acme/widgets.git"]] {
        assert!(Command::new("git").arg("-C").arg(&folder).args(args).status().expect("git").success());
    }
    let mut app = app.relaunch();
    app.wait_until("the remote to be known", |a| a.state().github_pr.remote_can_host);

    // Git opens the pipe and waits for its other end, which stays silent.
    let (config, pipe) = (folder.join(".git/config"), app.root().join("included"));
    let settings = std::fs::read_to_string(&config).expect("Git's settings");
    assert!(Command::new("mkfifo").arg(&pipe).status().expect("mkfifo").success());
    std::fs::write(&config, format!("{settings}[include]\n\tpath = {}\n", pipe.display())).expect("include the pipe");
    let held = Arc::new(Held::default());
    held.hold();
    let (silent, end) = (Arc::clone(&held), pipe);
    std::thread::spawn(move || {
        let end = std::fs::OpenOptions::new().write(true).open(end).expect("the pipe's other end");
        silent.answer();
        std::fs::write(&config, settings).expect("put the settings back");
        drop(end);
    });

    app.clock.advance(30_000);
    held.window_goes_on(&mut app, "Git's remotes", |app| {
        app.h.update(|s, _| s.sync());
        app.wait_until("Git to be asked", |_| held.asked() || held.gave_up());
        app.h.update(|s, _| s.sync());
        app.click_button("Settings");
    });
    assert!(app.state().github_pr.remote_can_host, "the last answer stands meanwhile");
    held.let_go();
}

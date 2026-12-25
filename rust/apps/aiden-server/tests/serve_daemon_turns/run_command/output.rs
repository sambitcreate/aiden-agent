//! What `aiden run` writes, and to whom.

use std::io::Read as _;

use rustix::fs::{OFlags, fcntl_setfl};
use rustix::io::ioctl_fionread;

use super::*;

/// rust-only: a reader that is slow on a pipe that does not wait still gets the whole answer
/// (exit-after-flush.ts: only EPIPE is a reader that left)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_reader_gets_the_whole_answer() {
    for args in [&MODEL[..], &JSON[..]] {
        let answer = "word ".repeat(200_000);
        let sandbox = Sandbox::new(vec![reply(&answer)]);
        let (mut reader, writer) = std::io::pipe().unwrap();
        fcntl_setfl(&writer, OFlags::NONBLOCK).unwrap();
        let mut command = sandbox.command(&[&["run"], args].concat());
        let mut child = command.stdout(writer).spawn().unwrap();
        drop(command);
        child.stdin.take().unwrap().write_all(b"Do the task.").await.unwrap();
        until(|| ioctl_fionread(&reader).unwrap() >= 60_000, "the pipe to be full").await;
        let read = tokio::task::spawn_blocking(move || {
            let mut text = String::new();
            reader.read_to_string(&mut text).unwrap();
            text
        });
        let ended = finish(child).await;
        let text = read.await.unwrap();
        assert_eq!((ended.code, ended.stderr.as_str()), (Some(0), ""), "{args:?}");
        assert!(text.contains(&answer) && text.ends_with('\n'), "{args:?}: {} bytes", text.len());
    }
}

/// rust-only: every run is a session of its own, for its journal's header and for the provider
/// (one-shot.ts: Pi names each session)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_run_is_a_session_of_its_own() {
    let sandbox = Sandbox::new(Vec::new());
    let file = sandbox.agent_dir.join("models.json");
    let models = fs::read_to_string(&file).unwrap();
    // OpenRouter is sent the session, to route its requests to the same cache.
    fs::write(&file, models.replace("/v1\"", "/openrouter.ai/v1\"")).unwrap();
    let mut ids = Vec::new();
    for run in 0..2 {
        let ended = sandbox.run(&JSON).await;
        assert_eq!(ended.code, Some(0), "{}", ended.stderr);
        let id = at(&ended.lines()[0], "id").as_str().unwrap().to_owned();
        assert_eq!(sandbox.provider.requests()[run].headers["x-session-id"], id);
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1]);
}

/// rust-only: the model is told what it is and which folder it works in, before the folder's own
/// instructions (Pi's `buildSystemPromptSections` as Aiden brands it)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_model_is_told_which_folder_it_works_in() {
    let sandbox = Sandbox::new(Vec::new());
    fs::write(sandbox.work.join("AGENTS.md"), "Use tabs.").unwrap();
    assert_eq!(sandbox.run(&MODEL).await.code, Some(0));
    let first = at(&sandbox.request(0), "messages").as_array().unwrap()[0].clone();
    assert_eq!(at(&first, "role").as_str(), Some("system"));
    let prompt = at(&first, "content").as_str().unwrap();
    assert!(prompt.starts_with("You are a coding assistant running inside Aiden, a coding agent harness."), "{prompt}");
    let folder = prompt.find(&format!("<cwd>\n{}\n</cwd>", sandbox.work.display())).expect("the folder");
    assert!(prompt.find("Use tabs.").unwrap() > folder, "{prompt}");
}

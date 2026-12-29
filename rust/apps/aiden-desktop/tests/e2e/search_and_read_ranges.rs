//! What the agent's `grep` and `read_file` reach in a real chat turn, read from the tool results the
//! app sends back to the model.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Value, json};
use aiden_tools::foreground::{FOREGROUND_STALLED, ForegroundReadOperations, ReadScope};

const PROMPT: &str = "Find where the needle is kept.";

fn call(name: &str, arguments: &Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: arguments.as_object().cloned().expect("an object") }
}

fn tool_results(app: &AppHarness) -> Vec<String> {
    let requests = app.provider.requests();
    let Some(last) = requests.iter().rev().find(|request| request.url.ends_with("/chat/completions")) else {
        return Vec::new();
    };
    last.body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
        .map(|message| aiden_json::to_string(message.get("content").unwrap_or(&Value::Null)))
        .collect()
}

#[test]
fn a_turn_finds_text_deep_in_a_large_file_and_reads_just_those_lines() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Search Reach E2E"));
    app.finish_lm_studio_onboarding();
    // Past the 512 kB that one file's search used to stop at, so the match was reported as missing.
    let filler = format!("{}\n", "x".repeat(99)).repeat(9_000);
    std::fs::write(app.workspace_dir().join("large.log"), format!("{filler}the needle is here\nlast line\n"))
        .expect("write the large file");
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: PROMPT.to_owned(),
            calls: vec![
                call("grep", &json!({ "pattern": "needle is" })),
                call("read_file", &json!({ "path": "large.log", "offset": 9_001, "limit": 1 })),
            ],
            final_text: "It is in the large log.".to_owned(),
        })
        .expect("scripted turn");
    app.send(PROMPT);
    app.wait_until("the turn finishes", |a| {
        a.has_text_containing("It is in the large log.") && a.state().turns.live.is_empty()
    });

    let results = tool_results(&app);
    let [found, read] = results.as_slice() else { panic!("two tool results: {}", results.len()) };
    assert!(found.contains("large.log") && found.contains("the needle is here"), "{found}");
    assert!(read.contains("9001") && read.contains("the needle is here"), "{read}");
    assert!(!read.contains("xxxx") && !read.contains("last line"), "only the asked line is read: {read}");
}

/// One turn: `calls` in one step, then `answer`. Returns what the calls gave the model.
fn turn(app: &mut AppHarness, prompt: &str, calls: Vec<ScriptedCall>, answer: &str) -> Vec<String> {
    let count = calls.len();
    app.provider
        .enqueue_tool_scenario(ToolScenario { prompt: prompt.to_owned(), calls, final_text: answer.to_owned() })
        .expect("scripted turn");
    app.send(prompt);
    app.wait_until("the turn finishes", |a| a.has_text_containing(answer) && a.state().turns.live.is_empty());
    let mut results = tool_results(app);
    results.split_off(results.len() - count)
}

fn set_reads(app: &mut AppHarness, reads: &ReadScope) {
    app.h.update(|s, _| s.services.web_tools.set_reads_for_tests(reads.clone()));
}

/// v0.75 (#1171): more reads in one step than run at once used to be refused as busy.
#[test]
fn twelve_files_asked_for_in_one_step_are_all_read() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Twelve Reads E2E"));
    app.finish_lm_studio_onboarding();
    for index in 0..12 {
        std::fs::write(app.workspace_dir().join(format!("part-{index}.txt")), format!("contents of part {index}."))
            .expect("write a file");
    }
    // Two places for twelve reads, so that most of them wait whatever this machine's speed.
    let pool = ForegroundReadOperations::new(2);
    let (running, peak, waited) =
        (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let hook = {
        let (pool, peak, waited, running) =
            (pool.clone(), Arc::clone(&peak), Arc::clone(&waited), Arc::clone(&running));
        move || {
            peak.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::park_timeout(Duration::from_millis(30));
            waited.fetch_max(pool.waiting(), Ordering::SeqCst);
            running.fetch_sub(1, Ordering::SeqCst);
        }
    };
    set_reads(
        &mut app,
        &ReadScope { pool: Some(pool.clone()), before_read: Some(Arc::new(hook)), ..ReadScope::default() },
    );

    let prompt = "Read all twelve parts.";
    let reply = app.provider.enqueue_streamed_reply(prompt).expect("a reply with twelve calls");
    app.send(prompt);
    let calls: Vec<Value> = (0..12)
        .map(|index| {
            let arguments = format!(r#"{{"path":"part-{index}.txt"}}"#);
            let function = json!({ "name": "read_file", "arguments": arguments });
            json!({ "index": index, "id": format!("read-{index}"), "type": "function", "function": function })
        })
        .collect();
    reply.push_delta(json!({ "tool_calls": calls }));
    reply.finish(true);
    app.wait_until("the turn finishes", |a| tool_results(a).len() == 12 && a.state().turns.live.is_empty());
    let results = tool_results(&app);
    for (index, result) in results.iter().enumerate() {
        assert!(result.contains(&format!("contents of part {index}.")), "{index}: {result}");
    }
    let (peak, waited) = (peak.load(Ordering::SeqCst), waited.load(Ordering::SeqCst));
    assert!(
        waited > 0 && peak == 2,
        "the step's reads run together, so some of them wait: {peak} ran, {waited} waited"
    );
    assert_eq!((pool.active(), pool.waiting()), (0, 0));
}

/// v0.75 (#1171): a read that never returns used to hold the turn for good.
#[test]
fn a_file_that_never_opens_ends_with_a_message_and_the_chat_goes_on() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Stuck Read E2E"));
    app.finish_lm_studio_onboarding();
    std::fs::write(app.workspace_dir().join("note.txt"), "the note says hello").expect("write a file");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let first = AtomicBool::new(true);
    let hook = {
        let gate = Arc::clone(&gate);
        move || {
            if first.swap(false, Ordering::SeqCst) {
                let opened = gate.1.wait_while(gate.0.lock().unwrap(), |open| !*open).unwrap();
                drop(opened);
            }
        }
    };
    let pool = ForegroundReadOperations::new(4);
    set_reads(
        &mut app,
        &ReadScope {
            pool: Some(pool.clone()),
            timeout: Some(Duration::from_secs(1)),
            before_read: Some(Arc::new(hook)),
            ..ReadScope::default()
        },
    );
    let read = || vec![call("read_file", &json!({ "path": "note.txt" }))];

    let stuck = turn(&mut app, "Read the note.", read(), "The note did not open.");
    assert!(
        stuck[0].contains("Timed out reading file after 1 seconds; the file did not open in time."),
        "{}",
        stuck[0]
    );
    assert_eq!(pool.active(), 1, "the stuck read keeps its place");
    // The chat still takes turns; its reads are refused until the stuck one ends.
    let again = turn(&mut app, "Try the note again.", read(), "It is still stuck.");
    assert!(again[0].contains(FOREGROUND_STALLED), "{}", again[0]);

    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    app.wait_until("the stuck read ends", |_| pool.active() == 0);
    let healthy = turn(&mut app, "Read the note once more.", read(), "Now it opened.");
    assert!(healthy[0].contains("the note says hello"), "{}", healthy[0]);
}

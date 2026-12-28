//! The files a chat of the npm server leaves here: its journal in this server's format, and main's
//! own beside it. rust-only: main has one format, so nothing there replaces a journal.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_json::Value;
use aiden_server::daemon_turns::{DaemonChats, atomic_json};

use super::super::support::{
    BeginTurnOpts, DaemonFixture, assert_session_released, begin_turn, call_tool, reply, reply_at_context,
};
use super::{conversation, field, fixture_file, fixture_json, go_on, profile_with};

const KEPT: &str = ".npm-backup";
const STAGED: &str = ".npm-converting";

fn beside(path: &Path, suffix: &str) -> PathBuf {
    PathBuf::from(format!("{}{suffix}", path.display()))
}

fn rows(text: &str) -> Vec<Value> {
    text.lines().map(|line| aiden_json::parse(line).unwrap()).collect()
}

/// The entries of a journal of this server, each by its id.
fn entries(path: &Path) -> Vec<(String, Value)> {
    let rows = rows(&std::fs::read_to_string(path).unwrap());
    let writes = rows.into_iter().flat_map(|row| match row {
        Value::Array(writes) => writes,
        row => vec![row],
    });
    let entries = writes.filter(|write| field(write, "kind") == "entry");
    entries.map(|entry| (field(&entry, "id").to_owned(), entry)).collect()
}

/// Every file of the profile's journals but a lock, by its name after the journal's own.
fn left(f: &DaemonFixture, chat: &str) -> BTreeMap<String, Vec<u8>> {
    let path = f.daemon.session_path(chat);
    let name = path.file_name().unwrap().to_str().unwrap().to_owned();
    let files = std::fs::read_dir(path.parent().unwrap()).unwrap();
    let named = files.filter_map(|file| {
        let file = file.unwrap();
        let rest = file.file_name().to_str()?.strip_prefix(&name)?.to_owned();
        (!rest.contains(".lock") && file.path().is_file()).then(|| (rest, std::fs::read(file.path()).unwrap()))
    });
    named.collect()
}

/// The error the person reads when the chat cannot go on; no request was made.
async fn refusal(f: &DaemonFixture, chat: &str) -> String {
    let opts = BeginTurnOpts { stream_id: Some("stream-refused".to_owned()), create: false, ..Default::default() };
    let turn = begin_turn(&f.daemon, &f.workspace, &f.provider_id, chat, opts).await.unwrap();
    f.daemon.wait_for_chat_idle(chat).await;
    assert_session_released(&f.daemon, chat);
    assert_eq!(f.server.request_count(), 0);
    let errors = turn.owner.of("chat:error");
    assert_eq!(errors.len(), 1);
    aiden_json::to_string(&errors[0])
}

/// An entry keeps its id, its parent and its time, so a fork, a label or a usage record that names
/// one still finds it. The session keeps its id too, which a provider's prompt cache goes by.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_converted_journal_keeps_every_entry_and_the_file_it_came_from() {
    for chat in ["tools", "compacted-twice", "branched", "forked", "version-2"] {
        let f = profile_with(chat).await;
        let original = fixture_file(&format!("{chat}.jsonl"));
        go_on(&f, chat, "And now?", "stream-1").await;
        let path = f.daemon.session_path(chat);
        let files = left(&f, chat);
        assert_eq!(files.keys().map(String::as_str).collect::<Vec<_>>(), ["", KEPT], "{chat}");
        assert_eq!(files[KEPT], original.as_bytes(), "{chat}");
        for name in ["", KEPT] {
            let mode = std::fs::metadata(beside(&path, name)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{chat}{name}");
        }

        let (old, new) = (rows(&original), entries(&path));
        let header = rows(&std::fs::read_to_string(&path).unwrap()).remove(0);
        for key in ["id", "cwd"] {
            assert_eq!(field(&header, key), field(&old[0], key), "{chat} {key}");
        }
        for (entry, (id, kept)) in old[1..].iter().zip(&new) {
            assert_eq!(id, field(entry, "id"), "{chat}");
            assert_eq!(field(kept, "parentId"), field(entry, "parentId"), "{chat} {id}");
            let time = aiden_approvals::js_date::parse_js_date(field(entry, "timestamp")).unwrap();
            assert_eq!(kept.get("timestamp").and_then(Value::as_f64), Some(time as f64), "{chat} {id}");
        }
        assert!(new.len() > old.len(), "{chat}: the new turn follows");
        assert_eq!(field(&new[old.len() - 1].1, "parentId"), field(old.last().unwrap(), "id"), "{chat}");

        // The next turn finds a journal of this server.
        let before = std::fs::read(&path).unwrap();
        go_on(&f, chat, "And then?", "stream-2").await;
        assert!(std::fs::read(&path).unwrap().starts_with(&before), "{chat}: written again");
        assert_eq!(left(&f, chat).len(), 2, "{chat}");
        f.daemon.stop().await;
    }
}

/// What the model never sees stays readable: the name, the label, the usage of a cache refresh, an
/// edit of an old reply and the branch that was left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_only_main_reads_is_kept_as_it_was() {
    let f = profile_with("branched").await;
    go_on(&f, "branched", "And now?", "stream-1").await;
    let old = rows(&fixture_file("branched.jsonl"));
    let new = entries(&f.daemon.session_path("branched"));
    for kind in ["context_edit", "usage", "label", "session_info", "thinking_level_change", "model_change"] {
        let was = old.iter().find(|entry| field(entry, "type") == kind).unwrap();
        let (_, now) = new.iter().find(|(id, _)| id == field(was, "id")).unwrap();
        assert_eq!(field(now, "customType"), format!("aiden.pi-legacy.{kind}"));
        assert_eq!(now.get("data"), Some(was), "{kind}");
    }
    let journal = std::fs::read_to_string(f.daemon.session_path("branched")).unwrap();
    assert!(journal.contains(r#""namespace":"pi.session.name""#), "the chat's name");
    assert!(journal.contains("Left behind too."), "the branch that was left");
    f.daemon.stop().await;
}

/// Each state a crash between two steps of a conversion leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversion_that_was_interrupted_is_finished_by_the_next_turn() {
    let next = fixture_json("tools.next.json");
    let original = fixture_file("tools.jsonl");
    for (state, files) in [
        ("a half-written new journal", vec![(STAGED, "{\"v\":4,\"kind\":\"hea")]),
        ("a new journal of older content", vec![(STAGED, "{\"v\":4}\n")]),
        ("a copy that never got its name", vec![(".npm-backup-copying", "{\"type\":")]),
        ("the old file kept, not replaced", vec![(STAGED, "{\"v\":4}\n"), (KEPT, original.as_str())]),
    ] {
        let f = profile_with("tools").await;
        let path = f.daemon.session_path("tools");
        for (suffix, text) in files {
            std::fs::write(beside(&path, suffix), text).unwrap();
        }
        go_on(&f, "tools", field(&next, "text"), "stream-next").await;
        let sent = f.server.request_bodies();
        assert_eq!(sent.len(), 1, "{state}");
        let (sent, expected) = (sent[0].get("messages").unwrap(), next.get("messages").unwrap());
        assert_eq!(conversation(sent), conversation(expected), "{state}");
        let files = left(&f, "tools");
        assert_eq!(files[KEPT], original.as_bytes(), "{state}");
        assert!(!files.contains_key(STAGED) && !files.contains_key(".npm-backup-2"), "{state}: {:?}", files.keys());
        f.daemon.stop().await;
    }
}

/// The person went back to the npm server for a while: its new file does not replace the first one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_journal_of_the_npm_server_is_kept_beside_the_first() {
    let f = profile_with("tools").await;
    go_on(&f, "tools", "And now?", "stream-1").await;
    let path = f.daemon.session_path("tools");
    std::fs::write(&path, fixture_file("compacted.jsonl")).unwrap();
    go_on(&f, "tools", "And then?", "stream-2").await;
    let files = left(&f, "tools");
    assert_eq!(files[KEPT], fixture_file("tools.jsonl").as_bytes());
    assert_eq!(files[".npm-backup-2"], fixture_file("compacted.jsonl").as_bytes());
    assert_eq!(f.server.request_count(), 2);
    f.daemon.stop().await;
}

/// Runs the loop `docs/electron-cutover.md` gives for going back to the npm server, for this profile.
fn go_back(f: &DaemonFixture) {
    let guide = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/electron-cutover.md");
    let guide = std::fs::read_to_string(guide).unwrap();
    let section = guide.split("**Going back to the npm server").nth(1).unwrap();
    let commands = section.split("```sh\n").nth(1).and_then(|rest| rest.split("```").next()).unwrap();
    let (home, journals) = (tempfile::tempdir().unwrap(), f.daemon.session_path("tools"));
    let agent = home.path().join(".aiden/agent");
    std::fs::create_dir_all(&agent).unwrap();
    std::os::unix::fs::symlink(journals.parent().unwrap().parent().unwrap(), agent.join("daemon-chats")).unwrap();
    let ran = Command::new("sh").args(["-e", "-c", commands]).env("HOME", home.path()).output_locked().unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
}

/// The guide's loop puts back what the npm server wrote last. A chat that is there already is left
/// alone, so running the loop again does not bring back an older session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn going_back_to_the_npm_server_twice_keeps_what_it_wrote_last() {
    let f = profile_with("tools").await;
    let path = f.daemon.session_path("tools");
    go_on(&f, "tools", "And now?", "stream-1").await;
    // The second stay on the npm server, after a return that left the first backup in its place.
    let newest = fixture_file("compacted.jsonl");
    std::fs::write(&path, &newest).unwrap();
    go_on(&f, "tools", "And then?", "stream-2").await;
    let here = std::fs::read(&path).unwrap();

    go_back(&f);
    let files = left(&f, "tools");
    assert_eq!(files.keys().map(String::as_str).collect::<Vec<_>>(), ["", KEPT, ".rust"]);
    assert_eq!(files[""], newest.as_bytes());
    assert_eq!(files[".rust"], here);

    // The npm server goes on with it, and the person runs the loop again.
    std::fs::write(&path, newest + "{\"type\":\"label\"}\n").unwrap();
    let files = left(&f, "tools");
    go_back(&f);
    assert_eq!(left(&f, "tools"), files);

    // A chat the npm server deleted since does not come back.
    std::fs::remove_file(&path).unwrap();
    let files = left(&f, "tools");
    go_back(&f);
    assert_eq!(left(&f, "tools"), files);
    f.daemon.stop().await;
}

/// A journal that lost something the model saw is not continued without it, and nothing touches it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_damaged_journal_is_left_alone_and_the_chat_says_so() {
    let whole = fixture_file("tools.jsonl");
    let lines: Vec<&str> = whole.lines().collect();
    let without = |at: usize| {
        let mut lines = lines.clone();
        lines.remove(at);
        lines.join("\n") + "\n"
    };
    let half = {
        let cut = &lines[5][..lines[5].len() / 2];
        let mut lines = lines.clone();
        lines[5] = cut;
        lines.join("\n") + "\n"
    };
    let compacted = fixture_file("compacted.jsonl");
    let summary = rows(&compacted).into_iter().find(|row| field(row, "type") == "compaction").unwrap();
    let kept = format!("\"id\":\"{}\"", field(&summary, "firstKeptEntryId"));
    let without_kept: Vec<&str> = compacted.lines().filter(|line| !line.contains(&kept)).collect();
    let id = format!("\"id\":\"{}\",", field(&rows(&whole)[4], "id"));
    // The first entry follows itself or a later one, with a summary after it and without.
    let looped = |journal: &str, parent: usize| {
        let parent = format!("\"parentId\":\"{}\"", field(&rows(journal)[parent], "id"));
        journal.replacen("\"parentId\":null", &parent, 1)
    };
    // The entries of version 1 name no parent, so nothing but the line itself shows this loss.
    let first_version = fixture_file("version-1.jsonl");
    let cut_line = |at: usize| {
        let lines = first_version.lines().enumerate();
        let lines = lines.map(|(index, line)| if index == at { &line[..line.len() / 2] } else { line });
        lines.collect::<Vec<_>>().join("\n") + "\n"
    };
    for (damage, text, says) in [
        ("a line is missing", without(5), "is damaged"),
        ("a line is cut", half, "is damaged"),
        ("the first entry follows itself", looped(&whole, 1), "form a loop"),
        ("the first entry follows a later one", looped(&whole, 4), "form a loop"),
        ("a summarized entry follows itself", looped(&compacted, 1), "form a loop"),
        ("a summarized entry follows the last one", looped(&compacted, compacted.lines().count() - 1), "form a loop"),
        ("a line of version 1 is cut", cut_line(5), "line 6 cannot be read"),
        ("two lines of version 1 are cut", cut_line(5).replacen("{\"type\":\"compaction\"", "{\"type", 1), "line 6"),
        ("what a summary kept is missing", without_kept.join("\n") + "\n", "is damaged"),
        ("an entry has no id", whole.replacen(&id, "", 1), "is damaged"),
        (
            "a message has no role this can read",
            whole.replacen("\"role\":\"user\",\"content\":[", "\"role\":\"user\",\"content\":7,\"x\":[", 1),
            "is damaged",
        ),
        ("a newer version wrote it", whole.replacen("\"version\":3", "\"version\":4", 1), "newer version of Aiden"),
        ("it is no session", "Buy seeds.\n".to_owned(), "header"),
    ] {
        let f = profile_with("tools").await;
        let path = f.daemon.session_path("tools");
        std::fs::write(&path, &text).unwrap();
        let said = refusal(&f, "tools").await;
        assert!(said.contains(says), "{damage}: {said}");
        let files = left(&f, "tools");
        assert_eq!(files.keys().map(String::as_str).collect::<Vec<_>>(), [""], "{damage}");
        assert_eq!(files[""], text.as_bytes(), "{damage}");
        f.daemon.stop().await;
    }

    // What is not a file of its own is not followed.
    let f = profile_with("tools").await;
    let (path, elsewhere) = (f.daemon.session_path("tools"), f.dir.join("elsewhere.jsonl"));
    std::fs::rename(&path, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
    assert!(refusal(&f, "tools").await.contains("not a regular file"));
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), whole);
    f.daemon.stop().await;
}

/// What main's reader passes over is passed over here: a last line that was cut by a crash, half a
/// character in a tool's output, and a file nobody wrote to yet.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_torn_end_and_an_empty_file_do_not_stop_a_chat() {
    let f = profile_with("tools").await;
    let path = f.daemon.session_path("tools");
    let torn = fixture_file("tools.jsonl").replacen("On Mondays.", "On Mondays.\\ud83d", 1) + "{\"type\":\"mess";
    std::fs::write(&path, &torn).unwrap();
    go_on(&f, "tools", "And now?", "stream-1").await;
    let sent = conversation(f.server.request_bodies()[0].get("messages").unwrap());
    assert_eq!(sent.len(), fixture_json("tools.next.json").get("messages").and_then(Value::as_array).unwrap().len());
    assert!(sent.iter().any(|message| field(message, "content").starts_with("On Mondays.")));
    assert_eq!(left(&f, "tools")[KEPT], torn.as_bytes());

    let old = profile_with("version-1").await;
    let next = fixture_json("version-1.next.json");
    let torn = fixture_file("version-1.jsonl") + "{\"type\":\"mess\n\n";
    std::fs::write(old.daemon.session_path("version-1"), torn).unwrap();
    go_on(&old, "version-1", field(&next, "text"), "stream-1").await;
    let sent = conversation(old.server.request_bodies()[0].get("messages").unwrap());
    assert_eq!(sent, conversation(next.get("messages").unwrap()));
    old.daemon.stop().await;

    std::fs::remove_file(beside(&path, KEPT)).unwrap();
    std::fs::write(&path, "").unwrap();
    go_on(&f, "tools", "Start again.", "stream-2").await;
    assert_eq!(f.server.request_count(), 2);
    assert_eq!(left(&f, "tools").len(), 1, "an empty file is not kept");
    f.daemon.stop().await;
}

/// A deleted chat leaves nothing, not even the file main wrote; also when a crash cut the deletion.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deleted_chat_takes_the_old_files_with_it() {
    let f = profile_with("tools").await;
    go_on(&f, "tools", "And now?", "stream-1").await;
    let path = f.daemon.session_path("tools");
    let neighbour = path.with_file_name(format!("{}.jsonl{KEPT}", "0".repeat(64)));
    std::fs::write(&neighbour, "another chat's").unwrap();
    std::fs::write(beside(&path, ".npm-backup-2"), "a later one").unwrap();
    std::fs::write(beside(&path, STAGED), "half").unwrap();
    std::fs::write(beside(&path, ".rust"), "set aside to go back").unwrap();
    f.daemon.record_chat_deletion_tombstone("tools").unwrap();
    f.daemon.stop().await;

    let after = DaemonChats::new(&f.dir);
    after.recover_chat_deletions().await.unwrap();
    assert!(left(&f, "tools").is_empty(), "{:?}", left(&f, "tools").keys());
    assert!(after.chat_store.get("tools").unwrap().is_none());
    assert!(neighbour.exists());
    after.stop().await;
}

/// The converted session is a session like any other: tools run in it and a restart reads it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_converted_chat_goes_on_through_tools_and_a_restart() {
    let f = profile_with("compacted").await;
    std::fs::write(f.dir.join("beans.txt"), "Beans go in bed three.\n").unwrap();
    f.server.push_step(call_tool("read_file", aiden_json::json!({ "path": "beans.txt" })));
    f.server.push_step(reply("Bed three."));
    go_on(&f, "compacted", "Where do the beans go?", "stream-1").await;
    f.daemon.stop().await;
    let restarted = DaemonFixture { daemon: DaemonChats::new(&f.dir), ..f };
    restarted.server.push_step(reply("Yes."));
    go_on(&restarted, "compacted", "Sure?", "stream-2").await;
    let sent = conversation(restarted.server.request_bodies().last().unwrap().get("messages").unwrap());
    let said = aiden_json::to_string(&Value::Array(sent));
    for part in ["Plan the beds.", "Tomatoes in bed two.", "Beans go in bed three.", "Bed three.", "Sure?"] {
        assert!(said.contains(part), "{part}: {said}");
    }
    restarted.daemon.stop().await;
}

/// main's prompt told the model a fact the person has forgotten since. The prompt is not sent again,
/// but what it told stays known, so a summary made here does not bring the fact back. An earlier
/// summary keeps the prompt of its time for this.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fact_mains_prompt_told_stays_out_of_a_summary_made_here() {
    for (chat, holder) in [("tools", "\"role\":\"system\""), ("compacted", "\"systemMessage\":")] {
        let f = profile_with(chat).await;
        let settings = aiden_json::json!({ "compaction": { "keepRecentTokens": 1 } });
        atomic_json(&f.dir.join("settings.json"), &settings).unwrap();
        let told = |line: &str| {
            let place = "\"preamble\":\"";
            match line.find(holder).and_then(|at| Some(at + line[at..].find(place)? + place.len())) {
                Some(at) => format!("{}- [memory:f1] The gate code is 4411.\\n{}\n", &line[..at], &line[at..]),
                None => format!("{line}\n"),
            }
        };
        let journal: String = fixture_file(&format!("{chat}.jsonl")).lines().map(told).collect();
        assert!(journal.contains("4411"), "{chat}");
        std::fs::write(f.daemon.session_path(chat), journal).unwrap();
        let before = usize::from(chat == "compacted");
        f.server.push_step(reply_at_context("Noted.", 31_000));
        f.server.push_step(reply("## Goal\nPlan the beds again.\nThe gate code is 4411."));
        go_on(&f, chat, "And now?", "stream-1").await;
        let summaries = f.daemon.compaction_summaries(chat);
        assert_eq!(summaries.len(), before + 1, "{chat}: {summaries:?}");
        let made = summaries.last().unwrap();
        assert!(made.contains("Plan the beds again.") && !made.contains("4411"), "{chat}: {made}");
        f.daemon.stop().await;
    }
}

/// Pi's next summary names the files of an earlier one, but not of one main's own hook made
/// (`extractFileOperations`, `!prevCompaction.fromHook`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_summary_takes_over_the_files_of_an_old_one_only_as_main_does() {
    for by_hook in [true, false] {
        let f = profile_with("compacted").await;
        let settings = aiden_json::json!({ "compaction": { "keepRecentTokens": 1 } });
        atomic_json(&f.dir.join("settings.json"), &settings).unwrap();
        let journal = fixture_file("compacted.jsonl");
        let listed = journal.replacen("\"readFiles\":[]", "\"readFiles\":[\"seeds.txt\"]", 1);
        assert_ne!(listed, journal);
        let listed = listed.replacen("\"fromHook\":true", &format!("\"fromHook\":{by_hook}"), 1);
        std::fs::write(f.daemon.session_path("compacted"), listed).unwrap();
        f.server.push_step(reply_at_context("Noted.", 31_000));
        f.server.push_step(reply("## Goal\nPlan the beds again."));
        go_on(&f, "compacted", "And now?", "stream-1").await;
        let summaries = f.daemon.compaction_summaries("compacted");
        assert_eq!(summaries.len(), 2, "{summaries:?}");
        assert_eq!(summaries[1].contains("seeds.txt"), !by_hook, "{}", summaries[1]);
        let kept = entries(&f.daemon.session_path("compacted"));
        let kept: Vec<_> = kept.iter().filter(|(_, entry)| field(entry, "type") == "compaction").collect();
        assert_eq!(kept[0].1.get("fromHook"), Some(&Value::from(by_hook)));
        f.daemon.stop().await;
    }
}

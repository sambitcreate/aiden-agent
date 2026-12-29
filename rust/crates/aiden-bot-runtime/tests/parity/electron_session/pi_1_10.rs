//! Sessions of Electron's Pi 1.10: `pi.live` in version 4 and open `pi.tool` tasks in version 5.

use super::*;

/// A compacted conversation, killed while a safe tool waited for the unsafe one it had called.
const LONG: &str = include_str!("../../fixtures/electron-session-pi110-long.sql");

const REVISIONS: &str =
    "SELECT document_id || ':' || seq || ':' || version || content FROM document_revisions ORDER BY 1";

/// A turn whose request failed and waits to be sent again, with a summary that waits the same way.
fn waiting_to_retry(version: u8, retry: &str) -> String {
    format!(
        r#"UPDATE document_revisions SET version = {version} WHERE document_id = 2;
        DELETE FROM document_revisions WHERE document_id = 2 AND kind = 'delta';
        UPDATE document_revisions SET content = '{{"run":{{"taskId":16,"inputs":[15],"turns":0,"first":14}},"generation":{{"attempt":2,"retry":{retry}}},"compactions":[{{"taskId":18,"trigger":"threshold","blocking":false,"attempt":2,"retry":{retry}}}]}}' WHERE document_id = 2;
        DELETE FROM entries WHERE id = 17;
        UPDATE tasks SET status = 'waiting', record = json_set(record, '$.state', json('{{"status":"waiting","checkpoint":{{"phase":"retry","attempt":2,"until":4102444800000}},"on":[],"until":4102444800000}}')) WHERE id = 16;
        UPDATE tasks SET status = 'waiting', kind = 'pi.compaction', record = json_remove(json_set(record, '$.kind', 'pi.compaction', '$.version', 1, '$.input', json('{{"reason":"threshold"}}'), '$.state', json('{{"status":"waiting","checkpoint":{{"phase":"retry","attempt":2}},"on":[],"until":4102444800000}}')), '$.owner') WHERE id = 18;"#
    )
}

/// rust-only: opening a Bot the newer Electron app used shows its whole chat and rewrites nothing
#[test]
fn a_session_of_pi_1_10_opens_in_place() {
    for (session, said) in
        [(ELECTRON_PI_1_10, vec!["hello", "second"]), (LONG, vec!["hello", "second", "third", "fourth"])]
    {
        let folder = tempfile::tempdir().unwrap();
        let path = killed_session(session, folder.path(), "");
        let before = (records(&path, "entries"), records(&path, "submissions"), strings(&path, REVISIONS));
        let storage = SqliteDurableStorage::open_file(&path).unwrap();
        let mut entries = storage.all_entries("root").unwrap();
        entries.reverse();
        let shown: Vec<_> = project_bot_transcript(&entries)
            .into_iter()
            .filter_map(|entry| match entry {
                BotTranscriptEntry::User { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(shown, said);
        assert_eq!(storage.submission_by_request("root", "desk-1").unwrap().unwrap().status, "done");
        drop(storage);
        assert!((records(&path, "entries"), records(&path, "submissions"), strings(&path, REVISIONS)) == before);
        assert_sound(&path);
    }
}

/// rust-only: after a summary Pi's new system prompt leaves out the older one the summary kept, and a call made
/// from inside a tool is not made a second time
#[tokio::test]
async fn a_compacted_chat_goes_on_from_its_newest_system_prompt() {
    let folder = tempfile::tempdir().unwrap();
    let path = killed_session(LONG, folder.path(), "");
    let sent = Arc::new(AtomicUsize::new(0));
    let runs = Arc::clone(&sent);
    let registry = mail_registry(&sent, ToolReplay::Unsafe);
    let mut ask = registry.tool("send_mail").unwrap();
    ask.name = "ask_mailbox".to_owned();
    ask.replay = ToolReplay::Safe;
    ask.execute = Arc::new(move |_, _, _| {
        runs.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(ToolExecutionResult::default()) })
    });
    registry.install(DurableExtension { name: "ask".to_owned(), tools: vec![ask] });
    let models = FauxModels::new(vec![faux_text("I stopped there"), faux_text("Fifth.")]);
    let (harness, root) = open_with(&path, Arc::<FauxModels>::clone(&models), registry);
    assert_eq!(root.resume(26).await.unwrap().unwrap().wait().await.unwrap().status, "done");
    let fifth = root.submit(SubmitInput::input("fifth")).await.unwrap();
    assert_eq!(fifth.wait().await.unwrap().status, "done");
    harness.close().await.unwrap();

    assert_eq!(sent.load(Ordering::SeqCst), 0, "the mail may already be sent");
    let asked = format!("{:?}", models.messages.lock().unwrap()[0]);
    assert!(asked.contains("They said hello.") && asked.contains("tired"), "{asked}");
    assert!(!asked.contains("busy"), "{asked}");
    let interrupted = &messages(&path, "toolResult")[0];
    assert_eq!(interrupted["content"][0]["text"], "The tool call was interrupted before it finished.");
    assert_eq!(strings(&path, "SELECT kind FROM tasks WHERE status != 'terminal'"), [""; 0]);
    assert_eq!(strings(&path, LIVE_VERSIONS), ["4"]);
    assert_sound(&path);
}

/// rust-only: a turn that waited to ask again goes on, and a waiting summary keeps its place in the form its file has
#[tokio::test]
async fn a_waiting_retry_goes_on_and_keeps_the_files_version() {
    for (version, retry) in
        [(4, r#"{"from":1,"at":4102444800000,"error":"busy"}"#), (3, r#"{"at":4102444800000,"error":"busy"}"#)]
    {
        let folder = tempfile::tempdir().unwrap();
        let path = killed_session(ELECTRON_PI_1_10, folder.path(), &waiting_to_retry(version, retry));
        let sent = Arc::new(AtomicUsize::new(0));
        let models = FauxModels::new(vec![faux_text("again"), faux_text("first"), faux_text("second")]);
        let (harness, root) = open(&path, models, &sent);
        assert_eq!(root.resume(15).await.unwrap().unwrap().wait().await.unwrap().status, "done", "{version}");
        for id in [20, 21] {
            settled(&root, id).await;
        }
        harness.close().await.unwrap();
        assert_eq!(strings(&path, LIVE_VERSIONS), [version.to_string()]);
        let live = "SELECT content FROM document_revisions WHERE document_id = 2";
        let live: Value = serde_json::from_str(&strings(&path, live)[0]).unwrap();
        let retry: Value = serde_json::from_str(retry).unwrap();
        assert_eq!(live["compactions"][0]["retry"], retry);
        assert_eq!((&live["generation"], &live["run"]), (&Value::Null, &Value::Null));
        assert_sound(&path);
    }
}

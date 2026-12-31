//! `aiden search`, `import` and `export` on the journals Pi and Aiden write, through the shipped
//! binary. The expected values are those of main's `sessions.ts` and `session-import.ts`.

use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::cli_data_safety::Cli;

fn entry(id: &str, parent: Option<&str>, kind: &str, fields: Value) -> Value {
    let mut entry = json!({ "type": kind, "id": id, "parentId": parent, "timestamp": "2026-09-01T10:00:00.000Z" });
    entry.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    entry
}

fn said(id: &str, parent: Option<&str>, role: &str, text: &str, at: i64) -> Value {
    let content = json!([{ "type": "text", "text": text }]);
    let mut message = json!({ "role": role, "content": content, "timestamp": at });
    if role == "assistant" {
        message["provider"] = json!("openai");
        message["model"] = json!("gpt-test");
    }
    entry(id, parent, "message", json!({ "message": message }))
}

/// A journal as Pi writes it: a branch that was left, a compaction, a name, and a torn last line.
fn pi_journal() -> String {
    let header = json!({
        "type": "session", "version": 3, "id": "pi-session", "timestamp": "2026-09-01T09:00:00.000Z", "cwd": "/work",
    });
    let lines = [
        header,
        said("a1", None, "user", "Plan the Garden", 1_000),
        said("a2", Some("a1"), "assistant", "Left behind", 2_000),
        said("a3", Some("a1"), "assistant", "Start with soil", 3_000),
        said("a4", Some("a3"), "user", "Then what?", 4_000),
        entry(
            "a5",
            Some("a4"),
            "compaction",
            json!({
                "summary": "They plan a garden.", "firstKeptEntryId": "a4", "tokensBefore": 10,
            }),
        ),
        said("a6", Some("a5"), "assistant", "Then seeds", 5_000),
        entry("a7", Some("a6"), "session_info", json!({ "name": "Spring beds" })),
    ];
    let mut journal: String = lines.iter().map(|line| format!("{line}\n")).collect();
    journal.push_str("{\"type\":\"mess");
    journal
}

fn write_journal(cli: &Cli, name: &str, journal: &str) -> PathBuf {
    let sessions = cli.agent().join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let path = sessions.join(name);
    fs::write(&path, journal).unwrap();
    path
}

fn texts(messages: &Value) -> Vec<(String, String)> {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    messages.as_array().unwrap().iter().map(|message| (text(&message["role"]), text(&message["content"]))).collect()
}

fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(role, text)| ((*role).to_owned(), (*text).to_owned())).collect()
}

#[test]
fn an_export_holds_the_whole_current_branch_and_leaves_the_journal_alone() {
    let cli = Cli::new();
    let path = write_journal(&cli, "pi.jsonl", &pi_journal());
    let source = path.to_str().unwrap();
    let real = fs::canonicalize(&path).unwrap();
    assert_eq!(cli.json(&["export", source]), json!(format!("{}.aiden-chat.json", real.display())));
    assert_eq!(fs::read_to_string(&path).unwrap(), pi_journal());

    let document = cli.read("agent/sessions/pi.jsonl.aiden-chat.json");
    let chat = &document["chat"];
    // `sessionChat` exports the branch, so what the compaction summarized is in it too.
    let expected = [
        ("user", "Plan the Garden"),
        ("assistant", "Start with soil"),
        ("user", "Then what?"),
        ("assistant", "Then seeds"),
    ];
    assert_eq!(texts(&chat["messages"]), owned(&expected));
    assert_eq!(chat["title"], "Spring beds");
    assert_eq!(chat["createdAt"], 1_788_253_200_000_i64);
    assert_eq!(chat["updatedAt"], 5_000);
    assert_eq!((&chat["providerId"], &chat["model"]), (&json!("openai"), &json!("gpt-test")));

    // An export never replaces a file.
    cli.refused(&["export", source]);
    assert_eq!(cli.read("agent/sessions/pi.jsonl.aiden-chat.json"), document);
}

#[test]
fn an_import_reads_a_pi_journal_and_writes_one_pi_can_read() {
    let cli = Cli::new();
    let source = cli.dir.path().join("pi.jsonl");
    fs::write(&source, pi_journal()).unwrap();
    let imported = cli.json(&["import", source.to_str().unwrap()]);
    assert_eq!(fs::read_to_string(&source).unwrap(), pi_journal());
    assert_eq!(imported["messages"], 3);

    let journal = fs::read_to_string(imported["path"].as_str().unwrap()).unwrap();
    let lines: Vec<Value> = journal.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!((&lines[0]["type"], &lines[0]["version"]), (&json!("session"), &json!(3)));
    assert_eq!(lines[0]["id"], imported["id"]);
    assert!(lines.iter().all(|line| line["timestamp"].is_string() && line["id"].is_string()), "{journal}");
    let parents: Vec<&Value> = lines[1..].iter().map(|line| &line["parentId"]).collect();
    assert_eq!(parents[0], &Value::Null);
    assert_eq!(parents[1..], lines[1..lines.len() - 1].iter().map(|line| &line["id"]).collect::<Vec<_>>());
    // What the model saw: the summary and what came after it.
    assert_eq!(lines[1]["message"]["content"], "Imported conversation summary:\nThey plan a garden.");
    assert_eq!(lines[2]["message"]["content"][0]["text"], "Then what?");
    assert_eq!(lines[3]["message"]["content"][0]["text"], "Then seeds");
    assert_eq!((&lines[4]["type"], &lines[4]["name"]), (&json!("session_info"), &json!("Spring beds")));
    let staged = fs::read_dir(cli.agent().join("import-staging"));
    assert_eq!(staged.map_or(0, Iterator::count), 0);
}

/// A chat with a PDF, as the desktop app exports it, keeps the file: its journal is the desktop's.
#[test]
fn an_import_keeps_the_pdf_of_a_message_and_an_export_has_it_again() {
    use base64::Engine as _;

    let cli = Cli::new();
    let bytes = aiden_testkit::pdf::pdf(&["The plan"]);
    let pdf = json!({
        "id": "a1", "name": "plan.pdf", "mimeType": "application/pdf", "kind": "document", "size": bytes.len(),
        "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
    });
    let message = json!({ "role": "user", "content": "Read this", "createdAt": 1, "attachments": [pdf] });
    let data = message["attachments"][0]["data"].clone();
    let chat = json!({ "schema": "aiden.chat.export", "version": 1, "chat": { "messages": [message] } });
    cli.write("project/chat.json", &chat);
    let imported = cli.json(&["import", cli.project().join("chat.json").to_str().unwrap()]);
    let journal = fs::read_to_string(imported["path"].as_str().unwrap()).unwrap();
    let message = journal.lines().find(|line| line.contains("Read this")).expect("the message");
    let message: Value = serde_json::from_str(message).unwrap();
    let file = json!({ "type": "image", "data": data, "mimeType": "application/pdf" });
    assert_eq!(message["message"]["content"][1], file, "{journal}");
}

/// rust-only (main calls each one `Image`): a session keeps no file names, so an exported PDF is
/// called after its chat, in a way both phone apps take.
#[test]
fn an_exported_pdf_is_called_after_its_chat() {
    use base64::Engine as _;

    let cli = Cli::new();
    let part = |words: &str| {
        let data = base64::engine::general_purpose::STANDARD.encode(aiden_testkit::pdf::pdf(&[words]));
        json!({ "type": "image", "data": data, "mimeType": "application/pdf" })
    };
    let content = json!([{ "type": "text", "text": "Compare" }, part("One"), part("Two")]);
    let journal = |name: Option<&str>| {
        let mut lines = vec![
            json!({ "type": "session", "version": 3, "id": "s1", "timestamp": "2026-12-01T10:00:00.000Z", "cwd": "/tmp" }),
            entry("a1", None, "message", json!({ "message": { "role": "user", "content": content, "timestamp": 1 } })),
        ];
        lines.extend(name.map(|name| entry("a2", Some("a1"), "session_info", json!({ "name": name }))));
        lines.iter().map(|line| format!("{line}\n")).collect::<String>()
    };
    let names = |name: Option<&str>, target: &str| {
        let source = cli.dir.path().join(format!("{target}.jsonl"));
        fs::write(&source, journal(name)).unwrap();
        let target = cli.project().join(target);
        cli.json(&["export", source.to_str().unwrap(), target.to_str().unwrap()]);
        let chat: Value = serde_json::from_str(&fs::read_to_string(target).unwrap()).unwrap();
        let files = chat["chat"]["messages"][0]["attachments"].as_array().unwrap().clone();
        files.iter().map(|file| file["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(names(Some("Rent 2026/27"), "named.aiden-chat.json"), ["Rent 2026 27.pdf", "Rent 2026 27 (2).pdf"]);
    assert_eq!(names(None, "nameless.aiden-chat.json"), ["document.pdf", "document (2).pdf"]);
}

#[test]
fn an_import_refuses_what_it_cannot_carry_over() {
    let cli = Cli::new();
    let message = json!({ "role": "user", "content": "Hi", "createdAt": 1 });
    let chat =
        |message: Value| json!({ "schema": "aiden.chat.export", "version": 1, "chat": { "messages": [message] } });
    let mut unknown_role = pi_journal();
    unknown_role.truncate(unknown_role.rfind("{\"type\":\"mess").unwrap());
    let shell = entry("b1", Some("a7"), "message", json!({ "message": { "role": "bashExecution", "command": "ls" } }));
    unknown_role.push_str(&shell.to_string());
    let cases = [
        (
            json!({ "chat": { "messages": [message] } }).to_string(),
            "Expected .aiden-chat.json or a pi session journal.",
        ),
        (chat(json!({ "role": "system", "content": "", "createdAt": 1 })).to_string(), "Invalid exported message."),
        (chat(json!({ "role": "user", "content": "Hi", "createdAt": -1 })).to_string(), "Invalid exported message."),
        (chat(json!({ "role": "user", "content": "Hi", "createdAt": 1.5 })).to_string(), "Invalid exported message."),
        (json!({ "kind": "header", "v": 4, "id": "broken" }).to_string(), "No valid Aiden Agent v4 journal was found."),
        (unknown_role, "Cannot import the journal message role bashExecution."),
    ];
    let source = cli.dir.path().join("source");
    for (file, expected) in cases {
        fs::write(&source, &file).unwrap();
        let message = cli.refused(&["import", source.to_str().unwrap()]);
        assert!(message.contains(expected), "{file}: {message}");
    }
    let folder = cli.project();
    let message = cli.refused(&["import", folder.to_str().unwrap()]);
    assert!(message.contains("Import requires a regular file of at most 64 MiB."), "{message}");
    assert!(!cli.agent().join("sessions").exists());
}

#[test]
fn a_search_finds_every_word_in_the_title_or_first_message_with_the_last_used_first() {
    let cli = Cli::new();
    let path = write_journal(&cli, "pi.jsonl", &pi_journal());
    write_journal(&cli, "broken.jsonl", "garden spring\n");
    let chat = json!({
        "schema": "aiden.chat.export", "version": 1,
        "chat": { "messages": [{ "role": "user", "content": "A garden in spring", "createdAt": 9_000 }] },
    });
    cli.write("project/chat.json", &chat);
    let source = cli.project().join("chat.json");
    let imported = cli.json(&["import", source.to_str().unwrap()]);

    let found = cli.json(&["search", "GARDEN", "spring"]);
    let ids: Vec<&Value> = found.as_array().unwrap().iter().map(|session| &session["id"]).collect();
    assert_eq!(ids, [&imported["id"], &json!("pi-session")]);
    assert_eq!(found[0].get("title"), None);
    let expected = json!({
        "id": "pi-session", "path": path, "cwd": "/work", "title": "Spring beds",
        "preview": "Plan the Garden", "modified": "1970-01-01T00:00:05.000Z",
    });
    assert_eq!(found[1], expected);

    // Only the title and the first message are searched, and every word must be there.
    assert_eq!(cli.json(&["search", "seeds"]), json!([]));
    assert_eq!(cli.json(&["search", "garden winter"]), json!([]));
    assert!(cli.refused(&["search", " "]).contains("Provide a search query."));
}

/// main's own journals of its server export and import (`sessions.ts`), and so do these once the
/// chat went on here: with what was said, the images and the name.
#[test]
fn a_chat_of_this_server_exports_and_imports_like_one_of_the_npm_server() {
    let cli = Cli::new();
    let pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let picture = json!([
        { "type": "text", "text": "Compare this" },
        { "type": "image", "data": pixel, "mimeType": "image/png" },
    ]);
    let write = |fields: Value| {
        let mut line = json!({ "kind": "value", "op": "set" });
        line.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        line
    };
    let message = |id: &str, parent: Value, seq: i64, message: Value| json!({ "kind": "entry", "type": "message", "id": id, "parentId": parent, "seq": seq, "timestamp": seq * 1_000, "message": message });
    let lines = [
        json!({ "v": 4, "kind": "header", "id": "a-chat", "storageVersion": 1, "createdAt": 1_788_253_200_000_i64, "cwd": "/work" }),
        write(json!({ "seq": 1, "namespace": "aiden", "key": "session-metadata", "value": { "chatId": "chat" } })),
        write(json!({ "seq": 2, "namespace": "pi.session.name", "key": "", "value": "Spring beds" })),
        message("e1", Value::Null, 3, json!({ "role": "user", "content": picture, "timestamp": 3_000 })),
        message(
            "e2",
            json!("e1"),
            4,
            json!({
                "role": "assistant", "content": [{ "type": "text", "text": "Two dots" }], "api": "openai-completions",
                "provider": "openai", "model": "gpt-test", "stopReason": "stop", "timestamp": 4_000,
                "usage": { "input": 1, "output": 1, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 2,
                    "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 } },
            }),
        ),
        write(json!({ "seq": 5, "namespace": "pi.branch.tip", "key": "main", "value": "e2" })),
    ];
    let journal: String = lines.iter().map(|line| format!("{line}\n")).collect();
    let path = write_journal(&cli, "ours.jsonl", &journal);
    cli.json(&["export", path.to_str().unwrap()]);
    assert_eq!(fs::read_to_string(&path).unwrap(), journal);

    let document = cli.read("agent/sessions/ours.jsonl.aiden-chat.json");
    let chat = &document["chat"];
    assert_eq!(texts(&chat["messages"]), owned(&[("user", "Compare this"), ("assistant", "Two dots")]));
    assert_eq!((&chat["title"], &chat["model"]), (&json!("Spring beds"), &json!("gpt-test")));
    assert_eq!(chat["createdAt"], 1_788_253_200_000_i64);
    assert_eq!(chat["messages"][0]["attachments"][0]["data"], pixel);
    let staged = fs::read_dir(cli.agent().join("import-staging"));
    assert_eq!(staged.map_or(0, Iterator::count), 0);

    for source in [path, cli.agent().join("sessions/ours.jsonl.aiden-chat.json")] {
        let imported = cli.json(&["import", source.to_str().unwrap()]);
        assert_eq!(imported["messages"], 2);
        let journal = fs::read_to_string(imported["path"].as_str().unwrap()).unwrap();
        assert!(journal.contains("Compare this") && journal.contains(pixel), "{journal}");
    }
}

//! The profile after a newer Electron (main at 2edd2fadf5) ran on it: `memory-v1.sqlite` with the
//! document index kept through a queue, and `schedule-runs-v1.sqlite` at version 2. The app goes on
//! with both, and Electron can take them back.

use std::path::Path;

use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options, START_MS};
use aiden_feature_scheduled::ScheduledViewHost as _;
use aiden_json::json;
use rusqlite::Connection;

use crate::scheduled_storage_mcp::{recorded_runs, run_field, save_scheduled_task};

const ELECTRON_MEMORY: &str = include_str!("../../../../../crates/aiden-memory/tests/electron-memory-schema.sql");

fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |row| row.get(0)).expect("count")
}

fn write_chat(user_data: &Path, id: &str) {
    let dir = user_data.join("chats");
    std::fs::create_dir_all(&dir).expect("the chats folder");
    let chat = json!({
        "id": id, "workspaceId": E2E_WORKSPACE_ID, "title": id, "createdAt": START_MS, "updatedAt": START_MS,
        "messages": [
            { "id": format!("{id}-u"), "role": "user", "content": "Hello", "createdAt": START_MS, "timestamp": START_MS },
        ]
    });
    std::fs::write(dir.join(format!("{id}.json")), aiden_json::to_string(&chat)).expect("write the chat");
}

/// A long chat Electron stored and had not indexed yet when it quit.
fn electron_quits_early(config_dir: &Path, chat_id: &str) {
    let folder = config_dir.join("memory");
    std::fs::create_dir_all(&folder).expect("the memory folder");
    let db = Connection::open(folder.join(aiden_memory::MEMORY_DATABASE_FILENAME)).expect("open the memory");
    db.execute_batch("PRAGMA journal_mode = WAL;").expect("WAL");
    db.execute_batch(ELECTRON_MEMORY).expect("Electron's schema");
    for index in 0..400 {
        db.execute(
            "INSERT INTO memory_documents VALUES (?1, 'workspace', 'electron-scope', 'transcript', ?2, ?3, ?1, 1)",
            [format!("{chat_id}-{index}"), format!("Release note {index}"), chat_id.to_owned()],
        )
        .expect("Electron's document");
    }
    assert_eq!(count(&db, "SELECT count(*) FROM memory_documents_fts_queue"), 400);
}

#[test]
fn a_chat_electron_was_still_indexing_can_be_deleted_and_new_replies_are_indexed() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Shared databases"));
    app.finish_lm_studio_onboarding();
    app.h.update(|s, _| {
        s.services.settings.set(&json!({ "memoryEnabled": true })).expect("memory setting");
    });
    let mut app = app.relaunch_with(|profile| {
        write_chat(&profile.paths.user_data, "electron-long");
        electron_quits_early(&profile.paths.config_dir, "electron-long");
    });
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.wait_until("the chat from Electron", |a| a.state().sidebar.chats.iter().any(|c| c.id == "electron-long"));

    let file = app.paths().config_dir.join("memory").join(aiden_memory::MEMORY_DATABASE_FILENAME);
    let db = Connection::open(file).expect("open the memory");
    db.busy_timeout(std::time::Duration::from_secs(5)).expect("busy timeout");

    let mut deleted = Ok(());
    app.h.update(|s, _| deleted = aiden_shell::host::SidebarHost::delete_chat(s, "electron-long"));
    deleted.expect("the chat can be deleted");
    app.wait_until("the chat and its text to be gone", |a| {
        a.state().services.chats.get("electron-long").is_ok_and(|chat| chat.is_none())
            && count(&db, "SELECT count(*) FROM memory_documents WHERE source_chat_id = 'electron-long'") == 0
            && count(&db, "SELECT count(*) FROM memory_documents_fts_queue") == 0
    });

    app.send("Which release comes next?");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.wait_until("the new chat in the index", |_| {
        count(&db, "SELECT count(*) FROM memory_documents_fts WHERE memory_documents_fts MATCH 'release'") > 0
    });

    // Electron opens the file again: nothing waits, and the index matches the documents.
    drop(app);
    db.execute_batch(ELECTRON_MEMORY).expect("Electron opens the file");
    assert_eq!(count(&db, "SELECT count(*) FROM memory_documents_fts_queue"), 0);
    db.execute("INSERT INTO memory_documents_fts(memory_documents_fts, rank) VALUES ('integrity-check', 1)", [])
        .expect("the index is sound");
}

#[test]
fn a_run_history_electron_raised_to_version_2_goes_on() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    let (task_id, _) = save_scheduled_task(&mut app, "Morning summary", "Scheduled e2e: a shared history.");
    let run_now = |app: &mut AppHarness, runs: usize| {
        let id = task_id.clone();
        app.h.update(|s, _| s.scheduled_run_now(id));
        app.wait_until("the run to be recorded", |a| {
            let recorded = recorded_runs(a, &task_id);
            recorded.len() == runs && recorded.iter().all(|run| run_field(run, "result") == Some("success"))
        });
    };
    run_now(&mut app, 1);

    let mut app = app.relaunch_with(|profile| {
        let file = profile.paths.user_data.join(aiden_schedule::run_ledger::SCHEDULE_RUNS_DB_FILE);
        let db = Connection::open(file).expect("open the run history");
        // main/services/sqlite-migrations/schedule-runs/0002_finished_at_index.ts
        db.execute_batch(
            "CREATE INDEX idx_schedule_runs_finished_result
               ON schedule_runs (finished_at ASC, result, task_id ASC, run_id ASC);
             PRAGMA user_version = 2;",
        )
        .expect("Electron's migration");
    });
    run_now(&mut app, 2);
    let db = Connection::open(app.paths().user_data.join(aiden_schedule::run_ledger::SCHEDULE_RUNS_DB_FILE));
    assert_eq!(count(&db.expect("open the run history"), "SELECT user_version FROM pragma_user_version"), 2);
}

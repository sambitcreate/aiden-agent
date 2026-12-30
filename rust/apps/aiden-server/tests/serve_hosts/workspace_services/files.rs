//! `AidenRemoteFileService` as `aiden serve` wires it.

use aiden_json::{Value, json};
use aiden_remote_proto::Capability;

use super::{Phone, Project, Serving, refused, route, text};
use crate::support::{HOST_ANALYTICS_LOCK, WORKSPACE_ID};

/// The file links a phone was given, by name.
async fn link(serving: &Serving, phone: &Phone, name: &str) -> Option<String> {
    let listed = serving.get(phone, &route("files")).await;
    let entries = listed.get("entries").and_then(Value::as_array).unwrap();
    let entry = entries.iter().find(|entry| text(entry, &["displayPath"]) == name)?;
    Some(text(entry, &["id"]).to_owned())
}

async fn save(serving: &Serving, phone: &Phone, id: &str, content: &str, version: &str) -> (u16, Value) {
    let body = json!({ "content": content, "expectedVersion": version });
    serving.send(phone, "PUT", &route(&format!("files/{id}")), &[], Some(&body)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_lists_reads_and_saves_the_projects_files() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    std::fs::create_dir(project.folder().join("src")).unwrap();
    std::fs::write(project.folder().join("src/main.rs"), "fn main() {}\n").unwrap();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;

    let id = link(&serving, &phone, "notes.md").await.expect("notes.md is listed");
    assert!(link(&serving, &phone, "src/main.rs").await.is_some());
    // An updated phone opens a file linked in a chat by its path, and saves it with the id it got. The
    // server's revision tells it that it may ask.
    let server = serving.get(&phone, "/health?detail=host").await;
    assert_eq!(server.get("contractRevision"), Some(&json!(77)), "{}", aiden_json::to_string(&server));
    let linked = serving.get(&phone, &route("files/by-path?path=src%2Fmain.rs")).await;
    assert_eq!((text(&linked, &["displayPath"]), text(&linked, &["content"])), ("src/main.rs", "fn main() {}\n"));
    let (status, saved) =
        save(&serving, &phone, text(&linked, &["id"]), "fn main() { run() }\n", text(&linked, &["version"])).await;
    assert_eq!(status, 200, "{}", aiden_json::to_string(&saved));
    assert_eq!(std::fs::read_to_string(project.folder().join("src/main.rs")).unwrap(), "fn main() { run() }\n");
    let document = serving.get(&phone, &route(&format!("files/{id}"))).await;
    assert_eq!(text(&document, &["content"]), "first\n");
    let version = text(&document, &["version"]).to_owned();
    let (status, saved) = save(&serving, &phone, &id, "from the phone\n", &version).await;
    assert_eq!(status, 200, "{}", aiden_json::to_string(&saved));
    assert_eq!(std::fs::read_to_string(project.folder().join("notes.md")).unwrap(), "from the phone\n");

    // A save over a version the phone never saw changes nothing.
    std::fs::write(project.folder().join("notes.md"), "from the computer\n").unwrap();
    let (status, _) = save(&serving, &phone, &id, "lost update\n", &version).await;
    assert_eq!(status, 409);
    assert_eq!(std::fs::read_to_string(project.folder().join("notes.md")).unwrap(), "from the computer\n");
    serving.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_reaches_nothing_outside_the_project_and_no_protected_file() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let outside = project.serve.root.path().join("private.txt");
    std::fs::write(&outside, "private\n").unwrap();
    std::os::unix::fs::symlink(&outside, project.folder().join("way-out.txt")).unwrap();
    std::os::unix::fs::symlink(project.serve.root.path(), project.folder().join("folder-out")).unwrap();
    std::fs::create_dir_all(project.folder().join(".aiden")).unwrap();
    std::fs::write(project.folder().join(".aiden/hooks.json"), "{}\n").unwrap();
    std::fs::write(project.folder().join("swapped.txt"), "inside\n").unwrap();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;

    // A link that leaves the project is not offered, and neither is anything behind one.
    for name in ["way-out.txt", "folder-out", "folder-out/private.txt"] {
        assert_eq!(link(&serving, &phone, name).await, None, "{name}");
        let by_path = route(&format!("files/by-path?path={name}"));
        let (status, answer) = serving.send(&phone, "GET", &by_path, &[], None).await;
        assert_eq!((status, text(&answer, &["error", "code"])), (409, "workspace_unavailable"), "{name}");
    }
    // A file that becomes a link after it was listed.
    let id = link(&serving, &phone, "swapped.txt").await.unwrap();
    let version = text(&serving.get(&phone, &route(&format!("files/{id}"))).await, &["version"]).to_owned();
    std::fs::remove_file(project.folder().join("swapped.txt")).unwrap();
    std::os::unix::fs::symlink(&outside, project.folder().join("swapped.txt")).unwrap();
    let (status, body) = serving.send(&phone, "GET", &route(&format!("files/{id}")), &[], None).await;
    assert!((400..500).contains(&status), "{status} {}", aiden_json::to_string(&body));
    let (status, _) = save(&serving, &phone, &id, "overwritten\n", &version).await;
    assert!((400..500).contains(&status), "{status}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "private\n");

    // What runs on the computer is only changed there.
    let id = link(&serving, &phone, ".aiden/hooks.json").await.expect("hooks.json is listed");
    let document = serving.get(&phone, &route(&format!("files/{id}"))).await;
    refused(save(&serving, &phone, &id, "[]\n", text(&document, &["version"])).await, 403, "capability_denied");
    assert_eq!(std::fs::read_to_string(project.folder().join(".aiden/hooks.json")).unwrap(), "{}\n");
    let climbing = serving.send(&phone, "GET", &route("files/..%2F..%2Fprivate.txt"), &[], None).await;
    refused(climbing, 400, "invalid_request");
    serving.host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_link_works_only_for_its_phone_while_that_phone_and_the_folder_are_allowed() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let other = serving.pair("Other", None).await;
    let blind = serving.pair("Blind", Some(vec![Capability::ServerRead, Capability::WorkspaceRead])).await;
    let reader = serving
        .pair("Reader", Some(vec![Capability::ServerRead, Capability::WorkspaceRead, Capability::FilesRead]))
        .await;

    refused(serving.send(&blind, "GET", &route("files"), &[], None).await, 403, "capability_denied");
    let id = link(&serving, &reader, "notes.md").await.unwrap();
    let version = text(&serving.get(&reader, &route(&format!("files/{id}"))).await, &["version"]).to_owned();
    refused(save(&serving, &reader, &id, "x", &version).await, 403, "capability_denied");

    let id = link(&serving, &phone, "notes.md").await.unwrap();
    let file = route(&format!("files/{id}"));
    refused(serving.send(&other, "GET", &file, &[], None).await, 403, "handle_wrong_device");

    // The folder's access is taken away on the computer.
    project.serve.add_workspace(WORKSPACE_ID, "project", project.folder(), "none");
    let (status, _) = serving.send(&phone, "GET", &file, &[], None).await;
    assert_ne!(status, 200);
    let (status, _) = serving.send(&phone, "GET", &route("files"), &[], None).await;
    assert_ne!(status, 200);
    project.serve.add_workspace(WORKSPACE_ID, "project", project.folder(), "ask");

    serving.host.revoke_device(&phone.device_id).await.unwrap();
    refused(serving.send(&phone, "GET", &route("files"), &[], None).await, 403, "credential_revoked");
    serving.host.stop().await;
}

/// One page of the phones' file browser (`tree=1`): the folder `directory`, or the project itself.
#[cfg(target_os = "macos")]
fn page(directory: Option<&str>) -> String {
    let directory = directory.map(|id| format!("&directory={id}")).unwrap_or_default();
    route(&format!("files?tree=1{directory}"))
}

/// The link of `name` in a page.
#[cfg(target_os = "macos")]
fn on_page(page: &Value, name: &str) -> Option<String> {
    let entries = page.get("entries").and_then(Value::as_array).unwrap();
    let entry = entries.iter().find(|entry| text(entry, &["displayPath"]) == name)?;
    Some(text(entry, &["id"]).to_owned())
}

/// `AidenRemoteFileService.children`: a phone opens one folder at a time.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_browses_folder_by_folder_and_edits_what_it_finds() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let project = Project::new();
    let (source, outside) = (project.folder().join("src"), project.serve.root.path().join("elsewhere"));
    std::fs::create_dir_all(source.join("deep")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(source.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(outside.join("main.rs"), "private\n").unwrap();
    // More than one page of files (200).
    for index in 0..230 {
        std::fs::write(source.join(format!("part-{index:03}.txt")), "part\n").unwrap();
    }
    let serving = project.start().await;
    let phone = serving.pair("Phone", None).await;
    let other = serving.pair("Other", None).await;

    let root = serving.get(&phone, &page(None)).await;
    assert!(on_page(&root, "notes.md").is_some());
    // Only the folder that was opened is listed.
    assert_eq!(on_page(&root, "src/main.rs"), None);
    let folder = on_page(&root, "src").expect("src is listed");
    let mut opened = serving.get(&phone, &page(Some(&folder))).await;
    assert_eq!(text(&opened, &["directoryPath"]), "src");
    let mut names = Vec::new();
    let mut file = None;
    loop {
        let entries = opened.get("entries").and_then(Value::as_array).unwrap();
        names.extend(entries.iter().map(|entry| text(entry, &["name"]).to_owned()));
        file = file.or_else(|| on_page(&opened, "src/main.rs"));
        let Some(cursor) = opened.get("nextCursor").and_then(Value::as_str) else { break };
        let next = format!("{}&cursor={cursor}", page(Some(&folder)));
        opened = serving.get(&phone, &next).await;
    }
    let listed = names.len();
    names.sort();
    names.dedup();
    assert_eq!((listed, names.len()), (232, 232), "every entry once");

    let id = file.expect("main.rs is listed");
    let document = serving.get(&phone, &route(&format!("files/{id}"))).await;
    assert_eq!(text(&document, &["content"]), "fn main() {}\n");
    let version = text(&document, &["version"]).to_owned();
    let (status, saved) = save(&serving, &phone, &id, "fn main() { run() }\n", &version).await;
    assert_eq!(status, 200, "{}", aiden_json::to_string(&saved));
    assert_eq!(std::fs::read_to_string(source.join("main.rs")).unwrap(), "fn main() { run() }\n");

    // A saved file has a new link, which goes on with the saved version.
    let id = text(&saved, &["id"]).to_owned();
    let document = serving.get(&phone, &route(&format!("files/{id}"))).await;
    assert_eq!(text(&document, &["content"]), "fn main() { run() }\n");
    let version = text(&document, &["version"]).to_owned();

    // The links are this phone's, and a folder replaced by a link leads nowhere.
    let answer = serving.send(&other, "GET", &page(Some(&folder)), &[], None).await;
    refused(answer, 403, "handle_wrong_device");
    std::fs::rename(&source, project.serve.root.path().join("moved")).unwrap();
    std::os::unix::fs::symlink(&outside, &source).unwrap();
    let (status, body) = serving.send(&phone, "GET", &page(Some(&folder)), &[], None).await;
    assert!((400..500).contains(&status), "{status} {}", aiden_json::to_string(&body));
    let (status, body) = serving.send(&phone, "GET", &route(&format!("files/{id}")), &[], None).await;
    assert!((400..500).contains(&status), "{status} {}", aiden_json::to_string(&body));
    let (status, _) = save(&serving, &phone, &id, "overwritten\n", &version).await;
    assert!((400..500).contains(&status), "{status}");
    assert_eq!(std::fs::read_to_string(outside.join("main.rs")).unwrap(), "private\n");
    serving.host.stop().await;
}

//! rust-only: a phone opens a file linked in a chat over the desktop's own Remote Access, by its path
//! (`GET /workspaces/{id}/files/by-path`, contract revision 77), and saves it. The route's own cases are
//! ported in `crates/aiden-remote-host/tests/parity/aiden_remote_files/by_path.rs`.
//!
//! Loopback only; never the real Keychain.

use aiden_core::{Clock as _, SystemClock};
use aiden_json::{Value, json};

use crate::remote_restart_and_media::{launch_and_pair, text};

#[test]
fn a_phone_opens_a_linked_file_by_its_path_and_saves_it() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (app, phone) = launch_and_pair();
    // Ids of files are dated by the app's clock and expire by the computer's.
    let behind = SystemClock::new().now_ms() - app.clock.now_ms();
    app.clock.advance(u64::try_from(behind).unwrap_or_default());
    let project = phone.workspace();
    let folder = app.state().workspaces.iter().find(|workspace| workspace.id == project).expect("the project");
    let folder = std::path::PathBuf::from(folder.folder_path.clone().expect("a folder"));
    std::fs::create_dir_all(folder.join("src/my views")).expect("a folder");
    std::fs::create_dir_all(folder.join(".git")).expect("a folder");
    std::fs::write(folder.join("src/my views/App.kt"), "class App\n").expect("a file");
    std::fs::write(folder.join(".git/config"), "[core]\n").expect("a file");

    let (status, health) = phone.get("/health?detail=host");
    assert_eq!(status, 200, "{health:?}");
    assert_eq!(health.get("contractRevision").and_then(Value::as_i64), Some(77));
    assert!(health.get("lastEventLoopStall").is_none(), "this host measures no pauses: {health:?}");

    let by_path = |path: &str| phone.get(&format!("/workspaces/{project}/files/by-path?path={path}"));
    let (status, opened) = by_path("src%2Fmy%20views%2FApp.kt");
    assert_eq!(status, 200, "{opened:?}");
    assert_eq!((text(&opened, "displayPath"), text(&opened, "content")), ("src/my views/App.kt", "class App\n"));

    let file = format!("/workspaces/{project}/files/{}", text(&opened, "id"));
    let save = json!({ "content": "class Main\n", "expectedVersion": text(&opened, "version") });
    let (status, saved) = phone.send("PUT", &file, &[], Some(&save));
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&saved));
    assert_eq!(std::fs::read_to_string(folder.join("src/my views/App.kt")).expect("a file"), "class Main\n");

    for refused in [".git%2Fconfig", "..%2Fsecret.txt", "src", "missing.kt"] {
        let (status, answer) = by_path(refused);
        let code = answer.get("error").map(|error| text(error, "code")).unwrap_or_default();
        assert_eq!((status, code), (409, "workspace_unavailable"), "{refused}");
    }
}

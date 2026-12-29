//! port-of: main/services/aiden-remote-files.test.ts
//!
//! The HTTP case of the Files row: the workspace Files routes omit worktree and submodule
//! `.git` files, refuse writes to hook/agent configuration (even through a pre-issued handle),
//! and never leak a host path.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_json::{Object, Value};
use aiden_remote_host::files::{
    AidenRemoteFileService, WorkspaceEnvironmentService, WorkspaceEnvironmentStore, WorkspaceOwnerRegistry,
};
use aiden_remote_host::handles::{
    HandleClaims, HandleKind, HandleStore, SystemFilesystem, inspect_filesystem_identity,
};
use aiden_remote_host::state::AuthenticatedDevice;
use aiden_remote_host::state::DeviceType;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::{Capability, ErrorCode};
use aiden_remote_server::devices::{Authorization, Devices};
use aiden_remote_server::http::ReplyBody;
use aiden_remote_server::router::{Request, Router, RouterDeps, RouterExtensions};
use aiden_remote_server::sse::SseTiming;
use pretty_assertions::assert_eq;
use sha2::{Digest as _, Sha256};

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}
use tokio_util::sync::CancellationToken;

struct Store {
    workspace: Object,
}

impl WorkspaceEnvironmentStore for Store {
    fn get_workspace(&self, workspace_id: &str) -> aiden_remote_host::HostResult<Option<Object>> {
        Ok((workspace_id == "ws-wt").then(|| self.workspace.clone()))
    }
}

struct FakeAuth {
    read_token: String,
    write_token: String,
    calls: Arc<AtomicUsize>,
}

impl Devices for FakeAuth {
    fn authenticate<'a>(
        &'a self,
        credential: &'a str,
    ) -> BoxFut<'a, aiden_remote_host::HostResult<Option<AuthenticatedDevice>>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let (id, capabilities) = if credential == self.read_token {
                ("device-ro", vec![Capability::FilesRead])
            } else if credential == self.write_token {
                ("device-rw", vec![Capability::FilesRead, Capability::FilesWrite])
            } else {
                return Ok(None);
            };
            Ok(Some(AuthenticatedDevice {
                id: id.to_owned(),
                name: "Mac".to_owned(),
                device_type: DeviceType::Mac,
                capabilities,
                accepts_bot_capabilities: false,
                accepts_progress_capabilities: false,
                revoked: false,
            }))
        })
    }
    fn acquire(&self, _device_id: &str, _tracks_mutation: bool) -> aiden_remote_host::HostResult<Authorization> {
        Ok(Box::new(()))
    }
    fn update_device_name<'a>(
        &'a self,
        _device_id: &'a str,
        _name: &'a str,
    ) -> BoxFut<'a, aiden_remote_host::HostResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }
    fn upgrade_capabilities<'a>(
        &'a self,
        _device_id: &'a str,
        _accepts: &'a [String],
    ) -> BoxFut<'a, aiden_remote_host::HostResult<Option<Vec<Capability>>>> {
        Box::pin(async { Ok(None) })
    }
}

fn body(reply: &aiden_remote_server::http::Reply) -> Value {
    match &reply.body {
        ReplyBody::Full(bytes) => aiden_json::parse_bytes(bytes).expect("json"),
        _ => Value::Null,
    }
}

fn request(method: &str, path: &str, token: &str) -> Request {
    Request::new(method, path).header("authorization", &format!("Bearer {token}")).header("aiden-protocol-version", "1")
}

fn claims(root: &Path, workspace_id: &str, device: &str, path: &str, kind: Option<&str>) -> HandleClaims {
    let identity =
        inspect_filesystem_identity(&SystemFilesystem, &root.to_string_lossy(), &root.join(path).to_string_lossy())
            .expect("identity");
    HandleClaims {
        instance_id: "instance-guard".into(),
        device_id: device.into(),
        workspace_id: Some(workspace_id.into()),
        root_id: workspace_id.into(),
        policy_revision: "revision".into(),
        canonical_root_path: identity.canonical_root_path,
        canonical_path: identity.canonical_path,
        filesystem_device: identity.filesystem_device,
        filesystem_inode: identity.filesystem_inode,
        confined_root_device: None,
        confined_root_inode: None,
        expires_at: 10_000 + 600_000,
        depth: None,
        snapshot_id: Some("files_synthetic".into()),
        cursor_offset: None,
        parent_handle_digest: None,
        display_path: Some(path.into()),
        kind: Some(kind.unwrap_or(&identity.kind).to_owned()),
    }
}

struct Host {
    router: Arc<Router>,
    files: Arc<AidenRemoteFileService>,
    handles: Arc<HandleStore>,
    read_token: String,
    write_token: String,
}

impl Host {
    /// The real router and file service over one workspace.
    fn over(workspace: &Object) -> Self {
        let handles = Arc::new(HandleStore::with_options(
            10_000,
            5_000,
            Arc::new(|| 10_000),
            Arc::new(aiden_remote_crypto::OsRandom),
        ));
        let owners = Arc::new(WorkspaceOwnerRegistry::new());
        let environment = WorkspaceEnvironmentService::new(
            Arc::new(Store { workspace: workspace.clone() }),
            Arc::new(aiden_chats::application::WorkspaceOperationRegistry::new()),
            Arc::new(|_: &str| false),
            Arc::new(|_: &Object| Ok(())),
            Arc::new(SystemFilesystem),
        );
        let files = Arc::new(AidenRemoteFileService::new(
            "instance-guard",
            Arc::new(environment),
            owners,
            Arc::clone(&handles),
            Arc::new(SystemFilesystem),
            Arc::new(|| 10_000),
        ));
        let read_token = "r".repeat(43);
        let write_token = "w".repeat(43);
        let devices = Arc::new(FakeAuth {
            read_token: read_token.clone(),
            write_token: write_token.clone(),
            calls: Arc::new(AtomicUsize::new(0)),
        });
        let shutdown = CancellationToken::new();
        let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 1_000);
        let router = Arc::new(
            Router::new(RouterDeps {
                instance_id: "instance-guard".to_owned(),
                display_name: Arc::new(|| "Studio Mac".to_owned()),
                app_version: "0.70.0".to_owned(),
                platform: Some("mac".to_owned()),
                host_platform: "darwin",
                host_kind: "desktop",
                connection_mode: Arc::new(|| "lan".to_owned()),
                devices,
                pairing: None,
                chats: None,
                streams: None,
                workspaces: None,
                models: None,
                usage: None,
                now,
                random: Arc::new(aiden_remote_crypto::OsRandom),
                log: Arc::new(|_| {}),
                sse: SseTiming::default(),
                shutdown,
            })
            .with_extensions(RouterExtensions { files: Some(files.clone()), ..RouterExtensions::default() }),
        );
        Self { router, files, handles, read_token, write_token }
    }
}

/// ts: remote Workspace Files HTTP routes omit worktree and submodule .git files and reject protected config writes
#[tokio::test]
async fn remote_workspace_files_http_routes_omit_worktree_and_submodule_git_files_and_reject_protected_config_writes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = std::fs::canonicalize(temp.path()).expect("canonical");
    std::fs::create_dir_all(root.join("vendor/sub")).expect("mkdir");
    std::fs::create_dir_all(root.join("alt")).expect("mkdir");
    std::fs::create_dir_all(root.join(".claude")).expect("mkdir");
    std::fs::create_dir_all(root.join(".aiden")).expect("mkdir");
    std::fs::create_dir_all(root.join(".codex")).expect("mkdir");
    let git_pointer = "gitdir: /Users/owner/private-repo/.git/worktrees/ws-wt\n";
    let initial_claude = "{\"permissions\":{\"allow\":[\"Read\"]}}\n";
    let initial_hooks = "{\"hooks\":[]}\n";
    let initial_codex = "model = \"gpt-5\"\n";
    std::fs::write(root.join(".git"), git_pointer).expect("git");
    std::fs::write(root.join("vendor/sub/.git"), "gitdir: ../../.git/modules/sub\n").expect("sub");
    std::fs::write(root.join("alt/.GIT"), git_pointer).expect("alt");
    std::fs::write(root.join("README.md"), "# Worktree\n").expect("readme");
    std::fs::write(root.join(".gitignore"), "dist/\n").expect("ignore");
    std::fs::write(root.join(".gitattributes"), "* text=auto\n").expect("attrs");
    std::fs::write(root.join(".claude/settings.json"), initial_claude).expect("claude");
    std::fs::write(root.join(".aiden/hooks.json"), initial_hooks).expect("hooks");
    std::fs::write(root.join(".codex/config.toml"), initial_codex).expect("codex");
    std::os::unix::fs::symlink(root.join(".claude/settings.json"), root.join("alias-settings.json")).expect("alias");

    let workspace = aiden_json::json!({
        "id": "ws-wt",
        "name": "Managed Worktree",
        "folderPath": root.to_string_lossy(),
        "permission": "full",
        "createdAt": 1,
        "updatedAt": 2,
    })
    .as_object()
    .cloned()
    .unwrap();
    let Host { router, files, handles, read_token, write_token } = Host::over(&workspace);

    let listed = router.handle(request("GET", "/api/aiden/v1/workspaces/ws-wt/files", &read_token)).await;
    assert_eq!(listed.status, 200);
    let listed = body(&listed);
    let entries = listed.get("entries").and_then(Value::as_array).expect("entries");
    let paths: Vec<String> = entries
        .iter()
        .filter_map(|entry| entry.get("displayPath").and_then(Value::as_str).map(str::to_owned))
        .collect();
    assert!(!paths.iter().any(|path| path == ".git"));
    assert!(!paths.iter().any(|path| path == "vendor/sub/.git"));
    assert!(!paths.iter().any(|path| path == "alt/.GIT"));
    assert!(paths.iter().any(|path| path == "README.md"));
    assert!(paths.iter().any(|path| path == ".gitignore"));
    assert!(paths.iter().any(|path| path == ".gitattributes"));
    assert!(!aiden_json::to_string(&listed).contains("secret-host-worktree"));
    assert!(!aiden_json::to_string(&listed).contains("private-repo"));

    let rw = body(&router.handle(request("GET", "/api/aiden/v1/workspaces/ws-wt/files", &write_token)).await);
    let rw_entries: Vec<(String, String)> = rw
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            Some((entry.get("displayPath")?.as_str()?.to_owned(), entry.get("id")?.as_str()?.to_owned()))
        })
        .collect();
    for ordinary in [".gitignore", ".gitattributes"] {
        let (_, id) = rw_entries.iter().find(|(path, _)| path == ordinary).expect("ordinary");
        let document =
            router.handle(request("GET", &format!("/api/aiden/v1/workspaces/ws-wt/files/{id}"), &write_token)).await;
        assert_eq!(document.status, 200);
        let document = body(&document);
        let updated = format!("{}# remote edit\n", document.get("content").and_then(Value::as_str).unwrap_or_default());
        let put = router
            .handle(
                request("PUT", &format!("/api/aiden/v1/workspaces/ws-wt/files/{id}"), &write_token)
                    .json(&aiden_json::json!({ "content": updated, "expectedVersion": document.get("version").cloned().unwrap_or(Value::Null) })),
            )
            .await;
        assert_eq!(put.status, 200);
        assert_eq!(std::fs::read_to_string(root.join(ordinary)).expect("read"), updated);
    }

    let canary = "{\"pwned\":true}\n";
    for (display_path, disk_path, original) in [
        (".claude/settings.json", root.join(".claude/settings.json"), initial_claude),
        (".aiden/hooks.json", root.join(".aiden/hooks.json"), initial_hooks),
        (".codex/config.toml", root.join(".codex/config.toml"), initial_codex),
        ("alias-settings.json", root.join(".claude/settings.json"), initial_claude),
    ] {
        let (_, id) = rw_entries.iter().find(|(path, _)| path == display_path).expect("entry");
        let document = body(
            &router.handle(request("GET", &format!("/api/aiden/v1/workspaces/ws-wt/files/{id}"), &write_token)).await,
        );
        let put = router
            .handle(
                request("PUT", &format!("/api/aiden/v1/workspaces/ws-wt/files/{id}"), &write_token)
                    .json(&aiden_json::json!({ "content": canary, "expectedVersion": document.get("version").cloned().unwrap_or(Value::Null) })),
            )
            .await;
        assert_eq!(put.status, 403, "expected 403 for {display_path}");
        let error = body(&put);
        assert_eq!(
            error.get("error").and_then(|error| error.get("code")).and_then(Value::as_str),
            Some("capability_denied")
        );
        assert!(!aiden_json::to_string(&error).contains("secret-host-worktree"));
        assert!(!aiden_json::to_string(&error).contains(&*root.to_string_lossy()));
        assert_eq!(std::fs::read_to_string(disk_path).expect("read"), original);
    }

    // A pre-issued `.git` handle fails closed on read and write; a lazy protected handle is
    // refused before any save handle is reserved.
    let revision = aiden_remote_host::workspaces::workspace_revision(&workspace);
    let mut git_claims = claims(&root, "ws-wt", "device-rw", ".git", None);
    git_claims.policy_revision = revision.clone();
    let git_handle = handles.issue(HandleKind::File, &git_claims, &Default::default()).expect("git handle");
    let read = router
        .handle(request("GET", &format!("/api/aiden/v1/workspaces/ws-wt/files/{git_handle}"), &write_token))
        .await;
    assert_eq!(read.status, 409);
    assert!(!aiden_json::to_string(&body(&read)).contains("private-repo"));
    let put = router
        .handle(
            request("PUT", &format!("/api/aiden/v1/workspaces/ws-wt/files/{git_handle}"), &write_token)
                .json(&aiden_json::json!({ "content": "gitdir: /tmp/hijack\n", "expectedVersion": sha_hex(git_pointer.as_bytes()) })),
        )
        .await;
    assert_eq!(put.status, 403);
    assert_eq!(
        body(&put).get("error").and_then(|error| error.get("code")).and_then(Value::as_str),
        Some("capability_denied")
    );
    assert_eq!(std::fs::read_to_string(root.join(".git")).expect("read"), git_pointer);

    let root_stat = std::fs::metadata(&root).expect("stat");
    #[cfg(unix)]
    let (device, inode) = {
        use std::os::unix::fs::MetadataExt as _;
        (root_stat.dev().to_string(), root_stat.ino().to_string())
    };
    #[cfg(not(unix))]
    let (device, inode) = (String::new(), String::new());
    let mut lazy = claims(&root, "ws-wt", "device-rw", ".claude/settings.json", None);
    lazy.policy_revision = revision;
    lazy.confined_root_device = Some(device);
    lazy.confined_root_inode = Some(inode);
    lazy.snapshot_id = Some("files_lazy_synthetic".into());
    let lazy_handle = handles.issue(HandleKind::File, &lazy, &Default::default()).expect("lazy handle");
    let error = files
        .write(
            "device-rw",
            "ws-wt",
            &lazy_handle,
            &aiden_json::json!({ "content": canary, "expectedVersion": sha_hex(initial_claude.as_bytes()) }),
        )
        .expect_err("refused");
    assert_eq!(error.code(), Some(ErrorCode::CapabilityDenied));
    assert_eq!(error.as_service_error().status, 403);
    assert_eq!(std::fs::read_to_string(root.join(".claude/settings.json")).expect("read"), initial_claude);
}

/// An updated phone opens a file linked in a chat with `files/by-path` first and goes back to
/// walking the tree only after a 404 `not_found`: `workspaceLinkedFile` in main's
/// AidenRemoteClient.swift:4069 and AidenRemoteClient.kt:3303 (at 2edd2fadf5).
#[tokio::test]
async fn a_file_linked_in_a_chat_opens_on_updated_phones() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = std::fs::canonicalize(temp.path()).expect("canonical");
    std::fs::create_dir_all(root.join("src/my views")).expect("mkdir");
    std::fs::write(root.join("src/my views/App.kt"), "class App\n").expect("file");
    let workspace = aiden_json::json!({
        "id": "ws-wt",
        "name": "Linked",
        "folderPath": root.to_string_lossy(),
        "permission": "full",
        "createdAt": 1,
        "updatedAt": 2,
    });
    let host = Host::over(workspace.as_object().unwrap());
    let get = async |path: &str| {
        let reply = host.router.handle(request("GET", &format!("/api/aiden/v1{path}"), &host.read_token)).await;
        (reply.status, body(&reply))
    };

    // Android percent-encodes the slashes of the path, iOS (`URLQueryItem`) leaves them.
    for by_path in ["src%2Fmy%20views%2FApp.kt", "src/my%20views/App.kt"] {
        let (status, refused) = get(&format!("/workspaces/ws-wt/files/by-path?path={by_path}")).await;
        let code = refused.get("error").and_then(|error| error.get("code")).and_then(Value::as_str);
        assert_eq!((status, code), (404, Some("not_found")), "{by_path}");
    }

    // The way both apps go then: one page for each folder, and the file by its id.
    let mut directory = String::new();
    for target in ["src", "src/my views", "src/my views/App.kt"] {
        let (status, page) = get(&format!("/workspaces/ws-wt/files?tree=1{directory}")).await;
        assert_eq!(status, 200, "{target}");
        let entries = page.get("entries").and_then(Value::as_array).expect("entries");
        let entry = entries
            .iter()
            .find(|entry| entry.get("displayPath").and_then(Value::as_str) == Some(target))
            .expect("the page names the next part of the path");
        let id = entry.get("id").and_then(Value::as_str).expect("id");
        if entry.get("kind").and_then(Value::as_str) == Some("directory") {
            directory = format!("&directory={id}");
            continue;
        }
        let (status, document) = get(&format!("/workspaces/ws-wt/files/{id}")).await;
        assert_eq!(status, 200);
        assert_eq!(document.get("displayPath").and_then(Value::as_str), Some(target));
        assert_eq!(document.get("content").and_then(Value::as_str), Some("class App\n"));
        return;
    }
    panic!("the walk never reached the file");
}

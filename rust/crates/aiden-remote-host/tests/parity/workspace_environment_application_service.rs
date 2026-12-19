//! port-of: main/services/workspace-environment-application-service.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use aiden_chats::application::WorkspaceOperationRegistry;
use aiden_json::{Object, Value, json};
use aiden_remote_host::HostResult;
use aiden_remote_host::error::HostError;
use aiden_remote_host::files::{
    FilesApplication, WorkspaceEnvironmentService, WorkspaceEnvironmentStore, WorkspaceOwnerRegistry,
};
use aiden_remote_host::handles::SystemFilesystem;
use pretty_assertions::assert_eq;

struct Store(Object);

impl WorkspaceEnvironmentStore for Store {
    fn get_workspace(&self, workspace_id: &str) -> HostResult<Option<Object>> {
        Ok((self.0.get("id").and_then(Value::as_str) == Some(workspace_id)).then(|| self.0.clone()))
    }
}

/// ts: workspace environment operations share persisted resolution and owner cancellation
#[test]
fn workspace_environment_operations_share_persisted_resolution_and_owner_cancellation() {
    let temporary = tempfile::tempdir().unwrap();
    let root = temporary.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let Value::Object(workspace) = json!({
        "id": "workspace-1",
        "name": "Project",
        "folderPath": root.to_string_lossy(),
        "permission": "ask",
        "createdAt": 1,
        "updatedAt": 2,
    }) else {
        panic!("object")
    };
    let mutating = Arc::new(AtomicBool::new(false));
    let changing = Arc::clone(&mutating);
    let service = WorkspaceEnvironmentService::new(
        Arc::new(Store(workspace)),
        Arc::new(WorkspaceOperationRegistry::new()),
        Arc::new(move |id: &str| id == "workspace-1" && changing.load(Ordering::SeqCst)),
        Arc::new(|_: &Object| Ok(())),
        Arc::new(SystemFilesystem),
    );
    let owners = WorkspaceOwnerRegistry::new();

    let mut resolved = None;
    service
        .run(&*owners.owner("phone"), "phone", "workspace-1", &mut |context, _| {
            resolved = Some((context.folder_path.clone(), context.workspace.get("id").cloned()));
            Ok(Value::Null)
        })
        .unwrap();
    let real = std::fs::canonicalize(&root).unwrap().to_string_lossy().into_owned();
    assert_eq!(resolved, Some((real, Some(Value::from("workspace-1")))));

    // Losing the owner cancels the operation it started, while it runs.
    let (started, on_started) = mpsc::channel();
    let (revoked, on_revoked) = mpsc::channel();
    std::thread::scope(|scope| {
        let owner = owners.owner("cancellable");
        let service = &service;
        let pending = scope.spawn(move || {
            service.run(&*owner, "cancellable", "workspace-1", &mut |_, aborted| {
                assert!(!aborted());
                started.send(()).unwrap();
                on_revoked.recv().unwrap();
                if aborted() { Err(HostError::msg("cancelled")) } else { Ok(Value::from("unreachable")) }
            })
        });
        on_started.recv().unwrap();
        owners.revoke_device("cancellable");
        revoked.send(()).unwrap();
        let error = pending.join().unwrap().unwrap_err();
        assert!(error.to_string().contains("renderer document is no longer active"), "{error}");
    });

    mutating.store(true, Ordering::SeqCst);
    let error = service.run(&*owners.owner("other"), "other", "workspace-1", &mut |_, _| Ok(Value::Null)).unwrap_err();
    assert!(error.to_string().contains("workspace is changing"), "{error}");
}

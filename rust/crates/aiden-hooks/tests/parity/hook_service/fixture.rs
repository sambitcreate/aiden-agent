//! The folders and the service that the hook service's tests share.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use aiden_hooks::{HookDispatchContext, HookRunFn, HookScope, HookService, HookServiceDeps, hook_scopes_for};
use tempfile::TempDir;

pub(super) struct Fixture {
    _dir: TempDir,
    pub(super) base: String,
    pub(super) root: String,
    pub(super) workspace: String,
    pub(super) scopes: Vec<HookScope>,
    pub(super) context: HookDispatchContext,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = fs::canonicalize(dir.path()).expect("realpath").to_string_lossy().into_owned();
        let root = Path::new(&base).join("profile/hooks").to_string_lossy().into_owned();
        let workspace = Path::new(&base).join("repo").to_string_lossy().into_owned();
        fs::create_dir_all(&workspace).expect("mkdir");
        let scopes = hook_scopes_for(Some(&workspace), None, Some("chat-1"));
        let context = HookDispatchContext {
            scopes: scopes.clone(),
            cwd: workspace.clone(),
            session_id: "chat-1".to_owned(),
            idempotency_key: None,
            signal: None,
            report_async: None,
        };
        Self { _dir: dir, base, root, workspace, scopes, context }
    }

    pub(super) async fn create(&self, run: Option<HookRunFn>, env: Option<BTreeMap<String, String>>) -> HookService {
        let mut deps = HookServiceDeps::new(Path::new(&self.root).to_path_buf(), Path::new(&self.base).to_path_buf());
        deps.env = env.unwrap_or_else(|| {
            let mut m = BTreeMap::new();
            m.insert("PATH".to_owned(), "/usr/local/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin".to_owned());
            m
        });
        deps.run = run;
        let svc = HookService::new(deps);
        svc.load().await.expect("load");
        svc
    }
}

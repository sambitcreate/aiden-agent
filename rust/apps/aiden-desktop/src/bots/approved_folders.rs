//! The folders a person allows a Bot for good (`approvedFolders` in
//! `bot-application-service-main.ts`): Bot-only rows in the same approved-folder list the Settings
//! page and paired phones use.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use aiden_bots::application_service::{AppApprovedFoldersPort, ApprovedFolderRoot, BotApplicationError};
use aiden_bots::file_tool_router::bot_access_private_roots;
use aiden_bots::folder_grant_journal::{BotFolderGrantJournal, FileBotFolderGrantJournal, FolderIdentity};
use aiden_json::Value;
use aiden_remote_crypto::OsRandom;
use aiden_remote_host::approved_roots::{AddFolderOptions, ApprovedRootService, ApprovedRootStore};
use aiden_remote_host::handles::{SystemFilesystem, now_millis};
use aiden_remote_host::state::StateRegistry;

use super::file_access::stored_root_objects;
use super::peers::{peer_runtime, run_sync};
use super::tools::BotHostEnv;
use crate::quit::LateSlot;
use crate::remote_access::DesktopRemoteHost;

fn refused(error: impl ToString) -> BotApplicationError {
    BotApplicationError::Other(error.to_string())
}

/// Reads the saved list, and changes it through the app's one state registry.
pub struct DesktopApprovedFolders {
    user_data: PathBuf,
    config_dir: PathBuf,
    host_env: Arc<OnceLock<BotHostEnv>>,
    remote: Arc<LateSlot<Arc<DesktopRemoteHost>>>,
    journal: Arc<FileBotFolderGrantJournal>,
}

impl DesktopApprovedFolders {
    pub fn new(
        user_data: &Path,
        config_dir: &Path,
        host_env: Arc<OnceLock<BotHostEnv>>,
        remote: Arc<LateSlot<Arc<DesktopRemoteHost>>>,
    ) -> Self {
        Self {
            user_data: user_data.to_path_buf(),
            config_dir: config_dir.to_path_buf(),
            host_env,
            remote,
            journal: Arc::new(FileBotFolderGrantJournal::new(user_data.to_path_buf())),
        }
    }

    fn registry(&self) -> Result<Arc<StateRegistry>, BotApplicationError> {
        let remote = self.remote.get().ok_or_else(|| refused("Aiden is still starting. Try again."))?;
        // The registry opens on its own thread: this may already be inside a runtime.
        std::thread::scope(|scope| scope.spawn(|| remote.mcp_parts(peer_runtime())).join())
            .map_err(|_| refused("Aiden couldn’t open the approved folders."))?
            .map(|parts| parts.registry)
            .map_err(refused)
    }

    fn service(&self) -> Result<ApprovedRootService, BotApplicationError> {
        let store: Arc<dyn ApprovedRootStore> = self.registry()?;
        let home = self.home_directory().to_string_lossy().into_owned();
        Ok(ApprovedRootService::new(
            store,
            Arc::new(SystemFilesystem),
            Arc::new(now_millis),
            Arc::new(OsRandom),
            Arc::new(move || home.clone()),
        ))
    }
}

impl AppApprovedFoldersPort for DesktopApprovedFolders {
    fn list(&self) -> Result<Vec<ApprovedFolderRoot>, BotApplicationError> {
        let roots = stored_root_objects(&self.user_data).map_err(refused)?;
        Ok(roots
            .into_iter()
            .map(|(root, object)| ApprovedFolderRoot {
                id: root.id,
                folder_path: root.folder_path,
                label: root.label,
                device: root.device,
                inode: root.inode,
                created_at: root.created_at,
                bots_only: root.bots_only,
                operation_id: object.get("botGrantOperationId").and_then(Value::as_str).map(str::to_owned),
            })
            .collect())
    }

    fn add(
        &self,
        folder_path: &str,
        operation_id: &str,
        root_id: &str,
        expected_identity: &FolderIdentity,
        assert_current: &dyn Fn() -> Result<(), BotApplicationError>,
    ) -> Result<ApprovedFolderRoot, BotApplicationError> {
        let service = self.service()?;
        assert_current()?;
        let options = AddFolderOptions {
            bots_only: true,
            operation_id: Some(operation_id.to_owned()),
            root_id: Some(root_id.to_owned()),
            expected_identity: Some((expected_identity.device.clone(), expected_identity.inode.clone())),
            ..AddFolderOptions::default()
        };
        let root = run_sync(service.add_local_folder(folder_path, options)).map_err(refused)?;
        // The answer may have gone stale while the list was being written; the row goes with it.
        if let Err(stale) = assert_current() {
            run_sync(service.remove_local_root(&root.id, Some(operation_id))).map_err(refused)?;
            return Err(stale);
        }
        Ok(ApprovedFolderRoot {
            id: root.id,
            folder_path: root.folder_path,
            label: root.label,
            device: root.device,
            inode: root.inode,
            created_at: root.created_at,
            bots_only: root.bots_only,
            operation_id: root.bot_grant_operation_id,
        })
    }

    fn remove_owned(&self, root_id: &str, operation_id: &str) -> Result<bool, BotApplicationError> {
        run_sync(self.service()?.remove_local_root(root_id, Some(operation_id))).map_err(refused)
    }

    fn home_directory(&self) -> PathBuf {
        self.host_env.get().map(|env| env.home.clone()).unwrap_or_default()
    }

    fn private_roots(&self) -> Vec<PathBuf> {
        bot_access_private_roots(&self.user_data, &self.config_dir)
    }

    fn journal(&self) -> Arc<dyn BotFolderGrantJournal> {
        Arc::clone(&self.journal) as Arc<dyn BotFolderGrantJournal>
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;
    use crate::app::{App, AppPaths, LaunchEnv};

    fn test_app() -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = AppPaths {
            user_data: tmp.path().join("user-data"),
            config_dir: tmp.path().join("config"),
            home: tmp.path().to_path_buf(),
        };
        let env = LaunchEnv {
            platform: aiden_core::Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        (tmp, App::new(paths, env))
    }

    #[test]
    fn a_folder_allowed_for_good_is_saved_for_bots_and_only_its_own_grant_removes_it() {
        let (tmp, app) = test_app();
        let host_env = BotHostEnv { home: tmp.path().to_path_buf(), child_env: Vec::new() };
        let remote: Arc<LateSlot<Arc<DesktopRemoteHost>>> = Arc::default();
        remote.set(Arc::clone(&app.services.remote));
        let folders = DesktopApprovedFolders::new(
            &tmp.path().join("user-data"),
            &tmp.path().join("config"),
            Arc::new(OnceLock::from(host_env)),
            remote,
        );
        let folder = tmp.path().join("Reports");
        std::fs::create_dir_all(&folder).expect("folder");
        let folder = folder.canonicalize().expect("real path");
        let meta = std::fs::metadata(&folder).expect("metadata");
        let identity = FolderIdentity { device: meta.dev().to_string(), inode: meta.ino().to_string() };
        let path = folder.to_string_lossy().into_owned();
        let (operation, root_id) = ("11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222");

        let asked = std::cell::Cell::new(0);
        let went_stale = || {
            asked.set(asked.get() + 1);
            if asked.get() > 1 { Err(refused("The question expired.")) } else { Ok(()) }
        };
        folders.add(&path, operation, root_id, &identity, &went_stale).expect_err("the question expired meanwhile");
        assert!(folders.list().expect("list").is_empty(), "an expired answer leaves no folder behind");

        let root = folders.add(&path, operation, root_id, &identity, &|| Ok(())).expect("the folder is allowed");
        assert!(root.bots_only);
        let listed = folders.list().expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].folder_path, path);
        assert!(listed[0].bots_only);
        assert_eq!(listed[0].operation_id.as_deref(), Some(operation));

        let other = "33333333-3333-4333-8333-333333333333";
        assert!(!folders.remove_owned(&root.id, other).unwrap_or(false), "another grant cannot remove it");
        assert_eq!(folders.list().expect("list").len(), 1);
        assert!(folders.remove_owned(&root.id, operation).expect("removed"));
        assert!(folders.list().expect("list").is_empty());
    }
}

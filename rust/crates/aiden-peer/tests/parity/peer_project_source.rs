//! port-of: main/services/peer-project-source.test.ts

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_peer::{
    PeerProjectFile, PeerProjectFileInfo, PeerProjectGit, PeerProjectSourceService, ProjectWorkspaceRecord,
    WorkspaceLookup,
};
use async_trait::async_trait;
use pretty_assertions::assert_eq;

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(cwd).output().expect("git");
    assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

struct MutableWorkspace(Arc<Mutex<ProjectWorkspaceRecord>>);

#[async_trait]
impl WorkspaceLookup for MutableWorkspace {
    async fn get_workspace(&self, _id: &str) -> Result<Option<ProjectWorkspaceRecord>, String> {
        Ok(Some(self.0.lock().unwrap().clone()))
    }
}

fn fixture() -> (tempfile::TempDir, PathBuf, Arc<Mutex<ProjectWorkspaceRecord>>, PeerProjectSourceService) {
    let tmp = tempfile::tempdir().unwrap();
    let folder = std::fs::canonicalize(tmp.path()).unwrap();
    run_git(&folder, &["init", "-q"]);
    run_git(&folder, &["remote", "add", "origin", "https://example.invalid/acme/widget.git"]);
    std::fs::write(folder.join(".gitignore"), ".env*\n.dev.vars*\n").unwrap();
    let ws = Arc::new(Mutex::new(ProjectWorkspaceRecord {
        id: "workspace".to_owned(),
        name: "Widget".to_owned(),
        folder_path: Some(folder.clone()),
    }));
    let source = PeerProjectSourceService::new(Arc::new(MutableWorkspace(ws.clone())), None);
    (tmp, folder, ws, source)
}

/// ts: project preview lists only bounded ignored root environment files without their contents
#[tokio::test]
async fn project_preview_lists_only_bounded_ignored_root_environment_files_without_their_contents() {
    let (_tmp, folder, _ws, source) = fixture();
    std::fs::write(folder.join(".env"), "KEY=synthetic-private-value").unwrap();
    std::fs::write(folder.join(".dev.vars"), "PORT=3000").unwrap();
    std::fs::write(folder.join(".env.large"), "x".repeat(128 * 1024 + 1)).unwrap();
    std::fs::write(folder.join(".env.tracked"), "tracked").unwrap();
    run_git(&folder, &["add", "-f", ".env.tracked"]);
    std::os::unix::fs::symlink(folder.join(".env"), folder.join(".env.link")).unwrap();
    std::fs::hard_link(folder.join(".env"), folder.join(".env.hardlink")).unwrap();

    let preview = source.preview("workspace").await.unwrap();
    let names: Vec<&str> = preview.files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec![".dev.vars"]);
    let serialized = serde_json::to_string(&preview).unwrap();
    assert!(!serialized.contains("synthetic-private-value"));

    assert_eq!(source.read("workspace", &[]).await.unwrap().1, vec![]);
    assert_eq!(
        source.read("workspace", &[".dev.vars".to_owned()]).await.unwrap().1,
        vec![PeerProjectFile { name: ".dev.vars".to_owned(), content: "PORT=3000".to_owned() }]
    );
    let err = source.read("workspace", &[".env.link".to_owned()]).await.unwrap_err();
    assert!(err.contains("file list changed"), "got: {err}");
    let err = source.read("workspace", &["../private".to_owned()]).await.unwrap_err();
    assert!(err.contains("valid environment"), "got: {err}");
}

/// ts: explicit transfer rechecks eligibility and rejects binary, oversized and duplicate selections
#[tokio::test]
async fn explicit_transfer_rechecks_eligibility_and_rejects_binary_oversized_and_duplicate_selections() {
    let (_tmp, folder, _ws, source) = fixture();
    std::fs::write(folder.join(".env"), "A=1").unwrap();
    assert_eq!(
        source.preview("workspace").await.unwrap().files,
        vec![PeerProjectFileInfo { name: ".env".to_owned(), bytes: 3 }]
    );
    std::fs::write(folder.join(".env"), "binary\0data").unwrap();
    let err = source.read("workspace", &[".env".to_owned()]).await.unwrap_err();
    assert!(err.contains("UTF-8"), "got: {err}");

    let err = source.read("workspace", &[".env".to_owned(), ".env".to_owned()]).await.unwrap_err();
    assert!(err.contains("valid environment"), "got: {err}");

    std::fs::write(folder.join(".env"), "x".repeat(128 * 1024 + 1)).unwrap();
    let err = source.read("workspace", &[".env".to_owned()]).await.unwrap_err();
    assert!(err.contains("file list changed"), "got: {err}");
}

/// ts: cloning requires the repository root and a credential-free remote
#[tokio::test]
async fn cloning_requires_the_repository_root_and_a_credential_free_remote() {
    let (_tmp, folder, ws, source) = fixture();
    run_git(
        &folder,
        &["remote", "set-url", "origin", "https://private:synthetic-secret@example.invalid/acme/widget.git"],
    );
    let err = source.preview("workspace").await.unwrap_err();
    assert!(err.contains("credential-free"), "got: {err}");

    let nested = folder.join("nested");
    std::fs::create_dir(&nested).unwrap();
    ws.lock().unwrap().folder_path = Some(nested);
    let err = source.preview("workspace").await.unwrap_err();
    assert!(err.contains("repository root"), "got: {err}");
}

struct SwappingGit {
    swapped: AtomicBool,
    folder: PathBuf,
    moved: PathBuf,
    outside: PathBuf,
    symlink: bool,
}

#[async_trait]
impl PeerProjectGit for SwappingGit {
    async fn run(&self, cwd: &Path, args: &[&str]) -> Result<String, String> {
        let out = Command::new("git").args(args).current_dir(cwd).output().map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if !self.swapped.load(Ordering::SeqCst) && args.first().copied() == Some("check-ignore") {
            self.swapped.store(true, Ordering::SeqCst);
            std::fs::rename(&self.folder, &self.moved).unwrap();
            if self.symlink {
                std::os::unix::fs::symlink(&self.outside, &self.folder).unwrap();
            } else {
                std::fs::rename(&self.outside, &self.folder).unwrap();
            }
        }
        Ok(stdout)
    }
}

async fn run_root_replacement_case(symlink: bool) {
    let parent = tempfile::tempdir().unwrap();
    let parent_dir = std::fs::canonicalize(parent.path()).unwrap();
    let folder = parent_dir.join("repo");
    let moved = parent_dir.join("repo-moved");
    let outside = parent_dir.join("outside");
    std::fs::create_dir(&folder).unwrap();
    std::fs::create_dir(&outside).unwrap();

    run_git(&folder, &["init", "-q"]);
    run_git(&folder, &["remote", "add", "origin", "https://example.invalid/acme/widget.git"]);
    std::fs::write(folder.join(".gitignore"), ".env*\n.dev.vars*\n").unwrap();
    std::fs::write(folder.join(".env"), "APPROVED=1").unwrap();
    std::fs::write(outside.join(".env"), "OTHER=private").unwrap();

    let ws = Arc::new(Mutex::new(ProjectWorkspaceRecord {
        id: "workspace".to_owned(),
        name: "Widget".to_owned(),
        folder_path: Some(folder.clone()),
    }));
    let git_swap = Arc::new(SwappingGit {
        swapped: AtomicBool::new(false),
        folder: folder.clone(),
        moved: moved.clone(),
        outside,
        symlink,
    });
    let source = PeerProjectSourceService::new(Arc::new(MutableWorkspace(ws)), Some(git_swap.clone()));
    let err = source.read("workspace", &[".env".to_owned()]).await.unwrap_err();
    assert!(err.contains("folder changed"), "got: {err}");
    assert!(git_swap.swapped.load(Ordering::SeqCst));
    assert_eq!(std::fs::read_to_string(folder.join(".env")).unwrap(), "OTHER=private");
    assert_eq!(std::fs::read_to_string(moved.join(".env")).unwrap(), "APPROVED=1");
}

/// ts: source admission rejects a ${replacement} root replacement after Git eligibility checks
#[tokio::test]
async fn source_admission_rejects_a_symlink_or_directory_root_replacement_after_git_eligibility_checks() {
    run_root_replacement_case(true).await;
    run_root_replacement_case(false).await;
}

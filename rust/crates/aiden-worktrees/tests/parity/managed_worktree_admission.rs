//! port-of: main/services/managed-worktree-admission.test.ts
//!
//! The three `GitService.managedWorktreeUsable` cases run against
//! [`aiden_worktrees::FsWorktreeVerifier`], the Rust home of that contract. TS `createWorktree`
//! publishes the repository's 0-spawn proof before it returns; here the worktree is created with
//! the Git CLI and the proof is published with `FsWorktreeVerifier::publish_proof`, then the
//! spawn counter is reset, so "0 spawns after create" means the same thing. TS reads
//! `process.env` on every Git command; the verifier reads the test's environment cell instead.
//!
//! Not ported (with reason): case 4's `service.info` / `invalidateWorktreeDisplayCache`
//! assertions exercise `GitService`'s display cache seeding, which belongs to `aiden-git`'s
//! `info` port, not to the admission verifier.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use aiden_core::{EnvSnapshot, SystemClock};
use aiden_git::executable::SystemDeps;
use aiden_git::resolve_git_executable;
use aiden_worktrees::{FsWorktreeVerifier, ManagedWorktree, UNAVAILABLE, assert_managed_worktree_admission};

/// On macOS, Apple's OS-managed `/usr/bin/git` (routed to Apple-signed CLT/Xcode Git).
const TRUSTED_NATIVE_GIT: &str = if cfg!(target_os = "macos") { "/usr/bin/git" } else { "git" };

fn identity(path: &Path) -> (i64, i64) {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(path).unwrap();
    (i64::try_from(metadata.dev()).unwrap(), i64::try_from(metadata.ino()).unwrap())
}

fn fixture() -> (tempfile::TempDir, PathBuf, ManagedWorktree) {
    let root = tempfile::Builder::new().prefix("aiden-worktree-admission-").tempdir().unwrap();
    let repository_path = root.path().join("repository");
    let worktree_path = root.path().join("worktree");
    let workspace_path = worktree_path.join("packages").join("app");
    let worktree_git_dir = repository_path.join(".git").join("worktrees").join("app");
    std::fs::create_dir_all(&repository_path).unwrap();
    std::fs::create_dir_all(&workspace_path).unwrap();
    std::fs::create_dir_all(&worktree_git_dir).unwrap();
    let (device, inode) = identity(&worktree_path);
    let managed = ManagedWorktree {
        repository_path,
        worktree_path,
        branch: "codex/managed".to_owned(),
        worktree_git_dir,
        ownership_token: "00000000-0000-4000-8000-000000000000".to_owned(),
        worktree_device: device,
        worktree_inode: inode,
        created_from_head: "a".repeat(40),
    };
    (root, workspace_path, managed)
}

fn admit(
    folder: &Path,
    managed: &ManagedWorktree,
    verify: &mut dyn FnMut(&ManagedWorktree) -> Result<bool, String>,
) -> Result<(), aiden_worktrees::AdmissionError> {
    assert_managed_worktree_admission(Some(folder), Some(managed), verify, &mut |_| Ok(false))
}

/// ts: admits only the exact marked registration and nested workspace scope
#[test]
fn admits_only_the_exact_marked_registration_and_nested_workspace_scope() {
    let (_root, folder, managed) = fixture();
    let mut calls = 0;
    let mut pending_calls = 0;
    assert_managed_worktree_admission(
        Some(&folder),
        Some(&managed),
        &mut |candidate| {
            calls += 1;
            assert_eq!(candidate, &managed);
            Ok(true)
        },
        &mut |candidate| {
            pending_calls += 1;
            assert_eq!(
                (&candidate.worktree_path, &candidate.worktree_git_dir, &candidate.ownership_token),
                (&managed.worktree_path, &managed.worktree_git_dir, &managed.ownership_token)
            );
            Ok(false)
        },
    )
    .expect("admits");
    assert_eq!(calls, 1);
    assert_eq!(pending_calls, 1);
}

/// ts: a durable deletion intent closes managed-worktree authority before usability checks
#[test]
fn a_durable_deletion_intent_closes_managed_worktree_authority_before_usability_checks() {
    let (_root, folder, managed) = fixture();
    let mut usability_checks = 0;
    let error = assert_managed_worktree_admission(
        Some(&folder),
        Some(&managed),
        &mut |_| {
            usability_checks += 1;
            Ok(true)
        },
        &mut |_| Ok(true),
    )
    .expect_err("pending deletion refuses");
    assert!(error.to_string().contains("no longer available"), "{error}");
    assert_eq!(error.0, UNAVAILABLE);
    assert_eq!(usability_checks, 0);
}

/// ts: fails closed for markerless, unregistered, escaped, and symlink-replaced workspaces
#[test]
fn fails_closed_for_markerless_unregistered_escaped_and_symlink_replaced_workspaces() {
    let (_root, folder, managed) = fixture();
    let mut verifier = |_: &ManagedWorktree| Ok(true);

    let markerless = ManagedWorktree { ownership_token: String::new(), ..managed.clone() };
    let error = admit(&folder, &markerless, &mut verifier).expect_err("markerless");
    assert!(error.to_string().contains("no longer available"));
    let error = admit(&folder, &managed, &mut |_| Ok(false)).expect_err("unregistered");
    assert!(error.to_string().contains("no longer available"));
    let parent = managed.worktree_path.parent().unwrap().to_path_buf();
    let error = admit(&parent, &managed, &mut verifier).expect_err("escaped");
    assert!(error.to_string().contains("no longer available"));

    let outside = parent.join("replacement");
    std::fs::create_dir(&outside).unwrap();
    let linked = managed.worktree_path.join("linked");
    std::os::unix::fs::symlink(&outside, &linked).unwrap();
    let error = admit(&linked, &managed, &mut verifier).expect_err("symlink-replaced");
    assert!(error.to_string().contains("no longer available"));
}

// --- GitService.managedWorktreeUsable -------------------------------------------------------

fn run_git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// The environment cell the verifier reads on every call (TS `process.env`).
#[derive(Clone)]
struct Env(Arc<Mutex<EnvSnapshot>>);

impl Env {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(EnvSnapshot::capture(["PATH", "HOME", "TMPDIR"]))))
    }
    fn set(&self, name: &str, value: &str) {
        let mut env = self.0.lock().unwrap();
        *env = env.clone().with(name, value);
    }
    fn unset(&self, name: &str) {
        let mut env = self.0.lock().unwrap();
        *env = EnvSnapshot::from_pairs(
            env.iter().filter(|(key, _)| *key != name).map(|(k, v)| (k.to_owned(), v.to_owned())).collect::<Vec<_>>(),
        );
    }
    fn verifier(&self, git_binary: &str) -> FsWorktreeVerifier {
        let cell = Arc::clone(&self.0);
        FsWorktreeVerifier::with_git_binary(git_binary, Arc::new(move || cell.lock().unwrap().clone()))
    }
}

/// A temp directory with a committed `main` repository at `<temp>/repo`.
fn repository(prefix: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
    let temp = std::fs::canonicalize(dir.path()).unwrap();
    let repo = temp.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-b", "main"]);
    run_git(&repo, &["config", "user.name", "Aiden Test"]);
    run_git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    run_git(&repo, &["add", "README.md"]);
    run_git(&repo, &["commit", "-m", "initial"]);
    (dir, temp, repo)
}

/// `service.createWorktree(repo, worktreesRoot, branch)`: a linked worktree with its ownership
/// marker, followed by the proof publication TS `createWorktree` performs.
fn create_worktree(verifier: &FsWorktreeVerifier, repo: &Path, worktrees_root: &Path, branch: &str) -> ManagedWorktree {
    std::fs::create_dir_all(worktrees_root).unwrap();
    let path = worktrees_root.join(branch.replace('/', "-"));
    run_git(repo, &["worktree", "add", "-b", branch, path.to_str().unwrap(), "HEAD"]);
    let git_dir = PathBuf::from(run_git(&path, &["rev-parse", "--absolute-git-dir"]));
    let git_dir = std::fs::canonicalize(git_dir).unwrap();
    let token = "11111111-1111-4111-8111-111111111111";
    std::fs::write(git_dir.join("aiden-owner"), format!("{token}\n")).unwrap();
    let (device, inode) = identity(&path);
    let created = ManagedWorktree {
        repository_path: repo.to_path_buf(),
        worktree_path: path,
        branch: branch.to_owned(),
        worktree_git_dir: git_dir,
        ownership_token: token.to_owned(),
        worktree_device: device,
        worktree_inode: inode,
        created_from_head: run_git(repo, &["rev-parse", "HEAD"]),
    };
    verifier.publish_proof(repo).expect("createWorktree verifies the repository");
    verifier.reset_git_spawns();
    created
}

fn rejects_not_a_repository(verifier: &FsWorktreeVerifier, created: &ManagedWorktree) {
    let error = verifier.verify(created).expect_err("fails closed");
    assert!(error.contains("not a Git repository"), "{error}");
}

fn real_git(repo: &Path, env: &Env) -> String {
    let snapshot = env.0.lock().unwrap().clone();
    let deps = SystemDeps::new(Arc::new(SystemClock::new()));
    resolve_git_executable(TRUSTED_NATIVE_GIT, repo.to_str().unwrap(), &snapshot, None, &deps).unwrap()
}

fn write_script(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

/// ts: GitService.managedWorktreeUsable verifies modern worktrees via 0-spawn pure FS and catches live external drift
#[test]
fn git_service_managed_worktree_usable_verifies_modern_worktrees_via_0_spawn_pure_fs_and_catches_live_external_drift() {
    let env = Env::new();
    env.set("GIT_CONFIG_GLOBAL", "/dev/null");
    env.set("GIT_CONFIG_NOSYSTEM", "1");
    let (_dir, temp, repo) = repository("aiden-usable-fs-");
    let worktrees_root = temp.join("worktrees");

    let service = env.verifier(TRUSTED_NATIVE_GIT);
    let created = create_worktree(&service, &repo, &worktrees_root, "aiden/pure-fs");

    // Live pure-FS admission uses 0 git spawns for loose refs.
    assert_eq!(service.verify(&created), Ok(true));
    assert_eq!(service.git_spawns(), 0, "pure-FS usability verification must spawn 0 git processes");

    // Still works with 0 git spawns after refs are packed into packed-refs.
    run_git(&repo, &["pack-refs", "--all"]);
    assert_eq!(service.verify(&created), Ok(true));
    assert_eq!(service.git_spawns(), 0);

    // External branch switch is rejected immediately (live, never cached across calls).
    run_git(&created.worktree_path, &["switch", "-c", "aiden/drifted"]);
    assert_eq!(service.verify(&created), Ok(false));
    assert_eq!(service.git_spawns(), 0);

    // Switch back, then tamper ownership marker: immediately rejected with 0 spawns.
    run_git(&created.worktree_path, &["switch", &created.branch]);
    std::fs::write(created.worktree_git_dir.join("aiden-owner"), "00000000-0000-4000-8000-000000000000\n").unwrap();
    assert_eq!(service.verify(&created), Ok(false));
    assert_eq!(service.git_spawns(), 0);

    // Restore the marker, verify 0-spawn admission again, then `core.bare=true` must fall back
    // to Git discovery and fail closed.
    std::fs::write(created.worktree_git_dir.join("aiden-owner"), format!("{}\n", created.ownership_token)).unwrap();
    service.reset_git_spawns();
    assert_eq!(service.verify(&created), Ok(true));
    assert_eq!(service.git_spawns(), 0);

    run_git(&repo, &["config", "core.bare", "true"]);
    service.reset_git_spawns();
    rejects_not_a_repository(&service, &created);
    assert!(service.git_spawns() > 0, "config change must fall back to Git discovery");
    run_git(&repo, &["config", "--unset", "core.bare"]);

    // A pre-existing `[include]` target edited after admission must fall back and fail closed.
    let include_target = temp.join("extra-git.cfg");
    std::fs::write(&include_target, "# benign include\n").unwrap();
    run_git(&repo, &["config", "--add", "include.path", include_target.to_str().unwrap()]);
    assert_eq!(service.verify(&created), Ok(true));
    std::fs::write(&include_target, "[core\n").unwrap();
    service.reset_git_spawns();
    rejects_not_a_repository(&service, &created);
    assert!(service.git_spawns() > 0, "changed include.path target must fall back to Git discovery");
    std::fs::write(&include_target, "").unwrap();
    run_git(&repo, &["config", "--unset-all", "include.path"]);

    // Custom-named GIT_CONFIG_GLOBAL files are scanned for `[include]` too.
    let custom_global_config = temp.join("custom-global.cfg");
    let global_include_target = temp.join("global-extra.cfg");
    std::fs::write(&global_include_target, "# benign global include\n").unwrap();
    std::fs::write(&custom_global_config, format!("[include]\n\tpath = {}\n", global_include_target.display()))
        .unwrap();
    env.set("GIT_CONFIG_GLOBAL", custom_global_config.to_str().unwrap());
    assert_eq!(service.verify(&created), Ok(true));
    std::fs::write(&global_include_target, "[core\n").unwrap();
    service.reset_git_spawns();
    rejects_not_a_repository(&service, &created);
    assert!(
        service.git_spawns() > 0,
        "changed custom GIT_CONFIG_GLOBAL include target must fall back to Git discovery"
    );
    env.set("GIT_CONFIG_GLOBAL", "/dev/null");
}

/// ts: GitService.managedWorktreeUsable tracks native Git system config origins, symlink chains, and GIT_EXEC_PATH
#[test]
fn git_service_managed_worktree_usable_tracks_native_git_system_config_origins_symlink_chains_and_git_exec_path() {
    let env = Env::new();
    env.set("GIT_CONFIG_GLOBAL", "/dev/null");
    env.unset("GIT_CONFIG_SYSTEM");
    env.unset("GIT_CONFIG_NOSYSTEM");
    env.unset("GIT_EXEC_PATH");
    let (_dir, temp, repo) = repository("aiden-usable-native-sys-");
    let worktrees_root = temp.join("worktrees");

    // Case 1: explicit GIT_CONFIG_SYSTEM allows 0-spawn admission while benign, and fails
    // closed on a revoking edit.
    let alt_system_config = temp.join("alt-prefix-gitconfig");
    std::fs::write(&alt_system_config, "[user]\n\tname = Alt Prefix\n").unwrap();
    env.set("GIT_CONFIG_SYSTEM", alt_system_config.to_str().unwrap());
    let service = env.verifier(TRUSTED_NATIVE_GIT);
    let created = create_worktree(&service, &repo, &worktrees_root, "aiden/native-sys");

    assert_eq!(service.verify(&created), Ok(true));
    assert_eq!(service.git_spawns(), 0, "verified native Git with explicit system config allows 0-spawn admission");

    std::fs::write(&alt_system_config, "[core\n").unwrap();
    service.reset_git_spawns();
    rejects_not_a_repository(&service, &created);
    assert!(service.git_spawns() > 0, "revoking edit to system config must force Git discovery");

    // Case 2: system config starts missing, admits with 0 spawns, then is created to revoke.
    std::fs::remove_file(&alt_system_config).unwrap();
    let missing_sys_service = env.verifier(TRUSTED_NATIVE_GIT);
    assert_eq!(missing_sys_service.verify(&created), Ok(true));
    missing_sys_service.reset_git_spawns();
    assert_eq!(missing_sys_service.verify(&created), Ok(true));
    assert_eq!(missing_sys_service.git_spawns(), 0);

    std::fs::write(&alt_system_config, "[core\n").unwrap();
    missing_sys_service.reset_git_spawns();
    rejects_not_a_repository(&missing_sys_service, &created);
    assert!(missing_sys_service.git_spawns() > 0, "creating missing system config must force Git discovery");

    // Case 3: an existing empty system config fails closed.
    std::fs::write(&alt_system_config, "").unwrap();
    let empty_sys_service = env.verifier(TRUSTED_NATIVE_GIT);
    assert_eq!(empty_sys_service.verify(&created), Ok(true));
    std::fs::write(&alt_system_config, "[core\n").unwrap();
    empty_sys_service.reset_git_spawns();
    rejects_not_a_repository(&empty_sys_service, &created);
    assert!(empty_sys_service.git_spawns() > 0, "empty system config must stay Git-backed and fail closed");

    // Case 4: a multi-hop symlink to the real native Git allows 0-spawn admission, and
    // repointing an intermediate hop to a wrapper invalidates the proof and fails closed.
    std::fs::write(&alt_system_config, "[user]\n\tname = Valid\n").unwrap();
    let real_git = real_git(&repo, &env);
    let mid_link = temp.join("git-mid-link");
    let outer_link = temp.join("git-outer-link");
    std::os::unix::fs::symlink(&real_git, &mid_link).unwrap();
    std::os::unix::fs::symlink(&mid_link, &outer_link).unwrap();

    let link_service = env.verifier(outer_link.to_str().unwrap());
    assert_eq!(link_service.verify(&created), Ok(true));
    link_service.reset_git_spawns();
    assert_eq!(link_service.verify(&created), Ok(true));
    assert_eq!(link_service.git_spawns(), 0, "multi-hop symlink to real native Git allows 0-spawn admission");

    let corrupt_config = temp.join("corrupt-gitconfig");
    std::fs::write(&corrupt_config, "[core\n").unwrap();
    let failing_wrapper = temp.join("failing-wrapper.sh");
    write_script(
        &failing_wrapper,
        &format!("#!/bin/sh\nexport GIT_CONFIG_SYSTEM={corrupt_config:?}\nexec {real_git:?} \"$@\"\n"),
    );
    std::fs::remove_file(&mid_link).unwrap();
    std::os::unix::fs::symlink(&failing_wrapper, &mid_link).unwrap();
    link_service.reset_git_spawns();
    rejects_not_a_repository(&link_service, &created);
    assert!(link_service.git_spawns() > 0, "repointing an intermediate symlink hop must force Git discovery");

    // Case 5: GIT_EXEC_PATH fails closed to Git-backed admission.
    let exec_path = run_git(&repo, &["--exec-path"]);
    env.set("GIT_EXEC_PATH", &exec_path);
    let exec_path_service = env.verifier(TRUSTED_NATIVE_GIT);
    assert_eq!(exec_path_service.verify(&created), Ok(true));
    exec_path_service.reset_git_spawns();
    assert_eq!(exec_path_service.verify(&created), Ok(true));
    assert!(exec_path_service.git_spawns() > 0, "GIT_EXEC_PATH override must stay Git-backed");
}

fn lstat_identity(path: &Path) -> (u64, i64, i64, i64, i64) {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(path).unwrap();
    (m.ino(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec())
}

fn swap_link(link: &Path, target: &Path) {
    std::fs::remove_file(link).unwrap();
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// ts: GitService.managedWorktreeUsable fails closed for unchanged wrapper scripts and native shims with mutable delegated routing
#[test]
fn git_service_managed_worktree_usable_fails_closed_for_unchanged_wrapper_scripts_and_native_shims_with_mutable_delegated_routing()
 {
    let env = Env::new();
    env.set("GIT_CONFIG_GLOBAL", "/dev/null");
    env.unset("GIT_CONFIG_SYSTEM");
    env.unset("GIT_CONFIG_NOSYSTEM");
    let (_dir, temp, repo) = repository("aiden-usable-shim-");
    let worktrees_root = temp.join("worktrees");

    let real_git = real_git(&repo, &env);
    let base_service = env.verifier(TRUSTED_NATIVE_GIT);
    let created = create_worktree(&base_service, &repo, &worktrees_root, "aiden/shim-test");

    let config_a = temp.join("config-a");
    let config_b = temp.join("config-b");
    std::fs::write(&config_a, "[user]\n\tname = Config A\n").unwrap();
    std::fs::write(&config_b, "[user]\n\tname = Config B\n").unwrap();

    let nested_a = temp.join("nested-git-a.sh");
    let nested_b = temp.join("nested-git-b.sh");
    write_script(
        &nested_a,
        &format!(
            "#!/bin/sh\nunset GIT_CONFIG_NOSYSTEM\nexport GIT_CONFIG_SYSTEM={config_a:?}\nexec {real_git:?} \"$@\"\n"
        ),
    );
    write_script(
        &nested_b,
        &format!(
            "#!/bin/sh\nunset GIT_CONFIG_NOSYSTEM\nexport GIT_CONFIG_SYSTEM={config_b:?}\nexec {real_git:?} \"$@\"\n"
        ),
    );
    let nested_link = temp.join("nested-git-active");
    std::os::unix::fs::symlink(&nested_a, &nested_link).unwrap();

    // Case 1: an unchanged outer wrapper swapping its delegated nested executable to a corrupt
    // config never admits via a cached 0-spawn proof.
    let outer_wrapper = temp.join("outer-wrapper.sh");
    write_script(&outer_wrapper, &format!("#!/bin/sh\nexec {nested_link:?} \"$@\"\n"));
    let outer_before = lstat_identity(&outer_wrapper);

    let wrapper_service = env.verifier(outer_wrapper.to_str().unwrap());
    assert_eq!(wrapper_service.verify(&created), Ok(true));
    wrapper_service.reset_git_spawns();
    assert_eq!(wrapper_service.verify(&created), Ok(true));
    assert!(wrapper_service.git_spawns() > 0, "shell wrapper must not publish or reuse a 0-spawn proof");

    std::fs::write(&config_b, "[core\n").unwrap();
    swap_link(&nested_link, &nested_b);
    assert_eq!(lstat_identity(&outer_wrapper), outer_before);

    wrapper_service.reset_git_spawns();
    rejects_not_a_repository(&wrapper_service, &created);
    assert!(
        wrapper_service.git_spawns() > 0,
        "unchanged wrapper swapping delegated target to corrupt config B must fail closed"
    );

    // Case 2: GIT_CONFIG_NOSYSTEM=1 in the parent does not help a wrapper that unsets it.
    std::fs::write(&config_b, "[user]\n\tname = Config B\n").unwrap();
    swap_link(&nested_link, &nested_a);
    env.set("GIT_CONFIG_NOSYSTEM", "1");
    let no_sys_wrapper_service = env.verifier(outer_wrapper.to_str().unwrap());
    assert_eq!(no_sys_wrapper_service.verify(&created), Ok(true));
    std::fs::write(&config_b, "[core\n").unwrap();
    swap_link(&nested_link, &nested_b);
    no_sys_wrapper_service.reset_git_spawns();
    rejects_not_a_repository(&no_sys_wrapper_service, &created);
    assert!(no_sys_wrapper_service.git_spawns() > 0, "wrapper script must fail closed even with GIT_CONFIG_NOSYSTEM=1");
    env.unset("GIT_CONFIG_NOSYSTEM");

    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return;
    }
    let compile = |source: &Path, binary: &Path| {
        let status = Command::new("cc").arg(source).arg("-o").arg(binary).status().unwrap();
        assert!(status.success(), "cc {}", source.display());
    };

    // Case 3: an unchanged compiled native shim delegating to a mutable nested executable.
    std::fs::write(&config_b, "[user]\n\tname = Config B\n").unwrap();
    swap_link(&nested_link, &nested_a);
    let shim_source = temp.join("git-shim.c");
    let shim_binary = temp.join("git-shim");
    std::fs::write(
        &shim_source,
        format!(
            "#include <unistd.h>\nint main(int argc, char **argv) {{\n  (void)argc;\n  execv({nested_link:?}, argv);\n  return 127;\n}}\n"
        ),
    )
    .unwrap();
    compile(&shim_source, &shim_binary);
    let shim_before = lstat_identity(&shim_binary);

    let shim_service = env.verifier(shim_binary.to_str().unwrap());
    assert_eq!(shim_service.verify(&created), Ok(true));
    shim_service.reset_git_spawns();
    assert_eq!(shim_service.verify(&created), Ok(true));
    assert!(shim_service.git_spawns() > 0, "compiled native shim binary must not publish or reuse a 0-spawn proof");

    std::fs::write(&config_b, "[core\n").unwrap();
    swap_link(&nested_link, &nested_b);
    assert_eq!(lstat_identity(&shim_binary), shim_before);
    shim_service.reset_git_spawns();
    rejects_not_a_repository(&shim_service, &created);
    assert!(
        shim_service.git_spawns() > 0,
        "unchanged native shim swapping delegated target to corrupt config B must fail closed"
    );

    // Case 4: a native shim that answers `--exec-path` with a directory holding a hard link to
    // itself while delegating everything else through a mutable route.
    std::fs::write(&config_b, "[user]\n\tname = Config B\n").unwrap();
    swap_link(&nested_link, &nested_a);
    let fake_exec_path_dir = temp.join("fake-exec-path");
    std::fs::create_dir(&fake_exec_path_dir).unwrap();
    let spoof_source = temp.join("git-spoof-shim.c");
    let spoof_binary = temp.join("git-spoof-shim");
    std::fs::write(
        &spoof_source,
        format!(
            "#include <stdio.h>\n#include <string.h>\n#include <unistd.h>\nint main(int argc, char **argv) {{\n  if (argc == 2 && strcmp(argv[1], \"--exec-path\") == 0) {{\n    puts({fake_exec_path_dir:?});\n    return 0;\n  }}\n  execv({nested_link:?}, argv);\n  return 127;\n}}\n"
        ),
    )
    .unwrap();
    compile(&spoof_source, &spoof_binary);
    std::fs::hard_link(&spoof_binary, fake_exec_path_dir.join("git")).unwrap();
    let spoof_before = lstat_identity(&spoof_binary);

    let spoof_service = env.verifier(spoof_binary.to_str().unwrap());
    assert_eq!(spoof_service.verify(&created), Ok(true));
    spoof_service.reset_git_spawns();
    assert_eq!(spoof_service.verify(&created), Ok(true));
    assert!(spoof_service.git_spawns() > 0, "native shim spoofing --exec-path must not publish a 0-spawn proof");

    std::fs::write(&config_b, "[core\n").unwrap();
    swap_link(&nested_link, &nested_b);
    let spoof_after = lstat_identity(&spoof_binary);
    assert_eq!(spoof_after, spoof_before);
    spoof_service.reset_git_spawns();
    rejects_not_a_repository(&spoof_service, &created);
    assert!(
        spoof_service.git_spawns() > 0,
        "unchanged native shim spoofing --exec-path must fail closed when delegated target breaks"
    );
}

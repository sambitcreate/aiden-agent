//! port-of: main/services/git.test.ts
//!
//! v0.3 display-read caches: shared cold flights, identity validation without Git processes,
//! cancellation that stays per-subscriber, mutation invalidation and root-replacement retries.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_core::FakeClock;
use aiden_git::CancelToken;
use aiden_git::GitService;

use crate::support::{Overrides, create_repository, fixture_git, fixture_service};
use aiden_testkit::TempRoot;
use aiden_testkit::git::Repo;

/// A one-shot barrier a test can release from another thread.
#[derive(Clone, Default)]
struct Gate {
    state: Arc<(Mutex<bool>, Condvar)>,
}

impl Gate {
    fn new() -> Self {
        Self::default()
    }

    fn wait(&self) {
        let (lock, ready) = &*self.state;
        let mut done = lock.lock().unwrap();
        while !*done {
            done = ready.wait(done).unwrap();
        }
    }

    fn wait_timeout(&self, timeout: Duration) -> bool {
        let (lock, ready) = &*self.state;
        let done = lock.lock().unwrap();
        let (done, _) = ready.wait_timeout(done, timeout).unwrap();
        *done
    }

    fn open(&self) {
        let (lock, ready) = &*self.state;
        *lock.lock().unwrap() = true;
        ready.notify_all();
    }
}

struct CommandLog {
    commands: Arc<Mutex<Vec<Vec<String>>>>,
}

impl CommandLog {
    fn new(service: GitService) -> (GitService, Self) {
        let commands: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let sink = Arc::clone(&commands);
        let service = service.with_command_observer(Arc::new(move |_cwd: &Path, args: &[String]| {
            sink.lock().unwrap().push(args.to_vec());
        }));
        (service, Self { commands })
    }

    fn len(&self) -> usize {
        self.commands.lock().unwrap().len()
    }

    fn count_first(&self, command: &str) -> usize {
        self.commands.lock().unwrap().iter().filter(|args| args.first().map(String::as_str) == Some(command)).count()
    }

    fn clear(&self) {
        self.commands.lock().unwrap().clear();
    }
}

fn service_with_ttl(repo: &Repo, ttl: i64, clock: Option<Arc<FakeClock>>) -> GitService {
    fixture_service(
        repo.root(),
        None,
        Some(Overrides {
            cache_ttl_ms: Some(ttl),
            clock: clock.map(|clock| clock as Arc<dyn aiden_core::Clock>),
            ..Overrides::default()
        }),
    )
}

/// ts: GitService shares cold consumers and validates discovery without warm subprocesses
#[test]
fn shares_cold_consumers_and_validates_discovery_without_warm_subprocesses() {
    let repo = create_repository();
    let (service, log) = CommandLog::new(service_with_ttl(&repo, 60_000, None));
    let service = Arc::new(service);
    let mut threads = Vec::new();
    for _ in 0..10 {
        let service = Arc::clone(&service);
        let path = repo.path().to_path_buf();
        threads.push(std::thread::spawn(move || service.info(&path, None).unwrap()));
    }
    for info in threads {
        let info = info.join().unwrap();
        assert_eq!(info.branch.as_deref(), Some("main"));
        assert_eq!(info.uncommitted, 0);
    }
    assert_eq!(log.len(), 4, "one discovery and status flight for all consumers");
    log.clear();
    for _ in 0..10 {
        assert_eq!(service.info(repo.path(), None).unwrap().branch.as_deref(), Some("main"));
    }
    assert_eq!(log.len(), 0, "warm reads validate filesystem identity without Git processes");
}

/// ts: GitService shares info with branches but keeps external status freshness
#[test]
fn shares_info_with_branches_but_keeps_external_status_freshness() {
    let repo = create_repository();
    let (service, log) = CommandLog::new(service_with_ttl(&repo, 0, None));
    let service = Arc::new(service);
    let info_thread = {
        let service = Arc::clone(&service);
        let path = repo.path().to_path_buf();
        std::thread::spawn(move || service.info(&path, None).unwrap())
    };
    let branches_thread = {
        let service = Arc::clone(&service);
        let path = repo.path().to_path_buf();
        std::thread::spawn(move || service.branches(&path, None).unwrap())
    };
    let info = info_thread.join().unwrap();
    let branches = branches_thread.join().unwrap();
    assert_eq!(info.branch, branches.current);
    assert_eq!(log.count_first("status"), 1);

    log.clear();
    std::fs::write(repo.path().join("external.txt"), "external edit\n").unwrap();
    assert_eq!(service.info(repo.path(), None).unwrap().uncommitted, 1);
    assert_eq!(log.count_first("rev-parse"), 1);
    assert_eq!(log.count_first("status"), 1);
    repo.git(&["switch", "-c", "external-ref"]);
    assert_eq!(service.info(repo.path(), None).unwrap().branch.as_deref(), Some("external-ref"));
    repo.git(&["remote", "add", "example", "https://example.invalid/repo.git"]);
    assert!(service.info(repo.path(), None).unwrap().has_remote);
    assert!(log.count_first("rev-parse") > 0, "config changes rediscover routing");
}

/// ts: GitService does not let one cancelled subscriber cancel another
#[test]
fn does_not_let_one_cancelled_subscriber_cancel_another() {
    let repo = create_repository();
    let started = Gate::new();
    let release = Gate::new();
    let commands: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let sink = Arc::clone(&commands);
    let held = Arc::new(AtomicBool::new(false));
    let service = service_with_ttl(&repo, 1_000, None).with_command_observer({
        let started = started.clone();
        let release = release.clone();
        let held = Arc::clone(&held);
        Arc::new(move |_cwd: &Path, args: &[String]| {
            sink.lock().unwrap().push(args.to_vec());
            if args.first().map(String::as_str) == Some("status") && !held.swap(true, Ordering::SeqCst) {
                started.open();
                release.wait();
            }
        })
    });
    let service = Arc::new(service);
    let owner = CancelToken::new();
    let healthy = CancelToken::new();
    let first = {
        let service = Arc::clone(&service);
        let path = repo.path().to_path_buf();
        let cancel = owner.clone();
        std::thread::spawn(move || service.info(&path, Some(&cancel)))
    };
    let second = {
        let service = Arc::clone(&service);
        let path = repo.path().to_path_buf();
        let cancel = healthy.clone();
        std::thread::spawn(move || service.info(&path, Some(&cancel)))
    };
    started.wait_timeout(Duration::from_secs(10));
    owner.cancel();
    let error = first.join().unwrap().unwrap_err();
    assert_eq!(error.code, aiden_git::GitErrorCode::Aborted);
    release.open();
    assert_eq!(second.join().unwrap().unwrap().branch.as_deref(), Some("main"));
    let statuses =
        commands.lock().unwrap().iter().filter(|args| args.first().map(String::as_str) == Some("status")).count();
    assert_eq!(statuses, 1);
    healthy.cancel();
}

/// ts: GitService abandons cancelled flights and does not publish their late cache results
#[test]
fn abandons_cancelled_flights_and_does_not_publish_their_late_cache_results() {
    let repo = create_repository();
    let started = Gate::new();
    let release = Gate::new();
    let drained = Gate::new();
    let commands: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let sink = Arc::clone(&commands);
    let held = Arc::new(AtomicBool::new(false));
    let service = service_with_ttl(&repo, 60_000, None).with_command_observer({
        let started = started.clone();
        let release = release.clone();
        let drained = drained.clone();
        let held = Arc::clone(&held);
        Arc::new(move |_cwd: &Path, args: &[String]| {
            sink.lock().unwrap().push(args.to_vec());
            if args.first().map(String::as_str) == Some("status") && !held.swap(true, Ordering::SeqCst) {
                started.open();
                release.wait();
                drained.open();
            }
        })
    });
    let service = Arc::new(service);
    let owner = CancelToken::new();
    let pending = {
        let service = Arc::clone(&service);
        let path = repo.path().to_path_buf();
        let cancel = owner.clone();
        std::thread::spawn(move || service.info(&path, Some(&cancel)))
    };
    started.wait_timeout(Duration::from_secs(10));
    owner.cancel();
    assert_eq!(pending.join().unwrap().unwrap_err().code, aiden_git::GitErrorCode::Aborted);
    let after_abort = repo.path().join("after-abort.txt");
    std::fs::write(&after_abort, "new\n").unwrap();
    assert_eq!(service.info(repo.path(), None).unwrap().uncommitted, 1);
    release.open();
    assert!(drained.wait_timeout(Duration::from_secs(10)));
    assert_eq!(service.info(repo.path(), None).unwrap().uncommitted, 1);
    let before = commands.lock().unwrap().len();
    let error = service.review(repo.path(), Some(&owner)).unwrap_err();
    assert_eq!(error.code, aiden_git::GitErrorCode::Aborted);
    assert_eq!(commands.lock().unwrap().len(), before, "an already-aborted review must not discover a repository");
}

/// ts: GitService invalidates read identity for root replacements, aliases and linked pointers
#[test]
fn invalidates_read_identity_for_root_replacements_aliases_and_linked_pointers() {
    let repo = create_repository();
    let replacement = create_repository();
    replacement.git(&["switch", "-c", "replacement"]);
    let service = service_with_ttl(&repo, 60_000, None);
    assert_eq!(service.info(repo.path(), None).unwrap().branch.as_deref(), Some("main"));
    let old = PathBuf::from(format!("{}-old", repo.path().display()));
    std::fs::rename(repo.path(), &old).unwrap();
    std::fs::rename(replacement.path(), repo.path()).unwrap();
    assert_eq!(service.info(repo.path(), None).unwrap().branch.as_deref(), Some("replacement"));
    let alias = repo.path().parent().unwrap().join("alias");
    std::os::unix::fs::symlink(repo.path(), &alias).unwrap();
    assert_eq!(service.info(&alias, None).unwrap().branch.as_deref(), Some("replacement"));
    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&old, &alias).unwrap();
    assert_eq!(service.info(&alias, None).unwrap().branch.as_deref(), Some("main"));
    let linked = repo.path().parent().unwrap().join("linked");
    let other_linked = repo.path().parent().unwrap().join("other-linked");
    fixture_git(
        repo.path(),
        &repo.root().home(),
        &["worktree", "add", "-b", "linked-branch", linked.to_str().unwrap()],
    );
    fixture_git(&old, &repo.root().home(), &["worktree", "add", "-b", "other-branch", other_linked.to_str().unwrap()]);
    assert_eq!(service.info(&linked, None).unwrap().branch.as_deref(), Some("linked-branch"));
    let log = {
        let commands: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let sink = Arc::clone(&commands);
        let service = service.with_command_observer(Arc::new(move |_cwd: &Path, args: &[String]| {
            sink.lock().unwrap().push(args.to_vec());
        }));
        assert_eq!(service.info(&linked, None).unwrap().branch.as_deref(), Some("linked-branch"));
        assert_eq!(commands.lock().unwrap().len(), 0);
        service
    };
    std::fs::copy(other_linked.join(".git"), linked.join(".git")).unwrap();
    assert_eq!(log.info(&linked, None).unwrap().branch.as_deref(), Some("other-branch"));
    // A cached display result must not choose a mutation's repository or branch.
    log.create_branch(&linked, "write-after-pointer-change", None).unwrap();
    let old_head = fixture_git(&old, &repo.root().home(), &["rev-parse", "HEAD"]).trim().to_owned();
    assert_eq!(
        fixture_git(&old, &repo.root().home(), &["rev-parse", "refs/heads/write-after-pointer-change"]).trim(),
        old_head
    );
    let replacement_ref = std::process::Command::new("git")
        .current_dir(repo.path())
        .env_clear()
        .envs(aiden_testkit::git::hardened_env(&repo.root().home()))
        .args(["rev-parse", "refs/heads/write-after-pointer-change"])
        .status()
        .unwrap();
    assert!(!replacement_ref.success());
}

/// ts: GitService retries a read across root replacement and discovers newly nested repositories
#[test]
fn retries_a_read_across_root_replacement_and_discovers_newly_nested_repositories() {
    let repo = create_repository();
    let replacement = create_repository();
    replacement.git(&["switch", "-c", "new-root"]);
    let root = TempRoot::new();
    let repository = root.dir("repository");
    std::fs::rename(repo.path(), &repository).unwrap();
    let old_repository = root.dir("repository-old");
    let replacement_path = root.dir("replacement");
    std::fs::rename(replacement.path(), &replacement_path).unwrap();
    let swapped = Arc::new(AtomicBool::new(false));
    let service = service_with_ttl(&repo, 60_000, None).with_command_observer({
        let swapped = Arc::clone(&swapped);
        let repository = repository.clone();
        let old_repository = old_repository.clone();
        let replacement_path = replacement_path.clone();
        Arc::new(move |_cwd: &Path, args: &[String]| {
            if args.first().map(String::as_str) == Some("status") && !swapped.swap(true, Ordering::SeqCst) {
                std::fs::rename(&repository, &old_repository).unwrap();
                std::fs::rename(&replacement_path, &repository).unwrap();
            }
        })
    });
    assert_eq!(service.info(&repository, None).unwrap().branch.as_deref(), Some("new-root"));
    let nested = repository.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    assert_eq!(service.info(&nested, None).unwrap().branch.as_deref(), Some("new-root"));
    fixture_git(&nested, &repo.root().home(), &["init", "--initial-branch=nested"]);
    assert_eq!(service.info(&nested, None).unwrap().branch.as_deref(), Some("nested"));
}

/// ts: GitService keeps the default freshness deadline and invalidates linked consumers on mutation
#[test]
fn keeps_the_default_freshness_deadline_and_invalidates_linked_consumers_on_mutation() {
    let repo = create_repository();
    let linked = repo.root().path().join("linked-freshness");
    repo.git(&["worktree", "add", "-b", "linked", linked.to_str().unwrap()]);
    let clock = Arc::new(FakeClock::new(1_000));
    let (service, log) = CommandLog::new(service_with_ttl(&repo, 1_000, Some(Arc::clone(&clock))));
    service.info(repo.path(), None).unwrap();
    service.branches(&linked, None).unwrap();
    log.clear();
    service.info(repo.path(), None).unwrap();
    assert_eq!(log.len(), 0);
    clock.advance(1_001);
    std::fs::write(repo.path().join("external-freshness.txt"), "changed\n").unwrap();
    assert_eq!(service.info(repo.path(), None).unwrap().uncommitted, 1);
    assert_eq!(log.len(), 4, "the one-second TTL expires discovery and status");
    service.create_branch(repo.path(), "fresh-mutation", None).unwrap();
    assert!(
        service.branches(&linked, None).unwrap().branches.iter().any(|branch| branch == "fresh-mutation"),
        "a common-directory mutation invalidates a linked consumer immediately"
    );
}

/// rust-only: main's one-second display cache answers a read that `git:changed` asked for with the
/// branch before an outside checkout (`repositorySignature` does not look at `HEAD`).
#[test]
fn a_read_after_an_outside_change_is_not_answered_from_before_it() {
    let repo = create_repository();
    repo.git(&["branch", "other"]);
    let old_read = Gate::new();
    let release = Gate::new();
    let hold = Arc::new(AtomicBool::new(false));
    let service = Arc::new(service_with_ttl(&repo, 60_000, None).with_command_observer({
        let (old_read, release, hold) = (old_read.clone(), release.clone(), Arc::clone(&hold));
        Arc::new(move |_cwd: &Path, args: &[String]| {
            if args.first().map(String::as_str) == Some("status") && hold.swap(false, Ordering::SeqCst) {
                old_read.open();
                release.wait();
            }
        })
    }));
    let current = |service: &GitService| service.branches(repo.path(), None).unwrap().current;
    let shown = |service: &GitService| service.info(repo.path(), None).unwrap().branch;

    // A kept value.
    assert_eq!(current(&service).as_deref(), Some("main"));
    repo.git(&["checkout", "-q", "other"]);
    service.note_outside_change();
    assert_eq!(current(&service).as_deref(), Some("other"));
    assert_eq!(shown(&service).as_deref(), Some("other"));

    // A read under way: Git has answered it, and the checkout comes before it is done.
    service.note_outside_change();
    hold.store(true, Ordering::SeqCst);
    let before = {
        let (service, path) = (Arc::clone(&service), repo.path().to_path_buf());
        std::thread::spawn(move || service.branches(&path, None))
    };
    let started = old_read.wait_timeout(Duration::from_secs(30));
    repo.git(&["checkout", "-q", "main"]);
    service.note_outside_change();
    let (answered, answer) = std::sync::mpsc::channel();
    let after = {
        let (service, path) = (Arc::clone(&service), repo.path().to_path_buf());
        std::thread::spawn(move || answered.send(service.branches(&path, None).unwrap().current))
    };
    // The later read answers while the earlier one is still held.
    let joined = answer.recv_timeout(Duration::from_secs(30));
    release.open();
    before.join().unwrap().unwrap();
    after.join().unwrap().ok();
    assert!(started, "the earlier read reached Git");
    assert_eq!(joined.expect("the later read waited for the earlier one").as_deref(), Some("main"));
    // What the earlier read kept is not used either.
    assert_eq!(current(&service).as_deref(), Some("main"));
    assert_eq!(shown(&service).as_deref(), Some("main"));
}

/// ts: GitService keeps nested readers independent across ancestor replacement
#[test]
fn keeps_nested_readers_independent_across_ancestor_replacement() {
    let repo = create_repository();
    let replacement = create_repository();
    let root = TempRoot::new();
    let repository = root.dir("repository");
    std::fs::rename(repo.path(), &repository).unwrap();
    let replacement_path = root.dir("replacement");
    std::fs::rename(replacement.path(), &replacement_path).unwrap();
    std::fs::create_dir_all(repository.join("nested")).unwrap();
    std::fs::create_dir_all(replacement_path.join("nested")).unwrap();
    fixture_git(&replacement_path, &repo.root().home(), &["switch", "-c", "new-ancestor"]);
    let started = Gate::new();
    let release = Gate::new();
    let later_status = Gate::new();
    let held = Arc::new(AtomicBool::new(false));
    let service = service_with_ttl(&repo, 60_000, None).with_command_observer({
        let started = started.clone();
        let release = release.clone();
        let later_status = later_status.clone();
        let held = Arc::clone(&held);
        Arc::new(move |_cwd: &Path, args: &[String]| {
            if args.first().map(String::as_str) == Some("status") {
                if !held.swap(true, Ordering::SeqCst) {
                    started.open();
                    release.wait();
                } else {
                    later_status.open();
                }
            }
        })
    });
    let service = Arc::new(service);
    let nested = repository.join("nested");
    let earlier = {
        let service = Arc::clone(&service);
        let nested = nested.clone();
        std::thread::spawn(move || service.info(&nested, None))
    };
    assert!(started.wait_timeout(Duration::from_secs(10)));
    let backup = root.dir("repository-old");
    std::fs::rename(&repository, &backup).unwrap();
    std::fs::rename(&replacement_path, &repository).unwrap();
    let later = {
        let service = Arc::clone(&service);
        let nested = repository.join("nested");
        std::thread::spawn(move || service.info(&nested, None))
    };
    assert!(
        later_status.wait_timeout(Duration::from_secs(5)),
        "a replacement ancestor must not join the previous ancestor's flight"
    );
    assert_eq!(later.join().unwrap().unwrap().branch.as_deref(), Some("new-ancestor"));
    release.open();
    drop(earlier.join().unwrap());
}

/// ts: GitService retries a read that crosses a mutation epoch
#[test]
fn retries_a_read_that_crosses_a_mutation_epoch() {
    let repo = create_repository();
    let started = Gate::new();
    let release = Gate::new();
    let held = Arc::new(AtomicBool::new(false));
    let service = service_with_ttl(&repo, 5_000, None).with_command_observer({
        let started = started.clone();
        let release = release.clone();
        let held = Arc::clone(&held);
        Arc::new(move |_cwd: &Path, args: &[String]| {
            if args.first().map(String::as_str) == Some("status") && !held.swap(true, Ordering::SeqCst) {
                started.open();
                release.wait();
            }
        })
    });
    let service = Arc::new(service);
    let pending = {
        let service = Arc::clone(&service);
        let path = repo.path().to_path_buf();
        std::thread::spawn(move || service.info(&path, None))
    };
    assert!(started.wait_timeout(Duration::from_secs(10)), "the delayed status read should start before the mutation");
    service.create_branch(repo.path(), "feature/during-read", None).unwrap();
    release.open();
    assert_eq!(pending.join().unwrap().unwrap().branch.as_deref(), Some("feature/during-read"));
    assert_eq!(service.info(repo.path(), None).unwrap().branch.as_deref(), Some("feature/during-read"));
}

/// ts: GitService lets a cancelled read leave the queue behind a slow mutation
#[test]
fn lets_a_cancelled_read_leave_the_queue_behind_a_slow_mutation() {
    let repo = create_repository();
    let root = repo.root().path().to_path_buf();
    let started = root.join("switch-started");
    let wrapper = crate::support::write_script(
        &root.join("slow-switch-git"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = switch ]; then\n  : > '{}'\n  sleep 3\nfi\nexec /usr/bin/git \"$@\"\n",
            started.display()
        ),
    );
    let service = std::sync::Arc::new(fixture_service(
        repo.root(),
        Some(&wrapper),
        Some(Overrides { cache_ttl_ms: Some(0), ..Overrides::default() }),
    ));
    let mutation = {
        let service = std::sync::Arc::clone(&service);
        let path = repo.path().to_path_buf();
        std::thread::spawn(move || service.create_branch(&path, "feature/slow", None))
    };
    assert!(crate::support::wait_for_file(&started, Duration::from_secs(10)));
    let cancel = CancelToken::new();
    let read = {
        let service = std::sync::Arc::clone(&service);
        let path = repo.path().to_path_buf();
        let cancel = cancel.clone();
        std::thread::spawn(move || service.worktrees(&path, Some(&cancel)))
    };
    aiden_git::runner::pause(Duration::from_millis(500));
    let clock = aiden_core::SystemClock::new();
    let aborted_at = aiden_core::Clock::monotonic(&clock);
    cancel.cancel();
    assert_eq!(read.join().unwrap().unwrap_err().code, aiden_git::GitErrorCode::Aborted);
    assert!(
        aiden_core::Clock::monotonic(&clock).saturating_sub(aborted_at) < Duration::from_secs(1),
        "the cancelled read must not wait for the mutation"
    );
    mutation.join().unwrap().unwrap();
    assert_eq!(repo.git(&["branch", "--show-current"]).trim(), "feature/slow");
}

/// ts: GitService retries config and linked common-directory changes during discovery
#[test]
fn retries_config_and_linked_common_directory_changes_during_discovery() {
    let repo = create_repository();
    let other = create_repository();
    let home = repo.root().home();
    let moved = Arc::new(AtomicBool::new(false));
    let service = service_with_ttl(&repo, 60_000, None).with_command_observer({
        let moved = Arc::clone(&moved);
        let repository = repo.path().to_path_buf();
        let other = other.path().to_path_buf();
        let home = home.clone();
        Arc::new(move |_cwd: &Path, args: &[String]| {
            if args.first().map(String::as_str) == Some("rev-parse")
                && args.iter().any(|arg| arg == "--show-toplevel")
                && !moved.swap(true, Ordering::SeqCst)
            {
                fixture_git(&repository, &home, &["config", "core.worktree", other.to_str().unwrap()]);
            }
        })
    });
    service.info(repo.path(), None).unwrap();
    let review = service.review(repo.path(), None).unwrap();
    assert!(
        !review.commit.repository_root,
        "a racing core.worktree change cannot authorize a root-only display capability"
    );
    assert_eq!(
        PathBuf::from(fixture_git(repo.path(), &home, &["rev-parse", "--show-toplevel"]).trim()),
        std::fs::canonicalize(other.path()).unwrap()
    );

    fixture_git(repo.path(), &home, &["config", "--unset", "core.worktree"]);
    let linked = repo.path().parent().unwrap().join("linked-routing-race");
    fixture_git(repo.path(), &home, &["worktree", "add", "-b", "linked-routing", linked.to_str().unwrap()]);
    fixture_git(other.path(), &home, &["branch", "other-only"]);
    let admin = PathBuf::from(fixture_git(&linked, &home, &["rev-parse", "--absolute-git-dir"]).trim());
    let other_common = std::fs::canonicalize(other.path().join(".git")).unwrap();
    let (linked_service, log) = CommandLog::new(service_with_ttl(&repo, 60_000, None));
    let switched = Arc::new(AtomicBool::new(false));
    let linked_service = linked_service.with_command_interceptor({
        let switched = Arc::clone(&switched);
        let home = home.clone();
        Arc::new(move |cwd: &Path, args: &[String]| {
            if args.first().map(String::as_str) != Some("rev-parse")
                || !args.iter().any(|arg| arg == "--git-common-dir")
                || switched.swap(true, Ordering::SeqCst)
            {
                return None;
            }
            let pointer = admin.join("commondir");
            let old = admin.join("commondir-old");
            std::fs::rename(&pointer, &old).unwrap();
            let missing = std::process::Command::new("git")
                .current_dir(cwd)
                .env_clear()
                .envs([("HOME", home.to_str().unwrap()), ("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")])
                .args(["rev-parse", "--show-toplevel"])
                .output()
                .unwrap();
            std::fs::write(&pointer, format!("{}\n", other_common.display())).unwrap();
            std::fs::remove_file(&old).unwrap();
            assert!(!missing.status.success(), "discovery must fail while its common-directory pointer is absent");
            Some(aiden_git::GitError::new(
                aiden_git::GitErrorCode::CommandFailed,
                String::from_utf8_lossy(&missing.stderr).into_owned(),
            ))
        })
    });
    let branches = linked_service.branches(&linked, None).unwrap();
    assert!(branches.branches.iter().any(|branch| branch == "other-only"), "{:?}", branches.branches);
    let rediscoveries = log
        .commands
        .lock()
        .unwrap()
        .iter()
        .filter(|args| {
            args.first().map(String::as_str) == Some("rev-parse")
                && args.get(1).map(String::as_str) == Some("--is-inside-work-tree")
        })
        .count();
    assert_eq!(rediscoveries, 2, "changed commondir must rediscover the mutation epoch owner");
    // Mutation in the new common dir must invalidate the linked display cache.
    linked_service.create_branch(other.path(), "after-routing-race", None).unwrap();
    assert!(linked_service.branches(&linked, None).unwrap().branches.iter().any(|b| b == "after-routing-race"));
}

/// ts: GitService validates public info after joining branch-owned status work
#[test]
fn validates_public_info_after_joining_branch_owned_status_work() {
    let repo = create_repository();
    let replacement = create_repository();
    replacement.git(&["switch", "-c", "new-root"]);
    let status_started = Gate::new();
    let release_status = Gate::new();
    let info_joined = Gate::new();
    let held = Arc::new(AtomicBool::new(false));
    let subscriptions: Arc<Mutex<std::collections::HashMap<String, usize>>> = Arc::default();
    let service = service_with_ttl(&repo, 60_000, None)
        .with_command_observer({
            let held = Arc::clone(&held);
            let status_started = status_started.clone();
            let release_status = release_status.clone();
            Arc::new(move |_cwd: &Path, args: &[String]| {
                if args.first().map(String::as_str) == Some("status") && !held.swap(true, Ordering::SeqCst) {
                    status_started.open();
                    release_status.wait();
                }
            })
        })
        .with_flight_observer({
            let subscriptions = Arc::clone(&subscriptions);
            let info_joined = info_joined.clone();
            Arc::new(move |key: &str| {
                if !key.starts_with('[') {
                    return;
                }
                let kind: Vec<String> = serde_json::from_str(key).unwrap();
                let mut subscriptions = subscriptions.lock().unwrap();
                let count = subscriptions.entry(kind[0].clone()).or_insert(0);
                *count += 1;
                // Both the prior mixed flight and the distinct raw-status flight must have
                // admitted the second subscriber before replacing the repository.
                if (kind[0] == "info" || kind[0] == "repository-info") && *count == 2 {
                    info_joined.open();
                }
            })
        });
    let service = Arc::new(service);
    let path = repo.path().to_path_buf();
    let branches = {
        let service = Arc::clone(&service);
        let path = path.clone();
        std::thread::spawn(move || service.branches(&path, None))
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert!(status_started.wait_timeout(Duration::from_secs(30)), "branches started its status read");
        let info = {
            let service = Arc::clone(&service);
            let path = path.clone();
            std::thread::spawn(move || service.info(&path, None))
        };
        assert!(info_joined.wait_timeout(Duration::from_secs(30)), "info joined the branch-owned status work");
        let old = PathBuf::from(format!("{}-old", path.display()));
        std::fs::rename(&path, &old).unwrap();
        std::fs::rename(replacement.path(), &path).unwrap();
        release_status.open();
        assert_eq!(info.join().unwrap().unwrap().branch.as_deref(), Some("new-root"));
    }));
    release_status.open();
    let branches = branches.join().unwrap();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    assert_eq!(branches.unwrap().current.as_deref(), Some("new-root"));
}

/// ts: GitService keeps indirect core.worktree readers independent across ancestor replacement
#[test]
fn keeps_indirect_core_worktree_readers_independent_across_ancestor_replacement() {
    let repo = create_repository();
    let home = repo.root().home();
    let repository = repo.path().to_path_buf();
    let checkout = repository.parent().unwrap().to_path_buf();
    std::fs::copy(repository.join("README.md"), checkout.join("README.md")).unwrap();
    fixture_git(&repository, &home, &["config", "core.worktree", checkout.to_str().unwrap()]);
    assert_eq!(fixture_git(&repository, &home, &["rev-parse", "--is-inside-work-tree"]).trim(), "true");
    let started = Gate::new();
    let release = Gate::new();
    let later_status = Gate::new();
    let held = Arc::new(AtomicBool::new(false));
    let initial_count = Arc::new(Mutex::new(0_u64));
    let service = Arc::new(service_with_ttl(&repo, 60_000, None).with_command_observer({
        let (started, release, later_status) = (started.clone(), release.clone(), later_status.clone());
        let held = Arc::clone(&held);
        let initial_count = Arc::clone(&initial_count);
        let observed = repository.clone();
        let home = home.clone();
        Arc::new(move |_cwd: &Path, args: &[String]| {
            if args.first().map(String::as_str) != Some("status") {
                return;
            }
            if !held.swap(true, Ordering::SeqCst) {
                // `parseGitStatus(result.stdout).uncommitted` of the held read.
                let porcelain = fixture_git(&observed, &home, &["status", "--porcelain"]);
                *initial_count.lock().unwrap() = porcelain.lines().filter(|line| !line.is_empty()).count() as u64;
                started.open();
                release.wait();
            } else {
                later_status.open();
            }
        })
    }));
    let earlier = {
        let service = Arc::clone(&service);
        let repository = repository.clone();
        std::thread::spawn(move || service.info(&repository, None))
    };
    let previous = PathBuf::from(format!("{}-old", checkout.display()));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert!(started.wait_timeout(Duration::from_secs(30)), "expected status admission");
        std::fs::rename(&checkout, &previous).unwrap();
        std::fs::create_dir(&checkout).unwrap();
        std::fs::rename(previous.join(repository.file_name().unwrap()), &repository).unwrap();
        std::fs::copy(repository.join("README.md"), checkout.join("README.md")).unwrap();
        std::fs::write(checkout.join("fresh.txt"), "new checkout\n").unwrap();
        let later = {
            let service = Arc::clone(&service);
            let repository = repository.clone();
            std::thread::spawn(move || service.info(&repository, None))
        };
        assert!(
            later_status.wait_timeout(Duration::from_secs(5)),
            "indirect checkout joined a prior root's status flight"
        );
        let later = later.join().unwrap().unwrap();
        assert_eq!(later.uncommitted, *initial_count.lock().unwrap() + 1);
    }));
    release.open();
    let _earlier = earlier.join();
    let _ignored = std::fs::remove_dir_all(&previous);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// A publication the service made, in order (`Publication` is borrowed; keep what the test reads).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Published {
    Info { branch: Option<String>, current: Option<String> },
    Branches { current: Option<String> },
}

/// ts: GitService rejects late cache publications from a replaced root across aliases
#[test]
fn rejects_late_cache_publications_from_a_replaced_root_across_aliases() {
    for kind in ["info", "branches"] {
        let repository = create_repository();
        let replacement = create_repository();
        fixture_git(replacement.path(), &replacement.root().home(), &["switch", "-c", "after-swap"]);
        let alias = repository.path().parent().unwrap().join("second-reader");
        drop(std::fs::remove_file(&alias));
        std::os::unix::fs::symlink(repository.path(), &alias).unwrap();
        let published: Arc<Mutex<Vec<Published>>> = Arc::default();
        let sink = Arc::clone(&published);
        let held = Arc::new(AtomicBool::new(false));
        let reading_new_root = Arc::new(AtomicBool::new(false));
        let new_root_started = Gate::new();
        let status_gate = Gate::new();
        let release_old_read = Gate::new();
        let kind_owned = kind.to_owned();
        let intercept = {
            let held = Arc::clone(&held);
            let reading_new_root = Arc::clone(&reading_new_root);
            let status_gate = status_gate.clone();
            let release_old_read = release_old_read.clone();
            Arc::new(move |_cwd: &Path, args: &[String]| {
                let first = args.first().map(String::as_str);
                let hold = if kind_owned == "info" {
                    first == Some("status")
                } else {
                    first == Some("for-each-ref") && args.iter().any(|arg| arg == "refs/heads")
                };
                if hold && !held.swap(true, Ordering::SeqCst) {
                    // A complete old command batch is held: the fixture tests late publication,
                    // not a missing root.
                    status_gate.open();
                    release_old_read.wait();
                } else if reading_new_root.load(Ordering::SeqCst)
                    && first == Some("rev-parse")
                    && args.iter().any(|arg| arg == "--git-common-dir")
                {
                    new_root_started.open();
                }
                None
            }) as aiden_git::read_cache::CommandInterceptor
        };
        let service = service_with_ttl(&repository, 60_000, None)
            .with_command_interceptor(intercept)
            .with_publication_observer(Arc::new(move |publication| {
                sink.lock().unwrap().push(match publication {
                    aiden_git::read_cache::Publication::Info(info) => {
                        Published::Info { branch: info.branch.clone(), current: None }
                    }
                    aiden_git::read_cache::Publication::Branches(branches) => {
                        Published::Branches { current: branches.current.clone() }
                    }
                });
            }));
        let service = Arc::new(service);
        let old_read = {
            let service = Arc::clone(&service);
            let path = repository.path().to_path_buf();
            let kind = kind.to_owned();
            std::thread::spawn(move || {
                if kind == "info" {
                    service.info(&path, None).map(|info| info.branch)
                } else {
                    service.branches(&path, None).map(|branches| branches.current)
                }
            })
        };
        status_gate.wait();
        std::fs::rename(repository.path(), repository.path().with_extension("old")).unwrap();
        std::fs::rename(replacement.path(), repository.path()).unwrap();
        reading_new_root.store(true, Ordering::SeqCst);
        let new_value = if kind == "info" {
            service.info(&alias, None).unwrap().branch
        } else {
            service.branches(&alias, None).unwrap().current
        };
        assert_eq!(new_value.as_deref(), Some("after-swap"), "{kind} must not reuse the old identity's late result");
        if kind == "branches" {
            assert!(service.branches(&alias, None).unwrap().branches.iter().any(|branch| branch == "after-swap"));
        }
        release_old_read.open();
        let old_value = old_read.join().unwrap().unwrap();
        assert_eq!(old_value.as_deref(), Some("after-swap"), "{kind} late read must be validated against the new root");
        // The old identity's publication is in the cache under the old signature only: a later
        // read of the new root is the new root's value.
        let again = if kind == "info" {
            service.info(repository.path(), None).unwrap().branch
        } else {
            service.branches(repository.path(), None).unwrap().current
        };
        assert_eq!(again.as_deref(), Some("after-swap"));
        assert!(
            published
                .lock()
                .unwrap()
                .iter()
                .any(|entry| matches!(entry, Published::Info { branch, .. } if branch.as_deref() == Some("main"))
                    || matches!(entry, Published::Branches { current } if current.as_deref() == Some("main"))),
            "{kind}: the old read published its late value"
        );
    }
}

/// ts: GitService verifies cached counts against the file opened after path resolution
#[test]
fn verifies_cached_counts_against_the_file_opened_after_path_resolution() {
    let repo = create_repository();
    let file = repo.path().join("cached-count.txt");
    std::fs::write(&file, "one\n").unwrap();
    let canonical = std::fs::canonicalize(&file).unwrap();
    let service = fixture_service(repo.root(), None, Some(Overrides { cache_ttl_ms: Some(0), ..Overrides::default() }));
    assert_eq!(service.review(repo.path(), None).unwrap().files[0].additions, Some(1));
    let replaced = Arc::new(AtomicBool::new(false));
    let replaced_in_hook = Arc::clone(&replaced);
    let replacement_path = repo.path().join("cached-count.replacement");
    let hooks = aiden_git::ReviewFsHooks {
        canonicalize: Some(Arc::new(move |path: &Path| {
            let value = std::fs::canonicalize(path);
            if value.as_ref().is_ok_and(|resolved| *resolved == canonical)
                && !replaced_in_hook.swap(true, Ordering::SeqCst)
            {
                std::fs::write(&replacement_path, "two\nrows\n").unwrap();
                std::fs::rename(&replacement_path, &file).unwrap();
            }
            value
        })),
        ..aiden_git::ReviewFsHooks::default()
    };
    let service = service.with_review_fs_hooks(hooks);
    let raced = service.review(repo.path(), None).unwrap();
    assert!(replaced.load(Ordering::SeqCst));
    assert_eq!(raced.files[0].additions, None, "a replaced path must not receive the prior inode's cached count");
    assert_eq!(raced.summary.unavailable_stats, 1);
    assert_eq!(service.review(repo.path(), None).unwrap().files[0].additions, Some(2));
}

/// ts: GitService reuses proven snapshot symlink counts without extra budgeted target reads
#[test]
fn reuses_proven_snapshot_symlink_counts_without_extra_budgeted_target_reads() {
    let repo = create_repository();
    let link = repo.path().join("link.txt");
    std::os::unix::fs::symlink("first", &link).unwrap();
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let replace_with: Arc<Mutex<Option<String>>> = Arc::default();
    let hooks = {
        let reads = Arc::clone(&reads);
        let replace_with = Arc::clone(&replace_with);
        let link = link.clone();
        aiden_git::ReviewFsHooks {
            read_link: Some(Arc::new(move |path: &Path| {
                let value = std::fs::read_link(path);
                if path.ends_with("link.txt") {
                    reads.fetch_add(1, Ordering::SeqCst);
                    if let Some(target) = replace_with.lock().unwrap().take() {
                        std::fs::remove_file(&link).unwrap();
                        std::os::unix::fs::symlink(target, &link).unwrap();
                    }
                }
                value
            })),
            ..aiden_git::ReviewFsHooks::default()
        }
    };
    let service = fixture_service(repo.root(), None, Some(Overrides { cache_ttl_ms: Some(0), ..Overrides::default() }))
        .with_tuning(aiden_git::GitServiceTuning {
            review_stats_max_bytes: Some(0),
            ..aiden_git::GitServiceTuning::default()
        })
        .with_review_fs_hooks(hooks);
    let review = service.review(repo.path(), None).unwrap();
    assert_eq!(review.files[0].additions, Some(1), "stable snapshot data needs no statistics byte budget");
    assert_eq!(reads.load(Ordering::SeqCst), 1, "only the snapshot reads the link target");
    for target in ["a\nb\n!", &"longer-target".repeat(50)] {
        *replace_with.lock().unwrap() = Some(target.to_owned());
        reads.store(0, Ordering::SeqCst);
        let raced = service.review(repo.path(), None).unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(raced.files[0].additions, None, "a replaced link must lose its count proof");
        assert_eq!(raced.summary.unavailable_stats, 1);
    }
}

/// ts: GitService never rereads replaced symlink targets against an obsolete byte reservation
#[test]
fn never_rereads_replaced_symlink_targets_against_an_obsolete_byte_reservation() {
    let repo = create_repository();
    let link = repo.path().join("racing-link.txt");
    std::os::unix::fs::symlink("first", &link).unwrap();
    for target in ["a\nb\n!", &"longer-target".repeat(50)] {
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("first", &link).unwrap();
        let snapshot_finished = Arc::new(AtomicBool::new(false));
        let replacement: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(Some(target.to_owned())));
        let fallback_bytes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hooks = {
            let snapshot_finished_metadata = Arc::clone(&snapshot_finished);
            let snapshot_finished_link = Arc::clone(&snapshot_finished);
            let replacement = Arc::clone(&replacement);
            let fallback_bytes = Arc::clone(&fallback_bytes);
            let link = link.clone();
            aiden_git::ReviewFsHooks {
                after_snapshot: Some(Arc::new(move || snapshot_finished.store(true, Ordering::SeqCst))),
                symlink_metadata: Some(Arc::new(move |path: &Path| {
                    let value = std::fs::symlink_metadata(path);
                    if snapshot_finished_metadata.load(Ordering::SeqCst)
                        && path.ends_with("racing-link.txt")
                        && let Some(target) = replacement.lock().unwrap().take()
                    {
                        std::fs::remove_file(&link).unwrap();
                        std::os::unix::fs::symlink(target, &link).unwrap();
                    }
                    value
                })),
                read_link: Some(Arc::new(move |path: &Path| {
                    let value = std::fs::read_link(path);
                    if snapshot_finished_link.load(Ordering::SeqCst) && path.ends_with("racing-link.txt") {
                        fallback_bytes.fetch_add(
                            value.as_ref().map(|target| target.to_string_lossy().len()).unwrap_or(0),
                            Ordering::SeqCst,
                        );
                    }
                    value
                })),
                ..aiden_git::ReviewFsHooks::default()
            }
        };
        let service =
            fixture_service(repo.root(), None, Some(Overrides { cache_ttl_ms: Some(0), ..Overrides::default() }))
                .with_tuning(aiden_git::GitServiceTuning {
                    review_stats_max_bytes: Some(6),
                    ..aiden_git::GitServiceTuning::default()
                })
                .with_review_fs_hooks(hooks);
        let review = service.review(repo.path(), None).unwrap();
        assert!(replacement.lock().unwrap().is_none(), "the fixture must replace the link after the fallback lstat");
        assert_eq!(review.files[0].additions, None);
        assert_eq!(review.summary.unavailable_stats, 1);
        assert!(
            fallback_bytes.load(Ordering::SeqCst) <= 6,
            "fallback target IO must fit the reserved aggregate budget even if the link grows"
        );
    }
}

/// Rust-only (main: `diff`, `reviewSnapshotOnly`): one file's changes ask Git for the state of the
/// tree before and after, and count no lines of the other files.
#[test]
fn one_files_changes_do_not_run_the_whole_review_twice() {
    let repo = create_repository();
    std::fs::write(repo.path().join("README.md"), "changed\n").unwrap();
    std::fs::write(repo.path().join("other.txt"), "new\n").unwrap();
    // A Git that writes down what it is asked.
    let (git, log) = (repo.root().path().join("git-that-logs"), repo.root().path().join("asked.log"));
    std::fs::write(&git, format!("#!/bin/sh\necho \"$*\" >> '{}'\nexec git \"$@\"\n", log.display())).unwrap();
    std::fs::set_permissions(&git, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let service = fixture_service(repo.root(), git.to_str(), None);
    let review = service.review(repo.path(), None).unwrap();
    let expected_snapshot = review.commit.snapshot.expect("a snapshot");
    std::fs::write(&log, "").unwrap();

    let input = aiden_git::DiffInput { expected_snapshot: expected_snapshot.clone(), path: "README.md".to_owned() };
    assert!(service.diff(repo.path(), &input, None).unwrap().patch.contains("+changed"));
    let asked = std::fs::read_to_string(&log).unwrap();
    let mut asked: Vec<&str> = asked.lines().collect();
    asked.retain(|args| !args.starts_with("rev-parse"));
    assert!(!asked.iter().any(|args| args.contains("--numstat") || args.starts_with("var ")), "{asked:#?}");
    assert_eq!(asked.iter().filter(|args| args.contains(" status ")).count(), 2, "{asked:#?}");
    assert_eq!(asked.len(), 5, "{asked:#?}");

    // The check behind it still holds.
    std::fs::write(repo.path().join("other.txt"), "newer and longer\n").unwrap();
    let stale = service.diff(repo.path(), &input, None).unwrap_err();
    assert_eq!(stale.code, aiden_git::GitErrorCode::StaleSnapshot);
}

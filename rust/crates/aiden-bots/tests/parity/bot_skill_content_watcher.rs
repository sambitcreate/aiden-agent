//! port-of: main/services/bot-skill-content-watcher.test.ts

use std::fs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_bots::runtime_inventory_lease::bot_runtime_inventory_leases;
use aiden_bots::skill_content_watcher::BotSkillContentWatcher;
use tempfile::tempdir;

fn wait_until(timeout: Duration, pred: impl Fn() -> bool) -> bool {
    let deadline = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) + timeout.as_millis() as i64;
    let pair = (Mutex::new(()), Condvar::new());
    while !pred() {
        if aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) >= deadline {
            return false;
        }
        let g = pair.0.lock().unwrap();
        let _ = pair.1.wait_timeout(g, Duration::from_millis(5)).unwrap();
    }
    true
}

/// ts: editing an admitted discovered skill aborts the live Bot inventory lease
#[test]
fn editing_an_admitted_discovered_skill_aborts_the_live_bot_inventory_lease() {
    let dir = tempdir().unwrap();
    let skill_dir = dir.path().join("skill");
    fs::create_dir_all(&skill_dir).unwrap();
    let skill_file = skill_dir.join("SKILL.md");
    fs::write(&skill_file, "---\nname: Skill\n---\nBefore\n").unwrap();

    let watcher = BotSkillContentWatcher::new_default();
    watcher.watch_skill_files(std::slice::from_ref(&skill_file));
    let lease = bot_runtime_inventory_leases().acquire();
    fs::write(&skill_file, "---\nname: Skill\n---\nAfter\n").unwrap();

    assert!(wait_until(Duration::from_secs(2), || lease.signal().aborted()));
    assert!(lease.signal().aborted());
    assert!(lease.assert_current().unwrap_err().to_string().contains("capabilities changed"));
    watcher.dispose();
}

/// ts: watcher ignores unrelated files beside a skill
#[test]
fn watcher_ignores_unrelated_files_beside_a_skill() {
    let dir = tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    fs::write(&skill_file, "Skill").unwrap();
    let changes = Arc::new(AtomicUsize::new(0));
    let ch = changes.clone();
    let watcher = BotSkillContentWatcher::new(Arc::new(move || {
        ch.fetch_add(1, Ordering::SeqCst);
    }));
    watcher.watch_skill_files(&[skill_file]);
    changes.store(0, Ordering::SeqCst);

    fs::write(dir.path().join("notes.txt"), "Unrelated").unwrap();
    watcher.deliver_event(dir.path(), Some("notes.txt"));
    assert!(!wait_until(Duration::from_millis(600), || changes.load(Ordering::SeqCst) > 0));
    assert_eq!(changes.load(Ordering::SeqCst), 0);
    watcher.dispose();
}

/// ts: a watched edit invalidates a warm runtime skill snapshot immediately
#[test]
fn a_watched_edit_invalidates_a_warm_runtime_skill_snapshot_immediately() {
    let dir = tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    fs::write(&skill_file, "Before").unwrap();

    let cache: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let c_inv = cache.clone();
    let changed = Arc::new(AtomicBool::new(false));
    let ch_c = changed.clone();
    let watcher = BotSkillContentWatcher::new(Arc::new(move || {
        *c_inv.lock().unwrap() = None;
        ch_c.store(true, Ordering::SeqCst);
    }));
    watcher.watch_skill_files(std::slice::from_ref(&skill_file));

    let snapshot = || -> String {
        let mut g = cache.lock().unwrap();
        if let Some(ref cached) = *g {
            return cached.clone();
        }
        let fresh = fs::read_to_string(&skill_file).unwrap();
        *g = Some(fresh.clone());
        fresh
    };

    assert_eq!(snapshot(), "Before");
    fs::write(&skill_file, "After").unwrap();
    assert!(wait_until(Duration::from_secs(2), || changed.load(Ordering::SeqCst)));
    assert_eq!(snapshot(), "After");
    watcher.dispose();
}

/// ts: each delivered skill event invalidates independently of delayed earlier events
#[test]
fn each_delivered_skill_event_invalidates_independently_of_delayed_earlier_events() {
    let dir = tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    fs::write(&skill_file, "Before").unwrap();

    let delivering: Arc<Mutex<Option<(std::thread::ThreadId, String)>>> = Arc::new(Mutex::new(None));
    let observations: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let del_c = delivering.clone();
    let obs_c = observations.clone();
    let sf_c = skill_file.clone();
    let watcher = BotSkillContentWatcher::new(Arc::new(move || {
        let tid = std::thread::current().id();
        if let Some((etid, ref ev)) = *del_c.lock().unwrap()
            && etid == tid
        {
            obs_c.lock().unwrap().push((ev.clone(), fs::read_to_string(&sf_c).unwrap()));
        }
    }));
    watcher.watch_skill_files(std::slice::from_ref(&skill_file));

    let deliver = |id: &str, filename: Option<&str>| {
        *delivering.lock().unwrap() = Some((std::thread::current().id(), id.to_owned()));
        watcher.deliver_event(dir.path(), filename);
        *delivering.lock().unwrap() = None;
    };
    let observed = |id: &str| -> Vec<(String, String)> {
        observations.lock().unwrap().iter().filter(|(e, _)| e == id).cloned().collect()
    };

    let staged = dir.path().join("SKILL.md.tmp");
    fs::write(&staged, "Replacement").unwrap();
    fs::rename(&staged, &skill_file).unwrap();
    deliver("delayed temp notification", None);
    assert_eq!(observed("delayed temp notification"), vec![("delayed temp notification".into(), "Replacement".into())]);
    assert!(observed("atomic replacement").is_empty());
    deliver("atomic replacement", Some("SKILL.md"));
    assert_eq!(observed("atomic replacement"), vec![("atomic replacement".into(), "Replacement".into())]);

    fs::write(&skill_file, "After replacement").unwrap();
    deliver("delayed replacement notification", Some("SKILL.md"));
    assert_eq!(
        observed("delayed replacement notification"),
        vec![("delayed replacement notification".into(), "After replacement".into())]
    );
    assert!(observed("later edit").is_empty());
    deliver("later edit", Some("SKILL.md"));
    assert_eq!(observed("later edit"), vec![("later edit".into(), "After replacement".into())]);
    watcher.dispose();
}

/// ts: real filesystem smoke observes current content across an atomic save and edit
#[test]
fn real_filesystem_smoke_observes_current_content_across_an_atomic_save_and_edit() {
    let dir = tempdir().unwrap();
    let skill_dir = dir.path().join("skill");
    fs::create_dir_all(&skill_dir).unwrap();
    let skill_file = skill_dir.join("SKILL.md");
    fs::write(&skill_file, "Before").unwrap();

    let observed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let ob_c = observed.clone();
    let sf_c = skill_file.clone();
    let watcher = BotSkillContentWatcher::new(Arc::new(move || {
        let text = fs::read_to_string(&sf_c).unwrap_or_else(|_| "<unreadable>".into());
        ob_c.lock().unwrap().push(text);
    }));
    let staged = dir.path().join("SKILL.md.tmp");
    fs::write(&staged, "Replacement").unwrap();
    watcher.watch_skill_files(std::slice::from_ref(&skill_file));
    fs::rename(&staged, &skill_file).unwrap();
    fs::write(&skill_file, "After replacement").unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        observed.lock().unwrap().iter().any(|c| c == "After replacement")
    }));
    watcher.dispose();
}

/// ts: disposal fences an in-flight skill registration
#[test]
fn disposal_fences_an_in_flight_skill_registration() {
    let dir = tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    fs::write(&skill_file, "Before").unwrap();

    let changes = Arc::new(AtomicUsize::new(0));
    let ch = changes.clone();
    let watcher = Arc::new(BotSkillContentWatcher::new(Arc::new(move || {
        ch.fetch_add(1, Ordering::SeqCst);
    })));
    let w_dis = watcher.clone();
    watcher.watch_skill_files_with_hook(std::slice::from_ref(&skill_file), move || {
        w_dis.dispose();
    });
    assert_eq!(watcher.watched_directory_count(), 0);
    fs::write(&skill_file, "After disposal").unwrap();
    assert!(!wait_until(Duration::from_millis(600), || changes.load(Ordering::SeqCst) > 0));
    assert_eq!(changes.load(Ordering::SeqCst), 0);
}

/// ts: disposed skill watchers cannot be registered again
#[test]
fn disposed_skill_watchers_cannot_be_registered_again() {
    let dir = tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    fs::write(&skill_file, "Before").unwrap();

    let changes = Arc::new(AtomicUsize::new(0));
    let ch = changes.clone();
    let watcher = BotSkillContentWatcher::new(Arc::new(move || {
        ch.fetch_add(1, Ordering::SeqCst);
    }));
    watcher.dispose();
    watcher.watch_skill_files(std::slice::from_ref(&skill_file));
    assert_eq!(watcher.watched_directory_count(), 0);
    fs::write(&skill_file, "After disposal").unwrap();
    assert!(!wait_until(Duration::from_millis(600), || changes.load(Ordering::SeqCst) > 0));
    assert_eq!(changes.load(Ordering::SeqCst), 0);
}

/// ts: disposal closes installed watchers and permits a fresh independent instance
#[test]
fn disposal_closes_installed_watchers_and_permits_a_fresh_independent_instance() {
    let dir = tempdir().unwrap();
    let skill_file = dir.path().join("SKILL.md");
    fs::write(&skill_file, "Before").unwrap();

    let retired_changes = Arc::new(AtomicUsize::new(0));
    let rc = retired_changes.clone();
    let retired = BotSkillContentWatcher::new(Arc::new(move || {
        rc.fetch_add(1, Ordering::SeqCst);
    }));
    retired.watch_skill_files(std::slice::from_ref(&skill_file));
    let close_counter = retired.close_counter(dir.path()).unwrap();
    retired.dispose();
    retired.dispose();
    assert_eq!(close_counter.load(Ordering::SeqCst), 1);
    retired_changes.store(0, Ordering::SeqCst);

    let fresh_changes = Arc::new(AtomicUsize::new(0));
    let fc = fresh_changes.clone();
    let fresh = BotSkillContentWatcher::new(Arc::new(move || {
        fc.fetch_add(1, Ordering::SeqCst);
    }));
    fresh.watch_skill_files(std::slice::from_ref(&skill_file));
    fs::write(&skill_file, "After disposal").unwrap();
    assert!(wait_until(Duration::from_secs(2), || fresh_changes.load(Ordering::SeqCst) > 0));
    assert_eq!(retired_changes.load(Ordering::SeqCst), 0);
    fresh.dispose();
}

//! port-of: main/services/prompt-section-secret.test.ts

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use aiden_chat_orchestration::prompt::{
    PROMPT_SECTION_KEY_FILE, chat_prompt_secret, forget_prompt_section_device_keys, prompt_section_device_key,
};
use aiden_core::{Clock, EnvSnapshot, SystemClock};
use tempfile::TempDir;

/// Waits out `time` on the real clock.
fn pause(time: Duration) {
    let clock = SystemClock::new();
    while let Some(left) = time.checked_sub(clock.monotonic()).filter(|left| !left.is_zero()) {
        std::thread::park_timeout(left);
    }
}

const CHILD_DIR: &str = "AIDEN_TEST_PROMPT_SECTION_DIR";

/// Each test starts as a fresh process would: nothing cached, and nobody else clearing the cache.
fn fresh_process() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let guard = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    forget_prompt_section_device_keys();
    guard
}

fn data_dir() -> TempDir {
    tempfile::Builder::new().prefix("aiden-prompt-section-key-").tempdir().unwrap()
}

fn hex(key: &[u8]) -> String {
    key.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

#[cfg(unix)]
fn mode(file: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    fs::metadata(file).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
fn chmod(file: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap();
}

/// The plain files in `dir` that hold `key`.
fn files_holding(dir: &Path, key: &[u8]) -> Vec<String> {
    names(dir)
        .into_iter()
        .filter(|name| {
            let file = dir.join(name);
            fs::symlink_metadata(&file).unwrap().is_file() && fs::read_to_string(&file).unwrap().trim() == hex(key)
        })
        .collect()
}

/// ts: a restarted app reads back the device key it created, so a chat's secret survives restarts
#[test]
fn a_restarted_app_reads_back_the_device_key_it_created_so_a_chats_secret_survives_restarts() {
    let _alone = fresh_process();
    let dir = data_dir();
    let first = chat_prompt_secret(&prompt_section_device_key(dir.path()), "chat-a");
    forget_prompt_section_device_keys();
    let after_restart = chat_prompt_secret(&prompt_section_device_key(dir.path()), "chat-a");
    assert_eq!(after_restart, first);
    assert_eq!(first.len(), 32);
}

/// ts: the key file is readable by its owner only
#[cfg(unix)]
#[test]
fn the_key_file_is_readable_by_its_owner_only() {
    let _alone = fresh_process();
    let dir = data_dir();
    prompt_section_device_key(dir.path());
    assert_eq!(mode(&dir.path().join(PROMPT_SECTION_KEY_FILE)), 0o600);
}

/// ts: chats and devices get unrelated secrets
#[test]
fn chats_and_devices_get_unrelated_secrets() {
    let _alone = fresh_process();
    let (one, two) = (data_dir(), data_dir());
    let key = prompt_section_device_key(one.path());
    let other = prompt_section_device_key(two.path());
    assert_ne!(key, other);
    assert_ne!(chat_prompt_secret(&key, "chat-a"), chat_prompt_secret(&key, "chat-b"));
    assert_ne!(chat_prompt_secret(&key, "chat-a"), chat_prompt_secret(&other, "chat-a"));
}

/// ts: a damaged key file gives a private new key that later launches keep
#[test]
fn a_damaged_key_file_gives_a_private_new_key_that_later_launches_keep() {
    let _alone = fresh_process();
    let dir = data_dir();
    let file = dir.path().join(PROMPT_SECTION_KEY_FILE);
    fs::write(&file, "not a key\n").unwrap();
    #[cfg(unix)]
    chmod(&file, 0o644);
    let replaced = prompt_section_device_key(dir.path());
    let holders = files_holding(dir.path(), &replaced);
    assert_eq!(holders.len(), 1, "the new key is stored once");
    #[cfg(unix)]
    assert_eq!(mode(&dir.path().join(&holders[0])) & 0o077, 0);
    assert!(names(dir.path()).iter().all(|name| !name.ends_with(".tmp")), "no temp file is left behind");
    forget_prompt_section_device_keys();
    assert_eq!(prompt_section_device_key(dir.path()), replaced);
}

/// ts: a damaged spare is skipped too, and later launches still agree
#[test]
fn a_damaged_spare_is_skipped_too_and_later_launches_still_agree() {
    let _alone = fresh_process();
    let dir = data_dir();
    fs::write(dir.path().join(PROMPT_SECTION_KEY_FILE), "not a key\n").unwrap();
    fs::write(dir.path().join(format!("{PROMPT_SECTION_KEY_FILE}.1")), "also not a key\n").unwrap();
    let key = prompt_section_device_key(dir.path());
    assert_eq!(files_holding(dir.path(), &key).len(), 1);
    forget_prompt_section_device_keys();
    assert_eq!(prompt_section_device_key(dir.path()), key);
}

/// ts: a stored key others can read is made private and kept
#[cfg(unix)]
#[test]
fn a_stored_key_others_can_read_is_made_private_and_kept() {
    let _alone = fresh_process();
    let dir = data_dir();
    let file = dir.path().join(PROMPT_SECTION_KEY_FILE);
    let stored = "ab".repeat(32);
    fs::write(&file, format!("{stored}\n")).unwrap();
    chmod(&file, 0o644);
    assert_eq!(hex(&prompt_section_device_key(dir.path())), stored);
    assert_eq!(mode(&file), 0o600);
}

/// ts: a symlink at the key path is never followed or written through
#[cfg(unix)]
#[test]
fn a_symlink_at_the_key_path_is_never_followed_or_written_through() {
    let _alone = fresh_process();
    let (dir, other) = (data_dir(), data_dir());
    let elsewhere = other.path().join("victim");
    fs::write(&elsewhere, "untouched\n").unwrap();
    std::os::unix::fs::symlink(&elsewhere, dir.path().join(PROMPT_SECTION_KEY_FILE)).unwrap();
    let key = prompt_section_device_key(dir.path());
    assert_eq!(fs::read_to_string(&elsewhere).unwrap(), "untouched\n");
    assert_eq!(files_holding(dir.path(), &key).len(), 1, "the key is stored in a plain file of its own");
    forget_prompt_section_device_keys();
    assert_eq!(prompt_section_device_key(dir.path()), key);
}

/// ts: a missing data folder still gives one stable key for the whole run
#[test]
fn a_missing_data_folder_still_gives_one_stable_key_for_the_whole_run() {
    let _alone = fresh_process();
    let dir = data_dir();
    let missing = dir.path().join("missing").join("nested");
    let key = prompt_section_device_key(&missing);
    assert_eq!(prompt_section_device_key(&missing), key);
    assert!(!missing.exists());
}

/// ts: a read-only data folder gives one stable key for the run and creates nothing
#[cfg(unix)]
#[test]
fn a_read_only_data_folder_gives_one_stable_key_for_the_run_and_creates_nothing() {
    let _alone = fresh_process();
    let dir = data_dir();
    let read_only = dir.path().join("read-only");
    fs::create_dir(&read_only).unwrap();
    chmod(&read_only, 0o500);
    // Root writes through the permission bits, as the TS test's skip allows for.
    let root = fs::write(read_only.join("probe"), "").is_ok();
    if !root {
        let key = prompt_section_device_key(&read_only);
        assert_eq!(prompt_section_device_key(&read_only), key);
        assert_eq!(names(&read_only), Vec::<String>::new());
    }
    chmod(&read_only, 0o700);
}

/// The other app process of the tests below: prints the key it settled on. Does nothing when run
/// as an ordinary test.
#[test]
fn key_in_this_process() {
    if let Some(dir) = EnvSnapshot::capture([CHILD_DIR]).get(CHILD_DIR) {
        println!("key={}", hex(&prompt_section_device_key(Path::new(dir))));
    }
}

/// Another app process asking for the key in `dir`.
fn another_process(dir: &Path) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "prompt_section_secret::key_in_this_process", "--nocapture"])
        .env(CHILD_DIR, dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn key_of(child: Child) -> String {
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let out = String::from_utf8(output.stdout).unwrap();
    let (_, key) = out.split_once("key=").unwrap();
    key[..64].to_owned()
}

/// ts: a process that finds the key still being written waits for it rather than using its own
#[test]
fn a_process_that_finds_the_key_still_being_written_waits_for_it_rather_than_using_its_own() {
    let _alone = fresh_process();
    let dir = data_dir();
    let file = dir.path().join(PROMPT_SECTION_KEY_FILE);
    // Another process created the key file (on a volume without hard links) and has not written it.
    fs::write(&file, "").unwrap();
    let waiting = another_process(dir.path());
    pause(Duration::from_millis(300));
    let published = "cd".repeat(32);
    fs::write(&file, format!("{published}\n")).unwrap();
    assert_eq!(key_of(waiting), published, "both processes derive chat secrets from one key");
    assert_eq!(names(dir.path()), [PROMPT_SECTION_KEY_FILE], "no second key is stored");
}

/// ts: a key whose creator stays paused past the wait is still the one every later launch reads
#[test]
fn a_key_whose_creator_stays_paused_past_the_wait_is_still_the_one_every_later_launch_reads() {
    let _alone = fresh_process();
    let dir = data_dir();
    let file = dir.path().join(PROMPT_SECTION_KEY_FILE);
    fs::write(&file, "").unwrap();
    // The creator writes only once the reader has given up waiting.
    let reader = key_of(another_process(dir.path()));
    let published = "ef".repeat(32);
    fs::write(&file, format!("{published}\n")).unwrap();
    assert_ne!(reader, published, "the reader went on with a key for its run");
    assert_eq!(
        names(dir.path()),
        [PROMPT_SECTION_KEY_FILE],
        "the reader claimed no spare, so no second key was stored"
    );
    assert_eq!(hex(&prompt_section_device_key(dir.path())), published, "a later launch reads the creator's key");
}

/// ts: a key file left unfinished long ago by a creator that died is skipped
#[test]
fn a_key_file_left_unfinished_long_ago_by_a_creator_that_died_is_skipped() {
    let _alone = fresh_process();
    let dir = data_dir();
    let file = dir.path().join(PROMPT_SECTION_KEY_FILE);
    fs::write(&file, "0123abcd").unwrap();
    let long_ago = (UNIX_EPOCH + Duration::from_millis(SystemClock::new().now_ms() as u64)) - Duration::from_secs(600);
    fs::File::options().write(true).open(&file).unwrap().set_modified(long_ago).unwrap();
    let key = prompt_section_device_key(dir.path());
    assert_eq!(files_holding(dir.path(), &key).len(), 1, "a new key is stored");
    forget_prompt_section_device_keys();
    assert_eq!(prompt_section_device_key(dir.path()), key);
}

/// ts: processes starting together on a damaged key file all settle on one key
#[test]
fn processes_starting_together_on_a_damaged_key_file_all_settle_on_one_key() {
    let _alone = fresh_process();
    let dir = data_dir();
    fs::write(dir.path().join(PROMPT_SECTION_KEY_FILE), "not a key\n").unwrap();
    let children: Vec<Child> = (0..6).map(|_| another_process(dir.path())).collect();
    let keys: Vec<String> = children.into_iter().map(key_of).collect();
    assert!(keys.iter().all(|key| *key == keys[0]), "{keys:?}");
    assert_eq!(hex(&prompt_section_device_key(dir.path())), keys[0], "a later launch reads the same key");
}

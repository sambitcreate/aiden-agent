//! port-of: main/services/retired-model-scoring-cleanup-core.test.ts

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::Path;

use aiden_providers::retired_model_scoring::{
    RETIRED_DESKTOP_MODEL_SCORING, RETIRED_SERVER_MODEL_SCORING, RetiredCredentials, remove_file_forcefully,
    remove_retired_model_scoring_data, remove_retired_telegram_data,
};
use aiden_testkit::TempRoot;

const PAD_KEY: &str = "aiden-internal:model-pad-openrouter-benchmarks-v1";

/// An in-memory credential store that counts deletes; `locked` fails one id's delete.
#[derive(Default)]
struct Store {
    entries: RefCell<BTreeSet<String>>,
    deletes: Cell<usize>,
    locked: Option<&'static str>,
}

impl Store {
    fn new(ids: &[&str]) -> Self {
        Self { entries: RefCell::new(ids.iter().map(|id| (*id).to_owned()).collect()), ..Self::default() }
    }
    fn ids(&self) -> Vec<String> {
        self.entries.borrow().iter().cloned().collect()
    }
}

impl RetiredCredentials for Store {
    fn has(&self, id: &str) -> Result<bool, String> {
        Ok(self.locked == Some(id) || self.entries.borrow().contains(id))
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        if self.locked == Some(id) {
            return Err("keychain locked".to_owned());
        }
        self.deletes.set(self.deletes.get() + 1);
        self.entries.borrow_mut().remove(id);
        Ok(())
    }
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(directory).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

fn directory(root: &TempRoot, files: &[&str]) -> std::path::PathBuf {
    let directory = root.user_data();
    std::fs::create_dir_all(&directory).unwrap();
    for name in files {
        std::fs::write(directory.join(name), "{}\n").unwrap();
    }
    directory
}

/// ts: removes the retired caches and keys and keeps everything else
#[test]
fn removes_the_retired_caches_and_keys_and_keeps_everything_else() {
    let root = TempRoot::new();
    let retired = &RETIRED_DESKTOP_MODEL_SCORING;
    let directory = directory(&root, &[retired.files, &["settings.json", "pi-provider-credentials.json"]].concat());
    let store = Store::new(&[PAD_KEY, "artificial-analysis", "openai", "aiden-internal:image-gen:fal"]);

    let failed = remove_retired_model_scoring_data(&directory, retired, &store, &remove_file_forcefully, &|_, _| {});

    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(names(&directory), ["pi-provider-credentials.json", "settings.json"]);
    assert_eq!(store.ids(), ["aiden-internal:image-gen:fal", "openai"]);
}

/// ts: nothing to remove is not a failure and writes no credential
#[test]
fn nothing_to_remove_is_not_a_failure_and_writes_no_credential() {
    let root = TempRoot::new();
    let directory = directory(&root, &[]);
    let store = Store::new(&["openai"]);
    let failed = remove_retired_model_scoring_data(
        &directory,
        &RETIRED_DESKTOP_MODEL_SCORING,
        &store,
        &remove_file_forcefully,
        &|_, _| {},
    );
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(store.deletes.get(), 0);
    assert_eq!(store.ids(), ["openai"]);
}

/// ts: a failed deletion is reported without throwing and the other deletions still run
#[test]
fn a_failed_deletion_is_reported_without_throwing_and_the_other_deletions_still_run() {
    let root = TempRoot::new();
    let retired = &RETIRED_DESKTOP_MODEL_SCORING;
    let directory = directory(&root, retired.files);
    let store = Store { locked: Some(PAD_KEY), ..Store::new(&["artificial-analysis"]) };
    let reported = RefCell::new(Vec::new());
    let mut failed = remove_retired_model_scoring_data(
        &directory,
        retired,
        &store,
        &|path| {
            if path.file_name().is_some_and(|name| name == "model-pace.json") {
                return Err(std::io::Error::other("busy"));
            }
            remove_file_forcefully(path)
        },
        &|item, _error| reported.borrow_mut().push(item.to_owned()),
    );
    failed.sort();
    let mut reported = reported.into_inner();
    reported.sort();

    assert_eq!(failed, [PAD_KEY, "model-pace.json"]);
    assert_eq!(reported, failed);
    assert_eq!(names(&directory), ["model-pace.json"]);
    assert!(store.ids().is_empty());
}

/// ts: a second run after a full cleanup removes nothing and fails nothing
#[test]
fn a_second_run_after_a_full_cleanup_removes_nothing_and_fails_nothing() {
    let root = TempRoot::new();
    let retired = &RETIRED_SERVER_MODEL_SCORING;
    let directory = directory(&root, retired.files);
    let store = Store::new(&["aa", "openrouter", "telegram"]);
    let run = || remove_retired_model_scoring_data(&directory, retired, &store, &remove_file_forcefully, &|_, _| {});

    assert!(run().is_empty());
    let after_first = store.deletes.get();
    assert!(run().is_empty());

    assert_eq!(store.deletes.get(), after_first);
    assert!(names(&directory).is_empty());
    assert_eq!(store.ids(), ["telegram"]);
}

/// Rust-only (origin/main #1124): Telegram tokens and state go, and Telegram chats stay.
#[test]
fn telegram_tokens_and_state_go_and_telegram_chats_stay() {
    let root = TempRoot::new();
    let kept = ["aiden.json", "chats", "provider-keys.json", "telegram-42.json"];
    let directory = directory(
        &root,
        &[
            "telegram-runtime.json",
            "telegram-runtime-work.json",
            "telegram-threads-work.json",
            "telegram-bot-bindings.json",
            "telegram-bot-bindings.json.invalid-20261201-abcd1234",
            ".telegram-runtime.json.absent.0f8fad5b-d9cb-469f-a165-70867728950e.held",
            "aiden.json",
            "provider-keys.json",
            "telegram-42.json",
        ],
    );
    for dir in ["telegram-owners", "telegram-bot-outbox/default", "telegram-inbox", "chats"] {
        std::fs::create_dir_all(directory.join(dir)).unwrap();
        std::fs::write(directory.join(dir).join("telegram-runtime.json"), "{}\n").unwrap();
    }
    let deletions = Cell::new(0usize);
    let failed = remove_retired_telegram_data(
        &directory,
        &|| {
            deletions.set(deletions.get() + 1);
            Ok(())
        },
        &|_, _| {},
    );

    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(deletions.get(), 1);
    assert_eq!(names(&directory), kept);
    assert_eq!(names(&directory.join("chats")), ["telegram-runtime.json"]);
}

/// Rust-only (origin/main #1124): a Telegram token that cannot be deleted is reported and its
/// state files still go.
#[test]
fn a_telegram_token_that_cannot_be_deleted_is_reported_and_its_state_files_still_go() {
    let root = TempRoot::new();
    let directory = directory(&root, &["telegram-runtime.json"]);
    let reported = RefCell::new(Vec::new());
    let failed = remove_retired_telegram_data(&directory, &|| Err("keychain locked".to_owned()), &|item, _| {
        reported.borrow_mut().push(item.to_owned())
    });

    assert_eq!(failed, ["telegram"]);
    assert_eq!(reported.into_inner(), ["telegram"]);
    assert!(names(&directory).is_empty());
}

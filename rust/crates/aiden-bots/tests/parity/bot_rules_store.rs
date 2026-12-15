//! port-of: main/services/bot-rules/store.test.ts

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_bots::rules::store::{BotRuleStore, BotRuleStoreError, BotRuleStoreOptions};
use aiden_bots::rules::types::{
    BOT_CUSTOM_RULES_MAX, BOT_RULE_TEXT_MAX_CHARS, BotRule, BotRuleBehavior, BotRuleChange, BotRulesView,
    default_bot_rules, is_bot_custom_rule_id,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const BOT: &str = "bot:1";
// `botDirectoryName("bot:1")`: the colon is written as its UTF-8 byte.
const BOT_DIR: &str = "bot~3a1";
const OTHER: &str = "bot:2";

fn profile_with(known: &[&str]) -> (TempDir, Arc<BotRuleStore>) {
    let dir = tempfile::tempdir().unwrap();
    let known: BTreeSet<String> = known.iter().map(|bot| (*bot).to_owned()).collect();
    let store = BotRuleStore::new(BotRuleStoreOptions::new(dir.path().to_path_buf(), move |bot_id: &str| {
        known.contains(bot_id)
    }));
    (dir, Arc::new(store))
}

fn profile() -> (TempDir, Arc<BotRuleStore>) {
    profile_with(&[BOT, OTHER])
}

fn file_of(root: &Path) -> PathBuf {
    root.join("bots").join(BOT_DIR).join("rules.json")
}

fn hand_write(file: &Path, content: &[u8]) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, content).unwrap();
}

fn by_id<'a>(rules: &'a [BotRule], id: &str) -> Option<&'a BotRule> {
    rules.iter().find(|rule| rule.id == id)
}

fn set_behavior(rule_id: &str, behavior: BotRuleBehavior) -> BotRuleChange {
    BotRuleChange::SetBehavior { rule_id: rule_id.to_owned(), behavior }
}

fn add_custom(text: &str, behavior: BotRuleBehavior) -> BotRuleChange {
    BotRuleChange::AddCustom { text: text.to_owned(), behavior }
}

/// ts: a Bot with no rules file has the defaults at revision 0, without creating anything
#[test]
fn a_bot_with_no_rules_file_has_the_defaults_at_revision_0_without_creating_anything() {
    let (dir, store) = profile();
    let view = store.get(BOT).unwrap();
    assert_eq!(
        view,
        BotRulesView { bot_id: BOT.to_owned(), revision: 0, rules: default_bot_rules(), unreadable: None }
    );
    assert_eq!(store.rules(BOT).unwrap(), default_bot_rules());
    assert!(!dir.path().join("bots").exists());
}

/// ts: changes persist across stores, bump the revision and keep the order locked, built-in, custom
#[test]
fn changes_persist_across_stores_bump_the_revision_and_keep_the_order_locked_built_in_custom() {
    let (dir, store) = profile();
    let changed = store.update(BOT, 0, &set_behavior("default.purchase", BotRuleBehavior::HandOff)).unwrap();
    assert!(changed.ok);
    let added = store.update(BOT, 1, &add_custom("  book   a flight. ", BotRuleBehavior::Ask)).unwrap();
    assert!(added.ok);
    assert_eq!(added.view.revision, 2);

    let reopened = BotRuleStore::new(BotRuleStoreOptions::new(dir.path().to_path_buf(), |_| true));
    let view = reopened.get(BOT).unwrap();
    assert_eq!(view.revision, 2);
    assert_eq!(
        view.rules.iter().map(|rule| rule.id.split('.').next().unwrap()).collect::<Vec<_>>(),
        ["locked", "locked", "default", "default", "default", "default", "default", "custom"]
    );
    assert_eq!(by_id(&view.rules, "default.purchase").unwrap().behavior, BotRuleBehavior::HandOff);
    let custom_rule = view.rules.last().unwrap();
    assert!(is_bot_custom_rule_id(&custom_rule.id));
    assert_eq!(custom_rule.text.as_deref(), Some("book a flight"));
    assert_eq!(custom_rule.behavior, BotRuleBehavior::Ask);
    assert!(!custom_rule.locked);
    // Private to this user, like the session database next to it.
    let file = file_of(dir.path());
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    // Only what the person changed is stored; locked rules never are.
    let stored = fs::read_to_string(&file).unwrap();
    assert!(!stored.contains("locked"));
}

/// ts: edit and remove a custom rule
#[test]
fn edit_and_remove_a_custom_rule() {
    let (_dir, store) = profile();
    let added = store.update(BOT, 0, &add_custom("email my landlord", BotRuleBehavior::Ask)).unwrap();
    let id = added.view.rules.last().unwrap().id.clone();
    let edited = store
        .update(
            BOT,
            1,
            &BotRuleChange::EditCustom { rule_id: id.clone(), text: None, behavior: Some(BotRuleBehavior::HandOff) },
        )
        .unwrap();
    assert_eq!(by_id(&edited.view.rules, &id).unwrap().behavior, BotRuleBehavior::HandOff);
    assert_eq!(by_id(&edited.view.rules, &id).unwrap().text.as_deref(), Some("email my landlord"));
    let renamed = store
        .update(
            BOT,
            2,
            &BotRuleChange::EditCustom {
                rule_id: id.clone(),
                text: Some("email the landlord".to_owned()),
                behavior: None,
            },
        )
        .unwrap();
    assert_eq!(by_id(&renamed.view.rules, &id).unwrap().text.as_deref(), Some("email the landlord"));
    let removed = store.update(BOT, 3, &BotRuleChange::RemoveCustom { rule_id: id.clone() }).unwrap();
    assert!(removed.ok);
    assert!(by_id(&removed.view.rules, &id).is_none());
    let again = store.update(BOT, 4, &BotRuleChange::RemoveCustom { rule_id: id }).unwrap();
    assert!(!again.ok);
    assert_eq!(again.reason, Some(aiden_bots::rules::types::BotRuleRefusal::NotFound));
}

/// ts: locked rules can't be changed or removed, and built-in rules can't be removed
#[test]
fn locked_rules_cant_be_changed_or_removed_and_built_in_rules_cant_be_removed() {
    let (dir, store) = profile();
    let changes = [
        set_behavior("locked.money", BotRuleBehavior::Ask),
        BotRuleChange::RemoveCustom { rule_id: "locked.credentials".to_owned() },
        BotRuleChange::EditCustom {
            rule_id: "locked.money".to_owned(),
            text: None,
            behavior: Some(BotRuleBehavior::Ask),
        },
        BotRuleChange::RemoveCustom { rule_id: "default.delete".to_owned() },
    ];
    for change in &changes {
        let result = store.update(BOT, 0, change).unwrap();
        assert!(!result.ok);
        assert_eq!(result.reason, Some(aiden_bots::rules::types::BotRuleRefusal::Locked));
        assert_eq!(result.view.rules, default_bot_rules());
    }
    assert!(!file_of(dir.path()).exists());
}

/// ts: a tampered file can't remove or weaken a locked rule
#[test]
fn a_tampered_file_cant_remove_or_weaken_a_locked_rule() {
    let (dir, store) = profile();
    hand_write(
        &file_of(dir.path()),
        json!({ "version": 1, "revision": 4, "behaviors": { "money": "ask", "purchase": "hand_off" }, "custom": [] })
            .to_string()
            .as_bytes(),
    );
    let view = store.get(BOT).unwrap();
    // `money` is not a stored behavior, so the whole file is invalid.
    assert_eq!(view.revision, 0);
    assert_eq!(by_id(&view.rules, "locked.money").unwrap().behavior, BotRuleBehavior::HandOff);
    assert_eq!(by_id(&view.rules, "default.purchase").unwrap().behavior, BotRuleBehavior::Ask);
}

enum Variant {
    Raw(&'static str),
    Json(Value),
}

impl Variant {
    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Raw(text) => text.as_bytes().to_vec(),
            Self::Json(value) => value.to_string().into_bytes(),
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Raw(text) => (*text).to_owned(),
            Self::Json(value) => value.to_string(),
        }
    }
}

/// ts: a file that doesn't parse exactly fails closed: calls can't read it, and the editor's next change starts again from the defaults
#[test]
fn a_file_that_doesnt_parse_exactly_fails_closed_calls_cant_read_it_and_the_editors_next_change_starts_again_from_the_defaults()
 {
    let (dir, store) = profile();
    let id = "custom.0b8a3f5e-2c11-4d5f-9b7a-0123456789ab";
    let variants = vec![
        Variant::Raw("{not json"),
        Variant::Raw("[]"),
        Variant::Json(
            json!({ "version": 1, "revision": 3, "behaviors": { "delete": "hand_off" }, "custom": [], "extra": true }),
        ),
        Variant::Json(json!({ "version": 2, "revision": 3, "behaviors": { "delete": "hand_off" }, "custom": [] })),
        Variant::Json(json!({ "version": 1, "revision": 0, "behaviors": { "delete": "hand_off" }, "custom": [] })),
        Variant::Json(json!({ "version": 1, "revision": 1.5, "behaviors": { "delete": "hand_off" }, "custom": [] })),
        Variant::Json(json!({ "version": 1, "revision": 3, "behaviors": { "delete": "allowed" }, "custom": [] })),
        Variant::Json(json!({
            "version": 1, "revision": 3, "behaviors": { "delete": "hand_off" },
            "custom": [{ "id": id, "text": "x".repeat(BOT_RULE_TEXT_MAX_CHARS + 1), "behavior": "ask" }]
        })),
        Variant::Json(json!({
            "version": 1, "revision": 3, "behaviors": { "delete": "hand_off" },
            "custom": [{ "id": "custom.1", "text": "book a flight", "behavior": "ask" }]
        })),
        Variant::Json(json!({
            "version": 1, "revision": 3, "behaviors": { "delete": "hand_off" },
            "custom": [{ "id": id, "text": "book a flight", "behavior": "ask", "locked": true }]
        })),
        Variant::Json(json!({
            "version": 1, "revision": 3, "behaviors": { "delete": "hand_off" },
            "custom": [
                { "id": id, "text": "book a flight", "behavior": "ask" },
                { "id": id, "text": "order food", "behavior": "ask" }
            ]
        })),
        Variant::Json(json!({
            "version": 1, "revision": 3, "behaviors": { "delete": "hand_off" },
            "custom": [{ "id": id, "text": "  book a flight", "behavior": "ask" }]
        })),
    ];
    let file = file_of(dir.path());
    for variant in &variants {
        let label = variant.label();
        hand_write(&file, &variant.bytes());
        // The defaults are looser than a rule the person set to Hand off, so the Bot's calls
        // never read them in its place.
        assert!(matches!(store.rules(BOT), Err(BotRuleStoreError::Unreadable)), "{label}");
        let view = store.get(BOT).unwrap();
        assert_eq!(view.unreadable, Some(true), "{label}");
        assert_eq!(view.revision, 0, "{label}");
        assert_eq!(view.rules, default_bot_rules(), "{label}");
    }

    // A refused change still says the file is unreadable; a saved one replaces it, and the
    // Bot reads its rules again.
    let refused = store.update(BOT, 0, &set_behavior("locked.money", BotRuleBehavior::Ask)).unwrap();
    assert_eq!(refused.reason, Some(aiden_bots::rules::types::BotRuleRefusal::Locked));
    assert_eq!(refused.view.unreadable, Some(true));
    let saved = store.update(BOT, 0, &set_behavior("default.purchase", BotRuleBehavior::HandOff)).unwrap();
    assert!(saved.ok);
    assert_eq!(saved.view.unreadable, None);
    assert_eq!(saved.view.revision, 1);
    assert_eq!(by_id(&store.rules(BOT).unwrap(), "default.purchase").unwrap().behavior, BotRuleBehavior::HandOff);
    assert_eq!(
        by_id(&store.rules(BOT).unwrap(), "default.delete").unwrap().behavior,
        BotRuleBehavior::Ask,
        "the lost file's settings are not guessed at"
    );

    hand_write(
        &file,
        json!({ "version": 1, "revision": 3, "behaviors": { "delete": "hand_off" }, "custom": [{ "id": id, "text": "book a flight", "behavior": "ask" }] })
            .to_string()
            .as_bytes(),
    );
    let view = store.get(BOT).unwrap();
    assert_eq!(view.unreadable, None);
    assert_eq!(view.revision, 3);
    assert_eq!(by_id(&view.rules, "default.delete").unwrap().behavior, BotRuleBehavior::HandOff);
    assert_eq!(by_id(&store.rules(BOT).unwrap(), id).unwrap().text.as_deref(), Some("book a flight"));
}

/// ts: replacing a damaged rules file keeps each damaged version beside it, and deleting the Bot removes them
#[test]
fn replacing_a_damaged_rules_file_keeps_each_damaged_version_beside_it_and_deleting_the_bot_removes_them() {
    let (dir, store) = profile();
    let file = file_of(dir.path());
    let directory = file.parent().unwrap().to_path_buf();
    let first = "{\"version\":1,\"revision\":4,\"custom\":[{\"text\":\"never book flights over 500 dollars\"";
    hand_write(&file, first.as_bytes());
    let saved = store.update(BOT, 0, &set_behavior("default.purchase", BotRuleBehavior::HandOff)).unwrap();
    assert!(saved.ok);
    assert_eq!(fs::read_to_string(directory.join("rules.json.unreadable")).unwrap(), first);

    // A refused change on a damaged file keeps nothing; the next saved one keeps the new
    // damage without touching the first copy. The copy is the file's exact bytes, even ones
    // that aren't valid UTF-8.
    let second: Vec<u8> = vec![0x7b, 0x22, 0x63, 0x61, 0x66, 0xe9, 0x22, 0x3a];
    fs::write(&file, &second).unwrap();
    let refused = store.update(BOT, 0, &set_behavior("locked.money", BotRuleBehavior::Ask)).unwrap();
    assert!(!refused.ok);
    assert!(!directory.join("rules.json.unreadable.2").exists());
    assert!(store.update(BOT, 0, &add_custom("order food", BotRuleBehavior::Ask)).unwrap().ok);
    assert_eq!(fs::read_to_string(directory.join("rules.json.unreadable")).unwrap(), first);
    assert_eq!(fs::read(directory.join("rules.json.unreadable.2")).unwrap(), second);

    // A readable file is replaced without a copy.
    assert!(store.update(BOT, 1, &add_custom("book a flight", BotRuleBehavior::Ask)).unwrap().ok);
    assert!(!directory.join("rules.json.unreadable.3").exists());

    fs::write(directory.join("notes.txt"), "kept").unwrap();
    store.forget_bot(BOT).unwrap();
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
    assert!(directory.join("notes.txt").exists());
}

/// ts: an unreadable rules file throws instead of reading as the defaults
#[test]
fn an_unreadable_rules_file_throws_instead_of_reading_as_the_defaults() {
    let (dir, store) = profile();
    fs::create_dir_all(file_of(dir.path())).unwrap();
    assert!(store.get(BOT).is_err());
    assert!(store.rules(BOT).is_err());
}

/// ts: an edit made against an old revision is refused with the current rules
#[test]
fn an_edit_made_against_an_old_revision_is_refused_with_the_current_rules() {
    let (_dir, store) = profile();
    store.update(BOT, 0, &set_behavior("default.install", BotRuleBehavior::HandOff)).unwrap();
    let stale = store.update(BOT, 0, &set_behavior("default.install", BotRuleBehavior::Ask)).unwrap();
    assert!(!stale.ok);
    assert_eq!(stale.reason, Some(aiden_bots::rules::types::BotRuleRefusal::Stale));
    assert_eq!(stale.view.revision, 1);
    assert_eq!(by_id(&stale.view.rules, "default.install").unwrap().behavior, BotRuleBehavior::HandOff);
}

/// ts: concurrent edits against one revision: exactly one wins
#[test]
fn concurrent_edits_against_one_revision_exactly_one_wins() {
    let (_dir, store) = profile();
    let first = store.clone();
    let second = store.clone();
    let one = std::thread::spawn(move || {
        first.update(BOT, 0, &add_custom("order food", BotRuleBehavior::Ask)).map(|result| result.ok).unwrap_or(false)
    });
    let two = std::thread::spawn(move || {
        second
            .update(BOT, 0, &add_custom("book a flight", BotRuleBehavior::Ask))
            .map(|result| result.ok)
            .unwrap_or(false)
    });
    let mut results = vec![one.join().unwrap(), two.join().unwrap()];
    results.sort_unstable();
    assert_eq!(results, [false, true]);
    assert_eq!(store.get(BOT).unwrap().rules.iter().filter(|rule| rule.text.is_some()).count(), 1);
}

/// ts: invalid text and the custom-rule limit are refusals, not throws
#[test]
fn invalid_text_and_the_custom_rule_limit_are_refusals_not_throws() {
    let (_dir, store) = profile();
    for text in ["", "   ", "do something", &"x".repeat(BOT_RULE_TEXT_MAX_CHARS + 1)] {
        let result = store.update(BOT, 0, &add_custom(text, BotRuleBehavior::Ask)).unwrap();
        assert_eq!(result.reason, Some(aiden_bots::rules::types::BotRuleRefusal::Invalid), "{text:?}");
    }
    let mut revision = 0i64;
    for index in 0..BOT_CUSTOM_RULES_MAX {
        let result =
            store.update(BOT, revision, &add_custom(&format!("water plant {index}"), BotRuleBehavior::Ask)).unwrap();
        assert!(result.ok);
        revision = result.view.revision;
    }
    let over = store.update(BOT, revision, &add_custom("one more thing to stop at", BotRuleBehavior::Ask)).unwrap();
    assert_eq!(over.reason, Some(aiden_bots::rules::types::BotRuleRefusal::Limit));
    assert_eq!(over.view.rules.iter().filter(|rule| rule.text.is_some()).count(), BOT_CUSTOM_RULES_MAX);
}

/// ts: set_behavior is for built-in rules and edit_custom for custom ones
#[test]
fn set_behavior_is_for_built_in_rules_and_edit_custom_for_custom_ones() {
    let (_dir, store) = profile();
    let added = store.update(BOT, 0, &add_custom("order food", BotRuleBehavior::Ask)).unwrap();
    let id = added.view.rules.last().unwrap().id.clone();
    let wrong_kind = store.update(BOT, 1, &set_behavior(&id, BotRuleBehavior::HandOff)).unwrap();
    assert_eq!(wrong_kind.reason, Some(aiden_bots::rules::types::BotRuleRefusal::Invalid));
    let built_in = store
        .update(
            BOT,
            1,
            &BotRuleChange::EditCustom {
                rule_id: "default.publish".to_owned(),
                text: Some("post".to_owned()),
                behavior: None,
            },
        )
        .unwrap();
    assert_eq!(built_in.reason, Some(aiden_bots::rules::types::BotRuleRefusal::Invalid));
    let unknown = store.update(BOT, 1, &set_behavior("default.nothing", BotRuleBehavior::Ask)).unwrap();
    assert_eq!(unknown.reason, Some(aiden_bots::rules::types::BotRuleRefusal::NotFound));
    let empty = store.update(BOT, 1, &BotRuleChange::EditCustom { rule_id: id, text: None, behavior: None }).unwrap();
    assert_eq!(empty.reason, Some(aiden_bots::rules::types::BotRuleRefusal::Invalid));
}

/// ts: a Bot the Bot store doesn't know can't write rules
#[test]
fn a_bot_the_bot_store_doesnt_know_cant_write_rules() {
    let (dir, store) = profile_with(&[OTHER]);
    assert!(matches!(
        store.update(BOT, 0, &add_custom("order food", BotRuleBehavior::Ask)),
        Err(BotRuleStoreError::Unavailable)
    ));
    assert!(!dir.path().join("bots").join(BOT_DIR).exists());
}

/// ts: deleting a Bot removes its rules, refuses later writes and never brings its directory back
#[test]
fn deleting_a_bot_removes_its_rules_refuses_later_writes_and_never_brings_its_directory_back() {
    let (dir, store) = profile();
    store.update(BOT, 0, &add_custom("order food", BotRuleBehavior::HandOff)).unwrap();
    store.update(OTHER, 0, &set_behavior("default.delete", BotRuleBehavior::HandOff)).unwrap();
    // Deleting the Bot's session removes its directory first (`host.destroy`).
    fs::remove_dir_all(dir.path().join("bots").join(BOT_DIR)).unwrap();

    store.forget_bot(BOT).unwrap();
    assert!(matches!(
        store.update(BOT, 0, &add_custom("book a flight", BotRuleBehavior::Ask)),
        Err(BotRuleStoreError::Unavailable)
    ));
    assert!(!dir.path().join("bots").join(BOT_DIR).exists());
    assert_eq!(store.rules(BOT).unwrap(), default_bot_rules());
    // The other Bot keeps its rules.
    assert_eq!(by_id(&store.rules(OTHER).unwrap(), "default.delete").unwrap().behavior, BotRuleBehavior::HandOff);
}

/// ts: a write racing the Bot's deletion is refused before it publishes, and its directory is cleaned up
#[test]
fn a_write_racing_the_bots_deletion_is_refused_before_it_publishes_and_its_directory_is_cleaned_up() {
    let dir = tempfile::tempdir().unwrap();
    let checks = Arc::new(AtomicUsize::new(0));
    let slot: Arc<std::sync::OnceLock<Arc<BotRuleStore>>> = Arc::new(std::sync::OnceLock::new());
    let slot_for_closure = slot.clone();
    let checks_for_closure = checks.clone();
    let store =
        Arc::new(BotRuleStore::new(BotRuleStoreOptions::new(dir.path().to_path_buf(), move |_bot_id: &str| {
            let check = checks_for_closure.fetch_add(1, Ordering::SeqCst) + 1;
            // The second check is the one right before publishing: the Bot is deleted meanwhile.
            if check == 2
                && let Some(store) = slot_for_closure.get()
            {
                drop(store.forget_bot(BOT));
            }
            true
        })));
    assert!(slot.set(store.clone()).is_ok());
    assert!(matches!(
        store.update(BOT, 0, &add_custom("order food", BotRuleBehavior::HandOff)),
        Err(BotRuleStoreError::Unavailable)
    ));
    assert_eq!(checks.load(Ordering::SeqCst), 2);
    assert!(!dir.path().join("bots").join(BOT_DIR).exists());
    assert_eq!(store.rules(BOT).unwrap(), default_bot_rules());
}

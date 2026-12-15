//! port-of: main/services/bot-bubbles/bot-bubbles-service.test.ts

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_feature_bot_bubbles::core::{BotBubbleAppSettings, BotBubblePlatform, BubbleOptions};
use aiden_feature_bot_bubbles::service::{BotBubbleService, BotBubbleServiceDeps};
use aiden_feature_bot_bubbles::shared::{BotBubbleHost, BotBubblePlacement, BotBubbleSide, BotBubbleState};
use serde_json::{Value, json};

fn unique_temp_dir() -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("aiden-bot-bubbles-test-{}-{seq}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

struct TestDeps {
    file_path: PathBuf,
    platform: BotBubblePlatform,
    bots: Mutex<HashSet<String>>,
    settings: Mutex<BotBubbleAppSettings>,
    broadcasts: Mutex<Vec<BotBubbleState>>,
    warnings: Mutex<Vec<String>>,
}

impl BotBubbleServiceDeps for TestDeps {
    fn file_path(&self) -> &Path {
        &self.file_path
    }

    fn platform(&self) -> BotBubblePlatform {
        self.platform
    }

    fn read_settings(&self) -> Result<BotBubbleAppSettings, String> {
        Ok(*self.settings.lock().unwrap())
    }

    fn bot_exists(&self, bot_id: &str) -> Result<bool, String> {
        Ok(self.bots.lock().unwrap().contains(bot_id))
    }

    fn list_bot_ids(&self) -> Result<Vec<String>, String> {
        Ok(self.bots.lock().unwrap().iter().cloned().collect())
    }

    fn broadcast(&self, state: &BotBubbleState) {
        self.broadcasts.lock().unwrap().push(state.clone());
    }

    fn on_warning(&self, message: &str, _error: Option<&str>) {
        self.warnings.lock().unwrap().push(message.to_owned());
    }
}

struct Harness {
    dir: PathBuf,
    file_path: PathBuf,
    deps: Arc<TestDeps>,
    service: BotBubbleService,
}

impl Harness {
    fn new(
        bots: Option<&[&str]>,
        settings: BotBubbleAppSettings,
        platform: BotBubblePlatform,
        dir: Option<PathBuf>,
    ) -> Self {
        let dir = dir.unwrap_or_else(unique_temp_dir);
        let file_path = dir.join("bot-bubbles.json");
        let bot_set: HashSet<String> =
            bots.unwrap_or(&["a", "b", "c", "d", "e", "f"]).iter().map(|s| (*s).to_owned()).collect();
        let deps = Arc::new(TestDeps {
            file_path: file_path.clone(),
            platform,
            bots: Mutex::new(bot_set),
            settings: Mutex::new(settings),
            broadcasts: Mutex::new(Vec::new()),
            warnings: Mutex::new(Vec::new()),
        });
        let service = BotBubbleService::new(deps.clone());
        Self { dir, file_path, deps, service }
    }

    fn default_harness() -> Self {
        Self::new(None, BotBubbleAppSettings::default(), BotBubblePlatform::Darwin, None)
    }

    fn saved(&self) -> Value {
        let text = fs::read_to_string(&self.file_path).expect("read saved file");
        serde_json::from_str(&text).expect("parse saved json")
    }

    fn broadcasts(&self) -> Vec<BotBubbleState> {
        self.deps.broadcasts.lock().unwrap().clone()
    }

    fn warnings(&self) -> Vec<String> {
        self.deps.warnings.lock().unwrap().clone()
    }

    fn delete_bot(&self, id: &str) {
        self.deps.bots.lock().unwrap().remove(id);
    }
}

fn heads(state: &BotBubbleState) -> Vec<&str> {
    state.bubbles.iter().map(|b| b.bot_id.as_str()).collect()
}

/// ts: bubbling past the limit pushes the oldest to recents, saves, and broadcasts each change
#[test]
fn bubbling_past_the_limit_pushes_the_oldest_to_recents_saves_and_broadcasts_each_change() {
    let h = Harness::default_harness();
    for id in ["a", "b", "c", "d", "e", "f"] {
        h.service.bubble(id, BubbleOptions::default()).unwrap();
    }
    let state = h.service.state();
    assert_eq!(heads(&state), ["b", "c", "d", "e", "f"]);
    assert_eq!(state.recents, ["a"]);
    assert_eq!(state.host, BotBubbleHost::Overlay);
    let broadcasts = h.broadcasts();
    assert_eq!(heads(broadcasts.last().unwrap()), ["b", "c", "d", "e", "f"]);
    let saved = h.saved();
    assert_eq!(saved["version"], json!(1));
    let saved_ids: Vec<&str> =
        saved["bubbles"].as_array().unwrap().iter().map(|b| b["botId"].as_str().unwrap()).collect();
    assert_eq!(saved_ids, ["b", "c", "d", "e", "f"]);
    assert_eq!(saved["recents"], json!(["a"]));
}

/// ts: a Bot that doesn't exist can't be bubbled, and nothing can while bubbles are off
#[test]
fn a_bot_that_doesnt_exist_cant_be_bubbled_and_nothing_can_while_bubbles_are_off() {
    let h = Harness::new(Some(&["a"]), BotBubbleAppSettings::default(), BotBubblePlatform::Darwin, None);
    let err = h.service.bubble("ghost", BubbleOptions::default()).unwrap_err();
    assert!(err.0.contains("no longer exists"), "got: {}", err.0);
    h.service
        .sync_settings(BotBubbleAppSettings { bot_bubbles_enabled: Some(false), bot_bubbles_float_over_apps: None });
    let err = h.service.bubble("a", BubbleOptions::default()).unwrap_err();
    assert!(err.0.contains("turned off"), "got: {}", err.0);
    assert_eq!(h.service.state().host, BotBubbleHost::Off);
}

/// ts: a restart restores the same heads in order with their side and height
#[test]
fn a_restart_restores_the_same_heads_in_order_with_their_side_and_height() {
    let first = Harness::default_harness();
    first.service.bubble("c", BubbleOptions { side: Some(BotBubbleSide::Left), display_id: Some(9) }).unwrap();
    first.service.bubble("a", BubbleOptions::default()).unwrap();
    first.service.move_bubble("a", BotBubblePlacement { side: BotBubbleSide::Left, y: 0.75, display_id: None });
    first.service.open(Some("a"), None);
    let before = first.service.state();

    let second =
        Harness::new(None, BotBubbleAppSettings::default(), BotBubblePlatform::Darwin, Some(first.dir.clone()));
    let after = second.service.state();
    assert_eq!(after.bubbles, before.bubbles);
    assert_eq!(after.open_bot_id, None, "the open mini chat is not saved");
}

/// ts: deleted Bots are dropped on load and when Bots change
#[test]
fn deleted_bots_are_dropped_on_load_and_when_bots_change() {
    let first = Harness::default_harness();
    first.service.bubble("a", BubbleOptions::default()).unwrap();
    first.service.bubble("b", BubbleOptions::default()).unwrap();
    first.service.close("b");
    first.service.bubble("c", BubbleOptions::default()).unwrap();

    let second = Harness::new(
        Some(&["a", "c"]),
        BotBubbleAppSettings::default(),
        BotBubblePlatform::Darwin,
        Some(first.dir.clone()),
    );
    let loaded = second.service.state();
    assert_eq!(heads(&loaded), ["a", "c"]);
    assert!(loaded.recents.is_empty());
    assert_eq!(second.saved()["recents"], json!([]), "the pruned list is written back");

    second.service.open(Some("c"), None);
    second.delete_bot("c");
    let after_delete = second.service.bots_changed(Some("c")).unwrap();
    assert_eq!(heads(&after_delete), ["a"]);
    assert_eq!(after_delete.open_bot_id, None);

    second.delete_bot("a");
    assert!(heads(&second.service.bots_changed(None).unwrap()).is_empty());
}

/// ts: a change to a Bot that still exists leaves the list alone
#[test]
fn a_change_to_a_bot_that_still_exists_leaves_the_list_alone() {
    let h = Harness::default_harness();
    h.service.bubble("a", BubbleOptions::default()).unwrap();
    let count = h.broadcasts().len();
    h.service.bots_changed(Some("a")).unwrap();
    h.service.bots_changed(Some("unrelated")).unwrap();
    assert_eq!(h.broadcasts().len(), count);
}

/// ts: a damaged saved file starts empty and is replaced on the next change
#[test]
fn a_damaged_saved_file_starts_empty_and_is_replaced_on_the_next_change() {
    let dir = unique_temp_dir();
    fs::write(dir.join("bot-bubbles.json"), "{not json").unwrap();
    let h = Harness::new(None, BotBubbleAppSettings::default(), BotBubblePlatform::Darwin, Some(dir.clone()));
    assert!(heads(&h.service.state()).is_empty());
    assert_eq!(h.warnings().len(), 1);
    h.service.bubble("a", BubbleOptions::default()).unwrap();
    let saved = h.saved();
    let saved_ids: Vec<&str> =
        saved["bubbles"].as_array().unwrap().iter().map(|b| b["botId"].as_str().unwrap()).collect();
    assert_eq!(saved_ids, ["a"]);

    fs::write(&h.file_path, serde_json::to_string(&json!({ "version": 7, "bubbles": [], "recents": [] })).unwrap())
        .unwrap();
    let other = Harness::new(None, BotBubbleAppSettings::default(), BotBubblePlatform::Darwin, Some(dir));
    assert!(heads(&other.service.state()).is_empty());
}

/// ts: closing the open head clears the open chat
#[test]
fn closing_the_open_head_clears_the_open_chat() {
    let h = Harness::default_harness();
    h.service.bubble("a", BubbleOptions::default()).unwrap();
    h.service.open(Some("a"), None);
    assert_eq!(h.service.open_bot_id().as_deref(), Some("a"));
    let closed = h.service.close("a");
    assert_eq!(closed.open_bot_id, None);
    assert_eq!(closed.recents, ["a"]);
}

/// ts: settings change the host, and turning bubbles off tucks the open chat away
#[test]
fn settings_change_the_host_and_turning_bubbles_off_tucks_the_open_chat_away() {
    let h = Harness::new(None, BotBubbleAppSettings::default(), BotBubblePlatform::Darwin, None);
    h.service.bubble("a", BubbleOptions::default()).unwrap();
    h.service.open(Some("a"), None);
    assert_eq!(
        h.service
            .sync_settings(BotBubbleAppSettings { bot_bubbles_enabled: None, bot_bubbles_float_over_apps: Some(false) })
            .host,
        BotBubbleHost::Window
    );
    let off = h
        .service
        .sync_settings(BotBubbleAppSettings { bot_bubbles_enabled: Some(false), bot_bubbles_float_over_apps: None });
    assert_eq!(off.host, BotBubbleHost::Off);
    assert_eq!(off.open_bot_id, None);
    assert_eq!(heads(&off), ["a"], "heads come back when bubbles are turned on again");
    assert_eq!(h.service.sync_settings(BotBubbleAppSettings::default()).host, BotBubbleHost::Overlay);

    let linux = Harness::new(None, BotBubbleAppSettings::default(), BotBubblePlatform::Linux, None);
    assert_eq!(linux.service.state().host, BotBubbleHost::Window);
}

/// ts: change listeners see the previous and next state
#[test]
fn change_listeners_see_the_previous_and_next_state() {
    let h = Harness::default_harness();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_cb = Arc::clone(&seen);
    h.service.on_change(Arc::new(move |next, previous| {
        seen_cb.lock().unwrap().push((previous.open_bot_id.clone(), next.open_bot_id.clone()));
    }));
    h.service.bubble("a", BubbleOptions::default()).unwrap();
    h.service.open(Some("a"), None);
    h.service.open(None, None);
    assert_eq!(*seen.lock().unwrap(), vec![(None, None), (None, Some("a".to_owned())), (Some("a".to_owned()), None)]);
}

/// ts: heads on a removed display move to the primary display
#[test]
fn heads_on_a_removed_display_move_to_the_primary_display() {
    let h = Harness::default_harness();
    h.service.bubble("a", BubbleOptions { side: Some(BotBubbleSide::Left), display_id: Some(5) }).unwrap();
    let moved = h.service.displays_changed(&HashSet::from([1]), 1);
    assert_eq!(
        moved.bubbles[0].placement,
        BotBubblePlacement { side: BotBubbleSide::Left, y: 0.2, display_id: Some(1) }
    );
}

/// ts: a damaged or unknown saved file is replaced on load, so the warning doesn't repeat
#[test]
fn a_damaged_or_unknown_saved_file_is_replaced_on_load_so_the_warning_doesnt_repeat() {
    let dir = unique_temp_dir();
    let file_path = dir.join("bot-bubbles.json");
    let damaged_cases = [
        "{not json".to_owned(),
        serde_json::to_string(&json!({ "version": 9, "bubbles": [], "recents": [] })).unwrap(),
    ];
    for damaged in damaged_cases {
        fs::write(&file_path, &damaged).unwrap();
        let first = Harness::new(None, BotBubbleAppSettings::default(), BotBubblePlatform::Darwin, Some(dir.clone()));
        first.service.ready();
        assert_eq!(first.warnings().len(), 1, "{damaged}");
        assert_eq!(first.saved(), json!({ "version": 1, "bubbles": [], "recents": [] }));
        let second = Harness::new(None, BotBubbleAppSettings::default(), BotBubblePlatform::Darwin, Some(dir.clone()));
        second.service.ready();
        assert!(second.warnings().is_empty(), "the next launch reads a clean file");
    }
}

#[test]
fn a_listener_may_call_back_into_the_service_and_changes_stay_in_order() {
    let h = Harness::default_harness();
    let service = Arc::new(h.service);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (back, log) = (Arc::downgrade(&service), Arc::clone(&seen));
    service.on_change(Arc::new(move |next, _| {
        let service = back.upgrade().unwrap();
        log.lock().unwrap().push((next.bubbles.len(), next.open_bot_id.clone()));
        assert_eq!(service.current().bubbles.len(), 1);
        if next.open_bot_id.is_none() {
            service.open(Some("a"), None);
        }
    }));
    service.bubble("a", BubbleOptions::default()).unwrap();
    assert_eq!(*seen.lock().unwrap(), vec![(1, None), (1, Some("a".to_owned()))]);
}

#[test]
fn a_file_electron_wrote_with_whole_numbers_is_not_called_damaged() {
    let dir = unique_temp_dir();
    let text = r#"{"version":1,"bubbles":[{"botId":"a","side":"right","y":0,"displayId":null}],"recents":[]}"#;
    fs::write(dir.join("bot-bubbles.json"), text).unwrap();
    let h = Harness::new(None, BotBubbleAppSettings::default(), BotBubblePlatform::Darwin, Some(dir));
    assert_eq!(heads(&h.service.state()), ["a"]);
    assert!(h.warnings().is_empty(), "{:?}", h.warnings());
    assert_eq!(fs::read_to_string(&h.file_path).unwrap(), text, "left as it was");
}

#[cfg(unix)]
#[test]
fn the_saved_list_is_private_and_leaves_no_staged_file() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::default_harness();
    h.service.bubble("a", BubbleOptions::default()).unwrap();
    assert_eq!(fs::metadata(&h.file_path).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_dir(&h.dir).unwrap().count(), 1);
}

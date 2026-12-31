//! port-of: tests/e2e/bot-computer-tab.spec.ts
//! Settings → Devices & Bots → Bot computers, and the Bot panel's Computer section, in the real app
//! over [`fakes`].

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![allow(clippy::disallowed_methods, reason = "how long a press holds the window is real time")]

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use aiden_bot_computers::shared::{
    BOT_COMPUTER_SET_UP_OFF, BotComputerKind, BotComputerSetupState, BotComputerUnsupportedReason, BotComputersStatus,
};
use aiden_bot_computers::types::{BOT_COMPUTER_LINUX_MIGRATION_BOT_NOTE, BotComputerStartReason};
use aiden_bot_computers::vm_names::{BOT_COMPUTER_BASE_VM, BOT_COMPUTER_SHARED_VM, bot_computer_vm_name};
use aiden_bots::application_service::CreateBotApplicationInput;
use aiden_bots::settings_changes::{BotSettingsChangeContext, BotSettingsChangeDecision, BotSettingsChangeStatus};
use aiden_bots::types::BotCreateInput;
use aiden_core::Platform;
use aiden_desktop::bot_computers::{bot_credential_boundary_script, normalize_bot_sign_in_origin};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_bots_pages::computer_section::GIVE_KEY;
use aiden_feature_settings::bot_computers::{
    CANCEL_KEY, CREATE_NAME_KEY, DISMISS_NOTICE_KEY, NEW_COMPUTER_KEY, REMOVE_CONFIRM_KEY, REMOVE_EVERYTHING_KEY,
    RUNNING_KEY, SET_UP_KEY,
};
use aiden_settings_core::SettingsSection;
use serde_json::json;

mod fake_screen;
pub(crate) mod fakes;
mod rules;
mod screen;
mod turns;
mod wiring;

use fakes::{Computers, IMAGE_BYTES, World, electron_state};

const BOT_ID: &str = "bot-planner";

fn mac_app() -> AppHarness {
    let mut app = AppHarness::launch(
        Options { dark: crate::bot_side_panel::look::dark(), ..Options::default() }.with_platform(Platform::MacOs),
    );
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();
    app
}

fn open_page(app: &mut AppHarness) {
    crate::open_settings_section(app, SettingsSection::BotComputers);
}

/// Clicks `key` on a page that is longer than the window.
pub(crate) fn click_down_the_page(app: &mut AppHarness, key: &'static str) {
    app.h.update(move |_, tx| tx.scroll_into_view(key));
    app.pump();
    app.h.settle();
    app.click_key(key);
}

fn status(app: &AppHarness) -> BotComputersStatus {
    app.state().services.bot_computers.status_snapshot().unwrap().unwrap()
}

fn is_ready(app: &AppHarness) -> bool {
    matches!(status(app).setup, BotComputerSetupState::Ready { .. })
}

fn set_up(app: &mut AppHarness) {
    open_page(app);
    app.click_key(SET_UP_KEY);
    app.wait_until("the base", is_ready);
}

fn create_planner(app: &AppHarness) {
    let input = CreateBotApplicationInput {
        audience_id: "desktop:local".to_owned(),
        bot_id: Some(BOT_ID.to_owned()),
        bot: BotCreateInput::new("Planner", "Plans meals").description("Plans meals"),
        access: None,
        grant_full_web_search: false,
        preset_id: None,
        source: Some("e2e".to_owned()),
    };
    app.state().services.bots.runtime.app_service.create_bot(input).unwrap();
}

/// main: Settings shows Linux Bot computer sizes, 1-4 running choices, and no macOS permissions step when Linux mode is reported
#[test]
fn settings_offers_linux_sizes_and_choices_and_only_set_up_downloads() {
    let mut app = mac_app();
    let computers = Computers::install(&mut app, World::default());
    // The Bot browser's credential rules stay reachable from desktop code.
    assert_eq!(normalize_bot_sign_in_origin("https://example.com/login").as_deref(), Some("https://example.com"));
    assert!(bot_credential_boundary_script("input[type=password]").contains("password"));

    open_page(&mut app);
    app.wait_until("Set up", |a| a.h.by_key(SET_UP_KEY).is_some());
    for text in ["Set up downloads Debian 13", "base computer of about 8 GB"] {
        assert!(app.has_text_containing(text), "{text}");
    }
    assert!(app.button("Set up element control").is_none());

    crate::open_settings_card(&mut app, RUNNING_KEY);
    assert!(app.has_text_containing("4 GB of memory"));
    app.click_role("combobox", "Default for new Bots");
    app.click_role("menuitemradio", "New computer for each Bot");
    app.wait_until("the new default", |a| {
        a.button("Running New computer for each Bot · 2 computers · Stop after 10 minutes").is_some()
    });
    app.click_role("combobox", "Computers running at once");
    app.click_role("menuitemradio", "4 computers");
    app.wait_until("the new limit", |a| status(a).settings.max_running == 4);
    computers.calls.assert_untouched("looking and choosing");

    app.click_key(SET_UP_KEY);
    app.wait_until("the base", is_ready);
    assert_eq!(computers.calls.downloads.load(Ordering::SeqCst), 1, "one pinned download");
    assert!(computers.calls.lume("clone").is_empty(), "Set up makes no Bot a computer");
    assert!(status(&app).vms.is_empty());
    app.state().services.bot_computers.shutdown();
}

/// Computers are made, listed and removed from Settings, and none of it starts one.
#[test]
fn a_named_computer_is_made_in_settings_and_remove_everything_empties_the_page() {
    let mut app = mac_app();
    let computers = Computers::install(&mut app, World::default());
    set_up(&mut app);
    let started = computers.calls.lume("run").len();

    app.wait_until("New computer", |a| a.h.by_key(NEW_COMPUTER_KEY).is_some());
    app.click_key(NEW_COMPUTER_KEY);
    app.wait_until("the name field", |a| a.h.by_key(CREATE_NAME_KEY).is_some());
    app.fill(CREATE_NAME_KEY, "Research Linux");
    app.click_button("Create computer");
    app.wait_until("the new computer", |a| status(a).vms.len() == 1 && a.has_text("Research Linux"));
    assert_eq!(status(&app).vms[0].kind, BotComputerKind::Dedicated);
    assert_eq!(computers.calls.lume("run").len(), started, "making one doesn't start it");

    click_down_the_page(&mut app, REMOVE_EVERYTHING_KEY);
    app.wait_until("the question", |a| a.h.by_key(REMOVE_CONFIRM_KEY).is_some());
    app.click_key(REMOVE_CONFIRM_KEY);
    app.wait_until("Set up again", |a| a.h.by_key(SET_UP_KEY).is_some());
    assert!(computers.calls.lume("delete").iter().any(|name| name == BOT_COMPUTER_BASE_VM));
    let left = status(&app);
    assert_eq!((left.setup, left.vms.len()), (BotComputerSetupState::NotSetUp, 0));
    app.state().services.bot_computers.shutdown();
}

/// Set up takes many minutes on a real Mac. The window must stay usable while it runs: the press
/// returns at once, the download shows, and Cancel ends it.
#[test]
fn a_running_set_up_leaves_the_window_usable_and_cancel_ends_it() {
    let mut app = mac_app();
    let computers = Computers::install(&mut app, World { download_stalls: true, ..World::default() });
    open_page(&mut app);
    app.wait_until("Set up", |a| a.h.by_key(SET_UP_KEY).is_some());

    let pressed = std::time::Instant::now();
    app.click_key(SET_UP_KEY);
    assert!(pressed.elapsed() < std::time::Duration::from_secs(5), "Set up held the window");
    app.wait_until("the download and Cancel", |a| {
        a.h.by_key(CANCEL_KEY).is_some() && a.has_text_containing("Downloading Debian Linux")
    });
    app.wait_until("half the image", |a| {
        matches!(status(a).setup, BotComputerSetupState::Downloading { received_bytes, .. }
            if received_bytes == IMAGE_BYTES / 2)
    });
    app.pump();
    assert!(!app.state().services.bot_computers.poll(), "the event loop drained the change flag");

    app.click_key(CANCEL_KEY);
    app.wait_until("Set up again", |a| a.h.by_key(SET_UP_KEY).is_some());
    assert!(app.h.by_key(CANCEL_KEY).is_none());
    assert!(computers.calls.lume("create").is_empty() && computers.calls.lume("run").is_empty(), "no VM was made");
    app.state().services.bot_computers.shutdown();
}

/// Quitting while setup runs stays inside its budget, and nothing starts afterwards.
#[test]
fn quitting_during_set_up_is_bounded_and_final() {
    let mut app = mac_app();
    let computers = Computers::install(&mut app, World { download_stalls: true, ..World::default() });
    let service = Arc::clone(&app.state().services.bot_computers);
    service.set_up().unwrap();
    app.wait_until("the download", |_| computers.calls.downloads.load(Ordering::SeqCst) == 1);
    let began = std::time::Instant::now();
    service.shutdown();
    assert!(began.elapsed() < std::time::Duration::from_secs(5), "quit waits at most its budget");
    assert!(service.set_up().is_err(), "nothing starts once Aiden is quitting");
    assert_eq!(computers.calls.downloads.load(Ordering::SeqCst), 1);
    assert!(computers.calls.lume("run").is_empty());
}

/// Give in the Bot's panel puts it on the computer Bots share, without starting it.
#[test]
fn a_bot_given_a_computer_joins_the_shared_one() {
    let mut app = mac_app();
    create_planner(&app);
    let computers = Computers::install(&mut app, World::default());
    set_up(&mut app);
    let started = computers.calls.lume("run").len();

    app.click_button("Back to app");
    app.click_role("button", "Bots");
    app.wait_until("Planner", |a| a.button("Planner").is_some());
    app.click_button("Planner");
    app.wait_until("Planner's chat", |a| a.role("textbox", "Message Planner").is_some());
    app.click_button("Planner settings");
    app.wait_until("Give a computer", |a| a.h.by_key(GIVE_KEY).is_some());
    click_down_the_page(&mut app, GIVE_KEY);
    app.wait_until("Planner's computer", |a| status(a).computers.iter().any(|computer| computer.bot_id == BOT_ID));

    let shared = status(&app).vms.remove(0);
    assert_eq!((shared.kind, shared.assigned_bot_ids), (BotComputerKind::Shared, vec![BOT_ID.to_owned()]));
    assert_eq!(computers.calls.lume("clone"), [BOT_COMPUTER_SHARED_VM]);
    assert_eq!(computers.calls.lume("run").len(), started, "giving one doesn't start it");
    app.wait_until("the section names it", |a| a.has_text_containing(&shared.name));
    app.state().services.bot_computers.shutdown();
}

/// Whether the shipped app turns Bot computers off here only because Set up is off, not because this
/// machine couldn't run one.
fn only_set_up_is_off(app: &AppHarness) -> bool {
    match status(app).setup {
        BotComputerSetupState::Unsupported { reason } => reason == BotComputerUnsupportedReason::SetUpOff,
        other => panic!("Set up is offered: {other:?}"),
    }
}

/// The app as it ships, with nothing swapped in.
#[test]
fn the_shipped_app_offers_no_set_up_and_downloads_nothing() {
    let mut app = mac_app();
    let service = Arc::clone(&app.state().services.bot_computers);
    let off = only_set_up_is_off(&app);

    open_page(&mut app);
    if off {
        app.wait_until("why Set up is off", |a| a.has_text_containing(BOT_COMPUTER_SET_UP_OFF));
    }
    app.pump();
    assert!(app.h.by_key(SET_UP_KEY).is_none());

    // A caller that skips the page is refused too, before the image or Lume is touched.
    let host = service.host();
    let (set_up, update) =
        service.handle().unwrap().block_on(async move { (host.set_up().await, host.update_base().await) });
    let (set_up, update) = (set_up.unwrap_err().message, update.unwrap_err().message);
    if off {
        assert_eq!((set_up.as_str(), update.as_str()), (BOT_COMPUTER_SET_UP_OFF, BOT_COMPUTER_SET_UP_OFF));
    }
    let root = app.paths().user_data.join("bot-computers");
    assert!(!root.join("restore-images").exists() && !root.join("vms").exists(), "nothing was made in {root:?}");
    service.shutdown();
}

/// A profile that Electron set up, opened by the app as it ships: the Bot keeps its computer in the
/// list, and nothing starts it. (With no `vms` folder it never looks for Lume.)
#[test]
fn the_shipped_app_starts_no_computer_that_electron_set_up() {
    let mut app = mac_app().relaunch_with(|profile| {
        let root = profile.paths.user_data.join("bot-computers");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("state.json"), electron_state().to_string()).unwrap();
    });
    let service = Arc::clone(&app.state().services.bot_computers);
    let off = only_set_up_is_off(&app);
    // main host.ts:2378-2380 and bot-capability-services-main.ts:306-310: the base Electron made is
    // there, so a saved access that names the computer stays valid. Only its use is off.
    assert_eq!((service.bot_has_computer(BOT_ID), service.base_ready()), (true, true));
    assert!(!service.bot_can_use_computer(BOT_ID));
    let tools = service.tool_services();
    let refused = service
        .handle()
        .unwrap()
        .block_on(async move { tools.host.ensure_running(BOT_ID, BotComputerStartReason::Tool, None, None).await })
        .expect_err("no start");
    if off {
        assert_eq!(refused.message, BOT_COMPUTER_SET_UP_OFF);
        open_page(&mut app);
        app.wait_until("Remove everything alone", |a| {
            a.h.by_key(REMOVE_EVERYTHING_KEY).is_some() && a.h.by_key(NEW_COMPUTER_KEY).is_none()
        });
    }
    let kept = std::fs::read_to_string(app.paths().user_data.join("bot-computers/state.json")).unwrap();
    let (kept, saved): (serde_json::Value, _) = (serde_json::from_str(&kept).unwrap(), electron_state());
    assert_eq!((&kept["vms"], &kept["assignments"]), (&saved["vms"], &saved["assignments"]));
    service.shutdown();
}

/// The first launch after an upgrade removes what the macOS computers left, says so once in Settings
/// and tells each Bot, with the app as it ships. (With no `vms` folder it never looks for Lume.)
#[test]
fn the_first_launch_after_macos_computers_cleans_up_and_tells_the_person_and_the_bot() {
    let app = mac_app();
    create_planner(&app);
    let capable = only_set_up_is_off(&app);
    let mut app = app.relaunch_with(|profile| {
        let root = profile.paths.user_data.join("bot-computers");
        std::fs::create_dir_all(root.join("restore-images")).unwrap();
        std::fs::write(root.join("restore-images/UniversalMac_25G83_Restore.ipsw"), vec![1; 64 * 1024]).unwrap();
        let computer = json!({
            "vmName": bot_computer_vm_name(BOT_ID).unwrap(), "baseBuild": "25G83", "createdAt": 100,
        });
        let saved = json!({
            "version": 1,
            "settings": { "maxRunning": 2, "idleStopMinutes": 10 },
            "setup": { "baseBuild": "25G83", "baseVersion": "26.6.2" },
            "computers": { BOT_ID: computer },
        });
        std::fs::write(root.join("state.json"), saved.to_string()).unwrap();
    });
    let installer = app.paths().user_data.join("bot-computers/restore-images/UniversalMac_25G83_Restore.ipsw");
    if !capable {
        assert!(installer.exists(), "a machine that can't run Bot computers leaves its files alone");
        return;
    }
    app.wait_until("the installer to go", |_| !installer.exists());
    let memory = Arc::clone(&app.state().services.bots.runtime.memory);
    app.wait_until("the Bot's note", |_| {
        let view = memory.view(BOT_ID).unwrap();
        view.memory.entries.iter().any(|entry| entry.text.contains(BOT_COMPUTER_LINUX_MIGRATION_BOT_NOTE))
    });

    open_page(&mut app);
    app.wait_until("the notice", |a| a.has_text_containing("Your Mac computers were removed"));
    app.click_key(DISMISS_NOTICE_KEY);
    app.wait_until("no notice", |a| a.h.by_key(DISMISS_NOTICE_KEY).is_none());
    assert_eq!(status(&app).migration_notice, None);
    app.state().services.bot_computers.shutdown();
}

/// `update_bot` asks in chat, the person presses Apply, and only then is a computer made and the Bot
/// put on it. A refusal says why before anything is asked.
#[test]
fn a_computer_asked_for_in_chat_waits_for_the_person() {
    let mut app = mac_app();
    create_planner(&app);
    let computers = Computers::install(&mut app, World::default());
    let settings = Arc::clone(&app.state().services.bots.runtime.services.settings_changes);
    let cards = Mutex::new(Vec::new());
    let append = |_: &str, card: serde_json::Value| {
        cards.lock().unwrap().push(card);
        Ok(())
    };
    let context = BotSettingsChangeContext { owner: true, read_outside: false, append: Some(&append) };
    let ask = |input: serde_json::Value| settings.call(BOT_ID, &input, &context).map_err(|error| error.to_string());
    let early = ask(json!({ "computer": "shared" })).unwrap_err();
    assert_eq!(early, "Set up Bot computers in Settings first.");
    set_up(&mut app);

    let read: serde_json::Value = serde_json::from_str(&ask(json!({})).unwrap()).unwrap();
    assert_eq!((&read["settings"]["computer"], &read["computers"]), (&json!(null), &json!([])));
    let asked = ask(json!({ "computer": { "kind": "new", "name": "Research Linux" } })).unwrap();
    assert!(asked.starts_with("Change computer?"), "{asked}");
    assert!(status(&app).vms.is_empty(), "nothing is made before Apply");

    let id = cards.lock().unwrap().last().unwrap()["changeId"].as_str().unwrap().to_owned();
    let answered = settings.respond(BOT_ID, &id, BotSettingsChangeDecision::Apply, None).unwrap();
    assert_eq!((answered.status, answered.message), (Some(BotSettingsChangeStatus::Applied), None));
    app.wait_until("Planner's computer", |a| status(a).computers.iter().any(|computer| computer.bot_id == BOT_ID));
    let vm = status(&app).vms.remove(0);
    assert_eq!((vm.name.as_str(), vm.kind), ("Research Linux", BotComputerKind::Dedicated));
    let read: serde_json::Value = serde_json::from_str(&ask(json!({})).unwrap()).unwrap();
    assert_eq!(read["settings"]["computer"], json!({ "kind": "existing", "computerId": vm.id }));
    let unknown = ask(json!({ "computer": { "kind": "existing", "computerId": "vm-gone" } })).unwrap_err();
    assert_eq!(unknown, "No Bot computer with id \"vm-gone\" exists.");
    assert_eq!(computers.calls.lume("clone").len(), 1);
    app.state().services.bot_computers.shutdown();
}

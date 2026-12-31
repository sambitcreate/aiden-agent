//! port-of: renderer/main/remote-new-chat-view.test.tsx
//!
//! The new chat on a paired Mac through the app (`RemoteNewChatRoute`): two real desktop apps on
//! loopback (`AIDEN_REMOTE_LOOPBACK_ONLY=1`). Mac A opens a new chat on Mac B from the composer's
//! machine picker; the page names Mac B, its project, the model Mac B lists (read with
//! `adapter.models()` once Mac B is online), and Mac A's own workspace and approvals controls are
//! gone. The model menu lists Mac B's models; the pick and an attached picture start the chat on
//! Mac B (`control.start({ workspaceId, model }, text, prepareRemoteAttachmentUploads(…))`).
//! No fakes in the app path; never the real network or Keychain.

use std::path::Path;

use aiden_core::Clock as _;
use aiden_core::SystemClock;
use aiden_e2e::{AppHarness, Options};
use aiden_fake_provider::E2E_ASSISTANT_RESPONSE;
use aiden_feature_settings::remote_access::{
    PEER_ADD_DEVICE_BTN_KEY, PEER_SETUP_ADDRESS_KEY, PEER_SETUP_CODE_KEY, RemoteBeginPairingResult,
    RemotePairingTransport,
};
use aiden_json::Value;

pub(super) const PASTED: &str = "Pasted image.png";

pub(super) fn launch(workspace: &str) -> AppHarness {
    let mut app = AppHarness::launch(
        Options::default()
            .with_workspace(workspace)
            .with_env("AIDEN_ANALYTICS", "0")
            .with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    let delta_ms = SystemClock::new().now_ms() - app.clock.now_ms();
    if delta_ms > 0 {
        app.clock.advance(delta_ms as u64);
    }
    app.finish_lm_studio_onboarding();
    app
}

pub(super) fn wait_both(
    a: &mut AppHarness,
    b: &mut AppHarness,
    what: &str,
    pred: impl Fn(&AppHarness, &AppHarness) -> bool,
) {
    for _ in 0..3000 {
        a.pump();
        b.pump();
        if pred(a, b) {
            return;
        }
        aiden_e2e::pause(std::time::Duration::from_millis(5));
    }
    panic!("timed out waiting for {what}\nMac A toasts: {:?}\nMac A tree: {}", a.state().toasts, a.h.tree());
}

pub(super) fn png_bytes() -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../resources/app-icon.png"))
        .expect("read resources/app-icon.png")
}

/// Pairs Mac A with Mac B and opens a new chat on Mac B. Returns `(host id, host label)`.
pub(super) fn new_chat_on_mac_b(mac_a: &mut AppHarness, mac_b: &mut AppHarness) -> (String, String) {
    let (endpoint, manual_code) = {
        let mut out = (String::new(), String::new());
        mac_b.h.update(|state, _| {
            let runtime = &state.services.background.as_ref().expect("Mac B started").runtime;
            let enabled = state.services.remote.set_enabled(runtime, true).expect("Remote Access enables on Mac B");
            out.0 = format!("https://127.0.0.1:{}/api/aiden/v1", enabled.status.lan_port);
            let RemoteBeginPairingResult::Bootstrap(bootstrap) =
                state.services.remote.begin_pairing(runtime, RemotePairingTransport::Lan).expect("pairing window")
            else {
                panic!("a loopback host always builds a bootstrap");
            };
            out.1 = bootstrap.manual_code;
        });
        out
    };
    mac_a.click_button("Settings");
    mac_a.wait_until("Settings nav", |a| a.role("navigation", "Settings").is_some());
    mac_a.click_button("Connections");
    mac_a.click_role("tab", "Control other devices");
    mac_a.wait_until("No computers yet", |a| a.has_text("No computers yet"));
    mac_a.click_key(PEER_ADD_DEVICE_BTN_KEY);
    mac_a.click_button("Enter setup code");
    mac_a.fill(PEER_SETUP_ADDRESS_KEY, &endpoint);
    mac_a.fill(PEER_SETUP_CODE_KEY, &manual_code);
    mac_a.click_button("Pair");
    wait_both(mac_a, mac_b, "Mac A pairs with Mac B", |a, _| !a.state().peers.cached_hosts.is_empty());
    let host_id = mac_a.state().peers.cached_hosts[0].id.clone();
    if mac_a.button("Done").is_some() {
        mac_a.click_button("Done");
    }
    mac_a.click_button("Back to app");
    wait_both(mac_a, mac_b, "Mac B can run a new chat", |a, _| {
        a.h.by_key(aiden_desktop::peers::NEW_CHAT_MACHINE_TRIGGER_KEY).is_some()
            && a.state().peers.live_statuses().iter().any(|s| {
                s.host_id == host_id && matches!(s.state, aiden_peer::types::PeerSupervisorState::Connected { .. })
            })
    });
    mac_a.click_key(aiden_desktop::peers::NEW_CHAT_MACHINE_TRIGGER_KEY);
    let label = mac_a
        .state()
        .peers
        .sidebar_store
        .data
        .hosts
        .iter()
        .find(|h| h.id == host_id)
        .map(|h| h.label.clone())
        .expect("Mac B is listed");
    mac_a.wait_until("Run this chat on menu", |a| a.role("menuitemradio", &label).is_some());
    mac_a.click_role("menuitemradio", &label);
    wait_both(mac_a, mac_b, "Mac B's project is chosen", |a, _| {
        a.h.by_key(aiden_desktop::peers::REMOTE_COMPOSER_KEY).is_some()
            && a.h.tree().to_string().contains(": Studio project\"")
    });
    (host_id, label)
}

use aiden_feature_peers::remote_new_chat_pickers::REMOTE_PROJECT_TRIGGER_KEY;

fn rect_of(app: &AppHarness, key: &str) -> Option<[f32; 4]> {
    app.h.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect)
}

fn contains(outer: [f32; 4], inner: [f32; 4]) -> bool {
    inner[0] >= outer[0] - 0.5
        && inner[1] >= outer[1] - 0.5
        && inner[0] + inner[2] <= outer[0] + outer[2] + 0.5
        && inner[1] + inner[3] <= outer[1] + outer[3] + 0.5
}

fn model_chip_name(app: &AppHarness, label: &str) -> Option<String> {
    let prefix = format!("Model on {label}: ");
    app.all("button").into_iter().filter_map(|n| n.name().map(str::to_owned)).find(|n| n.starts_with(&prefix))
}

/// ts: a new chat on a paired Mac names that Mac and its project, model and machine, with no local workspace controls
#[test]
fn a_new_chat_on_a_paired_mac_names_it_and_starts_on_it_with_the_picked_model_and_a_picture() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    let (host_id, label) = new_chat_on_mac_b(&mut mac_a, &mut mac_b);

    // The page names Mac B, its project and machine; this Mac's approvals chip never appears.
    assert!(mac_a.has_text_containing("New chat"));
    // `RemoteHostChip`: "Runs on" (read by assistive tech) and the Mac's name.
    let chip = mac_a.h.by_key(&format!("remote-host-chip-{host_id}")).expect("the header names Mac B");
    assert!(chip.name().is_some_and(|n| n.starts_with(&format!("Runs on {label}"))), "{:?}", chip.name());
    assert!(mac_a.has_text(&label));
    assert!(mac_a.has_text_containing(&format!("What would you like to work on with {label}?")));
    assert!(mac_a.button(&format!("Project on {label}: Studio project")).is_some());
    assert!(
        !mac_a.all("button").iter().any(|n| n.name().is_some_and(|name| name.starts_with("Approvals:"))),
        "this Mac's approvals chip never appears for a remote chat"
    );
    // `remoteContext`: the machine and project pickers sit in the composer's context bar, in
    // place of this Mac's workspace chip; `modelPicker` replaces this Mac's model and effort.
    let bar = rect_of(&mac_a, "composer-context-bar").expect("the composer's context bar");
    for key in [aiden_desktop::peers::NEW_CHAT_MACHINE_TRIGGER_KEY, REMOTE_PROJECT_TRIGGER_KEY] {
        let inner = rect_of(&mac_a, key).unwrap_or_else(|| panic!("{key} is drawn"));
        assert!(contains(bar, inner), "{key} sits in the composer's context bar: {bar:?} vs {inner:?}");
    }
    assert!(mac_a.h.by_key("workspace-picker-trigger").is_none(), "no local workspace chip");
    let composer = rect_of(&mac_a, aiden_desktop::peers::REMOTE_COMPOSER_KEY).expect("the composer");
    let chip = rect_of(&mac_a, aiden_desktop::peers::NEW_CHAT_MODEL_TRIGGER_KEY).expect("the host's model picker");
    assert!(contains(composer, chip), "the host's model picker is the composer's own");
    for local in ["composer-thinking", "composer-reasoning-visibility", aiden_feature_models::popover::TRIGGER_KEY] {
        assert!(mac_a.h.by_key(local).is_none(), "this Mac's {local} never shows for a remote chat");
    }

    // Mac B's model catalog arrives and its default model is chosen.
    wait_both(&mut mac_a, &mut mac_b, "Mac B's default model", |a, _| {
        model_chip_name(a, &label).is_some_and(|n| !n.ends_with("Loading models…") && !n.ends_with("Computer default"))
    });
    let catalog =
        mac_a.state().peers.active_new_chat.as_ref().and_then(|nc| nc.models.clone()).expect("Mac B's models");
    let default =
        mac_a.state().peers.active_new_chat.as_ref().and_then(|nc| nc.model.clone()).expect("a default model");
    let default_label = catalog
        .providers
        .iter()
        .find(|p| p.id == default.provider_id)
        .and_then(|p| p.models.iter().find(|m| m.id == default.model_id))
        .map(|m| m.label.clone())
        .expect("the default is listed");
    assert_eq!(model_chip_name(&mac_a, &label).as_deref(), Some(format!("Model on {label}: {default_label}").as_str()));

    // The model menu lists Mac B's models by provider, the chosen one checked.
    mac_a.click_key(aiden_desktop::peers::NEW_CHAT_MODEL_TRIGGER_KEY);
    mac_a.wait_until("the model menu", |a| a.role("menuitemradio", &default_label).is_some());
    let listed: usize = catalog.providers.iter().map(|p| p.models.iter().filter(|m| !m.hidden).count()).sum();
    assert_eq!(mac_a.all("menuitemradio").len(), listed, "every listed model of Mac B, nothing of this Mac");
    mac_a.click_role("menuitemradio", &default_label);
    mac_a.wait_until("the model menu closes", |a| a.role("menuitemradio", &default_label).is_none());

    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        drop(std::fs::create_dir_all(&dir));
        mac_a.click_key(aiden_desktop::peers::NEW_CHAT_MODEL_TRIGGER_KEY);
        mac_a.wait_until("the model menu for the shot", |a| a.role("menuitemradio", &default_label).is_some());
        for (mode, suffix) in
            [(aiden_theme::AppearanceMode::Light, "light"), (aiden_theme::AppearanceMode::Dark, "dark")]
        {
            mac_a.h.update(|s, _| {
                s.appearance.mode = mode;
                s.apply_appearance();
                s.sync();
            });
            mac_a.advance_clock(400);
            mac_a.pump();
            drop(mac_a.h.snap_to(std::path::Path::new(&dir).join(format!("peers-remote-new-chat-{suffix}.png"))));
        }
        mac_a.h.update(|s, _| {
            s.appearance.mode = aiden_theme::AppearanceMode::Light;
            s.apply_appearance();
            s.sync();
        });
        mac_a.press("Escape");
        mac_a.wait_until("the model menu closes after the shot", |a| a.role("menuitemradio", &default_label).is_none());
    }

    // A model of Mac B that reads no pictures takes none. Its path on Mac A would tell it nothing, so
    // no file is written for it (remote-new-chat-view.tsx:228).
    let set_images = |app: &mut AppHarness, supported: bool| {
        app.h.update(move |s, _| {
            let nc = s.peers.active_new_chat.as_mut().expect("the new chat");
            let models = nc.models.iter_mut().flat_map(|catalog| &mut catalog.providers).flat_map(|p| &mut p.models);
            models.for_each(|model| model.supports_images = supported);
            s.sync();
        });
        app.pump();
    };
    let offered = catalog.providers.iter().find(|p| p.id == default.provider_id).expect("the provider");
    let offered = offered.models.iter().find(|m| m.id == default.model_id).expect("the model").supports_images;
    set_images(&mut mac_a, false);
    mac_a.h.focus("composer-input");
    let image = rune::ClipboardImage::from_png(png_bytes()).expect("a PNG clipboard image");
    mac_a.h.rt.paste_content(rune::ClipboardContent::new("").with_image(image));
    mac_a.wait_until("the refusal", |a| {
        a.has_text("1 clipboard image was skipped because of the attachment limit or model support.")
    });
    assert!(mac_a.state().composer.attachments.is_empty());
    assert_eq!(std::fs::read_dir(mac_a.root().join("tmp")).expect("its temporary folder").count(), 0);
    set_images(&mut mac_a, offered);

    // The host stages uploads, so the composer attaches; the picture goes to Mac B with the prompt.
    mac_a.h.focus("composer-input");
    let image = rune::ClipboardImage::from_png(png_bytes()).expect("a PNG clipboard image");
    mac_a.h.rt.paste_content(rune::ClipboardContent::new("").with_image(image));
    mac_a.wait_until("the pasted picture", |a| a.button(&format!("Remove {PASTED}")).is_some());
    mac_a.send("Describe this mockup");
    wait_both(&mut mac_a, &mut mac_b, "the chat starts on Mac B", |a, _| {
        a.h.by_key("remote-chat-view").is_some() && a.has_text(E2E_ASSISTANT_RESPONSE)
    });
    let chat_id = mac_a.state().route().path().rsplit('/').next().unwrap_or_default().to_owned();
    assert!(mac_a.state().route().path().starts_with(&format!("/host/{host_id}/chat/")));
    let chat = mac_b.state().services.chats.get(&chat_id).ok().flatten().expect("the chat is on Mac B");
    assert_eq!(chat.get("model").and_then(Value::as_str), Some(default.model_id.as_str()));
    assert_eq!(chat.get("providerId").and_then(Value::as_str), Some(default.provider_id.as_str()));
    let first = chat
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|m| m.iter().find(|m| m.get("role").and_then(Value::as_str) == Some("user")))
        .cloned()
        .expect("the prompt on Mac B");
    let attachment = first
        .get("attachments")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .cloned()
        .expect("the picture reached Mac B");
    assert_eq!(attachment.get("mimeType").and_then(Value::as_str), Some("image/png"));
    assert_eq!(attachment.get("kind").and_then(Value::as_str), Some("image"));
}

/// ts: the folder browser lists a host's shared roots, then a folder's subfolders with breadcrumbs and paging
#[test]
fn a_new_chat_picks_a_project_and_browses_a_folder_on_its_host() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    // Mac B shares a Projects folder with a `site` subfolder (Settings → Remote Access folders).
    let projects = mac_b.root().join("Projects");
    std::fs::create_dir_all(projects.join("site").join("docs")).unwrap();
    let home = mac_b.root().to_path_buf();
    mac_b.h.update(|state, _| {
        let runtime = &state.services.background.as_ref().expect("Mac B started").runtime;
        state.services.remote.add_approved_root(runtime, &projects, &home).expect("Mac B approves Projects");
    });
    let (_host_id, label) = new_chat_on_mac_b(&mut mac_a, &mut mac_b);

    // `RemoteProjectPicker`: Mac B's projects, Choose a folder… and Don’t work in a project.
    mac_a.click_key(REMOTE_PROJECT_TRIGGER_KEY);
    mac_a.wait_until("the project picker", |a| a.role("dialog", &format!("Choose a project on {label}")).is_some());
    assert!(mac_a.role("option", "Studio project Current project").is_some(), "{}", mac_a.h.tree());
    assert!(mac_a.role("option", &format!("Choose a folder on {label}…")).is_some());
    assert!(mac_a.role("option", &format!("Don’t work in a project Use a new scratch folder on {label}")).is_some());
    // Search narrows the list (cmdk), down to `CommandEmpty`.
    mac_a.type_text("qqqq");
    mac_a.wait_until("the search narrows", |a| a.has_text("No matching projects."));
    assert!(mac_a.role("option", "Studio project Current project").is_none());
    mac_a.press("Escape");
    mac_a.wait_until("the picker closes", |a| a.role("dialog", &format!("Choose a project on {label}")).is_none());

    // Choose a folder on Mac B…: the shared root, then its subfolders; Use this folder makes the
    // project on Mac B and chooses it.
    mac_a.click_key(REMOTE_PROJECT_TRIGGER_KEY);
    mac_a.wait_until("the project picker", |a| a.role("option", &format!("Choose a folder on {label}…")).is_some());
    mac_a.click_role("option", &format!("Choose a folder on {label}…"));
    wait_both(&mut mac_a, &mut mac_b, "Mac B's shared folders", |a, _| {
        a.role("dialog", &format!("Choose a folder on {label}")).is_some()
            && a.role("region", &format!("Shared folders on {label}")).is_some()
            && a.role("button", "Projects").is_some()
    });
    assert!(mac_a.is_disabled("button", "Use this folder"), "nothing is chosen yet");
    mac_a.click_role("button", "Projects");
    wait_both(&mut mac_a, &mut mac_b, "the Projects folder", |a, _| {
        a.role("region", "Folders in Projects").is_some() && a.role("button", "site").is_some()
    });
    mac_a.click_role("button", "site");
    wait_both(&mut mac_a, &mut mac_b, "the site folder", |a, _| {
        a.role("region", "Folders in site").is_some() && a.role("button", "docs").is_some()
    });
    // The breadcrumb reopens an ancestor; the open folder's own crumb is disabled.
    assert!(!mac_a.is_disabled("button", "Projects"), "an ancestor can be reopened");
    assert!(mac_a.is_disabled("button", "site"));
    snap_pair(&mut mac_a, "peers-remote-folder-browser");
    mac_a.click_role("button", "Use this folder");
    wait_both(&mut mac_a, &mut mac_b, "the project on Mac B", |a, _| {
        a.role("dialog", &format!("Choose a folder on {label}")).is_none()
            && a.button(&format!("Project on {label}: site")).is_some()
    });
    let site = projects.join("site");
    let saved: Vec<String> = mac_b.state().workspaces.iter().filter_map(|w| w.folder_path.clone()).collect();
    assert!(
        saved.iter().any(|f| Path::new(f).canonicalize().ok() == site.canonicalize().ok()),
        "Mac B saved the site folder as a project: {saved:?}"
    );
    snap_pair(&mut mac_a, "peers-remote-new-chat-composer");
}

pub(super) fn snap_pair(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    drop(std::fs::create_dir_all(&dir));
    for (mode, suffix) in [(aiden_theme::AppearanceMode::Light, "light"), (aiden_theme::AppearanceMode::Dark, "dark")] {
        app.h.update(|s, _| {
            s.appearance.mode = mode;
            s.apply_appearance();
            s.sync();
        });
        app.advance_clock(400);
        app.pump();
        drop(app.h.snap_to(Path::new(&dir).join(format!("{name}-{suffix}.png"))));
    }
    app.h.update(|s, _| {
        s.appearance.mode = aiden_theme::AppearanceMode::Light;
        s.apply_appearance();
        s.sync();
    });
}

/// rust-only: mounted desktop `/bots` sidebar renders paired Macs' Bots grouped by Mac, shows
/// status/offline reasons without leaking Bot purpose text, and narrows groups on search.
#[test]
fn bots_sidebar_mounts_paired_macs_bots_grouped_by_mac_and_narrows_on_search() {
    use aiden_feature_bots::bot_sidebar::{PeerFeedBotRow, PeerHostFeed, PeerHostStatus, PeerHostView, PeerStatusKind};
    use aiden_shell_core::route::Route;

    let mut app = launch("Laptop project");

    // Populate paired Macs and their Bot feeds on the mounted desktop Bots sidebar, then open `/bots`.
    app.h.update(|s, _| {
        s.bots_ui.sidebar.bots_data = Some(Vec::new());
        let bot_features = vec![aiden_peer::registry::AIDEN_REMOTE_BOT_DURABLE_SESSION_FEATURE.to_owned()];
        let bot_capabilities =
            vec!["chat:read".to_owned(), "chat:write".to_owned(), "bot:read".to_owned(), "bot:write".to_owned()];
        s.bots_ui.sidebar.remote_hosts = vec![
            PeerHostView {
                id: "host-studio".to_owned(),
                name: "Studio".to_owned(),
                enabled: true,
                features: bot_features.clone(),
                capabilities: bot_capabilities.clone(),
            },
            PeerHostView {
                id: "host-laptop".to_owned(),
                name: "Laptop".to_owned(),
                enabled: true,
                features: bot_features,
                capabilities: bot_capabilities,
            },
        ];
        s.bots_ui.sidebar.remote_statuses = vec![
            PeerHostStatus {
                host_id: "host-studio".to_owned(),
                generation: 1,
                kind: PeerStatusKind::Connected,
                feed: "live".to_owned(),
                stale: false,
            },
            PeerHostStatus {
                host_id: "host-laptop".to_owned(),
                generation: 1,
                kind: PeerStatusKind::Backoff,
                feed: "stale".to_owned(),
                stale: true,
            },
        ];
        let mut reviewer = PeerFeedBotRow::new("bot-1", "Reviewer", Some("idle"));
        reviewer.purpose = Some("Reviews pull requests".to_owned());
        reviewer.preview = Some("Flights are cheaper on Tuesday".to_owned());
        let mut scribe = PeerFeedBotRow::new("bot-2", "Scribe", Some("interrupted"));
        scribe.purpose = Some("Takes notes".to_owned());
        let mut drafter = PeerFeedBotRow::new("bot-3", "Drafter", Some("needs_model"));
        drafter.purpose = Some("Drafts replies".to_owned());
        let mut planner = PeerFeedBotRow::new("bot-4", "Planner", Some("paused"));
        planner.purpose = Some("Plans the week".to_owned());

        s.bots_ui
            .sidebar
            .remote_feeds
            .insert("host-studio".to_owned(), PeerHostFeed::new("host-studio", vec![reviewer, scribe, drafter]));
        s.bots_ui
            .sidebar
            .remote_feeds
            .insert("host-laptop".to_owned(), PeerHostFeed::new("host-laptop", vec![planner]));
        s.navigate(Route::NotFound { pathname: aiden_desktop::bots::ui::BOTS_PATH.to_owned() });
    });
    app.pump();

    assert!(app.has_text("On Studio"), "paired Mac Studio heading visible");
    assert!(app.has_text("On Laptop"), "paired Mac Laptop heading visible");
    assert!(app.has_text("Reviewer"), "Studio's Reviewer Bot listed");
    assert!(app.has_text("Scribe"), "Studio's Scribe Bot listed");
    assert!(app.has_text("Drafter"), "Studio's Drafter Bot listed");
    assert!(app.has_text("Planner"), "Laptop's Planner Bot listed");
    assert!(app.has_text_containing("Interrupted"), "interrupted status shown");
    assert!(app.has_text_containing("Needs an AI model"), "needs_model status shown");
    assert!(app.has_text_containing("Laptop is offline."), "offline host explains why");
    assert!(!app.has_text_containing("Reviews pull requests"), "Bot purpose is never shown as its line");

    // Search narrows paired Macs' Bots and hides hosts with no matching Bot.
    app.h.update(|s, _| s.bots_ui.sidebar.set_query("pull requests"));
    app.pump();
    assert!(app.has_text("Reviewer"), "Reviewer matches by purpose");
    assert!(!app.has_text("Scribe"), "non-matching Bot is hidden");
    assert!(!app.has_text("On Laptop"), "host with no match is hidden");

    app.h.update(|s, _| s.bots_ui.sidebar.set_query("zebra"));
    app.pump();
    assert!(!app.has_text("On Studio"), "no hosts shown when search matches nothing");
    assert!(!app.has_text("On Laptop"), "no hosts shown when search matches nothing");
}

/// rust-only: a paired Mac's own Bot is listed here, its chat opens and answers over the real
/// connection, and after this Mac restarts it connects to the pair again by itself and the reply
/// the person read is still read.
#[test]
fn a_paired_macs_bot_chats_from_here_and_is_still_connected_after_a_restart() {
    use aiden_feature_bots::bot_sidebar::remote_row_key;
    const BOT: &str = "bot-studio-planner";

    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let mut mac_b = launch("Studio project");
    let mut mac_a = launch("Laptop project");
    mac_b.wait_until("Mac B's Bots are ready", |b| b.state().services.bots.access_notice().is_ok());
    let bots = &mac_b.state().services.bots;
    bots.acknowledge_notice("continue_full", false).expect("acknowledge the notice");
    bots.runtime
        .app_service
        .create_bot(aiden_bots::application_service::CreateBotApplicationInput {
            audience_id: aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: Some(BOT.to_owned()),
            bot: aiden_bots::types::BotCreateInput::new("Planner", "Plan trips."),
            preset_id: None,
            source: None,
            access: None,
            grant_full_web_search: false,
        })
        .expect("create Planner");
    mac_b.h.update(|s, _| s.sync());
    let (host_id, _) = new_chat_on_mac_b(&mut mac_a, &mut mac_b);

    mac_a.click_role("button", "Bots");
    let row = remote_row_key(&host_id, BOT);
    wait_both(&mut mac_a, &mut mac_b, "Mac B's Planner is listed on Mac A", |a, _| a.h.by_key(&row).is_some());
    mac_a.click_key(&row);
    wait_both(&mut mac_a, &mut mac_b, "Planner's chat opens", |a, _| a.h.by_key("rb-composer").is_some());
    // This computer's keys count in the box, whatever Mac B's are.
    crate::app_commands::composer_keys::swap(&mut mac_a);
    mac_a.fill("rb-composer", "Plan the trip from the laptop");
    mac_a.press("Enter");
    mac_a.pump();
    let draft = |app: &AppHarness| app.state().bots_ui.remote_bot.as_ref().map(|bot| bot.edits.composer.text.clone());
    assert_eq!(draft(&mac_a).as_deref(), Some("Plan the trip from the laptop\n"));
    mac_a.press("mod+Enter");
    wait_both(&mut mac_a, &mut mac_b, "Planner answers on Mac A", |a, _| a.has_text(E2E_ASSISTANT_RESPONSE));
    assert!(mac_a.has_text("Plan the trip from the laptop"), "the message shows in the chat");

    // The text streams in before the finished reply is saved on Mac B, and only that has a time.
    let seen_key = format!("{host_id}/{BOT}");
    let seen = |app: &AppHarness| app.state().bots_ui.sidebar.remote_seen.seen_reply_at.get(&seen_key).copied();
    wait_both(&mut mac_a, &mut mac_b, "the open chat counts the reply as read", |a, _| seen(a).is_some());
    let read_at = seen(&mac_a);

    let mut mac_a = mac_a.relaunch();
    wait_both(&mut mac_a, &mut mac_b, "Mac A connects to Mac B by itself", |a, _| {
        a.state().peers.live_statuses().iter().any(|s| {
            s.host_id == host_id && matches!(s.state, aiden_peer::types::PeerSupervisorState::Connected { .. })
        })
    });
    mac_a.click_role("button", "Bots");
    wait_both(&mut mac_a, &mut mac_b, "Planner is listed again", |a, _| a.h.by_key(&row).is_some());
    assert_eq!(seen(&mac_a), read_at, "the reply read before the restart is still read");
}

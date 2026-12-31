//! port-of: renderer/lib/settings-section.test.ts

use aiden_json::json;
use aiden_settings_core::section::*;

use SettingsSection as S;

const APPLE_SILICON: SettingsCapabilities = SettingsCapabilities::electron(true, true, true, true, true);
const INTEL_MAC: SettingsCapabilities = SettingsCapabilities::electron(true, true, false, true, true);
const LINUX: SettingsCapabilities = SettingsCapabilities::electron(false, false, false, true, true);

fn caps(computer_use: bool, devices: bool, bot_computers: bool, hooks: bool, mcp_server: bool) -> SettingsCapabilities {
    SettingsCapabilities::electron(computer_use, devices, bot_computers, hooks, mcp_server)
}

fn ids(c: &SettingsCapabilities) -> Vec<SettingsSection> {
    available_settings_destinations(c).iter().map(|d| d.id).collect()
}

fn destination(id: SettingsSection) -> &'static Destination {
    SETTINGS_DESTINATIONS.iter().find(|d| d.id == id).unwrap()
}

fn search_ids(search: &str) -> Vec<SettingsSection> {
    SETTINGS_DESTINATIONS.iter().filter(|d| destination_matches(d, search, "")).map(|d| d.id).collect()
}

fn no_description(_: SettingsSection) -> String {
    String::new()
}

fn page_of(caps: &SettingsCapabilities, id: SettingsPageId) -> Option<SettingsPage> {
    available_settings_pages(caps).into_iter().find(|p| p.id == id)
}

fn search_sidebar(search: &str, caps: &SettingsCapabilities) -> Vec<(SettingsPageId, SettingsSection)> {
    available_settings_pages(caps)
        .iter()
        .filter_map(|page| first_matching_settings_section(page, search, &no_description).map(|t| (page.id, t)))
        .collect()
}

fn joined(pages: &[String]) -> String {
    pages.join(",")
}

/// ts: capability-aware settings destinations hide Computer Use everywhere
#[test]
fn capability_aware_destinations_hide_computer_use() {
    assert!(!ids(&caps(false, true, true, true, true)).contains(&S::ComputerUse));
    assert!(ids(&caps(true, true, true, true, true)).contains(&S::ComputerUse));
}

/// ts: capability-aware settings destinations hide Simulator without the devices capability
#[test]
fn capability_aware_destinations_hide_simulator() {
    assert!(!ids(&caps(true, false, true, true, true)).contains(&S::Simulator));
    assert!(ids(&caps(true, true, true, true, true)).contains(&S::Simulator));
    let linux = ids(&caps(false, false, false, true, true));
    assert!(!linux.contains(&S::Simulator));
    assert!(!linux.contains(&S::ComputerUse));
    assert!(!linux.contains(&S::BotComputers));
    assert_eq!(linux.len(), SETTINGS_DESTINATIONS.len() - 3);
}

/// ts: Bot computers appear only on Apple silicon and are found by VM words
#[test]
fn bot_computers_only_on_apple_silicon() {
    assert!(!ids(&caps(true, true, false, true, true)).contains(&S::BotComputers));
    assert!(ids(&caps(true, true, true, true, true)).contains(&S::BotComputers));
    let d = destination(S::BotComputers);
    for term in ["virtual machine", "vm", "lume", "linux", "debian", "bot computer"] {
        assert!(destination_matches(d, term, ""), "{term}");
    }
    assert_eq!(parse_settings_section("botComputers"), Some(S::BotComputers));
    assert!(!joined(&assistant_settings_pages(&INTEL_MAC)).contains("Bot computers"));
    assert!(joined(&assistant_settings_pages(&APPLE_SILICON)).contains("Bot computers"));
}

/// ts: Hooks appear only where the host can run them
#[test]
fn hooks_only_where_host_runs_them() {
    let with = ids(&caps(true, true, true, true, true));
    let without = ids(&caps(true, true, true, false, true));
    assert!(!without.contains(&S::Hooks));
    assert!(with.contains(&S::Hooks));
    assert_eq!(with.into_iter().filter(|id| *id != S::Hooks).collect::<Vec<_>>(), without);
}

/// ts: Apps using Aiden appears only where the host offers the MCP server
#[test]
fn apps_using_aiden_only_with_mcp_server() {
    let c = |mcp_server: bool| SettingsCapabilities { mcp_server, ..APPLE_SILICON };
    assert!(!ids(&c(false)).contains(&S::OtherApps));
    assert!(ids(&c(true)).contains(&S::OtherApps));
    assert_eq!(ids(&c(true)).into_iter().filter(|id| *id != S::OtherApps).collect::<Vec<_>>(), ids(&c(false)));
    let connections = |m: bool| page_of(&c(m), SettingsPageId::Connections).unwrap();
    assert!(connections(true).tabs.contains(&S::OtherApps));
    assert!(!connections(false).tabs.contains(&S::OtherApps));
    assert_eq!(connections(false).title, "Connections");
    assert_eq!(resolve_settings_section(Some(S::OtherApps), &c(true)), S::OtherApps);
    assert_eq!(resolve_settings_section(Some(S::OtherApps), &c(false)), S::RemoteAccess);
    for term in ["mcp server", "claude code", "codex", "model context protocol"] {
        assert!(search_ids(term).contains(&S::OtherApps), "{term}");
    }
    assert!(!joined(&assistant_settings_pages(&c(false))).contains("Apps using Aiden"));
    assert!(joined(&assistant_settings_pages(&c(true))).contains("Apps using Aiden"));
}

/// ts: Aiden Live appears only where the host has it
#[test]
fn aiden_live_only_where_host_has_it() {
    let c = |live: bool| SettingsCapabilities { gemini_live: Some(live), ..APPLE_SILICON };
    assert!(!ids(&c(false)).contains(&S::GeminiLive));
    assert!(ids(&c(true)).contains(&S::GeminiLive));
    assert_eq!(ids(&c(true)).into_iter().filter(|id| *id != S::GeminiLive).collect::<Vec<_>>(), ids(&c(false)));
    let voice = |live: bool| page_of(&c(live), SettingsPageId::VoiceSpeech).unwrap();
    assert_eq!(voice(false).tabs, vec![S::Voice, S::Tts]);
    assert_eq!(voice(false).title, "Voice & Speech");
    assert!(voice(true).tabs.contains(&S::GeminiLive));
    assert_eq!(resolve_settings_section(Some(S::GeminiLive), &c(true)), S::GeminiLive);
    assert_eq!(resolve_settings_section(Some(S::GeminiLive), &c(false)), S::Voice);
    assert!(!joined(&assistant_settings_pages(&c(false))).contains("Aiden Live"));
    assert!(joined(&assistant_settings_pages(&c(true))).contains("Aiden Live"));
    assert!(ids(&APPLE_SILICON).contains(&S::GeminiLive));
}

/// ts: accepts known settings deep links and rejects arbitrary search values
#[test]
fn accepts_known_deep_links() {
    assert_eq!(parse_settings_section("agentSlider"), Some(S::AgentSlider));
    assert_eq!(parse_settings_section("modelData"), None);
    assert_eq!(parse_settings_section("computerUse"), Some(S::ComputerUse));
    assert_eq!(parse_settings_section("scheduledTasks"), Some(S::ScheduledTasks));
    assert_eq!(parse_settings_section("geminiLive"), Some(S::GeminiLive));
    assert_eq!(parse_settings_section("assistant"), None);
    assert_eq!(parse_settings_section("remoteAccess"), Some(S::RemoteAccess));
    assert_eq!(parse_settings_section("memory"), Some(S::Memory));
    assert_eq!(parse_settings_section("about"), Some(S::About));
    assert_eq!(parse_settings_section("unknown"), None);
    assert_eq!(parse_settings_section_value(&json!(["agentSlider"])), None);
    assert_eq!(parse_settings_search(&json!({"section": "agentSlider", "ignored": "value"})), Some(S::AgentSlider));
    assert_eq!(parse_settings_search(&json!({"section": "unknown"})), None);
}

/// ts: moving around Settings keeps one history entry so Back to app leaves it
#[test]
fn moving_around_settings_keeps_one_history_entry() {
    assert!(settings_location(S::Links, true, 1).replace);
    assert!(settings_location(S::Providers, true, 1).replace);
    assert!(!settings_location(S::Links, false, 1).replace);
}

/// ts: parses the Remote Access settings deep link
#[test]
fn parses_remote_access_deep_link() {
    assert_eq!(parse_settings_search(&json!({"section": "remoteAccess"})), Some(S::RemoteAccess));
}

/// ts: parses the Gemini Live settings deep link
#[test]
fn parses_gemini_live_deep_link() {
    assert_eq!(parse_settings_search(&json!({"section": "geminiLive"})), Some(S::GeminiLive));
}

/// ts: Connectors navigation is found by its name, MCP, and the apps it connects
#[test]
fn connectors_found_by_name() {
    let d = destination(S::Mcp);
    assert_eq!(d.title, "Connectors");
    for keyword in ["mcp", "plugins", "integrations", "composio"] {
        assert!(d.keywords.contains(&keyword), "{keyword}");
    }
}

/// ts: Web Search navigation advertises provider routing and privacy controls
#[test]
fn web_search_keywords() {
    assert_eq!(
        destination(S::Websearch).keywords,
        [
            "web access",
            "search",
            "internet",
            "providers",
            "route",
            "automatic",
            "fixed",
            "privacy",
            "exa",
            "searches",
            "reads",
        ]
    );
}

/// ts: settings can be found by the user's task without knowing feature names
#[test]
fn found_by_users_task() {
    for (query, expected) in [
        ("connect my phone", S::RemoteAccess),
        ("use my voice", S::Voice),
        ("connect my ai", S::Providers),
        ("see my screen", S::ComputerUse),
        ("do this every day", S::ScheduledTasks),
        ("stop asking me", S::Approvals),
    ] {
        assert!(destination(expected).keywords.contains(&query), "{query}");
    }
    assert_eq!(destination(S::RemoteAccess).title, "Connections");
}

/// ts: settings search matches every term in any order across title and keywords
#[test]
fn search_matches_every_term_any_order() {
    assert_eq!(search_ids("phone connect"), search_ids("connect phone"));
    assert!(search_ids("phone connect").contains(&S::RemoteAccess));
    assert!(search_ids("  Phone   CONNECT ").contains(&S::RemoteAccess));
    assert!(search_ids("phone zzqx").is_empty());
}

/// ts: settings search finds the check-back switch by what it does
#[test]
fn search_finds_check_back() {
    for term in ["check back", "come back later", "check-backs"] {
        assert!(search_ids(term).contains(&S::ScheduledTasks), "{term}");
    }
}

/// ts: settings search finds About by update, diagnostics, logs, and reset terms
#[test]
fn search_finds_about() {
    for term in ["update", "diagnostics", "logs", "reset onboarding"] {
        assert!(search_ids(term).contains(&S::About), "{term}");
    }
}

/// ts: settings search also matches the page description
#[test]
fn search_matches_description() {
    assert!(!matches_settings_search("Voice", &["microphone"], "dictation", ""));
    assert!(matches_settings_search("Voice", &["microphone"], "voice dictation", "Dictation and transcription."));
    assert_eq!(search_ids("").len(), SETTINGS_DESTINATIONS.len());
}

/// ts: Image Generation is reachable by deep link and model names
#[test]
fn image_generation_reachable() {
    assert_eq!(parse_settings_search(&json!({"section": "imageGeneration"})), Some(S::ImageGeneration));
    assert_eq!(destination(S::ImageGeneration).title, "Image Generation");
    assert_eq!(page_for(S::ImageGeneration).group, SettingsGroup::ToolsExtensions);
    for term in ["replicate", "fal", "nano banana", "flux", "seedream", "image api keys"] {
        assert!(search_ids(term).contains(&S::ImageGeneration), "{term}");
    }
    assert!(ids(&caps(false, false, false, false, false)).contains(&S::ImageGeneration));
}

/// ts: every section lives on exactly one page, and every destination has a section
#[test]
fn every_section_on_one_page() {
    for section in SETTINGS_SECTIONS {
        let homes = SETTINGS_PAGES.iter().filter(|p| p.tabs.contains(&section) || p.anchors.contains(&section)).count();
        assert_eq!(homes, 1, "{section:?}");
        assert_eq!(parse_settings_section(section.id()), Some(section));
        assert!(SETTINGS_DESTINATIONS.iter().any(|d| d.id == section), "{section:?}");
    }
}

/// rust-only: a case main had until v0.75.0, "every sidebar group holds a page"
#[test]
fn every_group_holds_a_page() {
    for group in SETTINGS_GROUPS {
        assert!(SETTINGS_PAGES.iter().any(|p| p.group == group), "{group:?}");
    }
}

/// ts: old deep links reach their merged page
#[test]
fn old_deep_links_reach_merged_page() {
    assert_eq!(page_for(S::Approvals).title, "Approvals & Automation");
    assert_eq!(page_for(S::Bots).title, "Devices & Bots");
    assert_eq!(page_for(S::BotComputers).title, "Devices & Bots");
    assert_eq!(page_for(S::Tts).title, "Voice & Speech");
    assert_eq!(page_for(S::RemoteAccess).title, "Connections");
    assert_eq!(page_for(S::Links).title, "Preferences");
    assert_eq!(page_for(S::Experiments).title, "Preferences");
}

/// ts: links and experiments open Preferences as anchors on the page, not tabs
#[test]
fn links_and_experiments_are_spots_on_appearance() {
    for anchor in [S::Links, S::Experiments] {
        assert_eq!(page_for(anchor).id, SettingsPageId::Preferences, "{anchor:?}");
        assert_eq!(page_for(anchor).tabs, [S::Appearance, S::Shortcut], "{anchor:?}");
        assert!(is_settings_anchor(anchor), "{anchor:?}");
        assert_eq!(settings_tab_for(page_for(anchor).tabs, anchor), S::Appearance, "{anchor:?}");
        assert_eq!(resolve_settings_section(Some(anchor), &LINUX), anchor, "{anchor:?}");
    }
}

/// rust-only: a case main had until v0.75.0, "Bot messaging is a spot on Approvals, which shows its Approvals tab"
#[test]
fn bot_messaging_is_a_spot_on_approvals() {
    // Moved in #1140: Bots is a tab on Devices & Bots, and BotBubbles is an anchor on the Bots tab.
    let page = page_for(S::Bots);
    assert_eq!(page.id, SettingsPageId::DevicesBots);
    assert_eq!(page.tabs, [S::ComputerUse, S::Bots, S::BotComputers, S::Simulator]);
    assert!(!is_settings_anchor(S::Bots));
    assert!(is_settings_anchor(S::BotBubbles));
    assert_eq!(settings_tab_for(page.tabs, S::BotBubbles), S::Bots);
    assert_eq!(settings_tab_for(page.tabs, S::Bots), S::Bots);
    assert_eq!(resolve_settings_section(Some(S::Bots), &LINUX), S::Bots);
    assert!(settings_location(S::BotBubbles, false, 42).anchor.is_some());
    assert_eq!(settings_location(S::Bots, false, 42).anchor, None);
}

/// ts: Connections names its tabs for what they do
#[test]
fn connections_tab_labels() {
    let labels: Vec<&str> = page_for(S::RemoteAccess).tabs.iter().map(|s| settings_tab_label(*s)).collect();
    assert_eq!(labels, ["Control this device", "Control other devices", "Apps using Aiden"]);
}

/// rust-only: a case main had until v0.75.0, "Computers & VMs follows the host"
#[test]
fn computers_follows_host() {
    let page = |c: &SettingsCapabilities| page_of(c, SettingsPageId::DevicesBots);
    assert_eq!(page(&APPLE_SILICON).unwrap().tabs, vec![S::ComputerUse, S::Bots, S::BotComputers, S::Simulator]);
    assert_eq!(page(&APPLE_SILICON).unwrap().title, "Devices & Bots");
    assert_eq!(page(&INTEL_MAC).unwrap().tabs, vec![S::ComputerUse, S::Bots, S::Simulator]);
    assert_eq!(page(&INTEL_MAC).unwrap().title, "Devices & Bots");
    assert_eq!(page(&LINUX).unwrap().tabs, vec![S::Bots]);
    assert_eq!(page(&LINUX).unwrap().title, "Bots");
    let linux_no_bots = SettingsCapabilities { bots: Some(false), ..LINUX };
    assert_eq!(page(&linux_no_bots), None);
}

/// ts: a section this host can't show opens the next tab on its page, then Providers
#[test]
fn unavailable_section_falls_through() {
    assert_eq!(resolve_settings_section(Some(S::BotComputers), &INTEL_MAC), S::ComputerUse);
    assert_eq!(resolve_settings_section(Some(S::BotComputers), &LINUX), S::Bots);
    assert_eq!(resolve_settings_section(Some(S::ComputerUse), &LINUX), S::Bots);
    assert_eq!(resolve_settings_section(Some(S::Simulator), &LINUX), S::Bots);
    let linux_no_bots = SettingsCapabilities { bots: Some(false), ..LINUX };
    assert_eq!(resolve_settings_section(Some(S::ComputerUse), &linux_no_bots), S::Providers);
    assert_eq!(resolve_settings_section(None, &APPLE_SILICON), S::Providers);
    assert_eq!(resolve_settings_section(Some(S::Tts), &LINUX), S::Tts);
}

/// ts: the assistant names pages as people see them, and none this host hides
#[test]
fn assistant_names_pages() {
    let pages = assistant_settings_pages(&APPLE_SILICON);
    assert!(pages.contains(&"Approvals & Automation (Approvals, Controls in chat, Scheduled tasks)".to_owned()));
    assert!(pages.contains(&"Connections (Control this device, Control other devices, Apps using Aiden)".to_owned()));
    assert!(pages.contains(&"Preferences (Appearance, Keyboard shortcuts, Links, Experiments)".to_owned()));
    assert!(pages.contains(&"Memory".to_owned()));
    assert!(
        assistant_settings_pages(&INTEL_MAC)
            .contains(&"Devices & Bots (Computer Use, Bots, Simulator, Bot bubbles)".to_owned())
    );
    assert!(!joined(&assistant_settings_pages(&LINUX)).contains("Computer"));
}

/// ts: search finds a tab by what the tab says
#[test]
fn search_finds_tab_by_label() {
    let connections = SettingsPage::from(page_for(S::PeerHosts));
    assert_eq!(first_matching_settings_section(&connections, "this device", &no_description), Some(S::RemoteAccess));
    assert_eq!(first_matching_settings_section(&connections, "other devices", &no_description), Some(S::PeerHosts));
}

/// ts: chat links finds the Links row
#[test]
fn chat_links_finds_links() {
    let page = SettingsPage::from(page_for(S::Links));
    assert_eq!(first_matching_settings_section(&page, "chat links", &no_description), Some(S::Links));
}

/// ts: sidebar search opens the tab that matched
#[test]
fn sidebar_search_opens_matched_tab() {
    use SettingsPageId as P;
    assert_eq!(search_sidebar("read aloud", &APPLE_SILICON), [(P::VoiceSpeech, S::Tts)]);
    assert_eq!(search_sidebar("stop asking me", &APPLE_SILICON), [(P::Approvals, S::Approvals)]);
    assert_eq!(search_sidebar("message each other", &APPLE_SILICON), [(P::DevicesBots, S::Bots)]);
    assert!(search_sidebar("chat controls", &APPLE_SILICON).iter().any(|r| r.1 == S::AppControls));
    assert!(search_sidebar("multiple computers", &APPLE_SILICON).iter().any(|r| r.1 == S::PeerHosts));
}

/// ts: sidebar search on a page title's word prefers the tab that names it
#[test]
fn sidebar_search_prefers_named_tab() {
    use SettingsPageId as P;
    assert!(search_sidebar("approvals", &APPLE_SILICON).iter().any(|r| r.1 == S::Approvals));
    assert_eq!(search_sidebar("voice & speech", &APPLE_SILICON), [(P::VoiceSpeech, S::Voice)]);
    assert_eq!(search_sidebar("connections other devices", &APPLE_SILICON), [(P::Connections, S::PeerHosts)]);
}

/// ts: sidebar search opens the links row from Preferences
#[test]
fn sidebar_search_opens_links_row() {
    assert!(search_sidebar("open links", &APPLE_SILICON).contains(&(SettingsPageId::Preferences, S::Links)));
}

/// ts: an empty sidebar search opens each page's first tab
#[test]
fn empty_sidebar_search_opens_first_tabs() {
    let rows = search_sidebar("", &INTEL_MAC);
    assert_eq!(rows.len(), available_settings_pages(&INTEL_MAC).len());
    assert_eq!(rows.iter().find(|r| r.0 == SettingsPageId::Connections).unwrap().1, S::RemoteAccess);
    assert_eq!(rows.iter().find(|r| r.0 == SettingsPageId::Preferences).unwrap().1, S::Appearance);
}

/// ts: sidebar search can't open a hidden tab
#[test]
fn sidebar_search_cant_open_hidden_tab() {
    assert!(search_sidebar("lume", &INTEL_MAC).is_empty());
}

/// ts: sleep words find the keep-awake row on Approvals & Automation
#[test]
fn sleep_words_find_scheduled_tasks() {
    for term in ["awake", "sleep", "caffeinate", "keep awake"] {
        assert_eq!(search_sidebar(term, &APPLE_SILICON), [(SettingsPageId::Approvals, S::ScheduledTasks)], "{term}");
    }
}

/// rust-only: a case main had until v0.75.0, "Bots → Bubbles is its own page under Autonomy & Devices, found by bubble words, and only where Bots run"
#[test]
fn bot_bubbles_page() {
    // On main (#1140), Bots lives on Devices & Bots (which collapses to "Bots" on Linux) with BotBubbles as its anchor.
    let page = page_of(&LINUX, SettingsPageId::DevicesBots).unwrap();
    assert_eq!(page.title, "Bots");
    assert_eq!(page.group, SettingsGroup::AutomationDevices);
    assert_eq!(page.tabs, vec![S::Bots]);
    assert_eq!(page.anchors, vec![S::BotBubbles]);
    for term in ["chat heads", "float over apps"] {
        assert_eq!(search_sidebar(term, &LINUX), [(SettingsPageId::DevicesBots, S::BotBubbles)], "{term}");
    }
    assert!(search_sidebar("bubbles", &LINUX).contains(&(SettingsPageId::DevicesBots, S::BotBubbles)));
    assert_eq!(parse_settings_section("botBubbles"), Some(S::BotBubbles));
    let no_bots = SettingsCapabilities { bots: Some(false), ..LINUX };
    assert!(page_of(&no_bots, SettingsPageId::DevicesBots).is_none());
    assert_eq!(resolve_settings_section(Some(S::BotBubbles), &no_bots), S::Providers);
}

#[test]
fn matching_settings_sections_ranks_named_then_direct_then_page_title() {
    let devices = page_of(&APPLE_SILICON, SettingsPageId::DevicesBots).unwrap();
    // "bots" names the Bots tab first, then BotComputers / BotBubbles.
    let hits = matching_settings_sections(&devices, "bot", &no_description);
    assert_eq!(hits.first().copied(), Some(S::Bots));
    assert!(hits.contains(&S::BotComputers));
    assert!(hits.contains(&S::BotBubbles));
    // Empty query yields only the first tab.
    assert_eq!(matching_settings_sections(&devices, "  ", &no_description), vec![S::ComputerUse]);
}

#[test]
fn disabling_bots_hides_bots_bubbles_and_bot_computers() {
    let no_bots = SettingsCapabilities { bots: Some(false), ..APPLE_SILICON };
    assert!(!is_settings_section_available(S::Bots, &no_bots));
    assert!(!is_settings_section_available(S::BotBubbles, &no_bots));
    assert!(!is_settings_section_available(S::BotComputers, &no_bots));
    let page = page_of(&no_bots, SettingsPageId::DevicesBots).unwrap();
    assert_eq!(page.tabs, vec![S::ComputerUse, S::Simulator]);
    assert!(page.anchors.is_empty());
}

#[test]
fn experiments_section_and_palette_title() {
    assert_eq!(parse_settings_section("experiments"), Some(S::Experiments));
    assert_eq!(settings_palette_title(S::Bots), "Bot messaging");
    assert_eq!(settings_tab_label(S::Bots), "Bots");
}

/// ts: settings search keeps the load, chats and reads terms from the shared descriptions
#[test]
fn settings_search_keeps_the_load_chats_and_reads_terms() {
    assert!(search_ids("load").contains(&S::Skills));
    assert!(search_ids("chats").contains(&S::Skills));
    assert!(search_ids("reads").contains(&S::Websearch));
}

/// ts: SETTINGS_PAGES consolidates all 33 sections into 12 pages across 4 groups
#[test]
fn settings_pages_consolidate_33_sections_into_12_pages_across_4_groups() {
    assert_eq!(
        SETTINGS_GROUPS.map(SettingsGroup::title),
        ["Models & AI", "Tools & Extensions", "Automation & Devices", "App"]
    );
    // settings-section.test.ts at 652f186cf9 (#1275): 33 sections on 12 pages, without Experiments.
    assert_eq!(SETTINGS_PAGES.len(), 12);
    assert_eq!(SETTINGS_SECTIONS.len(), 33);
    let notifications = page_for(S::Notifications);
    assert_eq!(notifications.id, SettingsPageId::Notifications);
    assert_eq!((notifications.group, notifications.tabs), (SettingsGroup::App, &[S::Notifications][..]));
    for query in ["notifications", "previews", "privacy"] {
        assert!(search_sidebar(query, &LINUX).contains(&(SettingsPageId::Notifications, S::Notifications)), "{query}");
    }
    for group in SETTINGS_GROUPS {
        assert!(SETTINGS_PAGES.iter().any(|page| page.group == group), "{}", group.title());
    }
}

/// ts: Bots lives under Automation & Devices, collapses to Bots on Linux, and hides when Bots are off
#[test]
fn bots_words_find_bots_and_none_of_it_shows_when_bots_are_off() {
    for term in ["experimental", "turn cards", "labs"] {
        assert_eq!(search_sidebar(term, &LINUX), [(SettingsPageId::Preferences, S::Experiments)], "{term}");
    }
    assert!(search_sidebar("chat bubbles", &LINUX).contains(&(SettingsPageId::Preferences, S::Experiments)));
    assert_eq!(search_sidebar("bot messaging", &APPLE_SILICON), [(SettingsPageId::DevicesBots, S::Bots)]);
    assert_eq!(search_sidebar("bot bubbles", &APPLE_SILICON), [(SettingsPageId::DevicesBots, S::BotBubbles)]);
    assert!(search_sidebar("bot computers", &APPLE_SILICON).contains(&(SettingsPageId::DevicesBots, S::BotComputers)));

    let no_bots = SettingsCapabilities { bots: Some(false), ..LINUX };
    let apple_no_bots = SettingsCapabilities { bots: Some(false), ..APPLE_SILICON };
    for id in [S::Bots, S::BotBubbles, S::BotComputers] {
        assert!(!ids(&no_bots).contains(&id), "{id:?}");
        assert_eq!(resolve_settings_section(Some(id), &no_bots), S::Providers, "{id:?}");
        assert_eq!(resolve_settings_section(Some(id), &apple_no_bots), S::ComputerUse, "{id:?}");
    }
    assert!(!joined(&assistant_settings_pages(&no_bots)).contains("Bot"));
}

/// ts: matchingSettingsSections returns all matching tabs and anchors in priority order
#[test]
fn matching_settings_sections_returns_every_match_in_priority_order() {
    let matching = |caps: &SettingsCapabilities, id: SettingsPageId, query: &str| {
        matching_settings_sections(&page_of(caps, id).unwrap(), query, &no_description)
    };
    use SettingsPageId as P;
    for (id, query, expected) in [
        (P::Connections, "connect", vec![S::RemoteAccess, S::OtherApps, S::PeerHosts]),
        (P::Connections, "other devices", vec![S::PeerHosts]),
        (P::Connections, "", vec![S::RemoteAccess]),
        (P::Approvals, "controls", vec![S::AppControls]),
        (page_for(S::Providers).id, "providers", vec![S::Providers, S::AgentSlider, S::Limits]),
        (P::DevicesBots, "bot", vec![S::Bots, S::BotComputers, S::BotBubbles, S::ComputerUse, S::Simulator]),
        (P::DevicesBots, "computers", vec![S::BotComputers]),
        (page_for(S::Mcp).id, "connect", vec![S::Mcp, S::Skills, S::Hooks]),
        (P::Preferences, "open links", vec![S::Links]),
    ] {
        assert_eq!(matching(&APPLE_SILICON, id, query), expected, "{id:?} ({query})");
    }
    assert!(matching(&INTEL_MAC, P::DevicesBots, "lume").is_empty(), "a hidden tab never matches");
    for query in ["", "bot", "connect", "open links", "chat controls", "voice & speech"] {
        for page in available_settings_pages(&APPLE_SILICON) {
            assert_eq!(
                first_matching_settings_section(&page, query, &no_description),
                matching_settings_sections(&page, query, &no_description).first().copied(),
                "{:?} ({query})",
                page.id
            );
        }
    }
}

/// ts: settingsPathLabel formats single-tab pages, multi-tab pages, anchors, and subpages
#[test]
fn settings_path_label_formats_single_tab_pages_multi_tab_pages_anchors_and_subpages() {
    // Every section, as `settingsPathLabel` of 949c8031c2 answers it.
    let expected = [
        ("providers", "Settings → Models & Providers → Providers"),
        ("agentSlider", "Settings → Models & Providers → Agent Slider"),
        ("limits", "Settings → Models & Providers → Context & Limits"),
        ("subagentModels", "Settings → Subagents → Models & Scope"),
        ("subagents", "Settings → Subagents → Agents"),
        ("subagentWatchdog", "Settings → Subagents → Watchdog & Verification"),
        ("skills", "Settings → Skills & Connectors → Skills"),
        ("mcp", "Settings → Skills & Connectors → Connectors"),
        ("hooks", "Settings → Skills & Connectors → Hooks"),
        ("websearch", "Settings → Web & Media → Web Search"),
        ("imageGeneration", "Settings → Web & Media → Image Generation"),
        ("remoteAccess", "Settings → Connections → Control this device"),
        ("peerHosts", "Settings → Connections → Control other devices"),
        ("otherApps", "Settings → Connections → Apps using Aiden"),
        ("approvals", "Settings → Approvals & Automation → Approvals"),
        ("appControls", "Settings → Approvals & Automation → Controls in chat"),
        ("computerUse", "Settings → Devices & Bots → Computer Use"),
        ("bots", "Settings → Devices & Bots → Bots"),
        ("botComputers", "Settings → Devices & Bots → Bot computers"),
        ("botBubbles", "Settings → Devices & Bots → Bot bubbles"),
        ("simulator", "Settings → Devices & Bots → Simulator"),
        ("memory", "Settings → Memory"),
        ("scheduledTasks", "Settings → Approvals & Automation → Scheduled tasks"),
        ("geminiLive", "Settings → Voice & Speech → Aiden Live"),
        ("voice", "Settings → Voice & Speech → Voice"),
        ("tts", "Settings → Voice & Speech → Text to Speech"),
        ("links", "Settings → Preferences → Links"),
        ("shortcut", "Settings → Preferences → Keyboard shortcuts"),
        ("appearance", "Settings → Preferences → Appearance"),
        ("notifications", "Settings → Notifications"),
        ("storage", "Settings → Storage & About → Storage"),
        ("experiments", "Settings → Preferences → Experiments"),
        ("about", "Settings → Storage & About → About"),
    ];
    let actual = aiden_settings_core::section::SETTINGS_SECTIONS.map(|s| (s.id(), settings_path_label(s, &[])));
    assert_eq!(actual.each_ref().map(|(id, label)| (*id, label.as_str())), expected);

    assert_eq!(settings_path_label(S::About, &["Diagnostics"]), "Settings → Storage & About → About → Diagnostics");
    assert_eq!(
        settings_path_label(S::Approvals, &["Advanced"]),
        "Settings → Approvals & Automation → Approvals → Advanced"
    );
    assert_eq!(settings_path_label(S::Websearch, &["Web pages"]), "Settings → Web & Media → Web Search → Web pages");
    assert_eq!(settings_path_label(S::Memory, &["What Aiden remembers"]), "Settings → Memory → What Aiden remembers");
    assert_eq!(
        settings_path_label(S::Providers, &["  Manage ", "", "Advanced"]),
        "Settings → Models & Providers → Providers → Manage → Advanced"
    );
}

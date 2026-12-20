//! port-of: renderer/components/onboarding-flow.test.tsx

use std::collections::{BTreeMap, BTreeSet};

use aiden_core::{HostCapabilities, Platform};
use aiden_feature_onboarding::Look;
use aiden_feature_onboarding::fake::FakeOnboardingHost;
use aiden_feature_onboarding::gallery::{
    BOT_AVATAR_COLORS, FeatureArtSize, FeatureGroupId, GALLERY_TALL, GalleryFeature, art_key, description_key,
    gallery_view, onboarding_features, tile_key, tile_tint, tile_width, visible_gallery_features,
};
use aiden_feature_onboarding::machine::{self, SCROLL_KEY, Step, heading_key};
use aiden_feature_onboarding::provider::{
    DiscoveryResult, FeatureCapabilities, FeatureDescription, LocalRuntime, OnboardingFeature,
    discovered_default_model, local_provider_draft, visible_onboarding_features,
};
use aiden_feature_onboarding::view::{FOOTER_KEY, NEXT_KEY, OTHER_KEY, PANEL_KEY, TTS_PRIVACY_KEY, copy, panel_size};
use aiden_profile::host_platform_capabilities;
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;

use crate::{mount, texts};

/// ts: local onboarding reuses canonical intent and never applies another choice's hidden URL
#[test]
fn local_onboarding_reuses_canonical_intent_and_never_applies_another_choices_hidden_url() {
    let mut metadata = BTreeMap::new();
    metadata.insert(
        "kept-model".to_owned(),
        ProviderModelMetadata { source: "provider".to_owned(), reasoning: Some(true), ..Default::default() },
    );
    let existing = Provider {
        id: "custom:lmstudio".to_owned(),
        kind: "anthropic".to_owned(),
        label: "Studio over Tailnet".to_owned(),
        base_url: "https://studio.example.ts.net/custom-api".to_owned(),
        models: vec!["kept-model".to_owned()],
        model_metadata: Some(metadata),
        default_model: Some("kept-model".to_owned()),
        needs_key: true,
        deployment: Some("hosted".to_owned()),
        is_preset: Some(false),
        is_builtin: Some(false),
        has_key: true,
        legacy_ids: Some(vec!["old-studio".to_owned()]),
        ..Provider::default()
    };

    let expected = Provider { has_key: false, legacy_ids: None, auth_methods: None, ..existing.clone() };
    assert_eq!(local_provider_draft(LocalRuntime::LmStudio, std::slice::from_ref(&existing)), expected);
    assert_eq!(local_provider_draft(LocalRuntime::Ollama, &[]).base_url, "http://127.0.0.1:11434/v1");
    assert_eq!(local_provider_draft(LocalRuntime::LmStudio, &[]).id, "custom:lmstudio");
    assert_eq!(local_provider_draft(LocalRuntime::Ollama, &[]).id, "custom:ollama");
}

/// ts: local discovery preserves a still-usable default before transient recommendations
#[test]
fn local_discovery_preserves_a_still_usable_default_before_transient_recommendations() {
    let mut provider = local_provider_draft(LocalRuntime::LmStudio, &[]);
    provider.default_model = Some("already-selected".to_owned());
    let discovery = |models: &[&str]| DiscoveryResult {
        models: models.iter().map(|m| (*m).to_owned()).collect(),
        recommended_model: Some("recommended".to_owned()),
    };
    assert_eq!(
        discovered_default_model(&provider, &discovery(&["recommended", "already-selected"])).as_deref(),
        Some("already-selected")
    );
    provider.default_model = Some("gone".to_owned());
    assert_eq!(
        discovered_default_model(&provider, &discovery(&["recommended", "fallback"])).as_deref(),
        Some("recommended")
    );
}

/// ts: onboarding keeps navigation fixed while its content scrolls
#[test]
fn onboarding_keeps_navigation_fixed_while_its_content_scrolls() {
    // Behavioural form of the source grep: the panel is min(600, h−60) tall, only the content
    // area scrolls (the footer stays put), and each step change puts the content back at the top.
    let mut host = FakeOnboardingHost::new();
    host.viewport = (900.0, 520.0);
    host.ui.index = 2;
    host.ui.privacy_open = true;
    let mut h = mount(host);
    let panel = h.by_key(PANEL_KEY).expect("panel");
    assert_eq!(panel.info.rect[3], panel_size((900.0, 520.0)).1);
    assert_eq!(panel_size((1280.0, 900.0)), (860.0, 600.0));

    let footer_before = h.by_key(FOOTER_KEY).expect("footer").info.rect;
    let heading_before = h.by_key(&heading_key(Step::Tour)).expect("heading").info.rect;
    assert!(h.wheel(SCROLL_KEY, -400.0));
    h.settle();
    assert_eq!(h.by_key(FOOTER_KEY).expect("footer").info.rect, footer_before, "the footer never scrolls");
    let heading_scrolled = h.by_key(&heading_key(Step::Tour)).expect("heading").info.rect;
    assert!(heading_scrolled[1] < heading_before[1], "the content scrolls");

    // Moving to another step resets the scroll and focuses its heading.
    h.update(machine::back);
    h.settle();
    h.update(|s, tx| {
        s.ui.connected = Some(aiden_feature_onboarding::Connected {
            id: "openai".to_owned(),
            label: "OpenAI".to_owned(),
            model: "gpt-5".to_owned(),
        });
        machine::next(s, tx);
    });
    h.settle();
    assert_eq!(h.state().ui.index, 2);
    assert_eq!(h.by_key(&heading_key(Step::Tour)).expect("heading").info.rect, heading_before);
    assert!(h.focused().is_some_and(|k| k.ends_with(&heading_key(Step::Tour))));
}

/// ts: profile onboarding keeps Web Search default-on without a first-run toggle
#[test]
fn profile_onboarding_keeps_web_search_default_on_without_a_first_run_toggle() {
    // The profile step offers only the name: no Web Search switch or copy. (The gallery tile's
    // wording is part of the feature gallery, v0.2.)
    let h = mount(FakeOnboardingHost::new());
    assert!(h.by_key(&heading_key(Step::Profile)).is_some());
    assert!(h.all_by_role("switch").is_empty());
    assert!(!texts(&h).iter().any(|t| t.contains("Web Search")));
}

/// ts: provider onboarding explains separate opt-in and cloud speech privacy without network setup
#[test]
fn provider_onboarding_explains_separate_opt_in_and_cloud_speech_privacy_without_network_setup() {
    let mut host = FakeOnboardingHost::new();
    host.ui.index = 2;
    let mut h = mount(host);
    assert!(h.by_key(TTS_PRIVACY_KEY).is_none(), "the disclosure sits in a closed details box");
    assert!(h.click(&format!("{OTHER_KEY}-summary")));
    h.settle();
    let disclosure = h.by_key(TTS_PRIVACY_KEY).and_then(|n| n.info.text).expect("tts disclosure");
    for phrase in [
        "off by default",
        "Settings → Voice & Speech → Text to Speech",
        "response text to Google",
        "local-model replies",
        "charges may apply",
    ] {
        assert!(disclosure.contains(phrase), "{phrase}");
    }
    // `OnboardingHost` has no speech call at all, so this screen cannot start one.
    assert!(h.by_role("button", "Start using Aiden").is_some_and(|n| n.key().ends_with(NEXT_KEY)));
}

/// ts: platform feature filtering preserves classifier consent and unavailable-feature boundaries
#[test]
fn platform_feature_filtering_preserves_classifier_consent_and_unavailable_feature_boundaries() {
    let feature = |id: &str, description: &str| OnboardingFeature {
        id: id.to_owned(),
        description: FeatureDescription::Text(description.to_owned()),
    };
    let features = vec![
        feature("models", "Platform model choices"),
        feature("commands", "Use Command-K to open commands."),
        feature("computerUse", "Control the desktop."),
        feature("bots", "Configure a Bot."),
        feature("botComputers", "Give a Bot a computer."),
        feature("botWatches", "Watch a supported connector."),
        feature("botOpenWork", "Track accepted Bot tasks."),
        feature("botRoutineModels", "Choose a routine model."),
        feature("botPeers", "Approve named Bot pairs."),
    ];
    let caps = |platform, on| FeatureCapabilities {
        computer_use: on,
        bots: on,
        bot_computers: on,
        platform,
        design_mode: None,
        design_live: None,
        mcp_server: None,
        child_chats: None,
    };
    let linux = visible_onboarding_features(&features, &caps(Platform::Linux, false));
    assert_eq!(linux.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["models", "commands"]);
    let consent = |d: &str| {
        let classifiers =
            d.find("classifiers").is_some_and(|i| d[i..].contains("approve sending it; provider charges"));
        let local = d
            .find("Enable local llama.cpp classification")
            .is_some_and(|i| d[i..].contains("Advanced panel under Model options"));
        classifiers && local
    };
    assert!(consent(&linux[0].description));
    assert!(!linux[0].description.contains("Apple"));
    assert!(linux[1].description.contains("Ctrl-K"));
    match &features[1].description {
        FeatureDescription::Text(t) => assert_eq!(t, "Use Command-K to open commands."),
        FeatureDescription::ForComputer(_) => unreachable!(),
    }
    let mac = visible_onboarding_features(&features, &caps(Platform::MacOs, true));
    assert_eq!(mac.len(), 9);
    assert!(mac[0].description.contains("Apple models"));
    assert!(consent(&mac[0].description));
}

struct GalleryState {
    features: Vec<GalleryFeature>,
    platform: Platform,
}

fn mount_gallery(features: Vec<GalleryFeature>, platform: Platform) -> Harness<GalleryState> {
    let mut h = Harness::mount(
        GalleryState { features, platform },
        |s, _cx| {
            let look = Look::fallback(false);
            gallery_view(&s.features, s.platform, 600.0, &look)
        },
        (860.0, 3200.0),
        false,
    );
    h.settle();
    h
}

fn gallery_text(h: &Harness<GalleryState>) -> String {
    h.elements().into_iter().filter_map(|e| e.text).collect::<Vec<_>>().join(" ")
}

/// ts: the final step is a complete grouped bento gallery with hover descriptions
#[test]
fn the_final_step_is_a_complete_grouped_bento_gallery_with_hover_descriptions() {
    let features = onboarding_features();
    let mut h = mount_gallery(features.clone(), Platform::MacOs);
    let presentation = gallery_text(&h);
    assert!(presentation.contains("Queue follow-ups, edit them, or steer the next response"));
    assert_eq!(h.all_by_role("article").len(), features.len());
    // The hero tiles span four of the six columns and two rows; a wide tile spans three columns,
    // and a standard tile two (`FEATURE_LAYOUTS`). Dimensions come from the rendered grid.
    let standard = features.iter().find(|f| f.size == FeatureArtSize::Standard).expect("standard tile");
    let standard_w = h.by_key(&tile_key(standard.id)).expect("standard tile").info.rect[2];
    for hero in features.iter().filter(|f| f.size == FeatureArtSize::Hero) {
        let tile = h.by_key(&tile_key(hero.id)).expect("hero tile").info;
        assert!(
            (tile.rect[2] - tile_width(600.0, 6, 4)).abs() < 1.0,
            "hero {} spans 4 of 6 columns: {}",
            hero.id,
            tile.rect[2]
        );
        assert!(tile.rect[3] >= GALLERY_TALL, "hero {} spans two rows: {}", hero.id, tile.rect[3]);
    }
    for wide in features.iter().filter(|f| f.size == FeatureArtSize::Wide) {
        let tile = h.by_key(&tile_key(wide.id)).expect("wide tile").info;
        assert!((tile.rect[2] - tile_width(600.0, 6, 3)).abs() < 1.0, "wide {} spans 3 of 6 columns", wide.id);
    }
    assert!((standard_w - tile_width(600.0, 6, 2)).abs() < 1.0, "a standard tile spans 2 of 6 columns");

    // Hovering (or focusing) a tile replaces its art with its description; a neighbour stays.
    let hero = features.iter().find(|f| f.size == FeatureArtSize::Hero).expect("hero");
    let art_layer = format!("{}-art-layer", tile_key(hero.id));
    let layer_opacity = |h: &Harness<GalleryState>, key: &str| {
        h.elements()
            .into_iter()
            .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
            .unwrap_or_else(|| panic!("missing element {key}"))
            .opacity
    };
    assert_eq!(layer_opacity(&h, &description_key(hero.id)), 0.0, "the description is hidden at rest");
    assert_eq!(layer_opacity(&h, &art_layer), 1.0, "the art shows at rest");
    assert!(h.hover(&tile_key(hero.id)));
    h.settle();
    assert_eq!(layer_opacity(&h, &description_key(hero.id)), 1.0, "hover reveals the description");
    assert_eq!(layer_opacity(&h, &art_layer), 0.0, "the art steps aside");
    let neighbour = features.iter().find(|f| f.id != hero.id && f.group == hero.group).expect("neighbour");
    assert_eq!(layer_opacity(&h, &description_key(neighbour.id)), 0.0, "a neighbour stays at rest");

    // Keyboard focus lights the same reveal through `group-focus`.
    h.focus(&tile_key(neighbour.id));
    h.settle();
    assert_eq!(layer_opacity(&h, &description_key(neighbour.id)), 1.0, "focus reveals the description too");

    for phrase in [
        "Use Command-K or / for app commands, and $ to attach a reusable skill.",
        "Use your local skill folders and enabled installed Claude Code plugin skills. Skills can allow automatic use, explicit attachment with $, or both. Turn all skills off anytime in Settings → Skills.",
        "Start a chat in any folder, clone a repository, use a scratch space, or just chat with no workspace while Aiden keeps a private folder for files and Git. Chats stay grouped with isolated worktrees in one workspace outline.",
        "Search the live web when needed—on by default with anonymous Exa, with a reviewed provider zoo in Settings.",
        "reopen it with sanitized local history",
        "explicitly choose an image-understanding companion",
        "workspace agent show raster images inline",
        "Approve a whole plan in Aiden Agent or on your phone, follow its checklist, or stop it.",
        "listed actions within the Bot's access and limits, for this run and up to 60 minutes",
        "ask each other for help",
        "Set it up in Settings → Computers & VMs → Bot computers; nothing downloads until you choose Set up.",
        "Ask Aiden in any chat to schedule recurring work, review its unattended access",
        "Live catalog checks happen only when you choose",
        "ordinary browsing stays offline",
        "On-device models keep audio on this Mac",
        "explicitly connect cloud transcription",
        "Browser & Annotations",
        "Browser profiles keep their own local sign-ins",
        "Incognito is temporary",
    ] {
        assert!(presentation.contains(phrase), "missing phrase: {phrase}");
    }
    assert!(!presentation.contains("choose to connect it"));
    assert!(
        copy::DEVICES.contains("Phone and tablet access starts off")
            && copy::DEVICES.contains("Settings → Connections")
    );
    for group in ["Build in your workspace", "Choose and extend", "Automate and stay in control"] {
        assert!(presentation.contains(group), "missing group: {group}");
    }
    for title in [
        "Workspace Agent",
        "Computer Use",
        "Helpers",
        "Files & Text Editor",
        "Review & Diffs",
        "Integrated Terminal",
        "Git Workflows",
        "Workspaces & Worktrees",
        "Model Freedom",
        "Agent Slider",
        "Attachments & Vision",
        "Web Search",
        "Reusable Skills",
        "Connectors",
        "Aiden Live",
        "Meet your Bots",
        "Bot computers",
        "Scheduled Automations",
        "Keep Going Until Done",
        "Voice & Dictation",
        "Command Palette",
        "Private Usage Profile",
        "Permissioned by Default",
        "Themes & Accessibility",
        "Aiden in Telegram",
        "Aiden On The Go",
    ] {
        assert!(presentation.contains(title), "missing title: {title}");
    }
    for banned in ["Designer Mode", "Image Generation", "Proactive nudges"] {
        assert!(!presentation.contains(banned), "unexpected phrase: {banned}");
    }
}

/// ts: every tour tile draws its own themed illustration without raster assets
#[test]
fn every_tour_tile_draws_its_own_themed_illustration_without_raster_assets() {
    let features = onboarding_features();
    let ids: BTreeSet<&str> = features.iter().map(|f| f.id).collect();
    assert_eq!(ids.len(), features.len(), "feature ids must be unique");
    let h = mount_gallery(features.clone(), Platform::MacOs);
    assert_eq!(h.all_by_role("article").len(), features.len());
    assert!(h.all_by_role("image").is_empty(), "the tour draws no raster images");
    let pal = aiden_ui::Pal::fallback(aiden_theme::Scheme::Light);
    let tile_fill = |h: &Harness<GalleryState>, id: &str| {
        h.by_key(&tile_key(id)).unwrap_or_else(|| panic!("missing tile {id}")).info.fill
    };
    let same = |a: rune::Color, b: rune::Color| {
        (a.r - b.r).abs() < 1e-5 && (a.g - b.g).abs() < 1e-5 && (a.b - b.b).abs() < 1e-5
    };
    // `.oa-tile { background: color-mix(in srgb, var(--oa-tint) 12%, var(--surface-popover)) }`,
    // computed here on the 8-bit tokens straight from the theme cascade.
    let cascade = aiden_theme::statics::Cascade::fallback(aiden_theme::Scheme::Light);
    let popover = cascade.color("--surface-popover").expect("--surface-popover");
    let css_tile = |name: &str, percent: f32| {
        let tint = cascade.color(&format!("--bot-avatar-{name}")).expect("an existing --bot-avatar-* token");
        aiden_ui::pal::to_color(aiden_theme::mixes::srgb_mix(tint, popover, percent))
    };
    let near = |a: rune::Color, b: rune::Color| {
        let e = |x: f32| rune::color::srgb_encode(x) * 255.0;
        (e(a.r) - e(b.r)).abs() <= 1.0 && (e(a.g) - e(b.g)).abs() <= 1.0 && (e(a.b) - e(b.b)).abs() <= 1.0
    };
    for f in &features {
        assert!(h.by_key(&art_key(f.id)).is_some(), "missing code-drawn art for {}", f.id);
        let (expected, hovered) = tile_tint(f.tint, &pal);
        assert!(same(tile_fill(&h, f.id), expected), "{} wears its own {} tint", f.id, f.tint);
        assert!(near(expected, css_tile(f.tint, 12.0)), "{}: 12% {} over the popover, as CSS mixes it", f.id, f.tint);
        assert!(near(hovered, css_tile(f.tint, 18.0)), "{}: 18% {} while hovered or focused", f.id, f.tint);
        // `.dark .oa-tile`: 10% at rest, 15% hovered or focused.
        let dark = aiden_theme::statics::Cascade::fallback(aiden_theme::Scheme::Dark);
        let dark_popover = dark.color("--surface-popover").expect("--surface-popover");
        // The hues are `:root` tokens that dark surfaces take as-is.
        assert!(
            dark.color(&format!("--bot-avatar-{}", f.tint))
                .is_none_or(|c| Some(c) == cascade.color(&format!("--bot-avatar-{}", f.tint)))
        );
        let dark_tint = cascade.color(&format!("--bot-avatar-{}", f.tint)).expect("an existing --bot-avatar-* token");
        let (dark_rest, dark_hovered) = tile_tint(f.tint, &aiden_ui::Pal::fallback(aiden_theme::Scheme::Dark));
        let dark_css =
            |percent| aiden_ui::pal::to_color(aiden_theme::mixes::srgb_mix(dark_tint, dark_popover, percent));
        assert!(near(dark_rest, dark_css(10.0)), "{}: 10% {} in dark", f.id, f.tint);
        assert!(near(dark_hovered, dark_css(15.0)), "{}: 15% {} hovered in dark", f.id, f.tint);
        assert!(h.by_key(&description_key(f.id)).is_some(), "the description layer is drawn for {}", f.id);
    }
    // Neighbouring tiles never share a tint across Apple silicon Mac, Intel Mac, and Linux.
    let platforms = [
        (
            "Apple silicon Mac",
            FeatureCapabilities {
                computer_use: true,
                bots: true,
                bot_computers: true,
                platform: Platform::MacOs,
                design_mode: Some(true),
                design_live: Some(true),
                mcp_server: Some(true),
                child_chats: Some(true),
            },
        ),
        (
            "Intel Mac",
            FeatureCapabilities {
                computer_use: true,
                bots: true,
                bot_computers: false,
                platform: Platform::MacOs,
                design_mode: Some(true),
                design_live: Some(true),
                mcp_server: Some(true),
                child_chats: Some(true),
            },
        ),
        (
            "Linux",
            FeatureCapabilities {
                computer_use: false,
                bots: true,
                bot_computers: false,
                platform: Platform::Linux,
                design_mode: Some(true),
                design_live: Some(true),
                mcp_server: Some(true),
                child_chats: Some(true),
            },
        ),
    ];
    for (name, caps) in platforms {
        let shown = visible_gallery_features(&caps);
        let mh = mount_gallery(shown.clone(), caps.platform);
        assert_eq!(mh.all_by_role("article").len(), shown.len(), "{name}");
        for group in FeatureGroupId::ALL {
            let mut prev: Option<&str> = None;
            for f in shown.iter().filter(|item| item.group == group) {
                assert!(BOT_AVATAR_COLORS.contains(&f.tint), "{name}: {} invalid tint {}", f.id, f.tint);
                assert_ne!(Some(f.tint), prev, "{name}: {} repeats neighbour tint {}", f.id, f.tint);
                prev = Some(f.tint);
            }
        }
    }
}

/// ts: the command palette tile draws the shortcuts of the platform it runs on
#[test]
fn the_command_palette_tile_draws_the_shortcuts_of_the_platform_it_runs_on() {
    let cmd_only: Vec<GalleryFeature> = onboarding_features().into_iter().filter(|f| f.id == "commands").collect();
    let mac = gallery_text(&mount_gallery(cmd_only.clone(), Platform::MacOs));
    for label in ["⌘K", "⌘N", "⌘⇧F", "⌘J", "⌘,"] {
        assert!(mac.contains(label), "macOS missing {label}");
    }
    let linux = gallery_text(&mount_gallery(cmd_only, Platform::Linux));
    for label in ["Ctrl+K", "Ctrl+N", "Ctrl+Shift+F", "Ctrl+J", "Ctrl+,"] {
        assert!(linux.contains(label), "Linux missing {label}");
    }
    assert!(!linux.chars().any(|c| matches!(c, '⌘' | '⇧' | '⌥')), "Linux must not show Mac glyphs");
}

/// ts: Connectors onboarding discloses service-supplied tool guidance
#[test]
fn connectors_onboarding_discloses_service_supplied_tool_guidance() {
    let presentation = gallery_text(&mount_gallery(onboarding_features(), Platform::MacOs));
    assert!(presentation.contains("Connected services may also provide guidance for using those tools."));
}

/// ts: Connectors tour explains connected-service resource reads
#[test]
fn connectors_tour_explains_connected_service_resource_reads() {
    let presentation = gallery_text(&mount_gallery(onboarding_features(), Platform::MacOs));
    assert!(presentation.contains("read the resources they share"));
}

/// ts: blocked form filling is not advertised as a shipped tour feature
#[test]
fn blocked_form_filling_is_not_advertised_as_a_shipped_tour_feature() {
    let features = onboarding_features();
    assert!(!features.iter().any(|f| f.id == "formFill"));
    let presentation = gallery_text(&mount_gallery(features, Platform::MacOs)).to_lowercase();
    assert!(!presentation.contains("form fill"));
}

/// ts: workspace tour discloses AGENTS instruction loading and refresh
#[test]
fn workspace_tour_discloses_agents_instruction_loading_and_refresh() {
    let presentation = gallery_text(&mount_gallery(onboarding_features(), Platform::MacOs));
    assert!(presentation.contains("global and workspace AGENTS.md guidance, refreshing it between model turns"));
}

/// ts: feature tour introduces native folder browsing and source previews
#[test]
fn feature_tour_introduces_native_folder_browsing_and_source_previews() {
    let presentation = gallery_text(&mount_gallery(onboarding_features(), Platform::MacOs));
    assert!(presentation.contains("On your phone, expand folders on demand and preview source before editing."));
}

/// ts: the Bot computers tile shows only where a Bot can have its own macOS computer
#[test]
fn the_bot_computers_tile_shows_only_where_a_bot_can_have_its_own_macos_computer() {
    let tiles = |host: HostCapabilities| -> Vec<&'static str> {
        let caps = FeatureCapabilities::from_host_capabilities(&host);
        visible_gallery_features(&caps).into_iter().map(|f| f.id).collect()
    };

    let apple_silicon = tiles(host_platform_capabilities("darwin", "arm64"));
    assert!(apple_silicon.contains(&"botComputers"));
    let bots_idx = apple_silicon.iter().position(|&id| id == "bots").expect("bots tile");
    let bc_idx = apple_silicon.iter().position(|&id| id == "botComputers").expect("botComputers tile");
    assert_eq!(bc_idx, bots_idx + 1, "it follows Meet your Bots");

    let mac_bots_off = HostCapabilities { bots: false, ..host_platform_capabilities("darwin", "arm64") };
    for (name, host) in [
        ("Intel Mac", host_platform_capabilities("darwin", "x64")),
        ("Linux", host_platform_capabilities("linux", "arm64")),
        ("a Mac with Bots turned off", mac_bots_off),
    ] {
        assert!(!tiles(host).contains(&"botComputers"), "{name}");
    }

    assert!(tiles(host_platform_capabilities("linux", "x64")).contains(&"bots"), "Linux still meets its Bots");
}

/// rust-only: a healthy ChatGPT sign-in with a visible chat model can be used; one without is never
/// offered as a connection to finish, because its own card repairs it.
#[test]
fn a_chatgpt_sign_in_is_offered_only_while_it_can_chat() {
    let codex = Provider {
        id: "openai-codex".to_owned(),
        label: "ChatGPT / Codex".to_owned(),
        is_builtin: Some(true),
        needs_key: true,
        has_key: true,
        can_logout: Some(true),
        models: vec!["gpt-5.6-sol".to_owned()],
        ..Provider::default()
    };
    for can_chat in [true, false] {
        let mut host = FakeOnboardingHost::new();
        host.ui.index = 1;
        host.providers = aiden_feature_onboarding::ProvidersState::Ready(vec![codex.clone()]);
        if can_chat {
            host.chat_models.push(("openai-codex".to_owned(), "gpt-5.6-sol".to_owned()));
        }
        let mut h = mount(host);
        assert!(h.by_role("button", "Finish connection: ChatGPT / Codex").is_none());
        assert_eq!(h.by_role("button", "Use this connection: ChatGPT / Codex").is_some(), can_chat);
        if can_chat {
            assert!(h.click("onboarding-use-openai-codex"));
            h.settle();
            assert!(texts(&h).iter().any(|line| line == "ChatGPT / Codex is ready for chat"));
        }
    }
}

/// rust-only: at narrow 600px width, the expanded Step 3 bento gallery tiles fit inside [0, 600].
#[test]
fn narrow_tour_gallery_tiles_fit_within_600px_viewport() {
    use aiden_feature_onboarding::bots_step::{FirstBotAccess, FirstBotState, FirstBotSummary};
    let mut host = FakeOnboardingHost::new();
    host.viewport = (1280.0, 900.0);
    host.ui.index = 2;
    host.ui.features_open = true;
    host.ui.first_bot_shown = true;
    host.ui.first_bot = FirstBotState::Ready {
        bot: FirstBotSummary { id: "chief".to_owned(), name: "Chief".to_owned() },
        access: FirstBotAccess::Full,
    };
    host.capabilities =
        Some(FeatureCapabilities::from_host_capabilities(&host_platform_capabilities("darwin", "arm64")));
    let mut h = Harness::mount(
        host,
        |s, cx| {
            rune::el().w_full().h_full().child(
                rune::el()
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .child(aiden_feature_onboarding::view::view(s, cx)),
            )
        },
        (1280.0, 900.0),
        false,
    );
    h.settle();
    let tile_key = aiden_feature_onboarding::gallery::tile_key("bots");
    h.update(|_, tx| tx.scroll_into_view(tile_key.clone()));
    h.advance(16.0);
    h.focus(&tile_key);
    h.advance(16.0);
    // Simulate AppHarness::resize: viewport updates after the first frame sees the new size.
    h.set_viewport((600.0, 900.0), 1.0);
    h.advance(16.0);
    h.update(|s, _| s.viewport = (600.0, 900.0));
    h.advance(16.0);
    h.update(|_, tx| tx.scroll_into_view(tile_key.clone()));
    h.advance(16.0);
    let tile = h.by_key(&tile_key).expect("bots tile");
    let panel = h.by_key(PANEL_KEY).expect("panel");
    let [x, _y, w, _h] = tile.info.rect;
    assert!(
        panel.info.rect[0] >= -1.0 && panel.info.rect[0] + panel.info.rect[2] <= 602.0,
        "Onboarding panel fits 600px viewport immediately after resize: panel={:?}",
        panel.info.rect,
    );
    assert!(
        x >= -1.0 && x + w <= 602.0,
        "Bots tile fits 600px viewport: tile={:?}, panel={:?}",
        tile.info.rect,
        panel.info.rect,
    );
}

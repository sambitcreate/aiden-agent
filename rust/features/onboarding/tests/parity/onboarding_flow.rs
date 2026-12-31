//! port-of: renderer/components/onboarding-flow.test.tsx

use std::collections::{BTreeMap, BTreeSet};

use aiden_core::{HostCapabilities, Platform};
use aiden_feature_onboarding::Look;
use aiden_feature_onboarding::ProvidersState;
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
use aiden_feature_onboarding::view::{
    FOOTER_KEY, NEXT_KEY, OTHER_KEY, PANEL_KEY, TTS_PRIVACY_KEY, card_max_width, panel_size,
};
use aiden_profile::host_platform_capabilities;
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;

use crate::{mount, texts};

/// ts: local onboarding reuses canonical intent and overrides URL only when edited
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

/// rust-only: a case main had until v0.75.0, "onboarding keeps navigation fixed while its content scrolls"
#[test]
fn onboarding_keeps_navigation_fixed_while_its_content_scrolls() {
    // Behavioural form of the source grep: the panel is min(600, h−60) tall, only the content
    // area scrolls (the footer stays put), and each step change puts the content back at the top.
    let mut host = FakeOnboardingHost::new();
    host.viewport = (900.0, 520.0);
    host.ui.index = 2;
    host.ui.provider_skipped = true;
    let mut h = mount(host);
    let panel = h.by_key(PANEL_KEY).expect("panel");
    assert!(panel.info.rect[2] <= card_max_width(Step::Tour) + 1.0, "Step 3 card fits 540px max width");
    assert!(panel.info.rect[3] <= panel_size((900.0, 520.0)).1 + 1.0, "card fits inside the viewport height");
    assert_eq!(card_max_width(Step::Provider), 740.0);
    assert_eq!(card_max_width(Step::Profile), 540.0);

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
    h.update(machine::skip_provider);
    h.settle();
    assert_eq!(h.state().ui.index, 2);
    assert_eq!(h.by_key(&heading_key(Step::Tour)).expect("heading").info.rect, heading_before);
    assert!(h.focused().is_some_and(|k| k.ends_with(&heading_key(Step::Tour))));
}

/// rust-only: a case main had until v0.75.0, "profile onboarding keeps Web Search default-on without a first-run toggle"
#[test]
fn profile_onboarding_keeps_web_search_default_on_without_a_first_run_toggle() {
    // Step 1 (Identity & Theme) offers name, theme and usage data — never a Web Search switch.
    let h = mount(FakeOnboardingHost::new());
    assert!(h.by_key(&heading_key(Step::Profile)).is_some());
    assert!(h.by_role("switch", "Web Search").is_none());
    assert!(!texts(&h).iter().any(|t| t.contains("Web Search")));
}

/// rust-only: a case main had until v0.75.0, "provider onboarding explains separate opt-in and cloud speech privacy without network setup"
#[test]
fn provider_onboarding_explains_separate_opt_in_and_cloud_speech_privacy_without_network_setup() {
    let mut host = FakeOnboardingHost::new();
    host.ui.index = 1;
    let mut h = mount(host);
    assert!(h.by_key(TTS_PRIVACY_KEY).is_none(), "the disclosure sits in a closed Privacy & billing notes box");
    assert!(h.click(OTHER_KEY));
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
    h.update(machine::skip_provider);
    h.settle();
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

/// ts: the capability bento gallery renders grouped shipped capabilities with always-visible descriptions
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
        "Use your local skill folders and enabled installed Claude Code plugin skills. Skills can allow automatic use, explicit attachment with $, or both. Turn all skills off anytime in Settings → Skills & Connectors → Skills.",
        "Start a chat in any folder, clone a repository, use a scratch space, or just chat with no workspace while Aiden keeps a private folder for files and Git. Chats stay grouped with isolated worktrees in one workspace outline.",
        "Search the live web when needed—on by default with anonymous Exa, with a reviewed provider zoo in Settings.",
        "reopen it with sanitized local history",
        "explicitly choose an image-understanding companion",
        "workspace agent show raster images inline",
        "Approve a whole plan in Aiden Agent or on your phone, follow its checklist, or stop it.",
        "listed actions within the Bot's access and limits, for this run and up to 60 minutes",
        "ask each other for help",
        // Electron offers Set up here; this app can't build a Bot computer yet.
        "Bot computers are moving to Linux, and this version of Aiden can't set them up yet.",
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

/// rust-only: a case main had until v0.75.0, "Connectors onboarding discloses service-supplied tool guidance"
#[test]
fn connectors_onboarding_discloses_service_supplied_tool_guidance() {
    let presentation = gallery_text(&mount_gallery(onboarding_features(), Platform::MacOs));
    assert!(presentation.contains("Connected services may also provide guidance for using those tools."));
}

/// rust-only: a case main had until v0.75.0, "Connectors tour explains connected-service resource reads"
#[test]
fn connectors_tour_explains_connected_service_resource_reads() {
    let presentation = gallery_text(&mount_gallery(onboarding_features(), Platform::MacOs));
    assert!(presentation.contains("read the resources they share"));
}

/// rust-only: a case main had until v0.75.0, "blocked form filling is not advertised as a shipped tour feature"
#[test]
fn blocked_form_filling_is_not_advertised_as_a_shipped_tour_feature() {
    let features = onboarding_features();
    assert!(!features.iter().any(|f| f.id == "formFill"));
    let presentation = gallery_text(&mount_gallery(features, Platform::MacOs)).to_lowercase();
    assert!(!presentation.contains("form fill"));
}

/// rust-only: a case main had until v0.75.0, "workspace tour discloses AGENTS instruction loading and refresh"
#[test]
fn workspace_tour_discloses_agents_instruction_loading_and_refresh() {
    let presentation = gallery_text(&mount_gallery(onboarding_features(), Platform::MacOs));
    assert!(presentation.contains("global and workspace AGENTS.md guidance, refreshing it between model turns"));
}

/// rust-only: a case main had until v0.75.0, "feature tour introduces native folder browsing and source previews"
#[test]
fn feature_tour_introduces_native_folder_browsing_and_source_previews() {
    let presentation = gallery_text(&mount_gallery(onboarding_features(), Platform::MacOs));
    assert!(presentation.contains("On your phone, expand folders on demand and preview source before editing."));
}

/// ts: the Bot computers tile shows only where a Bot can have its own Linux computer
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
            // Using it saves the choice and goes on to the last step
            // (`949c8031c2:renderer/components/onboarding-flow.tsx:1363-1397`).
            assert_eq!(h.state().ui.index, 2);
            assert_eq!(h.state().ui.ready_provider_id.as_deref(), Some("openai-codex"));
        }
    }
}

/// rust-only: at narrow 600px width, the Capability Studio bento gallery tiles fit inside [0, 600].
#[test]
fn narrow_tour_gallery_tiles_fit_within_600px_viewport() {
    use aiden_feature_onboarding::OnboardingHost;
    use aiden_feature_onboarding::get_started::{CAPABILITIES_DIALOG_KEY, capabilities_dialog};

    let mut host = FakeOnboardingHost::new();
    host.viewport = (1280.0, 900.0);
    host.ui.open = false;
    host.ui.get_started_capabilities_open = true;
    host.capabilities =
        Some(FeatureCapabilities::from_host_capabilities(&host_platform_capabilities("darwin", "arm64")));
    let mut h = Harness::mount(
        host,
        |s, _cx| {
            let look = s.onboarding_look();
            rune::el().w_full().h_full().child(
                rune::el()
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .child(capabilities_dialog(s, &look).unwrap_or_else(rune::col)),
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
    h.update(|s, _| s.viewport = (600.0, 900.0));
    h.settle();
    h.update(|_, tx| tx.scroll_into_view(tile_key.clone()));
    h.settle();
    let tile = h.by_key(&tile_key).expect("bots tile");
    let dialog = h.by_key(CAPABILITIES_DIALOG_KEY).expect("capabilities dialog");
    let [x, _y, w, _h] = tile.info.rect;
    assert!(
        dialog.info.rect[0] >= -1.0 && dialog.info.rect[0] + dialog.info.rect[2] <= 602.0,
        "Capabilities dialog fits 600px viewport after resize: dialog={:?}",
        dialog.info.rect,
    );
    assert!(
        x >= -1.0 && x + w <= 602.0,
        "Bots tile fits 600px viewport: tile={:?}, dialog={:?}",
        tile.info.rect,
        dialog.info.rect,
    );
}

/// ts: Step 1 live appearance mode and theme presets update the live window and persist settings without network calls
/// rust-only (`#1047` UI-18): Step 1 renders Identity & Theme with appearance mode and all 10 presets.
#[test]
fn step_one_identity_and_theme_switches_mode_and_theme_presets() {
    use aiden_feature_onboarding::fake::FakeCall;
    use aiden_feature_onboarding::view::{APPEARANCE_MODE_GROUP_KEY, THEME_PRESET_GROUP_KEY};
    use aiden_theme::{AppearanceMode, PRESETS, PresetId};

    let mut h = mount(FakeOnboardingHost::new());
    assert!(h.by_role("heading", "Welcome to Aiden").is_some());
    assert!(h.by_role("radiogroup", "Appearance mode").is_some());
    assert!(h.by_role("radiogroup", "Themes").is_some());

    for preset in PRESETS {
        assert!(
            h.by_key(&format!("{THEME_PRESET_GROUP_KEY}-{}", preset.id.as_str())).is_some(),
            "preset {} is rendered",
            preset.label
        );
    }

    assert!(h.click(&format!("{APPEARANCE_MODE_GROUP_KEY}-dark")));
    h.settle();
    assert!(h.click(&format!("{THEME_PRESET_GROUP_KEY}-dusk")));
    h.settle();

    assert!(h.state().calls.contains(&FakeCall::SetAppearanceMode(AppearanceMode::Dark)));
    assert!(h.state().calls.contains(&FakeCall::SetAppearancePreset(PresetId::Dusk)));
}

/// ts: Step 3 chooses optional folder, defaults to Auto (Recommended), scopes Never ask to picked workspace with semantic warning, and supports Cmd+Enter
/// rust-only (`#1047` UI-18): Step 3 configures optional folder and starter workspace approvals.
#[test]
fn step_three_project_folder_and_starter_workspace_approvals_apply_on_finish() {
    use aiden_feature_onboarding::OnboardingWorkspaceSummary;
    use aiden_feature_onboarding::fake::{FakeCall, snapshot};
    use aiden_feature_onboarding::view::{
        FOLDER_CHOOSE_KEY, FOLDER_CLEAR_KEY, NEVER_ASK_WARNING_KEY, SAFETY_GROUP_KEY,
    };
    use aiden_settings_core::onboarding::SatisfiedStep;

    let mut host = FakeOnboardingHost::new();
    host.pick_folder_result = Some(OnboardingWorkspaceSummary {
        id: "ws-picked".to_owned(),
        name: "my-app".to_owned(),
        folder_path: Some("/workspace/my-app".to_owned()),
        permission: "ask".to_owned(),
        approval_mode: None,
    });
    machine::loaded(&mut host, Ok(snapshot(SatisfiedStep::Provider, Some("openai"), true, true)));
    let mut h = mount(host);

    assert!(h.by_role("heading", "Project folder & safety").is_some());
    assert!(h.by_role("radiogroup", "Starter workspace approvals").is_some());
    assert!(h.by_key(NEVER_ASK_WARNING_KEY).is_none());

    // Pick a folder, verify Clear works, then pick it again.
    assert!(h.click(FOLDER_CHOOSE_KEY));
    h.settle();
    assert!(texts(&h).iter().any(|t| t == "my-app"));
    assert!(h.by_key(FOLDER_CLEAR_KEY).is_some());
    assert!(h.click(FOLDER_CLEAR_KEY));
    h.settle();
    assert!(texts(&h).iter().any(|t| t == "No folder selected (general chat)"));
    assert!(h.click(FOLDER_CHOOSE_KEY));
    h.settle();

    // Selecting "Never ask" shows the warning note; selecting "Chat only" clears it and writes permission="none".
    assert!(h.click(&format!("{SAFETY_GROUP_KEY}-never")));
    h.settle();
    assert!(h.by_key(NEVER_ASK_WARNING_KEY).is_some());
    assert!(h.click(&format!("{SAFETY_GROUP_KEY}-chat-only")));
    h.settle();
    assert!(h.by_key(NEVER_ASK_WARNING_KEY).is_none());

    assert!(h.click(NEXT_KEY));
    h.settle();
    assert!(h.state().calls.contains(&FakeCall::ApplyStarterApprovals {
        workspace_id: "ws-picked".to_owned(),
        permission: "none".to_owned(),
        approval_mode: None,
    }));
    assert!(h.state().calls.contains(&FakeCall::OpenNewChatInWorkspace("ws-picked".to_owned())));
}

/// ts: Step 3 names no Bot access until the notice is read, and finishing before then accepts nothing
/// rust-only (`#1047` B-43): Step 3 never claims Full access or accepts it when the Bot access
/// notice is unread/failed or when review-first was previously chosen.
#[test]
fn step_three_bot_access_disclosure_fails_closed_when_notice_unread_or_review_first() {
    use aiden_feature_onboarding::fake::{FakeCall, snapshot};
    use aiden_feature_onboarding::view::BOT_ACCESS_DISCLOSURE_KEY;
    use aiden_settings_core::onboarding::SatisfiedStep;

    let bots_caps = FeatureCapabilities::from_host_capabilities(&host_platform_capabilities("darwin", "arm64"));

    // 1. Notice fails to load -> Unknown: neutral line, NO "Full access" claim, accepts NOTHING on finish.
    let mut unread = FakeOnboardingHost::new();
    unread.capabilities = Some(bots_caps);
    unread.fail_access_notice = Some("Bot store locked".to_owned());
    machine::loaded(&mut unread, Ok(snapshot(SatisfiedStep::Provider, Some("openai"), true, true)));
    let mut h_unread = mount(unread);
    let disclosure = h_unread.by_key(BOT_ACCESS_DISCLOSURE_KEY).and_then(|n| n.info.text).expect("disclosure");
    assert_eq!(disclosure, "You can choose what a Bot may reach any time in its Settings tab.");
    assert!(!disclosure.contains("Full access"));
    assert!(h_unread.click(NEXT_KEY));
    h_unread.settle();
    assert!(!h_unread.state().calls.iter().any(|c| matches!(c, FakeCall::AcceptFirstBotAccess(_))));

    // 2. Review-first previously chosen -> keeps choice, NO "Full access" claim, accepts NOTHING on finish.
    let mut review = FakeOnboardingHost::new();
    review.capabilities = Some(bots_caps);
    review.notice_decision = Some("customize_first".to_owned());
    machine::loaded(&mut review, Ok(snapshot(SatisfiedStep::Provider, Some("openai"), true, true)));
    let mut h_review = mount(review);
    let disclosure = h_review.by_key(BOT_ACCESS_DISCLOSURE_KEY).and_then(|n| n.info.text).expect("disclosure");
    assert_eq!(disclosure, machine::copy::BOT_REVIEW_FIRST_KEPT);
    assert!(!disclosure.contains("Full access"));
    assert!(h_review.click(NEXT_KEY));
    h_review.settle();
    assert!(!h_review.state().calls.iter().any(|c| matches!(c, FakeCall::AcceptFirstBotAccess(_))));

    // 3. Notice readable and pending -> shows Full access disclosure and accepts continue_full on finish.
    let mut full = FakeOnboardingHost::new();
    full.capabilities = Some(bots_caps);
    machine::loaded(&mut full, Ok(snapshot(SatisfiedStep::Provider, Some("openai"), true, true)));
    let mut h_full = mount(full);
    let disclosure = h_full.by_key(BOT_ACCESS_DISCLOSURE_KEY).and_then(|n| n.info.text).expect("disclosure");
    assert!(disclosure.contains("Full access"));
    assert!(h_full.click(NEXT_KEY));
    h_full.settle();
    assert!(h_full.state().calls.contains(&FakeCall::AcceptFirstBotAccess("continue_full".to_owned())));
}

/// rust-only (`#1047` UI-18): Post-onboarding Get started strip offers Open folder, Try a Bot
/// (when supported), Explore capabilities (with search/category filter dialog), and Dismiss.
#[test]
fn get_started_strip_actions_capabilities_dialog_and_dismissal() {
    use aiden_feature_onboarding::OnboardingHost;
    use aiden_feature_onboarding::fake::FakeCall;
    use aiden_feature_onboarding::get_started::{
        CAPABILITIES_DIALOG_KEY, CAPABILITIES_SEARCH_KEY, GET_STARTED_DISMISS_KEY, GET_STARTED_EXPLORE_KEY,
        GET_STARTED_OPEN_FOLDER_KEY, GET_STARTED_STRIP_KEY, GET_STARTED_TRY_BOT_KEY, capabilities_dialog,
        category_chip_key, get_started_strip,
    };

    let mut host = FakeOnboardingHost::new();
    host.ui.open = false;
    host.ui.state_ready = true;
    host.capabilities =
        Some(FeatureCapabilities::from_host_capabilities(&host_platform_capabilities("darwin", "arm64")));

    let mut h = Harness::mount(
        host,
        |s, _cx| {
            let look = s.onboarding_look();
            let mut root = rune::col().w_full().h_full();
            if let Some(strip) = get_started_strip(s, &look) {
                root = root.child(strip);
            }
            if let Some(dlg) = capabilities_dialog(s, &look) {
                root = root.child(dlg);
            }
            root
        },
        (1280.0, 900.0),
        false,
    );
    h.settle();

    assert!(h.by_key(GET_STARTED_STRIP_KEY).is_some());
    assert!(h.click(GET_STARTED_OPEN_FOLDER_KEY));
    assert!(h.click(GET_STARTED_TRY_BOT_KEY));
    assert!(h.state().calls.contains(&FakeCall::GetStartedOpenFolder));
    assert!(h.state().calls.contains(&FakeCall::GetStartedTryBot));

    // Open Capabilities dialog, filter by category and search query, then close.
    assert!(h.click(GET_STARTED_EXPLORE_KEY));
    h.settle();
    assert!(h.by_key(CAPABILITIES_DIALOG_KEY).is_some());
    assert!(h.click(&category_chip_key("control")));
    h.settle();
    assert!(h.by_key(&tile_key("themes")).is_some());
    assert!(h.by_key(&tile_key("workspace")).is_none());

    assert!(h.click(CAPABILITIES_SEARCH_KEY));
    h.type_text("Themes");
    h.settle();
    assert!(h.by_key(&tile_key("themes")).is_some());
    assert!(h.by_key(&tile_key("usage")).is_none());

    h.press("Escape");
    h.settle();
    assert!(h.by_key(CAPABILITIES_DIALOG_KEY).is_none());

    // Dismiss hides the strip.
    assert!(h.click(GET_STARTED_DISMISS_KEY));
    h.settle();
    assert!(h.by_key(GET_STARTED_STRIP_KEY).is_none());
    assert!(h.state().calls.contains(&FakeCall::DismissGetStarted));
}

/// ts: finishing setup still closes when Bot access can't be saved, and a host without Bots accepts nothing
/// rust-only (`#1047` B-43 / M4): When accepting Full access fails on finish, onboarding shows a
/// non-blocking toast (`BOT_ACCESS_SAVE_FAILED`) instead of failing silently.
#[test]
fn step_three_bot_access_save_failure_shows_toast() {
    use aiden_feature_onboarding::fake::snapshot;
    use aiden_settings_core::onboarding::SatisfiedStep;

    let mut host = FakeOnboardingHost::new();
    host.capabilities =
        Some(FeatureCapabilities::from_host_capabilities(&host_platform_capabilities("darwin", "arm64")));
    host.fail_accept_access = Some("Bot store locked".to_owned());
    machine::loaded(&mut host, Ok(snapshot(SatisfiedStep::Provider, Some("openai"), true, true)));
    let mut h = mount(host);

    assert!(h.click(NEXT_KEY));
    h.settle();
    assert!(
        h.state().errors.iter().any(|title| title == machine::copy::BOT_ACCESS_SAVE_FAILED),
        "expected toast {:?}, got {:?}",
        machine::copy::BOT_ACCESS_SAVE_FAILED,
        h.state().errors
    );
}

/// rust-only (`#1047` m6/m7): Step 1 appearance mode & theme preset grids support arrow-key radio
/// navigation, and mismatched light/dark presets mark no preset tile as checked.
#[test]
fn step_one_keyboard_arrow_navigation_and_mismatched_light_dark_preset() {
    use aiden_feature_onboarding::fake::FakeCall;
    use aiden_feature_onboarding::view::{APPEARANCE_MODE_GROUP_KEY, THEME_PRESET_GROUP_KEY};
    use aiden_theme::{AppearanceMode, PresetId, ThemeSelection};

    let mut host = FakeOnboardingHost::new();
    host.appearance.light.preset = ThemeSelection::Preset(PresetId::Paper);
    host.appearance.dark.preset = ThemeSelection::Preset(PresetId::Dusk);
    let mut h = mount(host);

    let is_checked = |h: &Harness<FakeOnboardingHost>, key: &str| {
        let suffix = format!("/{key}");
        let mut stack = vec![h.a11y()];
        while let Some(node) = stack.pop() {
            if node.get("key").and_then(|v| v.as_str()).is_some_and(|k| k == key || k.ends_with(&suffix)) {
                return node
                    .get("states")
                    .and_then(|v| v.as_array())
                    .is_some_and(|arr| arr.iter().any(|s| s.as_str() == Some("checked")));
            }
            if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
                stack.extend(children.iter().cloned());
            }
        }
        false
    };

    // Mismatched light/dark preset: neither Paper nor Dusk reports checked.
    assert!(h.by_key(&format!("{THEME_PRESET_GROUP_KEY}-paper")).is_some());
    assert!(h.by_key(&format!("{THEME_PRESET_GROUP_KEY}-dusk")).is_some());
    assert!(!is_checked(&h, &format!("{THEME_PRESET_GROUP_KEY}-paper")), "paper not checked when dark preset differs");
    assert!(!is_checked(&h, &format!("{THEME_PRESET_GROUP_KEY}-dusk")), "dusk not checked when light preset differs");

    // ArrowRight on appearance mode moves from System -> Light.
    h.focus(&format!("{APPEARANCE_MODE_GROUP_KEY}-system"));
    h.settle();
    h.press("ArrowRight");
    h.settle();
    assert!(h.state().calls.contains(&FakeCall::SetAppearanceMode(AppearanceMode::Light)));

    // ArrowRight on Paper preset moves to the next preset in PRESETS order.
    h.focus(&format!("{THEME_PRESET_GROUP_KEY}-paper"));
    h.settle();
    h.press("ArrowRight");
    h.settle();
    assert!(
        h.state().calls.iter().any(|c| matches!(c, FakeCall::SetAppearancePreset(id) if *id != PresetId::Paper)),
        "ArrowRight selects next preset: {:?}",
        h.state().calls
    );
}

/// rust-only (`#1047` M1/B1): Load failure renders Try again (`reload_onboarding`), Step 2 shows
/// the blocked reason + inline groups + More providers search, and Cmd/Ctrl+Enter advances steps.
#[test]
fn onboarding_gate_load_retry_step2_inline_search_and_mod_enter() {
    use aiden_feature_onboarding::fake::FakeCall;
    use aiden_feature_onboarding::view::{
        LOAD_RETRY_KEY, MORE_PROVIDERS_KEY, NAME_KEY, NEXT_BLOCKED_REASON_KEY, PROVIDER_SEARCH_KEY,
    };

    // 1. Load failure surfaces error alert with Try again button wired to reload_onboarding().
    let mut failing = FakeOnboardingHost::new();
    machine::loaded(&mut failing, Err("profile database locked".to_owned()));
    let mut h_err = mount(failing);
    assert!(texts(&h_err).iter().any(|t| t.contains("profile database locked")));
    assert!(h_err.click(LOAD_RETRY_KEY));
    h_err.settle();
    assert!(h_err.state().calls.contains(&FakeCall::ReloadOnboarding));

    // 2. Step 1 Cmd/Ctrl+Enter advances once a name is entered; Step 2 shows blocked reason & search.
    let host = FakeOnboardingHost::new();
    let mut h = mount(host);
    assert!(h.click(NAME_KEY));
    h.type_text("Aiden Tester");
    h.settle();
    h.press("mod+Enter");
    h.settle();
    assert_eq!(h.state().ui.index, 1, "Cmd/Ctrl+Enter advances from Step 1 to Step 2");

    assert!(h.by_key(NEXT_BLOCKED_REASON_KEY).is_some(), "Step 2 shows blocked reason when no provider connected");
    assert!(h.by_key("onboarding-choice-chatgpt").is_some());
    assert!(h.by_key("onboarding-choice-anthropic").is_some());
    assert!(h.by_key("onboarding-choice-lmstudio").is_some());
    assert!(h.by_key(PROVIDER_SEARCH_KEY).is_none(), "More providers starts collapsed");

    assert!(h.click(MORE_PROVIDERS_KEY));
    h.settle();
    assert!(h.by_key(PROVIDER_SEARCH_KEY).is_some());
    assert!(h.click(PROVIDER_SEARCH_KEY));
    h.type_text("Custom");
    h.settle();
    assert!(h.by_key("onboarding-choice-custom").is_some(), "search finds Other Custom Provider");
}

/// rust-only (`#1047` F1): built-in provider cards use `onboarding_builtin_provider_setup_label`,
/// place Google Antigravity in the Sign in group, and offer every interactive auth method
/// (API key + OAuth) inline with its distinct method type.
#[test]
fn step_two_builtin_provider_labels_antigravity_and_dual_auth_methods() {
    use aiden_feature_onboarding::fake::FakeCall;
    use aiden_feature_onboarding::provider::onboarding_builtin_provider_setup_label;
    use aiden_feature_onboarding::view::{
        INLINE_AUTH_INPUT_KEY, INLINE_AUTH_SUBMIT_KEY, MORE_PROVIDERS_KEY, PROVIDER_SEARCH_KEY,
    };

    let antigravity = Provider {
        id: "antigravity".to_owned(),
        kind: "acp".to_owned(),
        label: "Google Antigravity".to_owned(),
        models: vec!["gemini-3-pro".to_owned()],
        needs_key: true,
        is_builtin: Some(true),
        auth_methods: Some(aiden_json::json!([
            { "type": "oauth", "label": "Sign in with Google", "canLogin": true }
        ])),
        ..Provider::default()
    };
    let dual = Provider {
        id: "github-copilot".to_owned(),
        kind: "openai".to_owned(),
        label: "GitHub Copilot".to_owned(),
        models: vec!["gpt-4.1".to_owned()],
        needs_key: true,
        is_builtin: Some(true),
        auth_methods: Some(aiden_json::json!([
            { "type": "api_key", "label": "Copilot API key", "canLogin": true },
            { "type": "oauth", "label": "Sign in with GitHub", "canLogin": true }
        ])),
        ..Provider::default()
    };
    let google = Provider {
        id: "google".to_owned(),
        kind: "google".to_owned(),
        label: "Google".to_owned(),
        models: vec!["gemini-2.5-pro".to_owned()],
        needs_key: true,
        has_key: true,
        is_builtin: Some(true),
        auth_methods: Some(aiden_json::json!([
            { "type": "api_key", "label": "Gemini API key", "canLogin": true }
        ])),
        ..Provider::default()
    };

    assert_eq!(onboarding_builtin_provider_setup_label(&antigravity, None, None), "Sign in to connect");
    assert_eq!(onboarding_builtin_provider_setup_label(&dual, None, None), "Add an API key or sign in");
    assert_eq!(
        onboarding_builtin_provider_setup_label(&google, None, Some("transcription_only")),
        "Voice transcription only — review chat access"
    );
    assert_eq!(
        onboarding_builtin_provider_setup_label(&google, Some("gemini-2.5-pro"), Some("models_and_transcription")),
        "Ready to use"
    );

    let mut host = FakeOnboardingHost::new();
    host.ui.index = 1;
    host.gemini_usage_scope = Some("transcription_only".to_owned());
    host.providers = ProvidersState::Ready(vec![antigravity, dual, google]);
    let mut h = mount(host);

    // Antigravity is directly visible in Group 1 (Sign in) without opening More providers.
    assert!(h.by_key("onboarding-choice-antigravity").is_some(), "Antigravity card visible in Sign in");
    assert!(
        h.by_key("onboarding-choice-antigravity")
            .and_then(|n| n.info.label)
            .is_some_and(|l| l.contains("Sign in to connect"))
    );

    // More providers search finds Google even though it is featured, and finds GitHub Copilot.
    assert!(h.click(MORE_PROVIDERS_KEY));
    h.settle();
    assert!(h.click(PROVIDER_SEARCH_KEY));
    h.type_text("google");
    h.settle();
    assert!(h.by_key("onboarding-choice-more-google").is_some(), "search finds featured Google");

    h.update(|s, _| s.ui.provider_search = rune::TextEdit::new("copilot"));
    h.settle();
    assert!(h.by_key("onboarding-choice-more-github-copilot").is_some());
    assert!(
        h.by_key("onboarding-choice-more-github-copilot")
            .and_then(|n| n.info.label)
            .is_some_and(|l| l.contains("Add an API key or sign in"))
    );

    // Expanding GitHub Copilot renders BOTH API-key and OAuth buttons inline and dispatches each.
    h.wheel(SCROLL_KEY, -500.0);
    h.settle();
    assert!(h.click("onboarding-choice-more-github-copilot"));
    h.settle();
    h.wheel(SCROLL_KEY, -500.0);
    h.settle();
    assert!(h.by_key("onboarding-builtin-method-github-copilot-api_key").is_some());
    assert!(h.by_key("onboarding-builtin-method-github-copilot-oauth").is_some());

    // 1. OAuth method dispatches StartBuiltinOAuth with exact method_type "oauth".
    assert!(h.click("onboarding-builtin-method-github-copilot-oauth"));
    h.settle();
    assert!(h.state().calls.contains(&FakeCall::StartBuiltinOAuth {
        provider_id: "github-copilot".to_owned(),
        method_type: "oauth".to_owned(),
    }));
    h.wheel(SCROLL_KEY, -500.0);
    h.settle();
    assert!(h.click("onboarding-inline-auth-cancel"));
    h.settle();

    // 2. API key method opens inline key input and submits SetBuiltinKey.
    h.wheel(SCROLL_KEY, -500.0);
    h.settle();
    assert!(h.click("onboarding-builtin-method-github-copilot-api_key"));
    h.settle();
    h.wheel(SCROLL_KEY, -500.0);
    h.settle();
    assert!(h.by_key(INLINE_AUTH_INPUT_KEY).is_some());
    assert!(h.click(INLINE_AUTH_INPUT_KEY));
    h.type_text("ghu_test_token");
    h.settle();
    h.wheel(SCROLL_KEY, -500.0);
    h.settle();
    assert!(h.click(INLINE_AUTH_SUBMIT_KEY));
    h.settle();
    assert!(h.state().calls.contains(&FakeCall::SetBuiltinKey {
        provider_id: "github-copilot".to_owned(),
        key: "ghu_test_token".to_owned(),
    }));
}

/// rust-only (`#1047` F2/F3/m3/m5): inline Anthropic API key validation, inline Tailscale preset
/// (`custom:onboarding-tailscale`), dynamic blocked reasons, and Linux top-bar window-controls inset.
#[test]
fn step_two_inline_hosted_tailscale_blocked_reasons_and_header_inset() {
    use aiden_feature_onboarding::OnboardingEndpointDiscovery;
    use aiden_feature_onboarding::fake::FakeCall;
    use aiden_feature_onboarding::provider::{
        OnboardingProviderChoice, TAILSCALE_PROVIDER_ID, make_onboarding_provider,
    };
    use aiden_feature_onboarding::view::{
        CHECK_SERVER_BUTTON_KEY, HOSTED_API_KEY_INPUT_KEY, MORE_PROVIDERS_KEY, NEXT_BLOCKED_REASON_KEY,
        SERVER_URL_INPUT_KEY, SKIP_KEY, VALIDATE_KEY_BUTTON_KEY,
    };

    // Tailscale preset helper matches `#1047` `makeOnboardingProvider`.
    let ts_draft =
        make_onboarding_provider(OnboardingProviderChoice::Tailscale, "http://gpu.example.ts.net:11434/v1", &[])
            .expect("tailscale draft");
    assert_eq!(ts_draft.id, TAILSCALE_PROVIDER_ID);
    assert_eq!(ts_draft.label, "Tailscale model");
    assert_eq!(ts_draft.base_url, "http://gpu.example.ts.net:11434/v1");
    assert!(!ts_draft.needs_key);
    assert_eq!(ts_draft.deployment.as_deref(), Some("local"));

    // macOS chrome keeps both ends of the header clear of the traffic lights (window-chrome.ts:43).
    let mut host = FakeOnboardingHost::new();
    host.ui.index = 1;
    host.viewport = (1280.0, 800.0);
    let h = mount(host);
    let skip_rect = h.by_key(SKIP_KEY).expect("Skip provider button").info.rect;
    assert_eq!(skip_rect[0] + skip_rect[2], 1280.0 - 90.0, "{skip_rect:?}");

    // Linux Aiden chrome reserves 120px on the right so Skip provider never sits under window buttons.
    let mut host = FakeOnboardingHost::new();
    host.ui.index = 1;
    host.viewport = (1280.0, 800.0);
    host.window_controls_inset = 120.0;
    let mut h = mount(host);

    let skip_rect = h.by_key(SKIP_KEY).expect("Skip provider button").info.rect;
    assert!(
        skip_rect[0] + skip_rect[2] <= 1280.0 - 120.0,
        "Skip provider ({skip_rect:?}) must clear 120px Linux window controls"
    );
    let panel_rect = h.by_key(PANEL_KEY).expect("onboarding panel").info.rect;
    assert!(panel_rect[3] > 100.0, "content-fitting panel must not collapse to 0px: {panel_rect:?}");

    // Selecting Anthropic shows inline API key input + dynamic blocked reason.
    assert!(h.click("onboarding-choice-anthropic"));
    h.settle();
    assert!(h.by_key(HOSTED_API_KEY_INPUT_KEY).is_some());
    assert_eq!(
        h.by_key(NEXT_BLOCKED_REASON_KEY).and_then(|n| n.info.text),
        Some("Paste an API key to continue.".to_owned())
    );
    assert!(h.click(HOSTED_API_KEY_INPUT_KEY));
    h.type_text("sk-ant-test-key");
    h.settle();
    assert!(h.click(VALIDATE_KEY_BUTTON_KEY));
    h.settle();
    assert!(h.state().calls.contains(&FakeCall::ValidateHostedApiKey {
        provider_id: "anthropic".to_owned(),
        key: "sk-ant-test-key".to_owned(),
    }));
    // Simulated key validation response shows green verified banner.
    h.update(|s, tx| {
        let verified = Provider {
            id: "anthropic".to_owned(),
            kind: "anthropic".to_owned(),
            label: "Anthropic".to_owned(),
            models: vec!["claude-sonnet-4-6".to_owned()],
            needs_key: true,
            has_key: true,
            is_builtin: Some(true),
            ..Provider::default()
        };
        s.add_provider(verified.clone(), "claude-sonnet-4-6");
        let req_id = s.next_request_id - 1;
        machine::on_hosted_key_validated(s, req_id, Ok(verified), tx);
    });
    h.settle();
    assert!(texts(&h).iter().any(|t| t.contains("Key verified — 1 model available.")));

    // Selecting Tailscale expands inline URL + Check server and dispatches CheckEndpoint with Tailscale draft.
    assert!(h.click(MORE_PROVIDERS_KEY));
    h.settle();
    assert!(h.click("onboarding-choice-tailscale"));
    h.settle();
    assert_eq!(
        h.by_key(NEXT_BLOCKED_REASON_KEY).and_then(|n| n.info.text),
        Some("Enter the Tailscale server URL to continue.".to_owned())
    );
    assert!(h.click(SERVER_URL_INPUT_KEY));
    h.type_text("http://gpu.example.ts.net:11434/v1");
    h.settle();
    assert!(h.click(CHECK_SERVER_BUTTON_KEY));
    h.settle();
    assert!(h.state().calls.iter().any(|c| matches!(
        c,
        FakeCall::CheckEndpoint(draft) if draft.id == TAILSCALE_PROVIDER_ID && draft.base_url == "http://gpu.example.ts.net:11434/v1"
    )));
    h.update(|s, tx| {
        let req_id = s.next_request_id - 1;
        machine::on_endpoint_discovered(
            s,
            req_id,
            Ok(OnboardingEndpointDiscovery {
                models: vec!["llama3.3".to_owned(), "qwen2.5".to_owned()],
                ..OnboardingEndpointDiscovery::default()
            }),
            tx,
        );
    });
    h.settle();
    assert!(texts(&h).iter().any(|t| t.contains("Server reachable — 2 models found.")));
}

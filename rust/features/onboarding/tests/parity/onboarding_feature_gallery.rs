//! port-of: renderer/components/onboarding-feature-gallery.test.tsx
//!
//! React looks inside the tile's `aria-hidden` art through the DOM; here the same art is mounted
//! on its own, where its groups and lists are in the accessibility tree, and the gallery is checked
//! for drawing it.

use aiden_core::Platform;
use aiden_feature_onboarding::Look;
use aiden_feature_onboarding::art;
use aiden_feature_onboarding::gallery::{
    DESIGN_ART_DIRECTION_KEY, DESIGN_ART_INSPECTOR_KEY, DESIGN_ART_STATUS_KEY, GalleryFeature, art_key, gallery_view,
    onboarding_features, tile_key, visible_gallery_features,
};
use aiden_feature_onboarding::provider::FeatureCapabilities;
use aiden_rune_test::{Harness, Node};
use rune::{Cx, El, col};
use serde_json::Value;

use crate::texts;

const WIDTH: f32 = 720.0;

struct Tour {
    features: Vec<GalleryFeature>,
    platform: Platform,
}

fn tour(features: Vec<GalleryFeature>, platform: Platform) -> Harness<Tour> {
    fn view(s: &Tour, _: &mut Cx<Tour>) -> El {
        gallery_view(&s.features, s.platform, WIDTH, &Look::fallback(false))
    }
    let mut h = Harness::mount(Tour { features, platform }, view, (WIDTH, 6_000.0), false);
    h.settle();
    h
}

fn host(os: &str) -> FeatureCapabilities {
    FeatureCapabilities::from_host_capabilities(&aiden_profile::host_platform_capabilities(os, "x64"))
}

const HOSTS: [(&str, Platform); 3] =
    [("darwin", Platform::MacOs), ("linux", Platform::Linux), ("win32", Platform::Other)];

fn tile(h: &Harness<Tour>, id: &str) -> Option<Node> {
    h.by_key(&tile_key(id))
}

fn name(node: &Node) -> String {
    node.name().unwrap_or_default().to_owned()
}

/// The words drawn inside the element keyed `key`.
fn words_in<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
    let segment = format!("/{key}/");
    h.elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| format!("/{k}/").contains(&segment)) || inside(h, key, e.rect))
        .filter_map(|e| e.text)
        .collect()
}

fn inside<S: 'static>(h: &Harness<S>, key: &str, rect: [f32; 4]) -> bool {
    h.by_key(key).is_some_and(|outer| {
        let [x, y, w, height] = outer.info.rect;
        rect[0] >= x - 0.5 && rect[1] >= y - 0.5 && rect[0] <= x + w && rect[1] <= y + height
    })
}

/// One piece of art on its own, at the width of a standard tile.
fn drawing(view: fn(&(), &mut Cx<()>) -> El) -> Harness<()> {
    let mut h = Harness::mount((), view, (236.0, 400.0), false);
    h.settle();
    h
}

fn stand(art: El) -> El {
    col().w(236.0).h(400.0).child(art)
}

/// The accessibility node with `role` and `name`, searched under `root`.
fn find(root: &Value, role: &str, name: &str) -> Option<Value> {
    let is = |field: &str, wanted: &str| root.get(field).and_then(Value::as_str) == Some(wanted);
    if is("role", role) && (is("name", name) || is("label", name)) {
        return Some(root.clone());
    }
    root.get("children").and_then(Value::as_array)?.iter().find_map(|child| find(child, role, name))
}

fn part(root: &Value, role: &str, name: &str) -> Value {
    find(root, role, name).unwrap_or_else(|| panic!("no {role} {name:?} in {root:#}"))
}

/// Everything a node and its children say.
fn says(root: &Value) -> Vec<String> {
    let mut out: Vec<String> = ["name", "label", "text", "value"]
        .into_iter()
        .filter_map(|field| root.get(field).and_then(Value::as_str).map(str::to_owned))
        .collect();
    for child in root.get("children").and_then(Value::as_array).into_iter().flatten() {
        out.extend(says(child));
    }
    out
}

fn has(root: &Value, words: &str) -> bool {
    says(root).iter().any(|said| said == words)
}

fn items(root: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    for child in root.get("children").and_then(Value::as_array).into_iter().flatten() {
        if child.get("role").and_then(Value::as_str).is_some_and(|role| role == "list-item") {
            out.push(child.clone());
        } else {
            out.extend(items(child));
        }
    }
    out
}

/// The art is a drawing: nothing in it is pressable or focusable, it has no picture element, and it
/// holds still (React lets only the shared `oa-anim-*` classes move, so Reduce Motion stills it).
fn is_a_still_drawing<S: 'static>(h: &mut Harness<S>, art: &str) {
    for e in h.elements() {
        if e.key.as_deref().is_some_and(|k| k.contains(art)) {
            assert!(e.role != "button" && e.role != "image" && !e.focusable, "{art}: {:?}", e.key);
        }
    }
    assert!(!h.rt.frame(1.0 / 60.0), "{art} asks for no more frames");
}

/// ts: Mac and Linux tours show a Calendar watch example while unsupported Bots hosts withhold the tile
#[test]
fn mac_and_linux_tours_show_a_calendar_watch_example() {
    for (os, platform) in HOSTS {
        let caps = host(os);
        let h = tour(visible_gallery_features(&caps), platform);
        let shown = tile(&h, "botWatches");
        assert_eq!(shown.is_some(), caps.bots, "{os}");
        if let Some(shown) = shown {
            assert_eq!(shown.info.role, "article");
            assert!(
                name(&shown).starts_with("Connected-app watches. Watch upcoming Calendar events on Mac or Linux"),
                "{os}"
            );
            let drawn = words_in(&h, &tile_key("botWatches"));
            assert!(drawn.iter().any(|w| w == "Calendar · Team events"), "{drawn:?}");
            assert!(drawn.iter().any(|w| w == "Next 2 hours"), "{drawn:?}");
            assert!(drawn.iter().any(|w| w.contains("Calendar events on Mac or Linux, or a Mail mailbox on Mac")));
        }
    }
    let linux_without_bots = FeatureCapabilities { bots: false, ..host("linux") };
    assert!(!visible_gallery_features(&linux_without_bots).iter().any(|f| f.id == "botWatches"));
}

/// ts: the Bots tile introduces the first Bot's set-up chat and still explains bounded plan approval
#[test]
fn the_bots_tile_introduces_the_first_bots_set_up_chat() {
    let h = tour(onboarding_features(), Platform::MacOs);
    let bots = tile(&h, "bots").expect("the Bots tile");
    let drawn = words_in(&h, &tile_key("bots"));
    assert!(drawn.iter().any(|w| w == "Your first Bot asks what you need and sets itself up. Bots remember, ask each other for help, start chats in the workspaces you allow, run routines, hand steps back to you, and shrink into floating bubbles. Approve a whole plan in Aiden Agent or on your phone, follow its checklist, or stop it. Approval covers only listed actions within the Bot's access and limits, for this run and up to 60 minutes."));
    assert!(name(&bots).contains("Approve a whole plan in Aiden Agent or on your phone"));
    assert!(bots.info.focusable, "the tile remains reachable by keyboard");
    assert!(drawn.iter().any(|w| w == "COS replied"), "{drawn:?}");
}

/// ts: the Bots illustration is the first Bot's chat: it asks, the person answers, it sets itself up, and it can float as a bubble
#[test]
fn the_bots_illustration_is_the_first_bots_chat() {
    let mut h = drawing(|(), _| stand(art::bots_art(&Look::fallback(false))));
    let root = h.a11y();
    assert!(has(&root, "Chief"));
    let chat = part(&root, "group", "Chief's first chat");
    let ask = part(&chat, "group", "Chief asks what it should help with");
    assert!(has(&ask, "What should I help with?"));
    assert_eq!(items(&part(&ask, "list", "Replies to tap")).len(), 2);
    part(&chat, "group", "Your answer");
    assert!(has(&part(&chat, "group", "Chief set itself up"), "Instructions updated · Undo"));
    assert!(has(&root, "Every Sunday at 9:00 AM"));
    assert!(has(&root, "COS replied"));
    // The chat can shrink into a floating head, which shows how many replies are unread.
    assert!(has(&part(&root, "group", "Chief in a bubble"), "2"));
    is_a_still_drawing(&mut h, "onboarding-art");
}

/// ts: the Helpers tile shows the helper list beside one helper's own chat: its task, its steps and its reply
#[test]
fn the_helpers_tile_shows_the_helper_list_beside_one_helpers_chat() {
    let h = tour(onboarding_features(), Platform::MacOs);
    let helpers = tile(&h, "subagents").expect("the Helpers tile");
    let label = name(&helpers);
    assert!(label.starts_with("Helpers. ") && label.contains("Each helper has its own chat"), "{label}");
    let drawn = words_in(&h, &tile_key("subagents"));
    assert!(drawn.iter().any(|w| w == "Running"), "the helper list is drawn beside the chat: {drawn:?}");

    let mut h = drawing(|(), _| stand(art::subagents_art(&Look::fallback(false))));
    let chat = part(&h.a11y(), "group", "Implementer's chat");
    assert!(has(&chat, "Implementer"), "the chat names the helper it belongs to");
    part(&chat, "group", "Task");
    assert_eq!(items(&part(&chat, "list", "Steps")).len(), 2);
    part(&chat, "group", "Reply");
    is_a_still_drawing(&mut h, "onboarding-art");
}

/// ts: a feature tile scrolled out of the gallery is marked off-screen so its looping art holds still
#[test]
fn art_off_screen_holds_still() {
    // React pauses the loops of tiles that left the viewport. This art never loops, in view or
    // out of it, so the whole tour asks for no frame once it is drawn.
    let mut h = tour(onboarding_features(), Platform::MacOs);
    for feature in onboarding_features() {
        assert!(h.by_key(&art_key(feature.id)).is_some(), "{} draws its art", feature.id);
    }
    assert!(!h.rt.frame(1.0 / 60.0), "a full gallery holds still");
    h.set_viewport((WIDTH, 300.0), 1.0);
    h.settle();
    let last = tile(&h, "themes").expect("the last tile");
    assert!(last.info.rect[1] > 300.0, "the last tile is below the view");
    assert!(!h.rt.frame(1.0 / 60.0), "a gallery with tiles out of view holds still");
}

/// ts: the Design Mode tile shows live route frames and inspector art, adapts when live apps are off or unsupported, and leaves the tour when design mode is off
#[test]
fn the_design_mode_tile_shows_live_route_frames_and_adapts() {
    for (os, platform) in &HOSTS[..2] {
        let caps = FeatureCapabilities { design_mode: Some(true), design_live: Some(true), ..host(os) };
        let h = tour(visible_gallery_features(&caps), *platform);
        let label = name(&tile(&h, "designMode").expect("design mode is part of the tour"));
        assert!(label.starts_with("Design Mode. Turn a chat into a design canvas"), "{label}");
        for promise in [
            "routes and component cards live (localhost only, after approval)",
            "inspect real values and tokens",
            "compare directions, and adopt one",
        ] {
            assert!(label.contains(promise), "{os}: {promise}");
        }
        assert!(words_in(&h, DESIGN_ART_STATUS_KEY).iter().any(|w| w == "Vite · :5173"));
        let drawn = words_in(&h, &art_key("designMode"));
        assert!(drawn.iter().any(|w| w == "/pricing"), "{drawn:?}");
        assert!(drawn.iter().any(|w| w == "/pricing-v2"), "{drawn:?}");
        assert!(h.by_key(DESIGN_ART_DIRECTION_KEY).is_some());
        let inspector = words_in(&h, DESIGN_ART_INSPECTOR_KEY);
        assert!(inspector.iter().any(|w| w == "PlanCard"), "{inspector:?}");
        assert!(inspector.iter().any(|w| w == "Ask Aiden"), "{inspector:?}");
        assert!(!drawn.iter().any(|w| w == "hero.html" || w == "1 comment"), "the first version's art is gone");
    }

    // AIDEN_DESIGN_MODE=0 hides the tile entirely.
    let off = FeatureCapabilities { design_mode: Some(false), design_live: Some(false), ..host("linux") };
    assert!(!visible_gallery_features(&off).iter().any(|f| f.id == "designMode"));

    // AIDEN_DESIGN_LIVE=0, or a platform without live apps, keeps the tile with non-live copy.
    for caps in [
        FeatureCapabilities { design_mode: Some(true), design_live: Some(false), ..host("linux") },
        FeatureCapabilities { design_mode: Some(true), design_live: Some(true), ..host("win32") },
    ] {
        let features = visible_gallery_features(&caps);
        let design = features.iter().find(|f| f.id == "designMode").expect("the tile stays");
        let description = design.description_for(caps.platform);
        assert!(description.contains("notes, shapes, flows, images, and static files"), "{description}");
        assert!(!description.contains("routes live") && !description.contains("localhost only"), "{description}");
    }
}

/// ts: Mac and Linux tours introduce Apps using Aiden with its local-only switch and access levels; other hosts leave it out
#[test]
fn mac_and_linux_tours_introduce_apps_using_aiden() {
    for (os, platform) in HOSTS {
        let caps = host(os);
        let h = tour(visible_gallery_features(&caps), platform);
        let shown = tile(&h, "otherApps");
        assert_eq!(shown.is_some(), caps.mcp_server == Some(true), "{os}");
        let Some(shown) = shown else { continue };
        let label = name(&shown);
        assert!(label.starts_with("Apps using Aiden. "), "{label}");
        assert!(label.ends_with("Settings → Connections → Apps using Aiden; nothing listens until you do."), "{label}");
        let mac = platform == Platform::MacOs;
        assert!(label.contains(if mac { "on this Mac" } else { "on this computer" }), "{label}");
        let drawn = words_in(&h, &art_key("otherApps"));
        for words in
            ["Let apps use Aiden", if mac { "This Mac only" } else { "This computer only" }, "Supervised", "Read only"]
        {
            assert!(drawn.iter().any(|w| w == words), "{os}: {words} in {drawn:?}");
        }
    }
    let without = FeatureCapabilities { mcp_server: Some(false), ..host("darwin") };
    assert!(!visible_gallery_features(&without).iter().any(|f| f.id == "otherApps"));
}

/// ts: the Browser & Annotations tile introduces React/DOM element grabbing with code-drawn art
#[test]
fn the_browser_tile_introduces_element_grabbing() {
    let mut h = tour(onboarding_features(), Platform::MacOs);
    let browser = tile(&h, "browser").expect("browser tile renders");
    assert!(name(&browser).contains("grab React or DOM components directly into the composer"));
    let drawn = words_in(&h, &art_key("browser"));
    assert!(drawn.iter().any(|w| w == "<PricingCard />"), "a grabbed component chip: {drawn:?}");
    is_a_still_drawing(&mut h, &art_key("browser"));
}

/// ts: the Scheduled Automations tile shows a task's result posted in its chat and the chat's check-back
#[test]
fn the_scheduled_automations_tile_shows_a_result_in_its_chat() {
    let h = tour(onboarding_features(), Platform::MacOs);
    let schedules = tile(&h, "schedules").expect("the schedules tile");
    assert!(
        name(&schedules)
            .contains("A task made in a chat posts each result there, and Aiden can check back in a chat later.")
    );

    let mut h = drawing(|(), _| stand(art::scheduled_automations_art(&Look::fallback(false))));
    let root = h.a11y();
    let chat = part(&root, "group", "A scheduled task's run in the chat it was made in");
    let card = part(&chat, "group", "Scheduled task card");
    assert!(has(&card, "Scheduled task"));
    assert!(has(&card, "Every day at 9:00 AM"));
    let chips = items(&part(&root, "list", "Chat chips"));
    assert_eq!(chips.len(), 2);
    assert!(has(&chips[0], "Checking back at 3:10 PM"));
    assert!(has(&chips[1], "next 9:00 AM"));
    is_a_still_drawing(&mut h, "onboarding-art");
}

/// ts: the Keep Going Until Done tile shows a round's card in the chat and the goal bar over the composer
#[test]
fn the_keep_going_tile_shows_a_round_and_the_goal_bar() {
    let h = tour(onboarding_features(), Platform::MacOs);
    let goal = tile(&h, "keepGoing").expect("keep-going goals are part of the tour");
    let label = name(&goal);
    assert!(label.starts_with("Keep Going Until Done. Give a chat a goal with /goal"), "{label}");
    assert!(label.ends_with("only your Start begins one."), "{label}");
    assert!(goal.info.focusable, "the tile is reachable by keyboard");

    let mut h = drawing(|(), _| stand(art::keep_going_art(&Look::fallback(false))));
    let root = h.a11y();
    let chat = part(&root, "group", "A chat working toward its goal");
    assert!(has(&part(&chat, "group", "Round card"), "Keep going · round 3 of 50"));
    let bar = part(&root, "group", "Goal bar");
    assert!(has(&bar, "Working · round 3 of 50"));
    assert!(has(&bar, "Pause"));
    is_a_still_drawing(&mut h, "onboarding-art");
}

/// ts: Mac and Linux tours show a chat's started chats working, waiting for you and done; other hosts leave the tile out
#[test]
fn mac_and_linux_tours_show_a_chats_started_chats() {
    for (os, platform) in HOSTS {
        let h = tour(visible_gallery_features(&host(os)), platform);
        let shown = tile(&h, "chatsRunChats");
        assert_eq!(shown.is_some(), os != "win32", "{os}");
        if let Some(shown) = shown {
            let label = name(&shown);
            assert!(label.starts_with("Chats that run chats. "), "{label}");
            assert!(
                label
                    .ends_with("Their approvals still come to you, and Stop all ends the ones you haven't taken over."),
                "{label}"
            );
        }
    }

    let mut h = drawing(|(), _| stand(art::chats_that_run_chats_art(&Look::fallback(false))));
    let root = h.a11y();
    assert!(has(&root, "3 chats working"));
    let rows = items(&part(&root, "list", "Started chats"));
    assert_eq!(rows.len(), 3);
    for (row, state) in rows.iter().zip(["Working", "Needs you", "Done"]) {
        assert!(has(row, state), "{state}");
    }
    is_a_still_drawing(&mut h, "onboarding-art");
}

/// ts: the Floating Quick Chat tile is code-drawn, platform-aware, and uses only oa-anim-* classes
#[test]
fn the_floating_quick_chat_tile_is_platform_aware() {
    for (platform, hotkey) in [(Platform::MacOs, "⌘⇧Space"), (Platform::Linux, "Ctrl+Shift+Space")] {
        let mut h = tour(onboarding_features(), platform);
        let quick = tile(&h, "quickChat").expect("the Floating Quick Chat tile");
        assert!(name(&quick).starts_with("Floating Quick Chat."));
        let drawn = words_in(&h, &art_key("quickChat"));
        for words in ["Temporary", "Attach…", hotkey] {
            assert!(drawn.iter().any(|w| w == words), "{words} in {drawn:?}");
        }
        is_a_still_drawing(&mut h, &art_key("quickChat"));
    }
    assert!(texts(&tour(onboarding_features(), Platform::MacOs)).iter().any(|w| w == "⌘⇧Space"));
}

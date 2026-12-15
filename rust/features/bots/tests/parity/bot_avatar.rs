//! port-of: renderer/components/bot-avatar.test.tsx

use aiden_feature_bots::Look;
use aiden_feature_bots::bot_avatar::{
    AvatarFaceModel, AvatarGlanceMarker, AvatarPhotoMarker, BotAvatarMarker, BotAvatarProps, BotAvatarSize,
    PhotoLoading, SpriteEyeMarker, SpriteMarker, SpritePropMarker, bot_avatar, bot_avatar_face_px,
};
use aiden_feature_bots::sprite::{
    BOT_SPRITE_SMALL_GLINT_HEX, BotAvatar, BotAvatarActivityInput, BotAvatarActivityState, BotAvatarColor,
    BotAvatarShape, BotAvatarState, bot_avatar_state_is_working, bot_sprite_is_small, bot_sprite_tones,
};
use aiden_rune_test::Harness;
use rune::{Cx, El, Picked, col};

const AVATAR: BotAvatar = BotAvatar::new(BotAvatarShape::Drop, BotAvatarColor::Peach);

fn view(props: &BotAvatarProps, _cx: &mut Cx<BotAvatarProps>) -> El {
    let look = Look::fallback(false);
    col().items_start().child(bot_avatar(props, &look.p))
}

fn picked<S: 'static>(h: &Harness<S>, key: &str) -> Picked {
    let suffix = format!("/{key}");
    let node = h
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&suffix)))
        .unwrap_or_else(|| panic!("element {key} not found"));
    let [x, y, w, hh] = node.rect;
    let (cx, cy) = (x + w / 2.0, y + hh / 2.0);
    h.rt.element_at(cx, cy).expect("a hit at the element centre")
}

fn marker<S: 'static>(h: &Harness<S>) -> BotAvatarMarker {
    picked(h, "bot-avatar").data::<BotAvatarMarker>().cloned().expect("bot-avatar marker")
}

fn sprite_marker<S: 'static>(h: &Harness<S>) -> SpriteMarker {
    picked(h, "bot-sprite").data::<SpriteMarker>().copied().expect("bot-sprite marker")
}

fn contract_small_glint() -> String {
    let path = aiden_rune_test::repo_root().join("protocol/aiden-remote/v1/fixtures/contract.json");
    let text = std::fs::read_to_string(path).expect("contract.json");
    let value: serde_json::Value = serde_json::from_str(&text).expect("contract json");
    value["botAvatarSprite"]["smallGlintHex"].as_str().expect("smallGlintHex").to_owned()
}

/// `[data-sprite-prop]` values rendered in the sprite.
fn sprite_props<S: 'static>(h: &Harness<S>) -> Vec<&'static str> {
    let mut props = Vec::new();
    for element in h.elements() {
        if let Some(key) = element.key.as_deref()
            && key.starts_with("sprite-prop-")
            && let Some(prop) = picked(h, key).data::<SpritePropMarker>().copied()
        {
            props.push(prop.0);
        }
    }
    props.sort();
    props.dedup();
    props
}

/// ts: a thinking Bot is live and shows its thought dots
#[test]
fn a_thinking_bot_is_live_and_shows_its_thought_dots() {
    let props = BotAvatarProps::new(AVATAR.clone(), "Chief").state(BotAvatarState::Thinking);
    let h = Harness::mount(props, view, (200.0, 200.0), false);
    let avatar = marker(&h);
    assert_eq!(avatar.state, BotAvatarState::Thinking);
    assert!(avatar.live);
    assert!(avatar.working);
    assert_eq!(sprite_marker(&h).state, BotAvatarState::Thinking);
    let model = AvatarFaceModel::new(AVATAR.clone(), false, BotAvatarState::Thinking);
    assert_eq!(model.props.think_dots.len(), 3);
    assert!(picked(&h, "sprite-prop-think").data::<SpritePropMarker>().is_some());
    assert!(h.by_key("sprite-prop-plug").is_none());
}

/// ts: each working state carries its own prop and the resting faces carry none
#[test]
fn each_working_state_carries_its_own_prop_and_the_resting_faces_carry_none() {
    let props_for = |state: BotAvatarState| {
        let props = BotAvatarProps::new(AVATAR.clone(), "Chief").state(state);
        let h = Harness::mount(props, view, (200.0, 200.0), false);
        sprite_props(&h)
    };
    assert_eq!(props_for(BotAvatarState::Tool), vec!["plug"]);
    assert_eq!(props_for(BotAvatarState::Editing), vec!["cursor"]);
    assert_eq!(props_for(BotAvatarState::Writing), Vec::<&str>::new());
    assert_eq!(props_for(BotAvatarState::Idle), Vec::<&str>::new());
    assert_eq!(props_for(BotAvatarState::Done), Vec::<&str>::new());
}

/// ts: an avatar with no state is a static idle sprite
#[test]
fn an_avatar_with_no_state_is_a_static_idle_sprite() {
    let h = Harness::mount(BotAvatarProps::new(AVATAR.clone(), "Chief"), view, (200.0, 200.0), false);
    let avatar = marker(&h);
    assert_eq!(avatar.state, BotAvatarState::Idle);
    assert!(!avatar.live);
    assert!(!avatar.working);
}

/// ts: small tiles draw the small cut without highlight cells; large tiles keep them
#[test]
fn small_tiles_draw_the_small_cut_without_highlight_cells_large_tiles_keep_them() {
    let tones = bot_sprite_tones(BotAvatarColor::Peach);
    let light = tones.light.to_uppercase();
    let small = Harness::mount(
        BotAvatarProps::new(AVATAR.clone(), "Chief").size(BotAvatarSize::Small),
        view,
        (200.0, 200.0),
        false,
    );
    let small_sprite = sprite_marker(&small);
    assert!(small_sprite.small);
    let small_model = AvatarFaceModel::new(AVATAR.clone(), small_sprite.small, BotAvatarState::Idle);
    assert!(!small_model.body_fills().iter().any(|fill| fill.to_uppercase() == light));
    let large = Harness::mount(
        BotAvatarProps::new(AVATAR.clone(), "Chief").size(BotAvatarSize::Large),
        view,
        (200.0, 200.0),
        false,
    );
    let large_sprite = sprite_marker(&large);
    assert!(!large_sprite.small);
    let large_model = AvatarFaceModel::new(AVATAR.clone(), large_sprite.small, BotAvatarState::Idle);
    assert!(large_model.body_fills().iter().any(|fill| fill.to_uppercase() == light));
}

/// ts: the small cut reaches up to a 24 px face and stops above it
#[test]
fn the_small_cut_reaches_up_to_a_24_px_face_and_stops_above_it() {
    let cut = |size: BotAvatarSize| bot_sprite_is_small(bot_avatar_face_px(size));
    assert!(cut(BotAvatarSize::Small));
    assert!(cut(BotAvatarSize::Medium));
    assert!(!cut(BotAvatarSize::Large));
    assert!(!cut(BotAvatarSize::Hero));
}

/// ts: hero size uses the 64 px squircle tile and full-cut sprite
#[test]
fn hero_size_uses_the_64_px_squircle_tile_and_full_cut_sprite() {
    let h = Harness::mount(
        BotAvatarProps::new(AVATAR.clone(), "Chief").size(BotAvatarSize::Hero),
        view,
        (200.0, 200.0),
        false,
    );
    let root = h.by_key("bot-avatar").expect("bot avatar root");
    assert_eq!(BotAvatarSize::Hero.tile_px(), 64.0);
    assert_eq!(root.info.rect[2], 64.0);
    assert_eq!(root.info.rect[3], 64.0);
    assert_eq!(
        root.info.radius,
        aiden_ui::shape::squircle_radius(aiden_theme::generated::RADII.button),
        "the hero tile draws the squircle-control corner"
    );
    assert!(!sprite_marker(&h).small);
}

/// ts: small-cut open eyes are deep with the contract's white glint at each eye's top-left
#[test]
fn small_cut_open_eyes_are_deep_with_the_contracts_white_glint_at_each_eyes_top_left() {
    let white = contract_small_glint().to_uppercase();
    assert_eq!(white, BOT_SPRITE_SMALL_GLINT_HEX.to_uppercase());
    let deep = bot_sprite_tones(BotAvatarColor::Peach).deep.to_uppercase();
    for state in [
        BotAvatarState::Idle,
        BotAvatarState::Thinking,
        BotAvatarState::Reading,
        BotAvatarState::Tool,
        BotAvatarState::Writing,
        BotAvatarState::Editing,
        BotAvatarState::Waiting,
    ] {
        let props = BotAvatarProps::new(AVATAR.clone(), "Chief").size(BotAvatarSize::Small).state(state);
        let h = Harness::mount(props, view, (200.0, 200.0), false);
        let model = AvatarFaceModel::new(AVATAR.clone(), true, state);
        let eyes = model.eyes();
        assert_eq!(eyes.len(), 2, "{}", state.as_str());
        assert!(eyes.iter().all(|eye| eye.eye_fill.to_uppercase() == deep), "{}", state.as_str());
        assert!(eyes.iter().all(|glint| glint.glint_fill.to_uppercase() == white), "{}", state.as_str());
        for (index, eye) in eyes.iter().enumerate() {
            assert_eq!(eye.glint.x, eye.eye.x, "{} glint x", state.as_str());
            assert_eq!(eye.glint.y, eye.eye.y, "{} glint y", state.as_str());
            let side = eye.eye.width.min(eye.eye.height) * 0.42;
            assert!((eye.glint.width - side).abs() < 1e-9 && (eye.glint.height - side).abs() < 1e-9);
            assert!(model.has_open_eyes());
            // The glint closes with the lid: rendered glints live inside the lid group.
            let glint_node = h.by_key(&format!("sprite-glint-{index}")).expect("rendered glint");
            assert!(glint_node.info.path.contains("sprite-lid"), "{} glint rides the lid", state.as_str());
            let eye_node = h.by_key(&format!("sprite-eye-{index}")).expect("rendered eye");
            assert_eq!(eye_node.info.label, None);
            let data = picked(&h, &format!("sprite-eye-{index}")).data::<SpriteEyeMarker>().copied();
            assert_eq!(data.map(|d| d.fill), Some(eye.eye_fill));
        }
        // A glint rides the lid in the rendered tree.
        assert!(h.by_key("sprite-lid").is_some());
    }
}

/// ts: happy and wince marks at the small cut are deep, with no white glint
#[test]
fn happy_and_wince_marks_at_the_small_cut_are_deep_with_no_white_glint() {
    let deep = bot_sprite_tones(BotAvatarColor::Peach).deep.to_uppercase();
    let white = contract_small_glint().to_uppercase();
    let done = AvatarFaceModel::new(AVATAR.clone(), true, BotAvatarState::Done);
    assert!(!done.face.happy.is_empty());
    assert!(!done.has_open_eyes());
    assert!(done.eyes().is_empty());
    assert!(done.paints().iter().all(|paint| paint != &white));
    assert_eq!(done.tones.deep.to_uppercase(), deep);
    let error = AvatarFaceModel::new(AVATAR.clone(), true, BotAvatarState::Error);
    assert!(!error.face.wince.is_empty());
    assert!(error.eyes().is_empty());
    assert!(error.paints().iter().all(|paint| paint != &white));
    assert_eq!(error.tones.deep.to_uppercase(), deep);
}

/// ts: full-size open eyes keep the deep tone and the light glint
#[test]
fn full_size_open_eyes_keep_the_deep_tone_and_the_light_glint() {
    let tones = bot_sprite_tones(BotAvatarColor::Peach);
    let model = AvatarFaceModel::new(AVATAR.clone(), false, BotAvatarState::Thinking);
    let eyes = model.eyes();
    assert!(eyes.iter().all(|eye| eye.eye_fill.to_uppercase() == tones.deep.to_uppercase()));
    assert!(eyes.iter().all(|eye| eye.glint_fill.to_uppercase() == tones.light.to_uppercase()));
    assert!(!eyes.is_empty());
}

/// ts: a profile photo replaces the sprite, and a working Bot's photo gets the glance badge
#[test]
fn a_profile_photo_replaces_the_sprite_and_a_working_bots_photo_gets_the_glance_badge() {
    let props = BotAvatarProps::new(AVATAR.clone(), "Chief")
        .bot_id("bot-1")
        .photo_loading(PhotoLoading::Immediate)
        .photo("data:image/png;base64,AAAA", None)
        .state(BotAvatarState::Thinking);
    let h = Harness::mount(props, view, (200.0, 200.0), false);
    let marker = marker(&h);
    assert!(marker.working);
    assert!(h.by_key("avatar-photo").is_some());
    assert!(picked(&h, "avatar-photo").data::<AvatarPhotoMarker>().is_some());
    assert!(h.by_key("bot-sprite").is_none());
    assert!(h.by_key("avatar-glance").is_some());
    assert!(picked(&h, "avatar-glance").data::<AvatarGlanceMarker>().is_some());
}

/// ts: a card answered while no turn runs settles quietly, with no done moment
#[test]
fn a_card_answered_while_no_turn_runs_settles_quietly_with_no_done_moment() {
    let mut state = BotAvatarActivityState::new(
        BotAvatarActivityInput { session: Some("idle"), awaiting_person: true, ..Default::default() },
        0,
    );
    assert_eq!(state.current(), BotAvatarState::Waiting);
    state.update(BotAvatarActivityInput { session: Some("idle"), awaiting_person: false, ..Default::default() }, 100);
    assert_eq!(state.current(), BotAvatarState::Idle);
}

/// ts: a card answered mid-turn still ends with done once the turn finishes
#[test]
fn a_card_answered_mid_turn_still_ends_with_done_once_the_turn_finishes() {
    let mut state = BotAvatarActivityState::new(
        BotAvatarActivityInput {
            session: Some("running"),
            phase: Some("command"),
            awaiting_person: true,
            ..Default::default()
        },
        0,
    );
    assert_eq!(state.current(), BotAvatarState::Waiting);
    state
        .update(BotAvatarActivityInput { session: Some("running"), phase: Some("command"), ..Default::default() }, 100);
    state.advance_to(350);
    assert_eq!(state.current(), BotAvatarState::Tool);
    state.update(BotAvatarActivityInput { session: Some("idle"), ..Default::default() }, 400);
    assert_eq!(state.current(), BotAvatarState::Done);
    state.advance_to(1900);
    assert_eq!(state.current(), BotAvatarState::Idle);
}

/// ts: a stopped turn settles quietly, and the next turn still ends with done
#[test]
fn a_stopped_turn_settles_quietly_and_the_next_turn_still_ends_with_done() {
    let mut state = BotAvatarActivityState::new(
        BotAvatarActivityInput { session: Some("running"), phase: Some("stopping"), ..Default::default() },
        0,
    );
    assert_eq!(state.current(), BotAvatarState::Thinking);
    state.update(BotAvatarActivityInput { session: Some("running"), phase: None, ..Default::default() }, 10);
    assert_eq!(state.current(), BotAvatarState::Thinking);
    state.update(BotAvatarActivityInput { session: Some("idle"), phase: None, ..Default::default() }, 20);
    assert_eq!(state.current(), BotAvatarState::Idle);
    // A later turn the row knows only as running: its end is a normal one.
    state.update(BotAvatarActivityInput { session: Some("running"), phase: None, ..Default::default() }, 30);
    state.advance_to(280);
    assert_eq!(state.current(), BotAvatarState::Thinking);
    state.update(BotAvatarActivityInput { session: Some("idle"), phase: None, ..Default::default() }, 300);
    assert_eq!(state.current(), BotAvatarState::Done);
    state.advance_to(1800);
    assert_eq!(state.current(), BotAvatarState::Idle);
    assert!(bot_avatar_state_is_working(BotAvatarState::Thinking));
}

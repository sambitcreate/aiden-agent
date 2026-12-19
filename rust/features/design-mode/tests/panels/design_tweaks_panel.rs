//! port-of: renderer/design/design-tweaks-panel.test.tsx

use aiden_design_core::schema::{DESIGN_FIRST_PAGE_ID, DesignAuthor, DesignFrame, DesignFrameKind};
use aiden_design_core::tweaks::{DesignTweakControl, DesignTweakValues, parse_design_tweak_controls};
use aiden_feature_design_mode::panels::tweaks_panel::{
    DESIGN_TWEAK_V1, DesignTweaksHooks, DesignTweaksState, TWEAKS_FLOAT_FOLD_KEY, TWEAKS_FLOAT_KEY,
    TWEAKS_MAKE_DEFAULT_KEY, TWEAKS_RESET_KEY, TWEAKS_SAVE_VERSION_KEY, TweakPictureCanvasView, TweaksPreferences,
    design_tweaks_editor_view, design_tweaks_float_view, folder_toggle_key, number_entry_key, pad_axis_entry_key,
    pad_slider_key, text_control_key, version_chip_key, version_picture_key,
};
use aiden_rune_test::Harness;
use pretty_assertions::assert_eq;
use rune::{Cx, El, col};

use super::{key_help, key_states, pal, typo};

fn sample_controls() -> Vec<DesignTweakControl> {
    let raw = serde_json::json!({
        "controls": [
            { "id": "accent", "label": "Accent", "type": "color", "default": "#2f6fed", "var": "--accent", "group": "Colour" },
            { "id": "radius", "label": "Corners", "type": "number", "min": 0, "max": 24, "step": 2, "unit": "px", "default": 8, "var": "--radius", "group": "Shape" },
            {
                "id": "shadow",
                "label": "Shadow",
                "type": "pad",
                "group": "Shape",
                "x": { "label": "Distance", "var": "--shadow-y", "min": 0, "max": 32, "step": 1, "unit": "px", "default": 8 },
                "y": { "label": "Blur", "var": "--shadow-blur", "min": 0, "max": 64, "step": 2, "unit": "px", "default": 24 }
            },
            { "id": "headline", "label": "Headline", "type": "text", "default": "Plan less", "attr": "data-headline" },
            { "id": "replay", "label": "Replay animation", "type": "action" }
        ]
    });
    let Ok(val) = aiden_json::parse(&raw.to_string()) else {
        panic!("valid sample controls json");
    };
    parse_design_tweak_controls(&val)
}

fn page_frame(id: &str) -> DesignFrame {
    let mut f = DesignFrame::new(id, DesignFrameKind::File, "Picker", DESIGN_FIRST_PAGE_ID);
    f.path = Some("design/picker.html".to_owned());
    f.w = 390.0;
    f.h = 800.0;
    f.created_by = DesignAuthor::Aiden;
    f
}

struct TweaksHost {
    tweaks: DesignTweaksState,
    float_mode: bool,
    actions: Vec<String>,
    sends: Vec<String>,
    make_default: u32,
    show_all: u32,
    capture_calls: u32,
}

impl TweaksHost {
    fn editor(frame: DesignFrame, prefs: TweaksPreferences) -> Self {
        Self {
            tweaks: DesignTweaksState::new(frame, sample_controls(), prefs),
            float_mode: false,
            actions: Vec::new(),
            sends: Vec::new(),
            make_default: 0,
            show_all: 0,
            capture_calls: 0,
        }
    }

    fn float(frame: DesignFrame, html: Option<&str>, prefs: TweaksPreferences) -> Self {
        Self {
            tweaks: DesignTweaksState::from_source(frame, html, prefs),
            float_mode: true,
            actions: Vec::new(),
            sends: Vec::new(),
            make_default: 0,
            show_all: 0,
            capture_calls: 0,
        }
    }
}

struct SingleFrameView {
    frame: DesignFrame,
    file_version: u64,
}

impl TweakPictureCanvasView for SingleFrameView {
    fn frame_now(&self, frame_id: &str) -> Option<DesignFrame> {
        (frame_id == self.frame.id).then(|| self.frame.clone())
    }

    fn file_version(&self, _frame: &DesignFrame) -> u64 {
        self.file_version
    }
}

fn view(host: &TweaksHost, _cx: &mut Cx<TweaksHost>) -> El {
    let p = pal();
    let t = typo();
    let hooks = DesignTweaksHooks {
        state: |h: &TweaksHost| &h.tweaks,
        state_mut: |h: &mut TweaksHost| &mut h.tweaks,
        on_action: |h: &mut TweaksHost, _fid, cid| {
            h.actions.push(cid);
            true
        },
        on_send: |h: &mut TweaksHost, _fid, note| {
            h.sends.push(note);
            true
        },
        on_make_default: |h: &mut TweaksHost, _fid| h.make_default += 1,
        on_show_all: |h: &mut TweaksHost, _fid| h.show_all += 1,
        on_change: |_| {},
    };
    let inner = if host.float_mode {
        design_tweaks_float_view(host, hooks, &super::motion(), &p, &t)
    } else {
        design_tweaks_editor_view(host, hooks, &super::motion(), &p, &t)
    };
    col().w_full().h_full().fill(p.background).child(inner)
}

fn advance_pictures(h: &mut Harness<TweaksHost>, ms: u64) {
    h.update(|s, _| {
        let canvas = SingleFrameView { frame: s.tweaks.frame.clone(), file_version: s.tweaks.file_version };
        let requests = s.tweaks.pictures.borrow_mut().tick(ms, &canvas);
        for req in requests {
            s.capture_calls += 1;
            s.tweaks.pictures.borrow_mut().complete_capture(
                req.ticket,
                Some("data:image/png;base64,AAAA".to_owned()),
                &canvas,
            );
        }
    });
}

/// ts: a typed value sets a number between the slider's steps but never past its ends
#[test]
fn typed_value_sets_number_between_steps_clamped_to_ends() {
    let mut h = Harness::mount(
        TweaksHost::editor(page_frame("page"), TweaksPreferences::default()),
        view,
        (400.0, 1200.0),
        false,
    );
    let key = number_entry_key("radius");
    assert!(h.by_role("textbox", "Corners value").is_some());

    h.update(|s, _| s.tweaks.drafts.entry(key.clone()).or_default().text = "13".to_owned());
    h.focus(&key);
    h.press("Enter");
    assert_eq!(h.state().tweaks.tweaks().and_then(|m| m.get("--radius")).map(String::as_str), Some("13px"));

    h.update(|s, _| {
        s.tweaks.drafts.entry(key.clone()).or_default().text = "99".to_owned();
        s.tweaks.commit_number_entry("radius");
    });
    assert_eq!(h.state().tweaks.tweaks().and_then(|m| m.get("--radius")).map(String::as_str), Some("24px"));
    assert_eq!(h.state().tweaks.drafts.get(&key).map(|e| e.text.as_str()), Some("24"));

    // Words that aren't a number put the value back.
    h.update(|s, _| {
        s.tweaks.drafts.entry(key.clone()).or_default().text = "big".to_owned();
        s.tweaks.commit_number_entry("radius");
    });
    assert_eq!(h.state().tweaks.drafts.get(&key).map(|e| e.text.as_str()), Some("24"));
}

/// ts: the pad moves one axis with left and right and the other with up and down, in steps
#[test]
fn pad_moves_axes_with_arrow_keys_and_typed_axis_inputs() {
    let mut h = Harness::mount(
        TweaksHost::editor(page_frame("page"), TweaksPreferences::default()),
        view,
        (400.0, 1200.0),
        false,
    );
    let pad_key = pad_slider_key("shadow");
    assert!(h.by_role("slider", "Shadow").is_some());

    h.focus(&pad_key);
    h.press("ArrowRight");
    assert_eq!(h.state().tweaks.tweaks().and_then(|m| m.get("--shadow-y")).map(String::as_str), Some("9px"));
    assert_eq!(h.state().tweaks.tweaks().map(|m| m.len()), Some(1));

    h.press("shift+ArrowDown");
    assert_eq!(h.state().tweaks.tweaks().and_then(|m| m.get("--shadow-y")).map(String::as_str), Some("9px"));
    assert_eq!(h.state().tweaks.tweaks().and_then(|m| m.get("--shadow-blur")).map(String::as_str), Some("44px"));
    assert_eq!(key_help(&h, &pad_key).as_deref(), Some("Distance 9px, Blur 44px"));

    // Each axis can be typed too: setting Blur back to default 24 clears --shadow-blur.
    let blur_key = pad_axis_entry_key("shadow", "y");
    assert!(h.by_role("textbox", "Shadow Blur value").is_some());
    h.update(|s, _| s.tweaks.drafts.entry(blur_key.clone()).or_default().text = "24".to_owned());
    h.focus(&blur_key);
    h.press("Enter");
    assert_eq!(h.state().tweaks.tweaks().and_then(|m| m.get("--shadow-y")).map(String::as_str), Some("9px"));
    assert_eq!(h.state().tweaks.tweaks().and_then(|m| m.get("--shadow-blur")), None);
}

/// ts: words typed into a text control reach the page made safe for it
#[test]
fn words_typed_into_text_control_are_cleaned() {
    let mut h = Harness::mount(
        TweaksHost::editor(page_frame("page"), TweaksPreferences::default()),
        view,
        (400.0, 1200.0),
        false,
    );
    let key = text_control_key("headline");
    assert!(h.by_role("textbox", "Headline").is_some());
    h.update(|s, _| s.tweaks.drafts.entry(key.clone()).or_default().text = "Say \"hi\"; <b>now</b>".to_owned());
    h.focus(&key);
    h.press("Enter");
    assert_eq!(
        h.state().tweaks.tweaks().and_then(|m| m.get("data-headline")).map(String::as_str),
        Some("Say “hi” bnow/b")
    );
}

/// ts: a folder folds away, and stays folded the next time the page's controls are shown
#[test]
fn folder_folds_away_and_stays_folded_on_remount() {
    let mut h = Harness::mount(
        TweaksHost::editor(page_frame("page"), TweaksPreferences::default()),
        view,
        (400.0, 1200.0),
        false,
    );
    let shape_key = folder_toggle_key("Shape");
    let colour_key = folder_toggle_key("Colour");
    assert!(key_states(&h, &shape_key).contains(&"expanded".to_owned()));

    let shape = h.by_role("button", "Shape").expect("Shape folder");
    h.click_node(&shape);
    assert!(!key_states(&h, &shape_key).contains(&"expanded".to_owned()));
    assert!(h.by_role("slider", "Corners").is_none());
    assert!(h.by_role("textbox", "Headline").is_some(), "controls outside folder stay");

    let saved_prefs = h.state().tweaks.prefs.clone();
    drop(h);

    let h2 = Harness::mount(TweaksHost::editor(page_frame("page"), saved_prefs), view, (400.0, 1200.0), false);
    assert!(!key_states(&h2, &shape_key).contains(&"expanded".to_owned()));
    assert!(key_states(&h2, &colour_key).contains(&"expanded".to_owned()));
}

/// ts: a page's button is pressed through the page
#[test]
fn action_button_is_pressed_through_page_without_changing_tweaks() {
    let mut h = Harness::mount(
        TweaksHost::editor(page_frame("page"), TweaksPreferences::default()),
        view,
        (400.0, 1200.0),
        false,
    );
    let btn = h.by_role("button", "Replay animation").expect("Replay animation");
    h.click_node(&btn);
    assert_eq!(h.state().actions, vec!["replay"]);
    assert!(h.state().tweaks.tweaks().is_none());
}

/// ts: versions: the current look is saved once, V1 goes back to the file, and a version can be deleted
#[test]
fn versions_save_once_switch_to_v1_and_delete() {
    let mut frame = page_frame("page");
    let mut initial_tweaks = DesignTweakValues::new();
    initial_tweaks.insert("--accent".to_owned(), "#ff0055".to_owned());
    frame.tweaks = Some(initial_tweaks);

    let mut h = Harness::mount(TweaksHost::editor(frame, TweaksPreferences::default()), view, (400.0, 1200.0), false);
    let save = h.by_role("button", "Save version").expect("Save version");
    h.click_node(&save);
    let versions = h.state().tweaks.frame.tweak_versions.as_ref().expect("saved versions");
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].name, "V2");
    assert_eq!(versions[0].tweaks.as_ref().and_then(|m| m.get("--accent")).map(String::as_str), Some("#ff0055"));
    let v2_id = versions[0].id.clone();

    advance_pictures(&mut h, 0);
    assert_eq!(h.state().capture_calls, 1);

    // That look is already saved, so Save version is disabled and V2 is pressed.
    assert!(key_states(&h, TWEAKS_SAVE_VERSION_KEY).contains(&"disabled".to_owned()));
    assert!(key_states(&h, &version_chip_key(&v2_id)).contains(&"checked".to_owned()));

    let v1 = h.by_role("button", "V1").expect("V1");
    h.click_node(&v1);
    assert!(h.state().tweaks.tweaks().is_none());
    assert!(key_states(&h, &version_chip_key(DESIGN_TWEAK_V1)).contains(&"checked".to_owned()));
    assert!(!key_states(&h, &version_chip_key(&v2_id)).contains(&"checked".to_owned()));

    let v2 = h.by_role("button", "V2").expect("V2");
    h.click_node(&v2);
    assert_eq!(h.state().tweaks.tweaks().and_then(|m| m.get("--accent")).map(String::as_str), Some("#ff0055"));

    let show_all = h.by_role("button", "Show all").expect("Show all");
    h.click_node(&show_all);
    assert_eq!(h.state().show_all, 1);

    let del = h.by_role("button", "Delete V2").expect("Delete V2");
    h.click_node(&del);
    assert!(h.state().tweaks.frame.tweak_versions.is_none());
    assert!(h.by_role("button", "Show all").is_none());
}

/// ts: Send to Aiden hands over every value and marks the changed ones; Make default and Reset need a change
#[test]
fn send_to_aiden_marks_changed_values_and_make_default_reset_need_change() {
    let mut h = Harness::mount(
        TweaksHost::editor(page_frame("page"), TweaksPreferences::default()),
        view,
        (400.0, 1200.0),
        false,
    );
    assert!(key_states(&h, TWEAKS_MAKE_DEFAULT_KEY).contains(&"disabled".to_owned()));
    assert!(key_states(&h, TWEAKS_RESET_KEY).contains(&"disabled".to_owned()));

    let key = number_entry_key("radius");
    h.update(|s, _| s.tweaks.drafts.entry(key.clone()).or_default().text = "16".to_owned());
    h.focus(&key);
    h.press("Enter");

    let send = h.by_role("button", "Send to Aiden").expect("Send to Aiden");
    h.click_node(&send);
    assert_eq!(h.state().sends.len(), 1);
    let note = &h.state().sends[0];
    assert!(note.contains("Shape / Corners: 16px (changed)"), "got {note}");
    assert!(note.lines().any(|l| l.ends_with("Colour / Accent: #2f6fed")), "got {note}");
    assert!(!note.contains("Replay animation"), "got {note}");

    let make_default = h.by_role("button", "Make default").expect("Make default");
    h.click_node(&make_default);
    assert_eq!(h.state().make_default, 1);

    let reset = h.by_role("button", "Reset tweaks").expect("Reset tweaks");
    h.click_node(&reset);
    assert!(h.state().tweaks.tweaks().is_none());
}

/// ts: Shuffle changes values inside each control's limits and leaves words alone
#[test]
fn shuffle_changes_values_within_limits_and_leaves_words_alone() {
    let mut frame = page_frame("page");
    let mut initial = DesignTweakValues::new();
    initial.insert("data-headline".to_owned(), "Kept".to_owned());
    frame.tweaks = Some(initial);

    let mut h = Harness::mount(TweaksHost::editor(frame, TweaksPreferences::default()), view, (400.0, 1200.0), false);
    let shuffle = h.by_role("button", "Shuffle").expect("Shuffle");
    h.click_node(&shuffle);
    let shuffled = h.state().tweaks.tweaks().expect("shuffled map");
    assert_eq!(shuffled.get("data-headline").map(String::as_str), Some("Kept"));
    if let Some(radius_str) = shuffled.get("--radius") {
        let radius: f64 = radius_str.trim_end_matches("px").parse().expect("radius px");
        assert!((0.0..=24.0).contains(&radius) && (radius % 2.0).abs() < f64::EPSILON, "radius={radius}");
    }
}

/// ts: the floating panel shows a page's controls, folds to its title and stays folded
#[test]
fn floating_panel_shows_controls_folds_to_title_and_stays_folded() {
    let html = r#"<script type="application/aiden-tweaks">{"controls":[{"id":"promo","label":"Promo banner","type":"switch","default":true,"attr":"data-promo"}]}</script>"#;
    let mut h = Harness::mount(
        TweaksHost::float(page_frame("page"), Some(html), TweaksPreferences::default()),
        view,
        (400.0, 800.0),
        false,
    );
    assert!(h.by_key(TWEAKS_FLOAT_FOLD_KEY).is_some());
    assert!(h.by_role("switch", "Promo banner").is_some());
    assert!(h.by_role("switch", "Dark").is_some());
    assert!(key_states(&h, TWEAKS_FLOAT_FOLD_KEY).contains(&"expanded".to_owned()));

    assert!(h.click(TWEAKS_FLOAT_FOLD_KEY));
    assert!(!key_states(&h, TWEAKS_FLOAT_FOLD_KEY).contains(&"expanded".to_owned()));
    let saved_prefs = h.state().tweaks.prefs.clone();
    drop(h);

    let h2 =
        Harness::mount(TweaksHost::float(page_frame("page"), Some(html), saved_prefs), view, (400.0, 800.0), false);
    assert!(!key_states(&h2, TWEAKS_FLOAT_FOLD_KEY).contains(&"expanded".to_owned()));
}

/// ts: the floating panel stays away from a page without controls
#[test]
fn floating_panel_stays_away_from_page_without_controls() {
    let h = Harness::mount(
        TweaksHost::float(
            page_frame("page"),
            Some("<html><body>No tweaks</body></html>"),
            TweaksPreferences::default(),
        ),
        view,
        (400.0, 800.0),
        false,
    );
    assert!(h.by_key(TWEAKS_FLOAT_KEY).is_none());
    assert!(h.by_role("region", "Tweaks").is_none());
}

/// ts: a version's picture is kept only if the page still shows that version when it is taken
#[test]
fn version_picture_kept_only_if_page_still_shows_that_version() {
    let mut frame = page_frame("pictured");
    let mut initial = DesignTweakValues::new();
    initial.insert("--accent".to_owned(), "#ff0055".to_owned());
    frame.tweaks = Some(initial);

    let mut h = Harness::mount(TweaksHost::editor(frame, TweaksPreferences::default()), view, (400.0, 1200.0), false);
    let save = h.by_role("button", "Save version").expect("Save version");
    h.click_node(&save);
    advance_pictures(&mut h, 0);
    assert_eq!(h.state().capture_calls, 1);

    // V1, then straight away another value: by the time a picture could be taken the page shows neither.
    let v1 = h.by_role("button", "V1").expect("V1");
    h.click_node(&v1);
    let key = number_entry_key("radius");
    h.update(|s, _| s.tweaks.drafts.entry(key.clone()).or_default().text = "16".to_owned());
    h.focus(&key);
    h.press("Enter");
    advance_pictures(&mut h, 600);
    assert_eq!(h.state().capture_calls, 1);
    assert!(h.by_key(&version_picture_key(DESIGN_TWEAK_V1)).is_none(), "V1 has no picture of another look");

    // Shown and left alone, V1 gets its own picture.
    let v1 = h.by_role("button", "V1").expect("V1");
    h.click_node(&v1);
    advance_pictures(&mut h, 450);
    assert_eq!(h.state().capture_calls, 2);
    assert!(h.by_key(&version_picture_key(DESIGN_TWEAK_V1)).is_some());
}

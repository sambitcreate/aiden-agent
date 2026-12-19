//! port-of: renderer/design/design-element-chips.test.tsx

use std::collections::HashSet;

use aiden_design_core::element_chips::{
    AdoptChipDirection, AdoptChipOriginal, ChipErrorOrigin, ChipFrameKind, DesignAdoptChip, DesignChip,
    DesignComponentsChip, DesignDirectionsChip, DesignDraftChip, DesignDriftChip, DesignElementChip, DesignErrorChip,
    DesignHandoffChip, DesignTextEditChip, DesignTokenChip, DriftDirection, HandoffReadyState,
};
use aiden_design_core::ready_for_dev::ReadyForDevStaleReason;
use aiden_design_core::schema::DesignColorScheme;
use aiden_design_core::text_edit::DesignTextChange;
use aiden_feature_design_mode::panels::element_chips::{
    DesignElementChipsHooks, DesignElementChipsState, ELEMENT_CHIPS_LIST_KEY, ELEMENT_CHIPS_STATUS_KEY, chip_kind_name,
    chip_surface_tone, chip_tooltip, design_element_chips_view, element_chip_item_key, element_chip_remove_key,
};
use aiden_rune_test::Harness;
use aiden_ui::pal::Tone;
use pretty_assertions::assert_eq;
use rune::{Cx, El, Tx, col};

use super::{pal, subtree_by_role, subtree_texts, typo};

const CHAT: &str = "chips-row-chat";

fn elem_chip(id: &str, component: &str, route: &str) -> DesignElementChip {
    DesignElementChip {
        id: id.to_owned(),
        frame_id: "app-1".to_owned(),
        frame_title: "Pricing".to_owned(),
        frame_kind: ChipFrameKind::App,
        route: Some(route.to_owned()),
        component_file: None,
        export_name: None,
        file: None,
        viewport: None,
        design_width: None,
        look: DesignColorScheme::Light,
        component: Some(component.to_owned()),
        owners: vec![],
        source: None,
        selector: format!("#{id}"),
        tag: "section".to_owned(),
        text: String::new(),
    }
}

fn base_drift(id: &str, direction: DriftDirection) -> DesignDriftChip {
    DesignDriftChip {
        id: id.to_owned(),
        app_root: "web".to_owned(),
        direction,
        token: "colors.primary".to_owned(),
        design_value: "#1a1c1e".to_owned(),
        css_var: "--color-primary".to_owned(),
        live_value: "#1b1c1e".to_owned(),
        design_md_path: "web/DESIGN.md".to_owned(),
    }
}

fn directions_chip(id: &str, app_root: &str) -> DesignDirectionsChip {
    DesignDirectionsChip {
        id: id.to_owned(),
        app_root: app_root.to_owned(),
        frame_id: "o".to_owned(),
        route: "/pricing".to_owned(),
        title: "Pricing".to_owned(),
    }
}

fn adopt_chip(id: &str, original_id: &str) -> DesignAdoptChip {
    DesignAdoptChip {
        id: id.to_owned(),
        app_root: "web".to_owned(),
        original: AdoptChipOriginal { frame_id: original_id.to_owned(), route: "/pricing".to_owned() },
        direction: AdoptChipDirection { frame_id: format!("{original_id}-v2"), route: "/pricing-v2".to_owned(), n: 2 },
        reason: "layout".to_owned(),
    }
}

struct ChipsHost {
    chips: DesignElementChipsState,
    composer_focused: u32,
}

impl ChipsHost {
    fn new() -> Self {
        Self { chips: DesignElementChipsState::new(CHAT), composer_focused: 0 }
    }

    fn add(&self, chip: DesignChip) {
        self.chips.store.add(CHAT, "ws", chip, None, None);
    }

    fn seed(&mut self) {
        self.add(DesignChip::Element(elem_chip("a", "PriceCard", "/pricing")));
        self.add(DesignChip::Element(elem_chip("b", "Hero", "/")));
        self.add(DesignChip::Element(elem_chip("c", "Footer", "/")));
    }
}

fn view(host: &ChipsHost, _cx: &mut Cx<ChipsHost>) -> El {
    let p = pal();
    let t = typo();
    col().w_full().h_full().fill(p.background).child(design_element_chips_view(
        host,
        DesignElementChipsHooks {
            state: |h: &ChipsHost| &h.chips,
            state_mut: |h: &mut ChipsHost| &mut h.chips,
            on_focus_composer: |h: &mut ChipsHost, _tx: &mut Tx| {
                h.composer_focused += 1;
            },
        },
        &p,
        &t,
    ))
}

fn mount_chips(host: ChipsHost) -> Harness<ChipsHost> {
    Harness::mount(host, view, (1000.0, 200.0), false)
}

fn status_text(h: &Harness<ChipsHost>) -> String {
    h.by_key(ELEMENT_CHIPS_STATUS_KEY).and_then(|n| n.info.text).unwrap_or_default()
}

/// ts: each chip is a list item with a labelled remove button
#[test]
fn each_chip_is_list_item_with_labelled_remove_button() {
    let mut host = ChipsHost::new();
    host.seed();
    let h = mount_chips(host);
    assert!(h.by_role("list", "Design elements for Aiden").is_some());
    let items = subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "listitem");
    assert_eq!(items.len(), 3);
    let first_text = subtree_texts(&h, &element_chip_item_key("a")).join(" ");
    assert!(first_text.contains("PriceCard on /pricing"));
    assert!(h.by_role("button", "Remove PriceCard on /pricing").is_some());
}

/// ts: no chips, no list
#[test]
fn no_chips_no_list() {
    let h = mount_chips(ChipsHost::new());
    assert!(h.by_role("list", "Design elements for Aiden").is_none());
}

/// ts: Backspace on a focused chip removes it and focus moves to the next chip or the composer
#[test]
fn backspace_removes_chip_and_moves_focus_to_next_or_composer() {
    let mut host = ChipsHost::new();
    host.seed();
    let mut h = mount_chips(host);

    h.focus(&element_chip_remove_key("a"));
    h.press("Backspace");
    assert!(h.by_role("button", "Remove PriceCard on /pricing").is_none());
    assert_eq!(h.focused().as_deref(), Some(element_chip_remove_key("b").as_str()));
    assert_eq!(h.focused_node().and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("Remove Hero on /"));

    h.focus(&element_chip_remove_key("c"));
    h.press("Delete");
    assert_eq!(h.focused_node().and_then(|n| n.name().map(str::to_owned)).as_deref(), Some("Remove Hero on /"));

    let only = h.by_role("button", "Remove Hero on /").expect("Hero remove");
    h.click_node(&only);
    assert!(h.by_role("list", "Design elements for Aiden").is_none());
    assert_eq!(h.state().composer_focused, 1, "with no chip left, focus goes back to composer");
}

/// ts: removing announces politely
#[test]
fn removing_announces_politely() {
    let mut host = ChipsHost::new();
    host.seed();
    let mut h = mount_chips(host);
    let btn = h.by_role("button", "Remove Hero on /").expect("Hero remove");
    h.click_node(&btn);
    assert_eq!(status_text(&h), "Removed Hero on /");
}

/// ts: a chip added elsewhere shows up in the row
#[test]
fn chip_added_elsewhere_shows_up_in_row() {
    let mut h = mount_chips(ChipsHost::new());
    h.update(|s, _| {
        s.chips.store.add(CHAT, "ws", DesignChip::Element(elem_chip("late", "Nav", "/docs")), None, None);
    });
    assert!(h.by_role("button", "Remove Nav on /docs").is_some());
}

/// ts: two chips with the same name are numbered (S286), tell apart by their tooltip's selector, and each removal is announced
#[test]
fn two_chips_with_same_name_are_numbered_and_announced() {
    let host = ChipsHost::new();
    let mut c1 = elem_chip("a", "PriceCard", "/pricing");
    c1.selector = "main > section:nth-of-type(1)".to_owned();
    c1.source = Some("web/src/PriceCard.tsx:12".to_owned());
    let mut c2 = elem_chip("b", "PriceCard", "/pricing");
    c2.selector = "main > section:nth-of-type(2)".to_owned();
    host.add(DesignChip::Element(c1.clone()));
    host.add(DesignChip::Element(c2.clone()));

    let mut h = mount_chips(host);
    let chips = h.state().chips.store.peek(CHAT).map(|p| p.chips).unwrap_or_default();
    let labels = aiden_design_core::element_chips::design_chip_labels(&chips);
    assert_eq!(
        chip_tooltip(&labels[0], &chips[0]),
        "PriceCard on /pricing (1 of 2) · main > section:nth-of-type(1) · web/src/PriceCard.tsx:12"
    );
    assert_eq!(chip_tooltip(&labels[1], &chips[1]), "PriceCard on /pricing (2 of 2) · main > section:nth-of-type(2)");

    let b1 = h.by_role("button", "Remove PriceCard on /pricing (1 of 2)").expect("remove 1");
    h.click_node(&b1);
    assert_eq!(status_text(&h), "Removed PriceCard on /pricing (1 of 2)");

    let b2 = h.by_role("button", "Remove PriceCard on /pricing").expect("remove remaining");
    h.click_node(&b2);
    assert_eq!(status_text(&h), "Removed PriceCard on /pricing");
}

/// ts: an error chip is a list item labelled Error on /pricing with its message in the tooltip and a labelled remove button
#[test]
fn error_chip_labelled_with_message_tooltip_and_remove_button() {
    let error = DesignErrorChip {
        id: "x1".to_owned(),
        origin: ChipErrorOrigin::Page,
        app_root: "web".to_owned(),
        frame_id: Some("app-1".to_owned()),
        frame_title: Some("Pricing".to_owned()),
        route: Some("/pricing".to_owned()),
        component_file: None,
        export_name: None,
        viewport: None,
        look: Some(DesignColorScheme::Light),
        message: "Cannot read properties of undefined".to_owned(),
        source: Some("web/src/Pricing.tsx:12".to_owned()),
        more: None,
        logs: None,
    };
    let host = ChipsHost::new();
    let chip = DesignChip::Error(error);
    host.add(chip.clone());
    let h = mount_chips(host);
    assert!(subtree_texts(&h, &element_chip_item_key("x1")).iter().any(|t| t == "Error on /pricing"));
    let tip = chip_tooltip("Error on /pricing", &chip);
    assert!(tip.contains("Cannot read properties of undefined"));
    assert!(tip.contains("web/src/Pricing.tsx:12"));
    assert!(h.by_role("button", "Remove Error on /pricing").is_some());
}

/// ts: a text-edit chip is labelled Text on /pricing
#[test]
fn text_edit_chip_labelled_text_on_pricing() {
    let edit = DesignTextEditChip {
        element: elem_chip("t1", "PriceCard", "/pricing"),
        changes: Some(vec![DesignTextChange { before: "Pro".to_owned(), after: "Team".to_owned() }]),
        after: None,
    };
    let host = ChipsHost::new();
    let chip = DesignChip::TextEdit(edit);
    host.add(chip.clone());
    let h = mount_chips(host);
    assert!(subtree_texts(&h, &element_chip_item_key("t1")).iter().any(|t| t == "Text on /pricing"));
    assert!(chip_tooltip("Text on /pricing", &chip).contains("Pro → Team"));
    assert!(h.by_role("button", "Remove Text on /pricing").is_some());
}

/// ts: a drift chip's label and tooltip name the token and the direction
#[test]
fn drift_chip_label_and_tooltip_name_token_and_direction() {
    let drift = base_drift("d1", DriftDirection::DesignMd);
    let host = ChipsHost::new();
    let chip = DesignChip::Drift(drift);
    host.add(chip.clone());
    let h = mount_chips(host);
    assert!(subtree_texts(&h, &element_chip_item_key("d1")).iter().any(|t| t == "Update DESIGN.md: colors.primary"));
    let tip = chip_tooltip("Update DESIGN.md: colors.primary", &chip);
    assert!(tip.contains("Change colors.primary to #1b1c1e"));
    assert!(tip.contains("DESIGN.md #1a1c1e, the app #1b1c1e"));
    assert!(h.by_role("button", "Remove Update DESIGN.md: colors.primary").is_some());
}

/// ts: a token chip's label and tooltip name the token; a draft chip's name the app
#[test]
fn token_and_draft_chips_labels_and_tooltips() {
    let token = DesignChip::Token(DesignTokenChip {
        id: "t1".to_owned(),
        app_root: "web".to_owned(),
        token: "components.button-primary.backgroundColor".to_owned(),
        value: "#1A1C1E".to_owned(),
        design_md_path: "web/DESIGN.md".to_owned(),
    });
    let draft = DesignChip::Draft(DesignDraftChip {
        id: "r1".to_owned(),
        app_root: "docs".to_owned(),
        target: "docs/DESIGN.md".to_owned(),
    });
    let host = ChipsHost::new();
    host.add(token.clone());
    host.add(draft.clone());
    let h = mount_chips(host);

    assert!(
        subtree_texts(&h, &element_chip_item_key("t1"))
            .iter()
            .any(|t| t == "Change components.button-primary.backgroundColor")
    );
    let ttip = chip_tooltip("Change components.button-primary.backgroundColor", &token);
    assert!(ttip.contains("components.button-primary.backgroundColor"));
    assert!(ttip.contains("#1A1C1E"));
    assert!(ttip.contains("web/DESIGN.md"));
    assert!(h.by_role("button", "Remove Change components.button-primary.backgroundColor").is_some());

    assert!(subtree_texts(&h, &element_chip_item_key("r1")).iter().any(|t| t == "Draft DESIGN.md for docs"));
    assert!(chip_tooltip("Draft DESIGN.md for docs", &draft).contains("docs/DESIGN.md"));
    assert!(h.by_role("button", "Remove Draft DESIGN.md for docs").is_some());
}

/// ts: 5b with S286: one token changed in two apps gives two chips whose names and tooltips tell them apart
#[test]
fn one_token_in_two_apps_tells_them_apart() {
    let web = DesignChip::Token(DesignTokenChip {
        id: "t1".to_owned(),
        app_root: "web".to_owned(),
        token: "colors.primary".to_owned(),
        value: "#1A1C1E".to_owned(),
        design_md_path: "web/DESIGN.md".to_owned(),
    });
    let docs = DesignChip::Token(DesignTokenChip {
        id: "t2".to_owned(),
        app_root: "docs".to_owned(),
        token: "colors.primary".to_owned(),
        value: "#222222".to_owned(),
        design_md_path: "docs/DESIGN.md".to_owned(),
    });
    let host = ChipsHost::new();
    host.add(web.clone());
    host.add(docs.clone());
    let h = mount_chips(host);
    let removes: Vec<String> = subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "button")
        .into_iter()
        .map(|b| b.name().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(removes.len(), 2);
    assert_ne!(removes[0], removes[1], "no two Remove buttons read alike");
    let peeked = h.state().chips.store.peek(CHAT).map(|p| p.chips).unwrap_or_default();
    let labels = aiden_design_core::element_chips::design_chip_labels(&peeked);
    assert!(chip_tooltip(&labels[0], &web).contains("web/DESIGN.md"));
    assert!(chip_tooltip(&labels[1], &docs).contains("docs/DESIGN.md"));
}

/// ts: a hostile token name is shown as its words, never as markup
#[test]
fn hostile_token_name_shown_as_words_never_markup() {
    let token = DesignChip::Token(DesignTokenChip {
        id: "t1".to_owned(),
        app_root: "web".to_owned(),
        token: "colors.<img src=x onerror=alert(1)>".to_owned(),
        value: "#1A1C1E".to_owned(),
        design_md_path: "web/DESIGN.md".to_owned(),
    });
    let host = ChipsHost::new();
    host.add(token);
    let h = mount_chips(host);
    assert!(subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "img").is_empty());
    assert!(
        subtree_texts(&h, ELEMENT_CHIPS_LIST_KEY).iter().any(|t| t == "Change colors.<img src=x onerror=alert(1)>")
    );
}

/// ts: 5a (S283): split drift chips of one token name their live value, in the label and the Remove button, and say it when removed
#[test]
fn split_drift_chips_name_live_value_and_announce_on_remove() {
    let d1 = base_drift("d1", DriftDirection::Code);
    let mut d2 = base_drift("d2", DriftDirection::Code);
    d2.live_value = "#222222".to_owned();
    let host = ChipsHost::new();
    host.add(DesignChip::Drift(d1));
    host.add(DesignChip::Drift(d2));
    let mut h = mount_chips(host);

    let removes: Vec<String> = subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "button")
        .into_iter()
        .map(|b| b.name().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        removes,
        vec!["Remove Update code: colors.primary · app #1b1c1e", "Remove Update code: colors.primary · app #222222",]
    );
    assert!(subtree_texts(&h, ELEMENT_CHIPS_LIST_KEY).iter().any(|t| t == "Update code: colors.primary · app #222222"));
    let b2 = h.by_role("button", "Remove Update code: colors.primary · app #222222").expect("b2");
    h.click_node(&b2);
    assert_eq!(status_text(&h), "Removed Update code: colors.primary · app #222222");
    assert!(h.by_role("button", "Remove Update code: colors.primary").is_some());
}

/// ts: 5a (S284): drift chips split only by DESIGN.md value or app root have their own labels and Remove names
#[test]
fn drift_chips_split_by_design_value_or_app_root_have_unique_labels() {
    let d1 = base_drift("d1", DriftDirection::Code);
    let mut d2 = base_drift("d2", DriftDirection::Code);
    d2.design_value = "#000000".to_owned();
    let mut d3 = base_drift("d3", DriftDirection::Code);
    d3.token = "spacing.md".to_owned();
    d3.design_value = "16px".to_owned();
    d3.css_var = "--spacing-md".to_owned();
    d3.live_value = "18px".to_owned();
    let mut d4 = d3.clone();
    d4.id = "d4".to_owned();
    d4.app_root = "docs".to_owned();

    let host = ChipsHost::new();
    for d in [d1, d2, d3, d4] {
        host.add(DesignChip::Drift(d));
    }
    let h = mount_chips(host);
    let removes: Vec<String> = subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "button")
        .into_iter()
        .map(|b| b.name().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        removes,
        vec![
            "Remove Update code: colors.primary · DESIGN.md #1a1c1e",
            "Remove Update code: colors.primary · DESIGN.md #000000",
            "Remove Update code: spacing.md · in web",
            "Remove Update code: spacing.md · in docs",
        ]
    );
}

/// ts: 5a (S285): drift chips whose values share 70 characters show where they differ, and chips that still read alike are numbered
#[test]
fn drift_chips_sharing_70_chars_show_diff_and_still_alike_are_numbered() {
    let stack = "\"Inter Display Variable\", ui-sans-serif, system-ui, -apple-system, Bli";
    assert_eq!(stack.len(), 70);
    let mut d1 = base_drift("d1", DriftDirection::Code);
    d1.token = "typography.body.fontFamily".to_owned();
    d1.design_value = format!("{stack}nkMacSystemFont, Arial");
    d1.css_var = "--font-body".to_owned();
    d1.live_value = "Georgia, serif".to_owned();
    let mut d2 = d1.clone();
    d2.id = "d2".to_owned();
    d2.design_value = format!("{stack}nkMacSystemFont, Helvetica");

    let d3 = base_drift("d3", DriftDirection::Code);
    let mut d4 = base_drift("d4", DriftDirection::Code);
    d4.live_value = "#1b1c1e\u{200b}".to_owned();

    let host = ChipsHost::new();
    for d in [d1, d2, d3, d4] {
        host.add(DesignChip::Drift(d));
    }
    let h = mount_chips(host);
    let removes: Vec<String> = subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "button")
        .into_iter()
        .map(|b| b.name().unwrap_or_default().to_owned())
        .collect();
    let unique: HashSet<&str> = removes.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), 4, "{removes:?}");
    assert!(removes[0].contains("Arial"));
    assert!(removes[1].contains("Helvetica"));
    assert_eq!(
        &removes[2..],
        &["Remove Update code: colors.primary (1 of 2)", "Remove Update code: colors.primary (2 of 2)"]
    );
}

/// ts: the composer row names an Explore directions chip and removes it with its button
#[test]
fn explore_directions_chip_named_and_removed() {
    let host = ChipsHost::new();
    let dir = DesignChip::Directions(directions_chip("x1", "web"));
    host.add(dir.clone());
    let mut h = mount_chips(host);

    assert!(subtree_texts(&h, &element_chip_item_key("x1")).iter().any(|t| t == "Explore directions: /pricing"));
    assert_eq!(chip_tooltip("Explore directions: /pricing", &dir), "Explore directions: /pricing · Pricing · web");

    let btn = h.by_role("button", "Remove Explore directions: /pricing").expect("remove dir");
    h.click_node(&btn);
    assert!(h.by_role("list", "Design elements for Aiden").is_none());
    assert_eq!(status_text(&h), "Removed Explore directions: /pricing");
    assert_eq!(h.state().composer_focused, 1);
}

/// ts: an adopt chip is named by its direction and original
#[test]
fn adopt_chip_named_by_direction_and_original() {
    let host = ChipsHost::new();
    host.add(DesignChip::Adopt(adopt_chip("a1", "o")));
    let h = mount_chips(host);
    assert!(h.by_role("button", "Remove Adopt v2 of /pricing").is_some());
}

/// ts: directions chips of two apps' /pricing, and adopt chips of two /pricing originals, each get a Remove name of their own
#[test]
fn directions_and_adopt_chips_each_get_unique_remove_name() {
    let host = ChipsHost::new();
    host.add(DesignChip::Directions(directions_chip("x1", "web")));
    host.add(DesignChip::Directions(directions_chip("x2", "docs")));
    host.add(DesignChip::Adopt(adopt_chip("a1", "o")));
    host.add(DesignChip::Adopt(adopt_chip("a2", "o-on-page-2")));
    let h = mount_chips(host);
    let removes: Vec<String> = subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "button")
        .into_iter()
        .map(|b| b.name().unwrap_or_default().to_owned())
        .collect();
    let unique: HashSet<&str> = removes.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), 4, "{removes:?}");
    assert!(removes[..2].iter().all(|n| n.starts_with("Remove Explore directions: /pricing")));
    assert!(removes[2..].iter().all(|n| n.starts_with("Remove Adopt v2 of /pricing")));
}

struct AdversarialRng {
    state: u32,
}

impl AdversarialRng {
    fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x6d2b_79f5);
        let mut t = self.state;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }

    fn pick<'a, T>(&mut self, list: &'a [T]) -> &'a T {
        let idx = ((self.next() * list.len() as f64).floor() as usize).min(list.len() - 1);
        &list[idx]
    }

    fn text(&mut self) -> String {
        let long_x = "x".repeat(70);
        let pieces: [&str; 15] = [
            "a",
            "b",
            ", ",
            " · ",
            "(",
            ")",
            "…",
            "DESIGN.md ",
            "app ",
            "in ",
            "nearest ",
            "1 of 2",
            "\u{200b}",
            "\u{0007}",
            &long_x,
        ];
        let count = 1 + (self.next() * 4.0).floor() as usize;
        let mut out = String::new();
        for _ in 0..count {
            out.push_str(self.pick(&pieces));
        }
        out
    }
}

/// ts: 5a (S286): whatever the values, every chip in the row has its own label and Remove name
#[test]
fn whatever_the_values_every_chip_has_unique_label_and_remove_name() {
    let mut k1 = base_drift("k1", DriftDirection::Code);
    k1.live_value = "a · DESIGN.md b".to_owned();
    k1.design_value = "c".to_owned();
    let mut k2 = base_drift("k2", DriftDirection::Code);
    k2.live_value = "a".to_owned();
    k2.design_value = "b · DESIGN.md c".to_owned();

    let mut cases: Vec<Vec<DesignDriftChip>> = vec![vec![k1, k2]];
    for seed in 1u32..=40 {
        let mut rng = AdversarialRng::new(seed);
        let count = 2 + (rng.next() * 5.0).floor() as usize;
        let mut batch = Vec::with_capacity(count);
        for index in 0..count {
            let dir = *rng.pick(&[DriftDirection::Code, DriftDirection::DesignMd]);
            let mut d = base_drift(&format!("s{seed}-{index}"), dir);
            d.token = (*rng.pick(&["colors.primary", "colors.primary · app a"])).to_owned();
            let t_css = rng.text();
            d.css_var = if rng.next() < 0.5 { "--color-primary".to_owned() } else { t_css };
            d.live_value = rng.text();
            d.design_value = rng.text();
            let t_root = rng.text();
            d.app_root = if rng.next() < 0.5 { "web".to_owned() } else { t_root };
            batch.push(d);
        }
        cases.push(batch);
    }

    for (index, batch) in cases.into_iter().enumerate() {
        let host = ChipsHost::new();
        for entry in batch {
            host.add(DesignChip::Drift(entry));
        }
        let h = mount_chips(host);
        let removes: Vec<String> = subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "button")
            .into_iter()
            .map(|b| b.name().unwrap_or_default().to_owned())
            .collect();
        let labels: Vec<String> = subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "listitem")
            .into_iter()
            .map(|item| item.name().unwrap_or_default().to_owned())
            .collect();
        for (what, names) in [("Remove", removes), ("label", labels)] {
            let mut seen = HashSet::new();
            let twice: Vec<String> = names.into_iter().filter(|n| !seen.insert(n.clone())).collect();
            assert_eq!(twice, Vec::<String>::new(), "case {index} {what}: {twice:?}");
        }
    }
}

/// ts: 6a (S398): renders a kind='components' chip with its accessible label and remove button
#[test]
fn renders_components_chip_with_label_and_remove_button() {
    let comp =
        DesignChip::Components(DesignComponentsChip { id: "comp-1".to_owned(), app_root: "apps/web".to_owned() });
    assert_eq!(chip_kind_name(&comp), "components");
    let host = ChipsHost::new();
    host.add(comp);
    let h = mount_chips(host);
    let item_text = subtree_texts(&h, &element_chip_item_key("comp-1")).join(" ");
    assert!(item_text.to_lowercase().contains("component cards"), "got {item_text}");
    let buttons = subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "button");
    assert_eq!(buttons.len(), 1);
    assert!(buttons[0].name().unwrap_or_default().starts_with("Remove "));
}

/// ts: H8: renders kind='handoff' chips with semantic Ready, Needs review, and Draft surfaces and escaped titles
#[test]
fn renders_handoff_chips_with_semantic_surfaces_and_escaped_titles() {
    let h_ready = DesignChip::Handoff(DesignHandoffChip {
        id: "h-ready".to_owned(),
        frame_id: "f1".to_owned(),
        frame_title: "Pricing".to_owned(),
        frame_kind: ChipFrameKind::App,
        app_root: Some("web".to_owned()),
        route: Some("/pricing".to_owned()),
        component_file: None,
        export_name: None,
        file: None,
        viewport: None,
        design_width: None,
        look: DesignColorScheme::Light,
        ready_state: HandoffReadyState::Ready,
        marked_at: None,
        marked_by: None,
        stale_reasons: None,
        has_styles_frame: None,
        unresolved_comments: None,
        comments: None,
    });
    let h_stale = DesignChip::Handoff(DesignHandoffChip {
        id: "h-stale".to_owned(),
        frame_id: "f2".to_owned(),
        frame_title: "<img src=x onerror=alert(1)>".to_owned(),
        frame_kind: ChipFrameKind::Component,
        app_root: Some("web".to_owned()),
        route: None,
        component_file: Some("src/Button.canvas.tsx".to_owned()),
        export_name: Some("Primary".to_owned()),
        file: None,
        viewport: None,
        design_width: None,
        look: DesignColorScheme::Light,
        ready_state: HandoffReadyState::Stale,
        marked_at: None,
        marked_by: None,
        stale_reasons: Some(vec![ReadyForDevStaleReason::CodeSaved]),
        has_styles_frame: None,
        unresolved_comments: None,
        comments: None,
    });
    let h_draft = DesignChip::Handoff(DesignHandoffChip {
        id: "h-draft".to_owned(),
        frame_id: "f3".to_owned(),
        frame_title: "Landing".to_owned(),
        frame_kind: ChipFrameKind::File,
        app_root: None,
        route: None,
        component_file: None,
        export_name: None,
        file: Some("design/landing.html".to_owned()),
        viewport: None,
        design_width: None,
        look: DesignColorScheme::Light,
        ready_state: HandoffReadyState::Draft,
        marked_at: None,
        marked_by: None,
        stale_reasons: None,
        has_styles_frame: None,
        unresolved_comments: None,
        comments: None,
    });

    assert_eq!(chip_kind_name(&h_ready), "handoff");
    assert_eq!(chip_surface_tone(&h_ready), Tone::Green);
    assert_eq!(chip_surface_tone(&h_stale), Tone::Warning);
    assert_eq!(chip_surface_tone(&h_draft), Tone::Accent);

    let host = ChipsHost::new();
    host.add(h_ready);
    host.add(h_stale);
    host.add(h_draft);

    let h = mount_chips(host);
    assert!(subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "img").is_empty());
    assert_eq!(subtree_by_role(&h, ELEMENT_CHIPS_LIST_KEY, "listitem").len(), 3);
    assert!(subtree_texts(&h, &element_chip_item_key("h-ready")).iter().any(|t| t == "Implement & PR: /pricing"));
}

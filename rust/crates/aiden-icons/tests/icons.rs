//! The generated glyph tables are sorted, complete and drawable.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use aiden_icons::{
    AIDEN, IMAGE_MODEL_LOGOS, MEMORY_CARD, PROVIDER_LOGOS, by_component, by_name, lucide, provider_logo,
};
use rune::text::icon_coverage;

fn inked(icon: &rune::Icon) -> usize {
    icon_coverage(icon, 32).iter().filter(|&&a| a > 0).count()
}

#[test]
fn lucide_tables_are_sorted_and_resolve_component_aliases() {
    assert!(lucide::ALL.windows(2).all(|w| w[0].name < w[1].name));
    assert!(lucide::BY_COMPONENT.windows(2).all(|w| w[0].0 < w[1].0));
    assert_eq!(by_component("Check").map(|i| i.name), Some("check"));
    assert_eq!(by_name("chevron-down").map(|i| i.name), Some("chevron-down"));
    assert_eq!(by_component("MessageCircleQuestion").map(|i| i.name), Some("message-circle-question-mark"));
    assert_eq!(by_name("circle-dashed").map(|i| i.name), Some("circle-dashed"));
    assert_eq!(by_name("alarm-clock-off").map(|i| i.name), Some("alarm-clock-off"));
    assert!(by_component("LucideIcon").is_none());
    assert_eq!(lucide::LUCIDE_VERSION, "0.542.0");
}

#[test]
fn every_lucide_glyph_has_a_24_view_box_and_draws_ink() {
    for icon in lucide::ALL {
        assert_eq!(icon.view_box(), Some([0.0, 0.0, 24.0, 24.0]), "{}", icon.name);
        assert!(inked(icon) > 0, "{} draws nothing", icon.name);
    }
}

#[test]
fn marks_and_logos_draw_ink() {
    assert!(inked(&AIDEN) > 0);
    assert!(inked(&MEMORY_CARD) > 0);
    for logo in PROVIDER_LOGOS.iter().chain(IMAGE_MODEL_LOGOS) {
        assert!(logo.icon.view_box().is_some(), "{} view box", logo.slug);
        if !logo.multicolor {
            assert!(inked(&logo.icon) > 0, "{} draws nothing", logo.slug);
        }
    }
    assert!(provider_logo("anthropic").is_some_and(|l| !l.multicolor));
    assert!(provider_logo("fireworks").is_some_and(|l| l.multicolor));
}

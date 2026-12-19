//! port-of: renderer/components/usage/profile-share-card.test.tsx
//!
//! React renders the card as an SVG string; Rune draws the same card as elements, so the checks
//! that read markup read the mounted elements instead.

use aiden_feature_settings::profile::{
    PROFILE_SHARE_CARD_KEY, PROFILE_SHARE_MODEL_CLIP_KEY, PROFILE_SHARE_NAME_CLIP_KEY, profile_share_card,
};
use aiden_limits::usage_store::{UsageDay, UsageModelSummary, UsageSummary, UsageTokens, UsageTotals};
use aiden_rune_test::Harness;
use rune::{Cx, El};

fn tokens() -> UsageTokens {
    UsageTokens { input: 70.0, output: 20.0, cache_read: 10.0, reasoning: 5.0, total: 100.0, ..UsageTokens::default() }
}

fn summary() -> UsageSummary {
    UsageSummary {
        range: "all".to_owned(),
        start_date: "2024-01-01".to_owned(),
        end_date: "2026-07-21".to_owned(),
        totals: UsageTotals {
            requests: 4.0,
            completed_requests: 4.0,
            failed_requests: 0.0,
            cancelled_requests: 0.0,
            reported_token_requests: 4.0,
            unmetered_requests: 0.0,
            local_requests: 0.0,
            costed_requests: 4.0,
            unpriced_hosted_requests: 0.0,
            hosted_cost_usd: 0.01,
            active_days: 1.0,
            current_streak: 1.0,
            longest_streak: 1.0,
            tokens: tokens(),
        },
        days: vec![UsageDay {
            date: "2026-07-21".to_owned(),
            requests: 4.0,
            reported_token_requests: 4.0,
            unmetered_requests: 0.0,
            tokens: tokens(),
            hosted_cost_usd: 0.01,
        }],
        models: vec![UsageModelSummary {
            provider_id: "private-provider-id".to_owned(),
            provider_label: "Private\u{202e} provider label that is deliberately far too long".to_owned(),
            model_id: "private-model-id".to_owned(),
            model_label: "A model label that is deliberately far too long for the panel".to_owned(),
            local: false,
            requests: 4.0,
            reported_token_requests: 4.0,
            unmetered_requests: 0.0,
            tokens: tokens(),
            hosted_cost_usd: 0.01,
        }],
    }
}

fn card(summary: &UsageSummary, _cx: &mut Cx<UsageSummary>) -> El {
    let name = format!("{}\u{202e}", "Wide name ".repeat(8));
    profile_share_card(&name, summary, 1200.0, &aiden_ui::Pal::fallback(aiden_theme::Scheme::Light))
}

/// ts: renders a self-contained, bounded 3:4 SVG share preview
#[test]
fn renders_a_self_contained_bounded_3_4_svg_share_preview() {
    let h = Harness::mount(summary(), card, (1200.0, 1600.0), false);
    let root = h.by_key(PROFILE_SHARE_CARD_KEY).expect("the share card").info;
    assert_eq!(root.rect, [0.0, 0.0, 1200.0, 1600.0], "a 1200 by 1600 card");

    // The name and the model are each cut to a box inside the card.
    let elements = h.elements();
    for key in [PROFILE_SHARE_NAME_CLIP_KEY.to_owned(), format!("{PROFILE_SHARE_MODEL_CLIP_KEY}-0")] {
        let clip = h.by_key(&key).unwrap_or_else(|| panic!("{key} is drawn")).info;
        let [x, y, w, height] = clip.rect;
        assert!(w > 0.0 && height > 0.0 && x >= 0.0 && y >= 0.0, "{key}: {:?}", clip.rect);
        assert!(x + w <= 1200.0 && y + height <= 1600.0, "{key}: {:?}", clip.rect);
        let inside = format!("{}/", clip.path);
        let shown: String =
            elements.iter().filter(|e| e.path.starts_with(&inside)).filter_map(|e| e.text.clone()).collect();
        assert!(shown.ends_with('…'), "{key} shortens its label: {shown:?}");
    }

    // Everything a reader or a screen reader can get from the card.
    for e in &elements {
        for value in [&e.text, &e.label, &e.description, &e.key, &e.help].into_iter().flatten() {
            assert!(!value.contains('\u{202e}'), "no direction override reaches the card: {value:?}");
            assert!(!value.contains("private-provider-id"), "{value:?}");
            assert!(!value.contains("private-model-id"), "{value:?}");
        }
        assert_ne!(e.role, "link", "the card opens nothing");
    }
}

//! port-of: renderer/components/context-breakdown.test.tsx

use std::collections::BTreeMap;

use aiden_composer_core::context_pressure::{
    ChatContextPressure, ContextBreakdown, ContextBreakdownCategory, ContextPressureSource, DeferredContextCategory,
    DeferredContextServer, PromptCacheWindow, format_context_token_count,
};
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::{
    CONTEXT_TILE_COUNT, ContextBreakdownLayout, ContextTile, PromptCacheTimerState, context_breakdown_view,
    context_pips_lit, context_tiles,
};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};
use pretty_assertions::assert_eq;

use super::{mount, subtree_texts};

fn pal() -> Pal {
    Pal::fallback(Scheme::Light)
}

fn pressure() -> ChatContextPressure {
    ChatContextPressure {
        context_tokens: 299_800.0,
        context_window: 1_000_000.0,
        input_budget_tokens: 967_000.0,
        reserved_tokens: 33_000.0,
        percent_of_window: 29.98,
        percent_of_usable_input: 31.0,
        should_compact: false,
        compacted: None,
        message_tokens: 273_400.0,
        static_tokens: 26_400.0,
        provider_usage_tokens: None,
        added_after_usage_anchor_tokens: None,
        compressible_history_messages: 43.0,
        source: ContextPressureSource::ProviderAnchored,
        computed_at: 1_000.0,
        breakdown: Some(ContextBreakdown {
            categories: vec![
                ContextBreakdownCategory { id: "system-prompt".to_owned(), tokens: 6_200.0 },
                ContextBreakdownCategory { id: "builtin-tools".to_owned(), tokens: 11_800.0 },
                ContextBreakdownCategory { id: "mcp-tools".to_owned(), tokens: 2_100.0 },
                ContextBreakdownCategory { id: "skills".to_owned(), tokens: 2_400.0 },
                ContextBreakdownCategory { id: "project-instructions".to_owned(), tokens: 1_900.0 },
                ContextBreakdownCategory { id: "memory".to_owned(), tokens: 900.0 },
                ContextBreakdownCategory { id: "mcp-instructions".to_owned(), tokens: 1_100.0 },
            ],
            deferred: vec![DeferredContextCategory {
                id: "mcp-tools".to_owned(),
                tokens: 61_400.0,
                count: 142.0,
                servers: vec![
                    DeferredContextServer { name: "Figma".to_owned(), count: 38.0, tokens: 21_800.0 },
                    DeferredContextServer { name: "Notion".to_owned(), count: 47.0, tokens: 18_200.0 },
                    DeferredContextServer { name: "Playwright".to_owned(), count: 23.0, tokens: 9_900.0 },
                    DeferredContextServer { name: "Linear".to_owned(), count: 34.0, tokens: 11_500.0 },
                ],
            }],
        }),
        prompt_cache: None,
        last_cache_miss: None,
    }
}

fn with(f: impl FnOnce(&mut ChatContextPressure)) -> ChatContextPressure {
    let mut p = pressure();
    f(&mut p);
    p
}

struct BreakdownHost {
    pressure: ChatContextPressure,
    compacting: bool,
    layout: ContextBreakdownLayout,
    now_ms: Option<f64>,
    deferred_open: bool,
}

fn toggle_deferred(host: &mut BreakdownHost, _tx: &mut rune::Tx) {
    host.deferred_open = !host.deferred_open;
}

fn render_breakdown(
    pressure: ChatContextPressure,
    compacting: bool,
    layout: ContextBreakdownLayout,
    now_ms: Option<f64>,
) -> Harness<BreakdownHost> {
    let host = BreakdownHost { pressure, compacting, layout, now_ms, deferred_open: false };
    let mut h = Harness::mount(
        host,
        |s, _| {
            let p = Pal::fallback(Scheme::Light);
            let t = Type::at(14.0, 12.0);
            context_breakdown_view(
                &s.pressure,
                s.compacting,
                s.layout,
                s.now_ms,
                s.deferred_open,
                Some(toggle_deferred),
                &p,
                &t,
            )
        },
        (420.0, 900.0),
        false,
    );
    h.settle();
    h
}

fn legend_labels(h: &Harness<BreakdownHost>) -> Vec<String> {
    h.elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("legend-label-")))
        .filter_map(|e| e.text)
        .collect()
}

fn tile_kinds(h: &Harness<BreakdownHost>) -> Vec<String> {
    h.elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("context-tile-")))
        .filter_map(|e| e.description)
        .collect()
}

fn note_text(h: &Harness<BreakdownHost>) -> String {
    subtree_texts(h, "context-breakdown-status").join(" ")
}

fn anchored_pressure() -> ChatContextPressure {
    // Provider reported 50K input vs tiny transcript (~40 tokens), so contextTokens exceeds messages + static.
    ChatContextPressure {
        context_tokens: 50_020.0,
        context_window: 128_000.0,
        input_budget_tokens: 96_000.0,
        reserved_tokens: 32_000.0,
        percent_of_window: (50_020.0 / 128_000.0) * 100.0,
        percent_of_usable_input: (50_020.0 / 96_000.0) * 100.0,
        should_compact: false,
        compacted: None,
        message_tokens: 20.0,
        static_tokens: 10.0,
        provider_usage_tokens: Some(50_000.0),
        added_after_usage_anchor_tokens: Some(20.0),
        compressible_history_messages: 1.0,
        source: ContextPressureSource::ProviderAnchored,
        computed_at: 1_000.0,
        breakdown: Some(ContextBreakdown {
            categories: vec![ContextBreakdownCategory { id: "system-prompt".to_owned(), tokens: 10.0 }],
            deferred: Vec::new(),
        }),
        prompt_cache: None,
        last_cache_miss: None,
    }
}

/// ts: headline percentage matches the composer meter
#[test]
fn headline_percentage_matches_the_composer_meter() {
    let h = render_breakdown(pressure(), false, ContextBreakdownLayout::Card, None);
    assert_eq!(h.by_key("context-breakdown-percent").and_then(|n| n.info.text).as_deref(), Some("31% used"));
}

/// ts: legend lists messages, then categories largest first, then reserve, free space and deferred
#[test]
fn legend_lists_messages_then_categories_largest_first_then_reserve_free_space_and_deferred() {
    let h = render_breakdown(pressure(), false, ContextBreakdownLayout::Card, None);
    assert_eq!(
        legend_labels(&h),
        vec![
            "Messages",
            "Built-in tools",
            "System prompt",
            "Skills",
            "MCP tools",
            "Project instructions",
            "MCP server instructions",
            "Memory",
            "Reserved for response",
            "Free space",
            "MCP tools (deferred)",
        ]
    );
}

/// ts: the deferred row shows its tokens and is not counted toward the window
#[test]
fn deferred_row_shows_its_tokens_and_is_not_counted_toward_the_window() {
    let h = render_breakdown(pressure(), false, ContextBreakdownLayout::Card, None);
    let row = subtree_texts(&h, "legend-item-deferred-mcp-tools");
    assert!(row.iter().any(|t| t == "MCP tools (deferred)"), "{row:?}");
    assert!(row.iter().any(|t| t == "61.4K"), "{row:?}");
    assert!(row.iter().any(|t| t == "not counted"), "{row:?}");
    assert!(note_text(&h).contains("Deferred tools load through tool search and aren't counted until used."));
}

/// ts: MCP tools by server starts folded and opens to list each server
#[test]
fn mcp_tools_by_server_starts_folded_and_opens_to_list_each_server() {
    let mut h = render_breakdown(pressure(), false, ContextBreakdownLayout::Card, None);
    let fold = h.by_key("deferred-fold-mcp-tools").expect("fold button");
    assert_eq!(fold.info.expanded, Some(false));
    assert!(subtree_texts(&h, "deferred-fold-mcp-tools").iter().any(|t| t == "142"));
    assert!(h.by_key("deferred-servers-mcp-tools").is_none());

    assert!(h.click("deferred-fold-mcp-tools"));
    h.settle();

    let fold = h.by_key("deferred-fold-mcp-tools").expect("fold button");
    assert_eq!(fold.info.expanded, Some(true));
    assert!(h.by_role("list", "MCP tools by server").is_some());
    let server_texts = subtree_texts(&h, "deferred-servers-mcp-tools");
    for name in ["Figma", "Notion", "Playwright", "Linear"] {
        assert!(server_texts.iter().any(|t| t == name), "missing {name} in {server_texts:?}");
    }
    assert!(server_texts.iter().any(|t| t == "47 tools"));
}

/// ts: the tile grid's image label names every segment
#[test]
fn tile_grids_image_label_names_every_segment() {
    let h = render_breakdown(pressure(), false, ContextBreakdownLayout::Card, None);
    let label = h.by_key("context-tiles-grid").and_then(|n| n.info.label).unwrap_or_default();
    for expected in [
        "Messages 273.4K",
        "Built-in tools 11.8K",
        "System prompt 6.2K",
        "Skills 2.4K",
        "MCP tools 2.1K",
        "Project instructions 1.9K",
        "MCP server instructions 1.1K",
        "Memory 900",
        "Free space 667.2K",
        "Reserved for response 33K",
    ] {
        assert!(label.contains(expected), "missing \"{expected}\" in \"{label}\"");
    }
}

/// ts: without a breakdown the legend falls back to messages and system prompt & tools
#[test]
fn without_a_breakdown_the_legend_falls_back_to_messages_and_system_prompt_and_tools() {
    let h = render_breakdown(with(|p| p.breakdown = None), false, ContextBreakdownLayout::Card, None);
    assert_eq!(legend_labels(&h), vec!["Messages", "System prompt & tools", "Reserved for response", "Free space"]);
    assert!(h.by_key("deferred-fold-mcp-tools").is_none());
    assert!(!note_text(&h).contains("Deferred tools"));
}

/// ts: the note says Aiden will compact when the runtime rule trips
#[test]
fn note_says_aiden_will_compact_when_the_runtime_rule_trips() {
    let h = render_breakdown(
        with(|p| {
            p.should_compact = true;
            p.percent_of_usable_input = 101.0;
        }),
        false,
        ContextBreakdownLayout::Card,
        None,
    );
    assert!(note_text(&h).starts_with("Aiden will compact context before the next request."));
}

/// ts: a running compaction leads the note, even when the runtime rule has tripped
#[test]
fn a_running_compaction_leads_the_note_even_when_the_runtime_rule_has_tripped() {
    let h = render_breakdown(
        with(|p| {
            p.should_compact = true;
            p.percent_of_usable_input = 101.0;
        }),
        true,
        ContextBreakdownLayout::Card,
        None,
    );
    let note = note_text(&h);
    assert!(note.starts_with("Compacting context…"), "{note}");
    assert!(!note.contains("will compact") && !note.contains("Healthy"));

    let h2 = render_breakdown(pressure(), true, ContextBreakdownLayout::Card, None);
    assert!(note_text(&h2).starts_with("Compacting context…"));
}

/// ts: the note reports how many earlier messages compaction could remove
#[test]
fn note_reports_how_many_earlier_messages_compaction_could_remove() {
    let h = render_breakdown(pressure(), false, ContextBreakdownLayout::Card, None);
    assert!(note_text(&h).contains("43 earlier messages could be compacted later."));
}

/// ts: provider-counted tokens beyond the local itemization get their own segment on the whole-window scale
#[test]
fn provider_counted_tokens_beyond_local_itemization_get_their_own_segment() {
    let anchored = anchored_pressure();
    let excess = anchored.context_tokens - anchored.message_tokens - anchored.static_tokens;
    assert_eq!(anchored.source, ContextPressureSource::ProviderAnchored);
    assert!(excess > 40_000.0);

    let mut no_breakdown = anchored.clone();
    no_breakdown.breakdown = None;
    for variant in [anchored, no_breakdown] {
        let h = render_breakdown(variant, false, ContextBreakdownLayout::Card, None);
        let row = subtree_texts(&h, "legend-item-unitemized");
        assert!(row.iter().any(|t| t == "Not itemized"), "{row:?}");
        assert!(row.iter().any(|t| t == &format_context_token_count(excess)), "{row:?}");
        assert_eq!(legend_labels(&h)[0], "Not itemized");
        assert!(legend_labels(&h).contains(&"Messages".to_owned()));
        let img_label = h.by_key("context-tiles-grid").and_then(|n| n.info.label).unwrap_or_default();
        assert!(img_label.contains(&format!("Not itemized {}", format_context_token_count(excess))), "{img_label}");
        assert_eq!(tile_kinds(&h).len(), CONTEXT_TILE_COUNT);
        assert!(h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("context-tile-"))
            && e.label.as_deref() == Some("Not itemized")));
    }
}

/// ts: no provider-counted row when the itemization covers the whole projection
#[test]
fn no_provider_counted_row_when_itemization_covers_the_whole_projection() {
    let h = render_breakdown(pressure(), false, ContextBreakdownLayout::Card, None);
    assert!(!legend_labels(&h).contains(&"Not itemized".to_owned()));
}

/// ts: the grid lays the window out as 100 tiles: used first, then free, then the reserve
#[test]
fn grid_lays_the_window_out_as_100_tiles_used_first_then_free_then_reserve() {
    let h = render_breakdown(pressure(), false, ContextBreakdownLayout::Card, None);
    let kinds = tile_kinds(&h);
    assert_eq!(kinds.len(), 100);
    assert_eq!(kinds.iter().filter(|k| k.as_str() == "used").count(), 30);
    assert_eq!(kinds.iter().filter(|k| k.as_str() == "reserved").count(), 3);
    let last_used = kinds.iter().rposition(|k| k == "used").unwrap();
    let first_free = kinds.iter().position(|k| k == "free").unwrap();
    let last_free = kinds.iter().rposition(|k| k == "free").unwrap();
    let first_reserved = kinds.iter().position(|k| k == "reserved").unwrap();
    assert!(last_used < first_free);
    assert!(last_free < first_reserved);
    assert_eq!(
        h.by_key("context-breakdown-caption").and_then(|n| n.info.text).as_deref(),
        Some("Each tile is 10K tokens, 1% of the 1M window")
    );
}

/// ts: the panel layout stacks the 20-column full-width tile strip between the headline and category list
#[test]
fn panel_layout_stacks_20_column_tile_strip_between_headline_and_category_list() {
    let h = render_breakdown(pressure(), false, ContextBreakdownLayout::Panel, None);
    let headline = h.by_key("context-breakdown-percent").expect("headline");
    assert_eq!(headline.info.text.as_deref(), Some("31% used"));
    let grid = h.by_key("context-tiles-grid").expect("grid");
    assert_eq!(grid.info.description.as_deref(), Some("repeat(20, minmax(0, 1fr))"));
    assert_eq!(tile_kinds(&h).len(), CONTEXT_TILE_COUNT);
    let legend = h.by_key("context-breakdown-legend").expect("legend");
    assert!(headline.info.rect[1] < grid.info.rect[1]);
    assert!(grid.info.rect[1] < legend.info.rect[1]);
}

/// ts: used tiles split by category always add up to the used share
#[test]
fn used_tiles_split_by_category_always_add_up_to_the_used_share() {
    let tiles = context_tiles(&pressure(), &pal());
    let mut per_cat: BTreeMap<String, usize> = BTreeMap::new();
    for tile in tiles {
        if let ContextTile::Used(seg) = tile {
            *per_cat.entry(seg.label).or_insert(0) += 1;
        }
    }
    assert_eq!(per_cat.values().sum::<usize>(), 30);
    for (label, tokens) in [("Messages", 273_400.0), ("Built-in tools", 11_800.0), ("System prompt", 6_200.0)] {
        let exact: f64 = (tokens / 299_800.0) * 30.0;
        let got = *per_cat.get(label).unwrap_or(&0);
        assert!(got == exact.floor() as usize || got == exact.ceil() as usize, "{label}: {got} vs {exact:.2}");
    }
}

/// ts: a tiny context still lights one tile, and an over-budget one eats into the reserve
#[test]
fn tiny_context_still_lights_one_tile_and_over_budget_eats_into_reserve() {
    let p = pal();
    let tiny = context_tiles(
        &with(|pr| {
            pr.context_tokens = 1_200.0;
            pr.message_tokens = 1_000.0;
            pr.static_tokens = 200.0;
            pr.breakdown = None;
        }),
        &p,
    );
    assert_eq!(tiny.iter().filter(|t| t.kind() == "used").count(), 1);

    let over = context_tiles(
        &with(|pr| {
            pr.context_tokens = 990_000.0;
            pr.message_tokens = 963_600.0;
            pr.static_tokens = 26_400.0;
            pr.should_compact = true;
        }),
        &p,
    );
    assert_eq!(over.len(), 100);
    assert_eq!(over.iter().filter(|t| t.kind() == "used").count(), 99);
    assert_eq!(over.iter().filter(|t| t.kind() == "reserved").count(), 1);
    assert_eq!(over.iter().filter(|t| t.kind() == "free").count(), 0);
}

/// ts: pips light one per 10% of usable context, and at least one once anything is used
#[test]
fn pips_light_one_per_10_percent_and_at_least_one_once_anything_is_used() {
    let got: Vec<usize> =
        [0.0, 2.0, 12.0, 84.0, 131.0].into_iter().map(|pct| context_pips_lit(pct, pct > 0.0)).collect();
    assert_eq!(got, vec![0, 1, 1, 8, 10]);
}

/// ts: the composer popover warns as soon as its meter does, before compaction is due
#[test]
fn composer_popover_warns_as_soon_as_its_meter_does_before_compaction_is_due() {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.show_context_meter = true;
    host.snap.context = Some(with(|p| p.percent_of_usable_input = 84.0));
    let mut h = mount(host);
    assert!(h.by_role("button", "Context usage, 84 percent").is_some());
    assert!(h.click("context-meter"));
    h.settle();
    assert!(h.by_role("dialog", "Context usage").is_some());
    let text = subtree_texts(&h, "context-meter-details").join(" ");
    assert!(text.contains("Approaching the limit"), "{text}");
    assert!(!text.contains("Context healthy"), "{text}");
}

/// ts: a reserve under half a tile still gets one tile
#[test]
fn a_reserve_under_half_a_tile_still_gets_one_tile() {
    let tiles = context_tiles(
        &with(|p| {
            p.reserved_tokens = 4_000.0;
            p.input_budget_tokens = 996_000.0;
        }),
        &pal(),
    );
    assert_eq!(tiles.iter().filter(|t| t.kind() == "reserved").count(), 1);
}

/// ts: a window too small for Aiden's own prompt says so instead of promising compaction
#[test]
fn window_too_small_for_aidens_own_prompt_says_so_instead_of_promising_compaction() {
    let h = render_breakdown(
        with(|p| {
            p.context_window = 2_048.0;
            p.reserved_tokens = 2_047.0;
            p.input_budget_tokens = 1.0;
            p.context_tokens = 9_000.0;
            p.message_tokens = 400.0;
            p.static_tokens = 8_600.0;
            p.percent_of_usable_input = 900_000.0;
            p.should_compact = true;
            p.breakdown = None;
        }),
        false,
        ContextBreakdownLayout::Card,
        None,
    );
    assert_eq!(h.by_key("context-breakdown-percent").and_then(|n| n.info.text).as_deref(), Some(">999% used"));
    let note = note_text(&h);
    assert!(note.contains("context window is too small"), "{note}");
    assert!(!note.contains("will compact"));
    assert!(tile_kinds(&h).iter().all(|k| k == "used"));
}

/// ts: a category that rounds to nothing in a huge window still reads as present
#[test]
fn a_category_that_rounds_to_nothing_in_a_huge_window_still_reads_as_present() {
    let h = render_breakdown(with(|p| p.context_window = 2_000_000.0), false, ContextBreakdownLayout::Card, None);
    let memory = subtree_texts(&h, "legend-item-memory");
    assert!(memory.iter().any(|t| t == "Memory"), "{memory:?}");
    assert!(memory.iter().any(|t| t == "<0.1%"), "{memory:?}");
}

/// ts: a little context in a huge window reads as under 1%, not 0%
#[test]
fn a_little_context_in_a_huge_window_reads_as_under_1_percent_not_0_percent() {
    let h = render_breakdown(
        with(|p| {
            p.context_window = 2_000_000.0;
            p.input_budget_tokens = 1_883_600.0;
            p.context_tokens = 8_600.0;
            p.percent_of_usable_input = 0.4;
        }),
        false,
        ContextBreakdownLayout::Card,
        None,
    );
    assert_eq!(h.by_key("context-breakdown-percent").and_then(|n| n.info.text).as_deref(), Some("<1% used"));
}

/// ts: the prompt cache countdown runs from the last cached request and says when it has lapsed
#[test]
fn prompt_cache_countdown_runs_from_last_cached_request_and_says_when_lapsed() {
    let last_request_at = 1_000_000.0;
    let prompt_cache = PromptCacheWindow { ttl_ms: 300_000.0, last_request_at };
    let warm = render_breakdown(
        with(|p| p.prompt_cache = Some(prompt_cache.clone())),
        false,
        ContextBreakdownLayout::Card,
        Some(last_request_at + 72_000.0),
    );
    assert!(warm.by_role("group", "Prompt cache").is_some());
    let warm_texts = subtree_texts(&warm, "prompt-cache-timer");
    assert!(warm_texts.iter().any(|t| t == "3:48 left"), "{warm_texts:?}");
    assert!(warm_texts.iter().any(|t| t == "Kept for 5 min after each request."), "{warm_texts:?}");

    let lapsed = render_breakdown(
        with(|p| p.prompt_cache = Some(prompt_cache)),
        false,
        ContextBreakdownLayout::Card,
        Some(last_request_at + 301_000.0),
    );
    let lapsed_texts = subtree_texts(&lapsed, "prompt-cache-timer");
    assert!(lapsed_texts.iter().any(|t| t == "Likely expired"), "{lapsed_texts:?}");
}

/// ts: day-long caches count down in hours
#[test]
fn day_long_caches_count_down_in_hours() {
    let last_request_at = 1_000_000.0;
    let prompt_cache = PromptCacheWindow { ttl_ms: 24.0 * 3_600_000.0, last_request_at };
    let h = render_breakdown(
        with(|p| p.prompt_cache = Some(prompt_cache)),
        false,
        ContextBreakdownLayout::Card,
        Some(last_request_at + 90_000.0),
    );
    let texts = subtree_texts(&h, "prompt-cache-timer");
    assert!(texts.iter().any(|t| t == "23:58:30 left"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Kept for 24 h after each request."), "{texts:?}");
}

/// ts: no prompt cache window means no countdown
#[test]
fn no_prompt_cache_window_means_no_countdown() {
    let h = render_breakdown(pressure(), false, ContextBreakdownLayout::Card, None);
    assert!(h.by_role("group", "Prompt cache").is_none());
}

/// ts: PromptCacheTimer pauses its 1s interval when inactive or hidden and refreshes on resume
#[test]
fn prompt_cache_timer_pauses_its_1s_interval_when_inactive_or_hidden_and_refreshes_on_resume() {
    let mut now_ms = 1_000_000.0;
    let cache = PromptCacheWindow { ttl_ms: 300_000.0, last_request_at: now_ms };

    let mut timer = PromptCacheTimerState::new(now_ms, false);
    timer.sync(&cache, now_ms);
    assert!(!timer.interval_running, "inactive context view starts no interval");
    let h = render_breakdown(
        with(|p| p.prompt_cache = Some(cache.clone())),
        false,
        ContextBreakdownLayout::Card,
        Some(timer.clock_ms),
    );
    assert!(subtree_texts(&h, "prompt-cache-timer").iter().any(|t| t == "5:00 left"));

    now_ms += 65_000.0;
    timer.tick(&cache, now_ms);
    let h2 = render_breakdown(
        with(|p| p.prompt_cache = Some(cache.clone())),
        false,
        ContextBreakdownLayout::Card,
        Some(timer.clock_ms),
    );
    assert!(subtree_texts(&h2, "prompt-cache-timer").iter().any(|t| t == "5:00 left"));

    timer.set_active(true, &cache, now_ms);
    assert!(timer.interval_running, "active visible context view starts 1s interval");
    let h3 = render_breakdown(
        with(|p| p.prompt_cache = Some(cache.clone())),
        false,
        ContextBreakdownLayout::Card,
        Some(timer.clock_ms),
    );
    assert!(subtree_texts(&h3, "prompt-cache-timer").iter().any(|t| t == "3:55 left"));

    timer.set_visible(false, &cache, now_ms);
    assert!(!timer.interval_running, "hiding the document clears the interval");

    now_ms += 15_000.0;
    timer.tick(&cache, now_ms);
    let h4 = render_breakdown(
        with(|p| p.prompt_cache = Some(cache.clone())),
        false,
        ContextBreakdownLayout::Card,
        Some(timer.clock_ms),
    );
    assert!(subtree_texts(&h4, "prompt-cache-timer").iter().any(|t| t == "3:55 left"));

    timer.set_visible(true, &cache, now_ms);
    assert!(timer.interval_running, "returning to visible restarts the interval");
    let h5 = render_breakdown(
        with(|p| p.prompt_cache = Some(cache)),
        false,
        ContextBreakdownLayout::Card,
        Some(timer.clock_ms),
    );
    assert!(subtree_texts(&h5, "prompt-cache-timer").iter().any(|t| t == "3:40 left"));

    timer.unmount();
    assert!(!timer.interval_running);
}

/// rust-only: v0.75.0: ContextBreakdown shows a new-chat hint when compacted while preserving
/// higher-priority warnings
#[test]
fn the_note_hints_at_a_new_chat_when_compacted_after_every_warning() {
    const HINT: &str = "For a new task, start a new chat so Aiden starts clean instead of from a summary.";
    let note = |f: fn(&mut ChatContextPressure), compacting: bool| {
        let mut pressure = with(f);
        pressure.compacted = Some(true);
        note_text(&render_breakdown(pressure, compacting, ContextBreakdownLayout::Card, None))
    };
    assert!(note(|_| {}, false).starts_with(&format!("Context compacted. {HINT}")));
    let approaching = note(|p| p.percent_of_usable_input = 85.0, false);
    assert!(approaching.starts_with(&format!("Approaching the limit. 43 earlier messages can be compacted. {HINT}")));
    let nothing_left = note(
        |p| {
            p.percent_of_usable_input = 85.0;
            p.compressible_history_messages = 0.0;
        },
        false,
    );
    assert!(nothing_left.starts_with(&format!("Approaching the limit. {HINT}")), "{nothing_left}");
    let pending = note(
        |p| {
            p.should_compact = true;
            p.percent_of_usable_input = 101.0;
        },
        false,
    );
    assert!(pending.starts_with("Aiden will compact context before the next request."));
    assert!(note(|p| p.static_tokens = 999_000.0, false).contains("context window is too small"));
    assert!(note(|_| {}, true).starts_with("Compacting context…"));
}

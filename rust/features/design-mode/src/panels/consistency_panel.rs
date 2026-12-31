//! `DesignConsistencyPanel` (`renderer/design/design-consistency-panel.tsx`):
//! the side panel's Checks tab listing code drifts, off-scale values grouped by property,
//! and skipped frames, with guaranteed-unique WCAG 2.5.3 accessible button names.

use aiden_design_core::chip_keys::drift_key;
use aiden_design_core::consistency::{
    ConsistencyDrift, ConsistencyResults, OffScaleExample, OffScaleGroup, SkippedReason, off_scale_key,
};
use aiden_design_core::design_tokens::{ScanProperty, token_color_to_hex};
use aiden_design_core::split_names::{
    DRIFT_FIELDS, DriftSplitKey, GROUP_FIELDS, GroupSplitKey, split_suffixes, unique_names,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el, row, text};

/// Property groups rendered under `Off scale`, in panel order.
pub const PROPERTY_GROUPS: &[(&str, &[ScanProperty])] = &[
    ("Colour", &[ScanProperty::Color]),
    ("Background", &[ScanProperty::BackgroundColor]),
    ("Font size", &[ScanProperty::FontSize]),
    ("Line height", &[ScanProperty::LineHeight]),
    ("Spacing", &[ScanProperty::Padding, ScanProperty::Gap]),
    ("Radius", &[ScanProperty::Radius]),
];

/// Fixed action button labels that no row action may collide with.
pub const FIXED_ACTIONS: &[&str] = &["Check again", "Check this page", "Checking…", "Fix all with Aiden"];

/// Human-readable words for a [`ScanProperty`].
#[must_use]
pub const fn property_word(property: ScanProperty) -> &'static str {
    match property {
        ScanProperty::Padding => "padding",
        ScanProperty::Gap => "gap",
        ScanProperty::Radius => "radius",
        ScanProperty::FontSize => "font size",
        ScanProperty::LineHeight => "line height",
        ScanProperty::Color => "colour",
        ScanProperty::BackgroundColor => "background",
    }
}

/// Human-readable words for a [`SkippedReason`].
#[must_use]
pub const fn reason_word(reason: SkippedReason) -> &'static str {
    match reason {
        SkippedReason::NotLive => "Not live",
        SkippedReason::ZoomedOut => "Zoomed out",
        SkippedReason::Stopped => "App stopped",
        SkippedReason::Error => "Showing an error",
        SkippedReason::OverLimit => "Over 12 frames",
        SkippedReason::NoReply => "The page didn't answer",
        SkippedReason::NotApp => "Not an app frame",
    }
}

/// Direction chosen on a code drift row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriftDirection {
    Code,
    DesignMd,
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn group_words(group: &OffScaleGroup) -> String {
    format!("{} {}", group.value, property_word(group.property))
}

fn named(base: &str, words: &[String]) -> String {
    if words.is_empty() { base.to_owned() } else { format!("{base} ({})", words.join(", ")) }
}

/// Unique accessible button names for every drift and off-scale action in `results`.
#[derive(Debug, Clone)]
pub struct ConsistencyActionNames {
    pub drift_code: Vec<String>,
    pub drift_design_md: Vec<String>,
    /// Parallel to `ordered_groups`: `(show_name, add_name)`.
    pub group_actions: Vec<(Option<String>, String)>,
    /// Off-scale groups ordered by [`PROPERTY_GROUPS`], each carrying its original index in `results.groups`.
    pub ordered_group_indices: Vec<usize>,
}

/// Compute disambiguated, guaranteed-unique accessible names for every action button in the panel.
#[must_use]
pub fn compute_consistency_action_names(
    results: &ConsistencyResults,
    title_of: &dyn Fn(&str) -> String,
) -> ConsistencyActionNames {
    let drift_keys: Vec<DriftSplitKey> = results
        .drifts
        .iter()
        .map(|d| DriftSplitKey {
            css_var: d.css_var.clone(),
            live_value: d.live_value.clone(),
            design_value: d.design_value.clone(),
            app_root: d.app_root.clone(),
        })
        .collect();
    let drift_tokens: Vec<&str> = results.drifts.iter().map(|d| d.token.as_str()).collect();
    let drift_suffixes = split_suffixes(
        &drift_keys,
        |k| {
            let idx = drift_keys.iter().position(|entry| std::ptr::eq(entry, k)).unwrap_or(0);
            drift_tokens.get(idx).copied().unwrap_or_default().to_owned()
        },
        &DRIFT_FIELDS,
    );

    let mut ordered_group_indices: Vec<usize> = Vec::new();
    for &(_, props) in PROPERTY_GROUPS {
        for (idx, g) in results.groups.iter().enumerate() {
            if props.contains(&g.property) {
                ordered_group_indices.push(idx);
            }
        }
    }

    let group_keys: Vec<GroupSplitKey> = ordered_group_indices
        .iter()
        .filter_map(|&idx| results.groups.get(idx))
        .map(|g| GroupSplitKey { app_root: g.app_root.clone(), source: g.source, nearest: g.nearest.clone() })
        .collect();
    let group_base_words: Vec<String> =
        ordered_group_indices.iter().filter_map(|&idx| results.groups.get(idx)).map(group_words).collect();
    let group_suffixes = split_suffixes(
        &group_keys,
        |k| {
            let idx = group_keys.iter().position(|entry| std::ptr::eq(entry, k)).unwrap_or(0);
            group_base_words.get(idx).cloned().unwrap_or_default()
        },
        &GROUP_FIELDS,
    );

    let mut raw_actions: Vec<String> = Vec::new();
    let mut drift_idx_pairs: Vec<(usize, usize)> = Vec::with_capacity(results.drifts.len());
    for (idx, drift) in results.drifts.iter().enumerate() {
        let suffix = drift_suffixes.get(idx).map(Vec::as_slice).unwrap_or(&[]);
        let label = named(&drift.token, suffix);
        let code_idx = raw_actions.len();
        raw_actions.push(format!("Update code: {label}"));
        let md_idx = raw_actions.len();
        raw_actions.push(format!("Update DESIGN.md: {label}"));
        drift_idx_pairs.push((code_idx, md_idx));
    }

    let mut group_idx_pairs: Vec<(Option<usize>, usize)> = Vec::with_capacity(ordered_group_indices.len());
    for (pos, &orig_idx) in ordered_group_indices.iter().enumerate() {
        let Some(group) = results.groups.get(orig_idx) else {
            continue;
        };
        let suffix = group_suffixes.get(pos).map(Vec::as_slice).unwrap_or(&[]);
        let what = named(&group_words(group), suffix);
        let show_idx = group.examples.first().map(|ex| {
            let idx = raw_actions.len();
            raw_actions.push(format!("Show {what} on {}", title_of(&ex.frame_id)));
            idx
        });
        let add_idx = raw_actions.len();
        raw_actions.push(format!("Add to chat: {what}"));
        group_idx_pairs.push((show_idx, add_idx));
    }

    let resolved = unique_names(&raw_actions, FIXED_ACTIONS);
    let drift_code =
        drift_idx_pairs.iter().map(|&(code_idx, _)| resolved.get(code_idx).cloned().unwrap_or_default()).collect();
    let drift_design_md =
        drift_idx_pairs.iter().map(|&(_, md_idx)| resolved.get(md_idx).cloned().unwrap_or_default()).collect();
    let group_actions = group_idx_pairs
        .iter()
        .map(|&(show_idx, add_idx)| {
            (show_idx.and_then(|i| resolved.get(i).cloned()), resolved.get(add_idx).cloned().unwrap_or_default())
        })
        .collect();

    ConsistencyActionNames { drift_code, drift_design_md, group_actions, ordered_group_indices }
}

/// Key of the consistency checks section (`role="region"`, `label="Consistency checks"`).
pub const CONSISTENCY_PANEL_KEY: &str = "design-consistency-panel";
/// Key of the Code drift region.
pub const CONSISTENCY_DRIFTS_KEY: &str = "design-consistency-drifts";
/// Key of the Off scale region.
pub const CONSISTENCY_OFF_SCALE_KEY: &str = "design-consistency-off-scale";
/// Key of the Not checked region.
pub const CONSISTENCY_SKIPPED_KEY: &str = "design-consistency-skipped";
/// Key of the Check this page / Check again / Checking… button.
pub const CONSISTENCY_CHECK_BUTTON_KEY: &str = "design-consistency-check-btn";
/// Key of the Fix all with Aiden button.
pub const CONSISTENCY_FIX_ALL_BUTTON_KEY: &str = "design-consistency-fix-all-btn";

/// State for [`design_consistency_panel_view`].
#[derive(Debug, Clone, Default)]
pub struct DesignConsistencyPanelState {
    pub results: Option<ConsistencyResults>,
    pub running: bool,
}

/// Host callbacks for [`design_consistency_panel_view`].
pub struct DesignConsistencyPanelHooks<S> {
    pub state: fn(&S) -> &DesignConsistencyPanelState,
    pub title_of: fn(&S, &str) -> String,
    pub on_check: fn(&mut S, &mut Tx),
    pub on_show: fn(&mut S, OffScaleExample, OffScaleGroup, &mut Tx),
    pub on_drift: fn(&mut S, ConsistencyDrift, DriftDirection, &mut Tx),
    pub on_fix_all: fn(&mut S, &mut Tx),
    pub on_add_group: fn(&mut S, OffScaleGroup, &mut Tx),
}

fn check_button<S: 'static>(running: bool, label: &str, on_check: fn(&mut S, &mut Tx), p: &Pal, t: &Type) -> El {
    let shown = if running { "Checking…" } else { label };
    let mut btn = Button::<S>::new(CONSISTENCY_CHECK_BUTTON_KEY, shown)
        .variant(Variant::Muted)
        .size(Size::Small)
        .disabled(running)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            if !running {
                on_check(s, tx);
            }
        })
        .build(p, t);
    if running {
        btn = btn.opacity(0.6);
    }
    btn
}

fn value_with_swatch(value: &str, swatch_key: &str, p: &Pal, t: &Type) -> El {
    let mut r = row().items_center().gap(4.0).min_w(0.0);
    if let Some(hex) = token_color_to_hex(value) {
        let color = rune_core::color::hex(&hex).unwrap_or(p.control);
        r = r.child(
            el().key(swatch_key.to_owned())
                .a11y_hidden()
                .size(12.0, 12.0)
                .radius(3.0)
                .fill(color)
                .border(1.0, p.separator),
        );
    }
    r.child(text(value.to_owned()).font(t.code).color(p.text2).truncate().min_w(0.0))
}

fn group_section(key: &str, title: &str, level: u32, items: Vec<El>, p: &Pal, t: &Type) -> El {
    let heading_style = if level == 3 { t.small_strong_plain } else { t.small };
    let heading_color = if level == 3 { p.text2 } else { p.text3 };
    let mut list = col().role("list").w_full().radius(RADII.card).fill(p.well);
    for item in items {
        list = list.child(item);
    }
    col()
        .key(key.to_owned())
        .role("region")
        .label(title.to_owned())
        .w_full()
        .gap(6.0)
        .child(
            text(title.to_owned())
                .role("heading")
                .level(level)
                .label(title.to_owned())
                .font(heading_style)
                .color(heading_color)
                .px(4.0),
        )
        .child(list)
}

/// Build the Rune `El` for `DesignConsistencyPanel`.
pub fn design_consistency_panel_view<S: 'static>(
    host: &S,
    hooks: DesignConsistencyPanelHooks<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let st = (hooks.state)(host);
    let on_check = hooks.on_check;
    let on_show = hooks.on_show;
    let on_drift = hooks.on_drift;
    let on_fix_all = hooks.on_fix_all;
    let on_add_group = hooks.on_add_group;

    let mut panel =
        col().key(CONSISTENCY_PANEL_KEY).role("region").label("Consistency checks").w_full().gap(16.0).py(4.0);

    let Some(results) = st.results.as_ref() else {
        let intro = col()
            .w_full()
            .gap(12.0)
            .px(4.0)
            .py(16.0)
            .child(
                text(
                    "Check this page's live app frames against DESIGN.md and the app's own scale: \
                     values off the scale, and CSS variables that disagree with DESIGN.md.",
                )
                .font(t.small)
                .color(p.text2)
                .wrap(),
            )
            .child(row().child(check_button(st.running, "Check this page", on_check, p, t)));
        return panel.child(intro);
    };

    let found = results.groups.len() + results.drifts.len();
    let title_fn = |fid: &str| (hooks.title_of)(host, fid);
    let action_names = compute_consistency_action_names(results, &title_fn);

    let summary_text = if results.checked == 0 {
        "No frames on this page could be checked.".to_owned()
    } else if found == 0 {
        format!("No problems found on {}.", plural(results.checked, "frame", "frames"))
    } else {
        format!(
            "{} and {} on {}.",
            plural(results.groups.len(), "off-scale value", "off-scale values"),
            plural(results.drifts.len(), "drift", "drifts"),
            plural(results.checked, "frame", "frames"),
        )
    };

    let mut header = col().w_full().gap(8.0).child(text(summary_text).font(t.small).color(p.text2).wrap());
    if !results.sources.is_empty() {
        header = header.child(text(results.sources.clone()).font(t.small).color(p.text3).wrap());
    }
    if results.truncated {
        header = header.child(
            text("Some frames had more than the check reads; the rest weren't checked.")
                .font(t.small)
                .color(p.text3)
                .wrap(),
        );
    }

    let mut header_actions = row().gap(8.0).child(check_button(st.running, "Check again", on_check, p, t));
    if found > 0 {
        header_actions = header_actions.child(
            Button::<S>::new(CONSISTENCY_FIX_ALL_BUTTON_KEY, "Fix all with Aiden")
                .variant(Variant::Accent)
                .size(Size::Small)
                .on_press(move |s: &mut S, tx: &mut Tx| on_fix_all(s, tx))
                .build(p, t),
        );
    }
    header = header.child(header_actions);
    panel = panel.child(header);

    // Code drift section
    if !results.drifts.is_empty() {
        let mut drift_rows = Vec::with_capacity(results.drifts.len());
        for (idx, drift) in results.drifts.iter().enumerate() {
            let code_label = action_names.drift_code.get(idx).cloned().unwrap_or_else(|| "Update code".to_owned());
            let md_label =
                action_names.drift_design_md.get(idx).cloned().unwrap_or_else(|| "Update DESIGN.md".to_owned());
            let drift_for_code = drift.clone();
            let drift_for_md = drift.clone();
            let dkey = format!(
                "drift-{idx}-{}-{}",
                drift.app_root,
                drift_key(&drift.token, &drift.css_var, &drift.design_value, &drift.live_value)
            );

            let title_row = row()
                .items_center()
                .gap(6.0)
                .min_w(0.0)
                .child(text(drift.token.clone()).font(t.code).color(p.text).min_w(0.0))
                .child(badge("Drift", BadgeColor::Warning, true, p, t));

            let values_row = row()
                .items_center()
                .gap(6.0)
                .min_w(0.0)
                .child(value_with_swatch(&drift.design_value, &format!("swatch-drift-design-{idx}"), p, t))
                .child(text("≠").font(t.code).color(p.text2).a11y_hidden())
                .child(value_with_swatch(&drift.live_value, &format!("swatch-drift-live-{idx}"), p, t))
                .child(text(drift.css_var.clone()).font(t.code).color(p.text3).min_w(0.0));

            let code_btn = Button::<S>::new(format!("drift-code-{idx}"), code_label)
                .variant(Variant::Muted)
                .size(Size::Small)
                .content(text("Update code").font(t.small_strong).color(p.text))
                .on_press(move |s: &mut S, tx: &mut Tx| on_drift(s, drift_for_code.clone(), DriftDirection::Code, tx))
                .build(p, t);

            let md_btn = Button::<S>::new(format!("drift-md-{idx}"), md_label)
                .variant(Variant::Muted)
                .size(Size::Small)
                .content(text("Update DESIGN.md").font(t.small_strong).color(p.text))
                .on_press(move |s: &mut S, tx: &mut Tx| on_drift(s, drift_for_md.clone(), DriftDirection::DesignMd, tx))
                .build(p, t);

            let actions_row = row().gap(6.0).pt(4.0).child(code_btn).child(md_btn);

            let mut item = col().key(dkey).role("listitem").w_full().px(12.0);
            if idx > 0 {
                item = item.child(el().w_full().h(1.0).fill(p.separator).a11y_hidden());
            }
            item = item.child(col().w_full().gap(4.0).py(10.0).child(title_row).child(values_row).child(actions_row));
            drift_rows.push(item);
        }
        panel = panel.child(group_section(CONSISTENCY_DRIFTS_KEY, "Code drift", 3, drift_rows, p, t));
    }

    // Off scale section
    if !results.groups.is_empty() {
        let mut off_scale =
            col().key(CONSISTENCY_OFF_SCALE_KEY).role("region").label("Off scale").w_full().gap(8.0).child(
                text("Off scale")
                    .role("heading")
                    .level(3)
                    .label("Off scale")
                    .font(t.small_strong_plain)
                    .color(p.text2)
                    .px(4.0),
            );

        let mut ordered_pos = 0usize;
        for &(group_title, props) in PROPERTY_GROUPS {
            let matching: Vec<(usize, &OffScaleGroup)> =
                results.groups.iter().enumerate().filter(|(_, g)| props.contains(&g.property)).collect();
            if matching.is_empty() {
                continue;
            }
            let mut rows_els = Vec::with_capacity(matching.len());
            for (row_idx, (_, group)) in matching.iter().enumerate() {
                let (show_name, add_name) = action_names
                    .group_actions
                    .get(ordered_pos)
                    .cloned()
                    .unwrap_or_else(|| (None, "Add to chat".to_owned()));
                let pos_id = ordered_pos;
                ordered_pos += 1;

                let mut head_line = row().items_center().gap(6.0).min_w(0.0).child(value_with_swatch(
                    &group.value,
                    &format!("swatch-group-{pos_id}"),
                    p,
                    t,
                ));
                if props.len() > 1 {
                    head_line = head_line.child(text(property_word(group.property)).font(t.small).color(p.text3));
                }
                head_line = head_line.child(text(format!("used {}×", group.count)).font(t.small).color(p.text2));

                let mut content = col().w_full().gap(4.0).py(10.0).child(head_line);
                if let Some(nearest) = &group.nearest {
                    content = content.child(
                        text(format!("Nearest: {} ({})", nearest.name, nearest.text))
                            .font(t.small)
                            .color(p.text2)
                            .min_w(0.0),
                    );
                }

                let mut actions_row = row().gap(6.0).pt(4.0);
                if let (Some(ex), Some(show_label)) = (group.examples.first(), show_name) {
                    let ex_clone = ex.clone();
                    let grp_clone = (*group).clone();
                    let show_btn = Button::<S>::new(format!("offscale-show-{pos_id}"), show_label)
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .content(text("Show").font(t.small_strong).color(p.text))
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            on_show(s, ex_clone.clone(), grp_clone.clone(), tx);
                        })
                        .build(p, t);
                    actions_row = actions_row.child(show_btn);
                }
                let grp_for_add = (*group).clone();
                let add_btn = Button::<S>::new(format!("offscale-add-{pos_id}"), add_name)
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .content(text("Add to chat").font(t.small_strong).color(p.text))
                    .on_press(move |s: &mut S, tx: &mut Tx| on_add_group(s, grp_for_add.clone(), tx))
                    .build(p, t);
                actions_row = actions_row.child(add_btn);
                content = content.child(actions_row);

                let gkey = format!(
                    "offscale-{pos_id}-{}",
                    off_scale_key(&group.app_root, group.property, &group.value, group.source, group.nearest.as_ref())
                );
                let mut item = col().key(gkey).role("listitem").w_full().px(12.0);
                if row_idx > 0 {
                    item = item.child(el().w_full().h(1.0).fill(p.separator).a11y_hidden());
                }
                item = item.child(content);
                rows_els.push(item);
            }
            let sub_key = format!("design-consistency-group-{group_title}");
            off_scale = off_scale.child(group_section(&sub_key, group_title, 4, rows_els, p, t));
        }
        panel = panel.child(off_scale);
    }

    if results.not_as_variables > 0 {
        let subj = plural(results.not_as_variables, "DESIGN.md token isn't", "DESIGN.md tokens aren't");
        let pron = if results.not_as_variables == 1 { "it isn't" } else { "they aren't" };
        panel = panel.child(
            text(format!("{subj} used as a CSS variable, so {pron} compared."))
                .font(t.small)
                .color(p.text3)
                .px(4.0)
                .wrap(),
        );
    }

    if !results.skipped.is_empty() {
        let mut skipped_rows = Vec::with_capacity(results.skipped.len());
        for (idx, frame) in results.skipped.iter().enumerate() {
            let content = row()
                .w_full()
                .min_h(40.0)
                .items_center()
                .gap(8.0)
                .py(8.0)
                .child(text(frame.title.clone()).font(t.small).color(p.text).grow(1.0).min_w(0.0).truncate())
                .child(text(reason_word(frame.reason)).font(t.small).color(p.text2));
            let mut wrap = col().key(format!("skipped-{}", frame.frame_id)).role("listitem").w_full().px(12.0);
            if idx > 0 {
                wrap = wrap.child(el().w_full().h(1.0).fill(p.separator).a11y_hidden());
            }
            wrap = wrap.child(content);
            skipped_rows.push(wrap);
        }
        panel = panel.child(group_section(CONSISTENCY_SKIPPED_KEY, "Not checked", 3, skipped_rows, p, t));
    }

    panel
}

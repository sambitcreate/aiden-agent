//! The sections of a Styles frame that only read: guidance, findings, the counts of a frame seen
//! from far away, and the running page's CSS variables.

use std::collections::HashSet;

use aiden_theme::generated::RADII;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type, space};
use rune::{El, col, el, row, text};

use super::{StylesFrameState, color_grid, color_keys, color_text_el, empty_line, section_el, swatch_el};
use aiden_design_core::styles_frame::{
    CssVarSnapshot, StylesFindingSeverity, StylesModel, StylesProseBlock, StylesProseBlockType,
};

fn prose_view(blocks: &[StylesProseBlock], p: &Pal, t: &Type) -> El {
    let mut out = col().w_full();
    for (idx, block) in blocks.iter().enumerate() {
        let item = match block.block_type {
            StylesProseBlockType::P => text(block.text.clone()).font(t.regular).color(p.text).wrap(),
            StylesProseBlockType::Li => row()
                .role("listitem")
                .pl(space::S1_5)
                .gap(space::S2)
                // The bullet of `list-disc`, in the middle of the first line.
                .child(el().size(5.0, 5.0).mt(8.0).radius(RADII.pill).fill(p.text))
                .child(text(block.text.clone()).font(t.regular).color(p.text).wrap().grow(1.0).min_w(0.0)),
        };
        // `gap-2` between the parts, `gap-1` inside a list.
        let li = |block: &StylesProseBlock| matches!(block.block_type, StylesProseBlockType::Li);
        let gap = match idx.checked_sub(1) {
            None => 0.0,
            Some(before) if li(block) && li(&blocks[before]) => space::S1,
            Some(_) => space::S2,
        };
        out = out.child(item.mt(gap));
    }
    out
}

pub(super) fn guidance_section_view(state: &StylesFrameState, model: &StylesModel, p: &Pal, t: &Type) -> El {
    let mut body = col().w_full().gap(space::S2);
    if model.prose.overview.is_empty() && model.prose.dos_and_donts.is_empty() {
        body = body.child(empty_line("No Overview or Do's and Don'ts in DESIGN.md.", p, t));
    }
    if !model.prose.overview.is_empty() {
        body = body.child(
            col()
                .w_full()
                .gap(space::S1)
                .padding(space::S3)
                .radius(RADII.menu)
                .fill(p.well)
                .child(text("Overview").role("heading").level(4).font(t.small_strong_plain).color(p.text2))
                .child(prose_view(&model.prose.overview, p, t)),
        );
    }
    if !model.prose.dos_and_donts.is_empty() {
        body = body.child(
            col()
                .w_full()
                .gap(space::S1)
                .padding(space::S3)
                .radius(RADII.menu)
                .fill(p.well)
                .child(text("Do's and Don'ts").role("heading").level(4).font(t.small_strong_plain).color(p.text2))
                .child(prose_view(&model.prose.dos_and_donts, p, t)),
        );
    }
    section_el(&format!("styles-{}", state.frame.id), "Guidance", body, p, t)
}

pub(super) fn findings_section_view(state: &StylesFrameState, model: &StylesModel, p: &Pal, t: &Type) -> El {
    let body = if model.findings.is_empty() {
        empty_line("No findings.", p, t)
    } else {
        let mut list = col().role("list").w_full().radius(RADII.menu).fill(p.well);
        for (idx, finding) in model.findings.iter().enumerate() {
            let (word, tone) = match finding.severity {
                StylesFindingSeverity::Error => ("Error", Tone::Red),
                StylesFindingSeverity::Warning => ("Warning", Tone::Warning),
                StylesFindingSeverity::Info => ("Info", Tone::Accent),
            };
            let st = p.status(tone);
            let badge = col().child(
                row().px(space::S1).radius(RADII.xs).fill(st.surface).child(text(word).font(t.mini).color(st.ink)),
            );
            let mut detail = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(space::S0_5)
                .child(text(finding.message.clone()).font(t.small).color(p.text).wrap());
            if finding.rule.is_some() || finding.path.is_some() {
                let mut meta = row().flex_wrap().gap(space::S2);
                if let Some(rule) = &finding.rule {
                    meta = meta.child(text(rule.clone()).font(t.code).color(p.text3));
                }
                if let Some(path) = &finding.path {
                    meta = meta.child(text(path.clone()).font(t.code).color(p.text3));
                }
                detail = detail.child(meta);
            }
            let mut item = col().key(format!("styles-finding-{idx}")).role("listitem").w_full().px(space::S3);
            if idx > 0 {
                item = item.child(el().w_full().h(1.0).fill(p.separator).a11y_hidden());
            }
            list = list.child(
                item.child(row().w_full().items_start().gap(space::S2).py(space::S2).child(badge).child(detail)),
            );
        }
        list
    };
    section_el(&format!("styles-{}", state.frame.id), "Findings", body, p, t)
}

pub(super) fn section_counts_view(model: &StylesModel, p: &Pal, t: &Type) -> El {
    let comp_names: HashSet<String> = model.components.iter().map(|c| c.name.to_lowercase()).collect();
    let unmatched_refs = model
        .component_refs
        .iter()
        .filter(|r| r.component_name.as_ref().is_none_or(|n| !comp_names.contains(&n.to_lowercase())))
        .count();
    let rows: [(&str, usize); 7] = [
        ("Colors", color_keys(model).len()),
        ("Typography", model.type_levels.len()),
        ("Rounded", model.rounded.len()),
        ("Spacing", model.spacing.len()),
        ("Components", model.components.len() + unmatched_refs),
        ("Guidance", model.prose.overview.len() + model.prose.dos_and_donts.len()),
        ("Findings", model.findings.len()),
    ];
    let mut list = col().role("list").w_full().gap(space::S2);
    for (name, count) in rows {
        list = list.child(
            row()
                .key(format!("styles-count-{name}"))
                .role("listitem")
                .w_full()
                .gap(space::S4)
                .child(text(name).font(t.heading1).color(p.text).grow(1.0))
                .child(text(count.to_string()).font(t.heading1).color(p.text2)),
        );
    }
    list
}

pub(super) fn live_variables_view(snapshot: &CssVarSnapshot, frame_w: f64, p: &Pal, t: &Type) -> El {
    if snapshot.colors.is_empty() && snapshot.lengths.is_empty() && snapshot.fonts.is_empty() && snapshot.other == 0 {
        return empty_line("No CSS variables on this page.", p, t);
    }
    let mut out = col().w_full().gap(space::S3);
    if !snapshot.colors.is_empty() {
        let cells = snapshot.colors.iter().map(|color| {
            row()
                .items_center()
                .gap(space::S2)
                .px(space::S2)
                .py(space::S1_5)
                .child(swatch_el(&color.hex, false, p))
                .child(color_text_el(color, p, t))
        });
        out = out.child(color_grid(cells.collect(), frame_w, p));
    }
    if !snapshot.lengths.is_empty() {
        let mut list = col().role("list").w_full().px(space::S3).py(space::S1).radius(RADII.menu).fill(p.well);
        for len in &snapshot.lengths {
            let px_text = if len.px.fract() == 0.0 { format!("{}px", len.px as i64) } else { format!("{}px", len.px) };
            list = list.child(
                row()
                    .role("listitem")
                    .w_full()
                    .gap(space::S2)
                    .py(space::S1)
                    .child(text(len.name.clone()).font(t.code).color(p.text).grow(1.0))
                    .child(text(px_text).font(t.code).color(p.text2)),
            );
        }
        out = out.child(list);
    }
    if !snapshot.fonts.is_empty() {
        let mut list = col().role("list").w_full().px(space::S3).py(space::S1).radius(RADII.menu).fill(p.well);
        for f in &snapshot.fonts {
            list = list.child(
                row()
                    .role("listitem")
                    .py(space::S1)
                    .child(text(format!("{}: {}", f.name, f.text)).font(t.code).color(p.text)),
            );
        }
        out = out.child(list);
    }
    if snapshot.other > 0 {
        let unit = if snapshot.other == 1 { "variable" } else { "variables" };
        out = out.child(text(format!("and {} other {unit}", snapshot.other)).font(t.small).color(p.text3));
    }
    out
}

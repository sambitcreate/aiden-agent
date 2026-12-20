//! Form Fill Specialist review card (`renderer/components/form-fill-approval.tsx`).
//!
//! Renders the target app/window, source document + sha256 prefix, fill/review counts,
//! deselectable checkboxes for every mutation row, skipped rows, and the no-submit statement.

use std::collections::BTreeSet;

use aiden_json::Value;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::control_shadows;
use aiden_ui::pal::{Pal, to_shadow};
use aiden_ui::{FocusExt, Type};
use rune::{El, col, el, icon, row, text};

use crate::{ApprovalsHost, PendingApproval};

/// One planned mutation row in a Form Fill approval card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillApprovalRow {
    pub order: usize,
    pub element_index: usize,
    pub label: String,
    pub value: String,
    pub source_label: String,
    pub source_line: usize,
}

/// One skipped field row in a Form Fill approval card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillSkippedRow {
    pub label: String,
    pub reason: String,
}

/// Validated `FormFillBatchApprovalDetails` parsed from `PendingApproval::details`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillBatchDetails {
    pub plan_id: String,
    pub source_document: String,
    pub source_hash_prefix: String,
    pub target_app: String,
    pub target_title: String,
    pub rows: Vec<FormFillApprovalRow>,
    pub skipped_rows: Vec<FormFillSkippedRow>,
    pub fill_count: usize,
    pub review_count: usize,
    pub submit_excluded: bool,
}

/// Inspection outcome for `form-fill-batch` approval details (fail-closed on malformed payloads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormFillApprovalState {
    NotFormFill,
    Valid(FormFillBatchDetails),
    Malformed,
}

/// Most rows, and most skipped rows, one review lists.
const MAX_ROWS: usize = 64;
/// The largest integer a JavaScript number holds exactly.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn has_exact_keys(record: &aiden_json::Object, keys: &[&str]) -> bool {
    record.len() == keys.len() && record.keys().all(|key| keys.contains(&key.as_str()))
}

/// `safeApprovalText`: what the card may show as written, or `None`.
fn safe_text(record: &aiden_json::Object, key: &str, limit: usize, multiline: bool) -> Option<String> {
    let value = record.get(key);
    crate::schedule::safe_approval_text(value, limit, multiline).then(|| value?.as_str().map(str::to_owned))?
}

fn safe_count(record: &aiden_json::Object, key: &str, least: usize) -> Option<usize> {
    let n = record.get(key)?.as_f64()?;
    let whole = n.fract() == 0.0 && (0.0..=MAX_SAFE_INTEGER).contains(&n);
    whole.then_some(n as usize).filter(|n| *n >= least)
}

/// Unicode `Cf`: characters that change how a value reads, or hide in it, without showing.
fn is_format_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0xAD | 0x600..=0x605
            | 0x61C
            | 0x6DD
            | 0x70F
            | 0x890..=0x891
            | 0x8E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

fn parse_row(value: &Value) -> Option<FormFillApprovalRow> {
    let row = value.as_object()?;
    if !has_exact_keys(row, &["order", "elementIndex", "label", "value", "sourceLabel", "sourceLine"]) {
        return None;
    }
    Some(FormFillApprovalRow {
        order: safe_count(row, "order", 0)?,
        element_index: safe_count(row, "elementIndex", 0)?,
        label: safe_text(row, "label", 256, false)?,
        value: safe_text(row, "value", 2_048, true).filter(|value| !value.chars().any(is_format_char))?,
        source_label: safe_text(row, "sourceLabel", 256, false)?,
        source_line: safe_count(row, "sourceLine", 1)?,
    })
}

fn parse_skipped_row(value: &Value) -> Option<FormFillSkippedRow> {
    let row = value.as_object()?;
    if !has_exact_keys(row, &["label", "reason"]) {
        return None;
    }
    Some(FormFillSkippedRow {
        label: safe_text(row, "label", 256, false)?,
        reason: safe_text(row, "reason", 256, false)?,
    })
}

fn bounded_rows<'a>(record: &'a aiden_json::Object, key: &str) -> Option<&'a [Value]> {
    let rows = record.get(key)?.as_array()?;
    (rows.len() <= MAX_ROWS).then_some(rows.as_slice())
}

fn parse_details(record: &aiden_json::Object) -> Option<FormFillBatchDetails> {
    const KEYS: [&str; 11] = [
        "kind",
        "planId",
        "sourceDocument",
        "sourceHashPrefix",
        "targetApp",
        "targetTitle",
        "rows",
        "skippedRows",
        "fillCount",
        "reviewCount",
        "submitExcluded",
    ];
    if !has_exact_keys(record, &KEYS) || record.get("submitExcluded").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let rows = bounded_rows(record, "rows")?.iter().map(parse_row).collect::<Option<Vec<_>>>()?;
    let skipped_rows =
        bounded_rows(record, "skippedRows")?.iter().map(parse_skipped_row).collect::<Option<Vec<_>>>()?;
    let source_hash_prefix = record.get("sourceHashPrefix")?.as_str()?;
    let is_hash = source_hash_prefix.len() == 12
        && source_hash_prefix.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !is_hash {
        return None;
    }
    Some(FormFillBatchDetails {
        plan_id: safe_text(record, "planId", 64, false)?,
        source_document: safe_text(record, "sourceDocument", 260, false)?,
        source_hash_prefix: source_hash_prefix.to_owned(),
        target_app: safe_text(record, "targetApp", 256, false)?,
        target_title: safe_text(record, "targetTitle", 256, false)?,
        fill_count: safe_count(record, "fillCount", 0).filter(|count| *count <= rows.len())?,
        review_count: safe_count(record, "reviewCount", 0)?,
        rows,
        skipped_rows,
        submit_excluded: true,
    })
}

/// Parses `form-fill-batch` approval details, refusing anything but exact provenance and safe
/// text (`isFormFillBatchApprovalDetails`).
pub fn inspect_form_fill_approval(pending: &PendingApproval) -> FormFillApprovalState {
    let Some(details) = pending.details.as_ref().and_then(Value::as_object) else {
        return FormFillApprovalState::NotFormFill;
    };
    if details.get("kind").and_then(Value::as_str) != Some("form-fill-batch") {
        return FormFillApprovalState::NotFormFill;
    }
    parse_details(details).map_or(FormFillApprovalState::Malformed, FormFillApprovalState::Valid)
}

/// Allow button label for a Form Fill review card (`Fill 1 field` / `Fill N fields`).
pub fn form_fill_allow_label(details: &FormFillBatchDetails, excluded: &BTreeSet<usize>) -> String {
    let included = details.rows.iter().filter(|r| !excluded.contains(&r.order)).count();
    format!("Fill {included} field{}", if included == 1 { "" } else { "s" })
}

fn with_shadows(mut e: El, shadows: Vec<rune::Shadow>) -> El {
    for s in shadows {
        e = e.box_shadow(s);
    }
    e
}

fn format_fields_summary(fill_count: usize, review_count: usize) -> String {
    if review_count > 0 {
        let verb = if review_count == 1 { "needs" } else { "need" };
        format!("{fill_count} to fill · {review_count} {verb} review")
    } else {
        format!("{fill_count} to fill")
    }
}

/// Renders the `FormFillApproval` body (matching `renderer/components/form-fill-approval.tsx`).
pub fn form_fill_approval_view<H: ApprovalsHost + 'static>(
    details: &FormFillBatchDetails,
    excluded: &BTreeSet<usize>,
    p: &Pal,
    t: &Type,
) -> El {
    let included_count = details.rows.iter().filter(|r| !excluded.contains(&r.order)).count();
    let fields_summary = format_fields_summary(details.fill_count, details.review_count);

    let meta_row = |dt: &'static str, dd: El| {
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(text(dt).font(t.small).color(p.text3).w(56.0).nowrap())
            .child(dd.grow(1.0).min_w(0.0))
    };

    let dl = col()
        .key("form-fill-meta")
        .w_full()
        .gap(4.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.control)
        .fill(p.well)
        .child(meta_row(
            "Target",
            text(format!("{} — {}", details.target_app, details.target_title)).font(t.small).color(p.text).wrap(),
        ))
        .child(meta_row(
            "Source",
            row()
                .flex_wrap()
                .items_center()
                .child(text(details.source_document.clone()).font(t.small).color(p.text))
                .child(text(format!(" · sha256 {}", details.source_hash_prefix)).font(t.small).color(p.text3)),
        ))
        .child(meta_row("Fields", text(fields_summary).font(t.small).color(p.text)));

    let mut body = col().key("approval-summary").w_full().mt(10.0).gap(10.0).child(dl);

    if !details.rows.is_empty() {
        let mut list = col()
            .key("form-fill-rows")
            .role("list")
            .label("Fields to fill")
            .w_full()
            .max_h(208.0)
            .scroll(rune::ScrollSpec::default())
            .gap(6.0)
            .px(12.0)
            .py(8.0)
            .radius(RADII.control)
            .fill(p.well);
        for item in &details.rows {
            let order = item.order;
            let checked = !excluded.contains(&order);
            let mut bx = el()
                .key(format!("form-fill-row-{order}-box"))
                .size(16.0, 16.0)
                .mt(2.0)
                .radius(aiden_ui::shape::TAILWIND_RADIUS_MD)
                .fill(if checked { p.fill_accent.rest } else { p.control_hover })
                .focus_default(p);
            if checked {
                bx = with_shadows(
                    bx.child(icon(&aiden_icons::lucide::CHECK, 12.0).color(p.fill_accent.foreground))
                        .items_center()
                        .justify_center(),
                    control_shadows(p),
                );
            } else {
                bx = with_shadows(bx, p.elevation.control_pressed.iter().map(to_shadow).collect())
                    .hover_fill(p.control_active);
            }

            let mono = t.small.family(t.code.family);
            let a11y_label = format!(
                "Fill {} → {} from “{}” · line {}",
                item.label, item.value, item.source_label, item.source_line
            );
            let detail_col = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .flex_wrap()
                        .items_center()
                        .gap(6.0)
                        .child(text(item.label.clone()).font(t.small).color(p.text))
                        .child(text("→").font(t.small).color(p.text3))
                        .child(text(item.value.clone()).font(mono).color(p.text).wrap()),
                )
                .child(
                    text(format!("from “{}” · line {}", item.source_label, item.source_line))
                        .font(t.mini)
                        .color(p.text3)
                        .wrap(),
                );

            let check_row = row()
                .key(format!("form-fill-row-{order}"))
                .role("checkbox")
                .label(a11y_label)
                .checked(checked)
                .focusable(true)
                .focus_default(p)
                .items_start()
                .gap(8.0)
                .w_full()
                .child(bx)
                .child(detail_col)
                .on_press(move |h: &mut H| {
                    let set = &mut h.approvals_mut().ui.form_fill_excluded;
                    if !set.remove(&order) {
                        set.insert(order);
                    }
                });

            list = list.child(el().role("listitem").w_full().child(check_row));
        }
        body = body.child(list);
    }

    if !details.skipped_rows.is_empty() {
        let mut skipped = col()
            .key("form-fill-skipped")
            .role("list")
            .label("Fields left unchanged")
            .w_full()
            .max_h(128.0)
            .scroll(rune::ScrollSpec::default())
            .gap(4.0)
            .px(12.0)
            .py(8.0)
            .radius(RADII.control)
            .fill(p.well);
        for (idx, item) in details.skipped_rows.iter().enumerate() {
            skipped = skipped.child(
                row()
                    .key(format!("form-fill-skipped-{idx}"))
                    .role("listitem")
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(text(item.label.clone()).font(t.small).color(p.text2).grow(1.0).min_w(0.0).wrap())
                    .child(text(item.reason.clone()).font(t.mini).color(p.text3).nowrap()),
            );
        }
        body = body.child(skipped);
    }

    let statement = format!(
        "This will not submit the form. Approval applies only to these {included_count} field{} in {}; every fill is verified after it is written, and Aiden stops on any unexpected change.",
        if included_count == 1 { "" } else { "s" },
        details.target_app,
    );
    body.child(text(statement).key("form-fill-no-submit").font(t.small).color(p.text2).wrap())
}

#[cfg(test)]
mod tests {
    use super::format_fields_summary;

    #[test]
    fn fields_summary_pluralizes_review_count() {
        assert_eq!(format_fields_summary(2, 0), "2 to fill");
        assert_eq!(format_fields_summary(2, 1), "2 to fill · 1 needs review");
        assert_eq!(format_fields_summary(2, 3), "2 to fill · 3 need review");
    }
}

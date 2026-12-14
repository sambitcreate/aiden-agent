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

fn non_empty_str<'a>(obj: &'a aiden_json::Object, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn non_neg_usize(obj: &aiden_json::Object, key: &str) -> Option<usize> {
    let n = obj.get(key).and_then(Value::as_f64)?;
    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 {
        return None;
    }
    Some(n as usize)
}

/// Parses and validates `form-fill-batch` approval details (matching TS `isFormFillBatchApprovalDetails`).
pub fn inspect_form_fill_approval(pending: &PendingApproval) -> FormFillApprovalState {
    let details = pending.details.as_ref().and_then(Value::as_object);
    let claimed = details.and_then(|d| d.get("kind")).and_then(Value::as_str) == Some("form-fill-batch");
    if !claimed {
        return FormFillApprovalState::NotFormFill;
    }
    let Some(d) = details else {
        return FormFillApprovalState::Malformed;
    };
    let (Some(plan_id), Some(source_document), Some(source_hash_prefix), Some(target_app)) = (
        non_empty_str(d, "planId"),
        non_empty_str(d, "sourceDocument"),
        non_empty_str(d, "sourceHashPrefix"),
        non_empty_str(d, "targetApp"),
    ) else {
        return FormFillApprovalState::Malformed;
    };
    let Some(target_title) = d.get("targetTitle").and_then(Value::as_str) else {
        return FormFillApprovalState::Malformed;
    };
    let Some(raw_rows) = d.get("rows").and_then(Value::as_array) else {
        return FormFillApprovalState::Malformed;
    };
    let Some(raw_skipped) = d.get("skippedRows").and_then(Value::as_array) else {
        return FormFillApprovalState::Malformed;
    };
    let (Some(fill_count), Some(review_count), Some(submit_excluded)) = (
        non_neg_usize(d, "fillCount"),
        non_neg_usize(d, "reviewCount"),
        d.get("submitExcluded").and_then(Value::as_bool),
    ) else {
        return FormFillApprovalState::Malformed;
    };
    if !submit_excluded {
        return FormFillApprovalState::Malformed;
    }

    let mut rows = Vec::with_capacity(raw_rows.len());
    for item in raw_rows {
        let Some(r) = item.as_object() else {
            return FormFillApprovalState::Malformed;
        };
        let (Some(order), Some(element_index), Some(label), Some(value), Some(source_label), Some(source_line)) = (
            non_neg_usize(r, "order"),
            non_neg_usize(r, "elementIndex"),
            r.get("label").and_then(Value::as_str),
            r.get("value").and_then(Value::as_str),
            r.get("sourceLabel").and_then(Value::as_str),
            non_neg_usize(r, "sourceLine"),
        ) else {
            return FormFillApprovalState::Malformed;
        };
        rows.push(FormFillApprovalRow {
            order,
            element_index,
            label: label.to_owned(),
            value: value.to_owned(),
            source_label: source_label.to_owned(),
            source_line,
        });
    }

    let mut skipped_rows = Vec::with_capacity(raw_skipped.len());
    for item in raw_skipped {
        let Some(r) = item.as_object() else {
            return FormFillApprovalState::Malformed;
        };
        let (Some(label), Some(reason)) =
            (r.get("label").and_then(Value::as_str), r.get("reason").and_then(Value::as_str))
        else {
            return FormFillApprovalState::Malformed;
        };
        skipped_rows.push(FormFillSkippedRow { label: label.to_owned(), reason: reason.to_owned() });
    }

    FormFillApprovalState::Valid(FormFillBatchDetails {
        plan_id: plan_id.to_owned(),
        source_document: source_document.to_owned(),
        source_hash_prefix: source_hash_prefix.to_owned(),
        target_app: target_app.to_owned(),
        target_title: target_title.to_owned(),
        rows,
        skipped_rows,
        fill_count,
        review_count,
        submit_excluded,
    })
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

/// Renders the `FormFillApproval` body (matching `renderer/components/form-fill-approval.tsx`).
pub fn form_fill_approval_view<H: ApprovalsHost + 'static>(
    details: &FormFillBatchDetails,
    excluded: &BTreeSet<usize>,
    p: &Pal,
    t: &Type,
) -> El {
    let included_count = details.rows.iter().filter(|r| !excluded.contains(&r.order)).count();
    let fields_summary = if details.review_count > 0 {
        format!("{} to fill · {} need review", details.fill_count, details.review_count)
    } else {
        format!("{} to fill", details.fill_count)
    };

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

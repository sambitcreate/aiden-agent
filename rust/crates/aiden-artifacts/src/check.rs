//! Static & dry-run page check for workspace artifacts and inline native visuals
//! (`main/services/workspace-artifacts/check.ts`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use aiden_genui_core::aiden_ui::evaluate::{AidenUiRead, AidenUiReadStopped, display_string, evaluate_with_read};
use aiden_genui_core::aiden_ui::{
    AIDEN_UI_LIMITS, AidenUiActionV1, AidenUiExprV1, AidenUiNodeV1, AidenUiPropValueV1, AidenUiScope, ChatUiVisualV1,
    catalog_entry, evaluate, truthy,
};
use indexmap::{IndexMap, IndexSet};
use regex::Regex;
use serde_json::Value;

use crate::check_report::{CheckReport, format_check_report};
use crate::types::{
    WorkspaceArtifactActionV1, WorkspaceArtifactSnapshotV1, WorkspaceArtifactSourceResultV1,
    WorkspaceArtifactSourceStatus, WorkspaceArtifactSourceV1, workspace_artifact_data_json,
};

const MAX_NAMES_SHOWN: usize = 12;
const DEADLINE_MS: u64 = 250;
const LIST_SAMPLE: usize = 50;
const RENDER_BUDGET_NODES: usize = AIDEN_UI_LIMITS.nodes * 2;
const RENDER_BUDGET_ITERATIONS: usize = AIDEN_UI_LIMITS.each_iterations * 4;

static SHOWABLE_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\w$-]{1,40}$").unwrap_or_else(|_| unreachable!()));
static PLAIN_PROP_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_]\w{0,39}$").unwrap_or_else(|_| unreachable!()));

/// Result of [`check_workspace_artifact_page`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceArtifactPageCheck {
    /// Problems to fix, one sentence each.
    pub findings: Vec<String>,
    /// What could not be checked.
    pub unchecked: Vec<String>,
}

#[derive(Clone, Copy)]
enum ListField {
    Fixed(&'static str),
    FromProp { prop: &'static str, fallback: &'static str },
}

#[derive(Clone, Copy)]
enum ListKind {
    Object,
    Number,
    Any,
}

#[derive(Clone, Copy)]
struct ListShape {
    item: &'static str,
    kind: ListKind,
    needs: &'static [ListField],
}

fn list_shape_for(component: &str, prop: &str) -> Option<ListShape> {
    const OPTIONS: ListShape = ListShape { item: "{value, label} or a plain value", kind: ListKind::Any, needs: &[] };
    match (component, prop) {
        ("Table", "rows") => Some(ListShape { item: "{column: value}", kind: ListKind::Object, needs: &[] }),
        ("Table", "columns") => Some(ListShape {
            item: "{key, label?, format?, align?}",
            kind: ListKind::Object,
            needs: &[ListField::Fixed("key")],
        }),
        ("KeyValue", "items") => {
            Some(ListShape { item: "{label, value}", kind: ListKind::Object, needs: &[ListField::Fixed("label")] })
        }
        ("Checklist", "items") => {
            Some(ListShape { item: "{label, done}", kind: ListKind::Object, needs: &[ListField::Fixed("label")] })
        }
        ("Timeline", "items") => Some(ListShape {
            item: "{title, time?, description?}",
            kind: ListKind::Object,
            needs: &[ListField::Fixed("title")],
        }),
        ("Chart", "data") => {
            Some(ListShape { item: "{<x field>: label, <y field>: number}", kind: ListKind::Object, needs: &[] })
        }
        ("BarList", "items") => Some(ListShape {
            item: "{label, value} (other field names via label= and value=)",
            kind: ListKind::Object,
            needs: &[
                ListField::FromProp { prop: "label", fallback: "label" },
                ListField::FromProp { prop: "value", fallback: "value" },
            ],
        }),
        ("Heatmap", "rows") => Some(ListShape {
            item: "{x, y, value} (other field names via x=, y= and value=)",
            kind: ListKind::Object,
            needs: &[
                ListField::FromProp { prop: "x", fallback: "x" },
                ListField::FromProp { prop: "y", fallback: "y" },
                ListField::FromProp { prop: "value", fallback: "value" },
            ],
        }),
        ("Sparkline", "values") => Some(ListShape { item: "number", kind: ListKind::Number, needs: &[] }),
        ("Segmented" | "Tabs" | "RadioGroup" | "Select", "options") => Some(OPTIONS),
        _ => None,
    }
}

fn preserve_whitespace(name: &str) -> bool {
    matches!(name, "Code" | "Markdown" | "Math" | "Data")
}

fn list_names<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let all: Vec<&str> = names.into_iter().collect();
    let shown: Vec<String> = all
        .iter()
        .copied()
        .filter(|n| SHOWABLE_NAME.is_match(n))
        .take(MAX_NAMES_SHOWN)
        .map(|n| serde_json::to_string(n).unwrap_or_default())
        .collect();
    let rest = all.len().saturating_sub(shown.len());
    let tail =
        if rest > 0 { format!("{}{rest} more", if shown.is_empty() { "" } else { " and " }) } else { String::new() };
    format!("{}{tail}", shown.join(", "))
}

fn describe_expr(expr: &AidenUiExprV1) -> String {
    match expr {
        AidenUiExprV1::Var { name } => format!("${name}"),
        AidenUiExprV1::Get { of, key } => {
            if let AidenUiExprV1::Lit { v: Value::String(s) } = key.as_ref()
                && PLAIN_PROP_KEY.is_match(s)
            {
                return format!("{}.{s}", describe_expr(of));
            }
            if let AidenUiExprV1::Lit { v: Value::Number(n) } = key.as_ref() {
                return format!("{}[{n}]", describe_expr(of));
            }
            format!("{}[…]", describe_expr(of))
        }
        AidenUiExprV1::Call { func, .. } => format!("{func}(…)"),
        AidenUiExprV1::Json { v } => if v.is_array() { "[…]" } else { "{…}" }.to_owned(),
        AidenUiExprV1::Lit { v } => {
            let text = serde_json::to_string(v).unwrap_or_default();
            if text.len() > 40 { "…".to_owned() } else { text }
        }
        _ => "…".to_owned(),
    }
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Array(_) => "a list",
        Value::Null => "null",
        Value::String(_) => "text",
        Value::Number(_) => "a number",
        Value::Bool(_) => "true/false",
        Value::Object(_) => "an object",
    }
}

fn item_kind_of(value: &Value) -> &'static str {
    match value {
        Value::Array(_) => "list",
        Value::Null => "null",
        Value::String(_) => "text",
        Value::Number(_) => "number",
        Value::Bool(_) => "true/false",
        Value::Object(_) => "object",
    }
}

fn is_number_like(value: &Value) -> bool {
    match value {
        Value::Number(n) => n.as_f64().is_some_and(f64::is_finite),
        Value::String(s) => !s.trim().is_empty() && s.trim().parse::<f64>().is_ok_and(f64::is_finite),
        _ => false,
    }
}

fn list_shape_finding(
    node: &AidenUiNodeV1,
    prop: &str,
    expr: &AidenUiExprV1,
    value: Option<&Value>,
    shape: ListShape,
    scope: &AidenUiScope,
) -> Option<String> {
    let value = value?;
    if value.is_null() {
        return None;
    }
    let where_str = if matches!(expr, AidenUiExprV1::Lit { .. }) {
        format!("<{} {prop}>", node.t)
    } else {
        format!("<{} {prop}={{{}}}>", node.t, describe_expr(expr))
    };
    let want = match shape.kind {
        ListKind::Number => "a list of numbers".to_owned(),
        _ => format!("a list of {}", shape.item),
    };
    let Some(arr) = value.as_array() else {
        let lists: Vec<&str> = value
            .as_object()
            .map(|o| o.iter().filter_map(|(k, v)| v.is_array().then_some(k.as_str())).collect())
            .unwrap_or_default();
        let extra =
            if lists.is_empty() { String::new() } else { format!("; its list fields are {}", list_names(lists)) };
        return Some(format!("{where_str} got {}, not {want}{extra}.", kind_of(value)));
    };
    let sample = &arr[..arr.len().min(LIST_SAMPLE)];
    match shape.kind {
        ListKind::Number => {
            if let Some(wrong) = sample.iter().find(|item| !is_number_like(item)) {
                return Some(format!("{where_str} holds {} items; give it {want}.", item_kind_of(wrong)));
            }
            None
        }
        ListKind::Any => None,
        ListKind::Object => {
            if let Some(wrong) = sample.iter().find(|item| !item.is_object()) {
                return Some(format!(
                    "{where_str} holds {} items, so those rows draw empty; give each item as {}.",
                    item_kind_of(wrong),
                    shape.item
                ));
            }
            if sample.is_empty() || shape.needs.is_empty() {
                return None;
            }
            let fields: Vec<String> = shape
                .needs
                .iter()
                .map(|field| match field {
                    ListField::Fixed(name) => (*name).to_owned(),
                    ListField::FromProp { prop: p_name, fallback } => {
                        let named = node.p.as_ref().and_then(|p| p.get(*p_name)).and_then(AidenUiPropValueV1::as_expr);
                        let resolved = named.map(|e| display_string(evaluate(e, scope).as_ref())).unwrap_or_default();
                        if resolved.is_empty() { (*fallback).to_owned() } else { resolved }
                    }
                })
                .collect();
            let missing: Vec<&str> = fields
                .iter()
                .map(String::as_str)
                .filter(|f| !sample.iter().any(|item| item.as_object().is_some_and(|o| o.contains_key(*f))))
                .collect();
            if missing.is_empty() {
                return None;
            }
            let mut has: IndexSet<&str> = IndexSet::new();
            for item in sample {
                if let Some(obj) = item.as_object() {
                    for k in obj.keys() {
                        if has.len() >= MAX_NAMES_SHOWN * 4 {
                            break;
                        }
                        has.insert(k.as_str());
                    }
                }
            }
            let names: Vec<String> = missing
                .iter()
                .map(|f| {
                    if SHOWABLE_NAME.is_match(f) {
                        serde_json::to_string(f).unwrap_or_else(|_| "that".to_owned())
                    } else {
                        "that".to_owned()
                    }
                })
                .collect();
            let has_str = if has.is_empty() {
                String::new()
            } else {
                format!(" (they have {})", list_names(has.iter().copied()))
            };
            Some(format!(
                "{where_str} items have no {} field, so they draw empty{has_str}; give each item as {}.",
                names.join(" or "),
                shape.item
            ))
        }
    }
}

fn root_name(expr: &AidenUiExprV1) -> Option<&str> {
    match expr {
        AidenUiExprV1::Var { name } => Some(name.as_str()),
        AidenUiExprV1::Get { of, .. } => root_name(of),
        _ => None,
    }
}

fn action_exprs(action: &AidenUiActionV1) -> Vec<&AidenUiExprV1> {
    match action {
        AidenUiActionV1::Set { value, .. } => vec![value],
        AidenUiActionV1::Open { url } => vec![url],
        AidenUiActionV1::Run { a, .. } => a.iter().collect(),
        AidenUiActionV1::Send { text } | AidenUiActionV1::Copy { text } | AidenUiActionV1::Compose { text } => {
            vec![text]
        }
    }
}

fn is_null_lit(expr: &AidenUiExprV1) -> bool {
    matches!(expr, AidenUiExprV1::Lit { v: Value::Null })
}

fn expr_ptr(expr: &AidenUiExprV1) -> usize {
    std::ptr::from_ref(expr) as usize
}

fn scan_expr<'a>(expr: &'a AidenUiExprV1, test: bool, names: &mut HashSet<&'a str>, guards: &mut HashSet<usize>) {
    match expr {
        AidenUiExprV1::Var { name } => {
            names.insert(name.as_str());
        }
        AidenUiExprV1::Get { of, key } => {
            if test {
                guards.insert(expr_ptr(expr));
            }
            scan_expr(of, false, names, guards);
            scan_expr(key, false, names, guards);
        }
        AidenUiExprV1::Not { e } => scan_expr(e, true, names, guards),
        AidenUiExprV1::If { test: t, then, otherwise } => {
            scan_expr(t, true, names, guards);
            scan_expr(then, test, names, guards);
            scan_expr(otherwise, test, names, guards);
        }
        AidenUiExprV1::Bin { o, l, r } => {
            let logical = o == "&&" || o == "||";
            let null_check = (o == "==" || o == "!=") && (is_null_lit(l) || is_null_lit(r));
            scan_expr(l, logical || null_check, names, guards);
            scan_expr(r, if logical { test } else { null_check }, names, guards);
        }
        AidenUiExprV1::Call { a, .. } => {
            for arg in a {
                scan_expr(arg, false, names, guards);
            }
        }
        AidenUiExprV1::Lit { .. } | AidenUiExprV1::Json { .. } => {}
    }
}

fn for_each_node<'a>(nodes: &'a [AidenUiNodeV1], visit: &mut dyn FnMut(&'a AidenUiNodeV1)) {
    for node in nodes {
        visit(node);
        if let Some(ref children) = node.c {
            for_each_node(children, visit);
        }
    }
}

fn reads_anything(nodes: Option<&[AidenUiNodeV1]>) -> bool {
    let mut found = false;
    if let Some(list) = nodes {
        for_each_node(list, &mut |node| {
            if node.e.is_some()
                || node.p.as_ref().is_some_and(|p| {
                    p.values().any(|v| v.as_expr().is_some_and(|e| !matches!(e, AidenUiExprV1::Lit { .. })))
                })
            {
                found = true;
            }
        });
    }
    found
}

struct MemberTally<'a> {
    expr: &'a AidenUiExprV1,
    of: &'a AidenUiExprV1,
    key: Option<Value>,
    found: usize,
    missing: usize,
    on_list: usize,
    on_text: usize,
    fields: IndexSet<String>,
}

fn add_unique(into: &mut Vec<String>, message: String) {
    if !into.contains(&message) {
        into.push(message);
    }
}

/// `checkWorkspaceArtifactPage(artifact, results, now)`.
pub fn check_workspace_artifact_page(
    visual: &ChatUiVisualV1,
    sources: &[WorkspaceArtifactSourceV1],
    actions: &[WorkspaceArtifactActionV1],
    results: Option<&IndexMap<String, WorkspaceArtifactSourceResultV1>>,
    now: &dyn Fn() -> u64,
) -> WorkspaceArtifactPageCheck {
    let mut findings: Vec<String> = Vec::new();
    let mut unchecked: Vec<String> = Vec::new();

    let mut named: HashSet<&str> = HashSet::new();
    let mut guards: HashSet<usize> = HashSet::new();
    let mut runs: Vec<(&str, usize)> = Vec::new();
    let root_slice = std::slice::from_ref(&visual.tree);
    for_each_node(root_slice, &mut |node| {
        if let Some(ref e) = node.e {
            scan_expr(e, false, &mut named, &mut guards);
        }
        if let Some(ref props) = node.p {
            for (prop, value) in props {
                match value {
                    AidenUiPropValueV1::Action(act) => {
                        if let AidenUiActionV1::Run { name, a } = act {
                            runs.push((name.as_str(), a.len()));
                        }
                        for e in action_exprs(act) {
                            scan_expr(e, false, &mut named, &mut guards);
                        }
                    }
                    AidenUiPropValueV1::Expr(e) => {
                        scan_expr(e, node.t == "If" && prop == "test", &mut named, &mut guards);
                    }
                }
            }
        }
    });

    for (name, arg_count) in runs {
        if let Some(action) = actions.iter().find(|a| a.name == name) {
            if arg_count != action.params.len() {
                let plural = if arg_count == 1 { "" } else { "s" };
                add_unique(
                    &mut findings,
                    format!(
                        "run(\"{name}\") passes {arg_count} value{plural}, but the action takes {}.",
                        action.params.len()
                    ),
                );
            }
        } else {
            let declared: Vec<&str> = actions.iter().map(|a| a.name.as_str()).collect();
            let extra =
                if declared.is_empty() { String::new() } else { format!(" (actions: {})", declared.join(", ")) };
            add_unique(&mut findings, format!("run(\"{name}\") names no action on this page{extra}."));
        }
    }
    for source in sources {
        if !named.contains(source.name()) {
            add_unique(
                &mut findings,
                format!("Source \"{}\" is never read; bind it in markup as ${}.", source.name(), source.name()),
            );
        }
    }

    let not_loaded: IndexSet<&str> = sources
        .iter()
        .filter(|s| {
            results.and_then(|r| r.get(s.name())).is_none_or(|res| res.status != WorkspaceArtifactSourceStatus::Ok)
        })
        .map(WorkspaceArtifactSourceV1::name)
        .collect();
    for &name in &not_loaded {
        if named.contains(name) {
            add_unique(&mut unchecked, format!("${name} did not load"));
        }
    }

    let snapshot = results.map(|r| WorkspaceArtifactSnapshotV1 {
        file_policy_version: None,
        revision: 0,
        refreshed_at: 0,
        sources: r.clone(),
    });
    let mut vars: IndexMap<String, Value> = IndexMap::new();
    if let Some(dj) = workspace_artifact_data_json(visual, sources, snapshot.as_ref())
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&dj)
    {
        for (k, v) in map {
            vars.insert(k, v);
        }
    }
    if let Some(ref state) = visual.state {
        for (k, v) in state {
            vars.insert(k.clone(), v.clone());
        }
    }

    let dropped: Vec<&str> = sources
        .iter()
        .filter(|s| !not_loaded.contains(s.name()) && !vars.contains_key(s.name()))
        .map(WorkspaceArtifactSourceV1::name)
        .collect();
    if !dropped.is_empty() {
        let quoted = dropped.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", ");
        add_unique(
            &mut findings,
            format!(
                "The sources' data is too large to show together, so the tab shows none of it; select fewer fields or rows in {quoted}."
            ),
        );
    }
    let dropped_names: HashSet<&str> = dropped.into_iter().collect();

    let deadline = now().saturating_add(DEADLINE_MS);
    let mut missing_vars: IndexSet<String> = IndexSet::new();
    let mut members_order: Vec<usize> = Vec::new();
    let mut members: HashMap<usize, MemberTally<'_>> = HashMap::new();
    let mut hidden_branches = 0usize;
    let mut cut_short = false;
    let mut timed_out = false;
    let mut budget_nodes = RENDER_BUDGET_NODES;
    let mut budget_iterations = RENDER_BUDGET_ITERATIONS;

    #[allow(clippy::too_many_arguments)]
    fn read_expr<'a>(
        expr: &'a AidenUiExprV1,
        scope: &AidenUiScope,
        now: &dyn Fn() -> u64,
        deadline: u64,
        dropped_names: &HashSet<&str>,
        not_loaded: &IndexSet<&str>,
        missing_vars: &mut IndexSet<String>,
        members_order: &mut Vec<usize>,
        members: &mut HashMap<usize, MemberTally<'a>>,
    ) -> Result<Option<Value>, ()> {
        let mut timed = false;
        let result = evaluate_with_read(expr, scope, &mut |read| {
            if now() > deadline {
                timed = true;
                return Err(AidenUiReadStopped);
            }
            match read {
                AidenUiRead::Var { name, found, .. } => {
                    if !found && !dropped_names.contains(name) {
                        missing_vars.insert(name.to_owned());
                    }
                }
                AidenUiRead::Get { expr: get_expr, object, key, value } => {
                    let root = root_name(get_expr);
                    if root.is_some_and(|r| not_loaded.contains(r)) {
                        return Ok(());
                    }
                    let AidenUiExprV1::Get { of, .. } = get_expr else { return Ok(()) };
                    let ptr = expr_ptr(get_expr);
                    let tally = members.entry(ptr).or_insert_with(|| {
                        members_order.push(ptr);
                        MemberTally {
                            expr: get_expr,
                            of,
                            key: key.cloned(),
                            found: 0,
                            missing: 0,
                            on_list: 0,
                            on_text: 0,
                            fields: IndexSet::new(),
                        }
                    });
                    if value.is_some() {
                        tally.found += 1;
                    } else if let Some(Value::Array(_)) = object {
                        if matches!(key, Some(Value::String(_))) {
                            tally.on_list += 1;
                        }
                    } else if let Some(Value::String(_)) = object {
                        if matches!(key, Some(Value::String(s)) if s == "length") {
                            tally.on_text += 1;
                        }
                    } else if let Some(Value::Object(obj)) = object
                        && matches!(key, Some(Value::String(_) | Value::Number(_)))
                    {
                        tally.missing += 1;
                        for field in obj.keys() {
                            if tally.fields.len() >= MAX_NAMES_SHOWN * 4 {
                                break;
                            }
                            tally.fields.insert(field.clone());
                        }
                    }
                }
            }
            Ok(())
        });
        if timed { Err(()) } else { Ok(result.ok().flatten()) }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk<'a>(
        nodes: Option<&'a [AidenUiNodeV1]>,
        scope: &AidenUiScope,
        now: &dyn Fn() -> u64,
        deadline: u64,
        dropped_names: &HashSet<&str>,
        not_loaded: &IndexSet<&str>,
        missing_vars: &mut IndexSet<String>,
        members_order: &mut Vec<usize>,
        members: &mut HashMap<usize, MemberTally<'a>>,
        findings: &mut Vec<String>,
        unchecked: &mut Vec<String>,
        hidden_branches: &mut usize,
        cut_short: &mut bool,
        budget_nodes: &mut usize,
        budget_iterations: &mut usize,
    ) -> Result<(), ()> {
        let Some(nodes) = nodes else { return Ok(()) };
        for node in nodes {
            if now() > deadline {
                return Err(());
            }
            if *budget_nodes == 0 {
                *cut_short = true;
                return Ok(());
            }
            *budget_nodes -= 1;
            if node.t == "#text" {
                continue;
            }
            if node.t == "#expr" {
                if let Some(ref e) = node.e {
                    let _ = read_expr(
                        e,
                        scope,
                        now,
                        deadline,
                        dropped_names,
                        not_loaded,
                        missing_vars,
                        members_order,
                        members,
                    )?;
                }
                continue;
            }
            if node.t == "If" {
                let test = node.p.as_ref().and_then(|p| p.get("test")).and_then(AidenUiPropValueV1::as_expr);
                let passes = match test {
                    Some(t) => truthy(
                        read_expr(
                            t,
                            scope,
                            now,
                            deadline,
                            dropped_names,
                            not_loaded,
                            missing_vars,
                            members_order,
                            members,
                        )?
                        .as_ref(),
                    ),
                    None => false,
                };
                if passes {
                    walk(
                        node.c.as_deref(),
                        scope,
                        now,
                        deadline,
                        dropped_names,
                        not_loaded,
                        missing_vars,
                        members_order,
                        members,
                        findings,
                        unchecked,
                        hidden_branches,
                        cut_short,
                        budget_nodes,
                        budget_iterations,
                    )?;
                } else if reads_anything(node.c.as_deref()) {
                    *hidden_branches += 1;
                }
                continue;
            }
            if node.t == "Each" {
                let source = node.p.as_ref().and_then(|p| p.get("in")).and_then(AidenUiPropValueV1::as_expr);
                let list_val = match source {
                    Some(s) => read_expr(
                        s,
                        scope,
                        now,
                        deadline,
                        dropped_names,
                        not_loaded,
                        missing_vars,
                        members_order,
                        members,
                    )?,
                    None => None,
                };
                let Some(Value::Array(list)) = list_val else {
                    if let (Some(src), Some(Value::Object(obj))) = (source, list_val.as_ref()) {
                        let lists: Vec<&str> =
                            obj.iter().filter_map(|(k, v)| v.is_array().then_some(k.as_str())).collect();
                        let extra = if lists.is_empty() {
                            String::new()
                        } else {
                            format!("; its list fields are {}", list_names(lists))
                        };
                        add_unique(
                            findings,
                            format!("<Each in={{{}}}> got an object, not a list{extra}.", describe_expr(src)),
                        );
                    }
                    continue;
                };
                if list.is_empty() {
                    if reads_anything(node.c.as_deref()) {
                        let src_desc = source.map_or_else(|| "…".to_owned(), describe_expr);
                        add_unique(unchecked, format!("the rows of <Each in={{{src_desc}}}> (the list was empty)"));
                    }
                    continue;
                }
                let as_expr = node.p.as_ref().and_then(|p| p.get("as")).and_then(AidenUiPropValueV1::as_expr);
                let name = as_expr
                    .map(|e| display_string(evaluate(e, scope).as_ref()))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "item".to_owned());
                let idx_key = format!("{name}Index");
                for (index, item) in list.iter().take(AIDEN_UI_LIMITS.each_iterations).enumerate() {
                    if *budget_iterations == 0 || *budget_nodes == 0 {
                        *cut_short = true;
                        break;
                    }
                    *budget_iterations -= 1;
                    let mut child_scope = scope.clone();
                    child_scope.vars.insert(name.clone(), item.clone());
                    child_scope.vars.insert(idx_key.clone(), Value::from(index as u64));
                    walk(
                        node.c.as_deref(),
                        &child_scope,
                        now,
                        deadline,
                        dropped_names,
                        not_loaded,
                        missing_vars,
                        members_order,
                        members,
                        findings,
                        unchecked,
                        hidden_branches,
                        cut_short,
                        budget_nodes,
                        budget_iterations,
                    )?;
                }
                continue;
            }
            if catalog_entry(&node.t).is_none() {
                continue;
            }
            if let Some(ref props) = node.p {
                for (prop, value) in props {
                    match value {
                        AidenUiPropValueV1::Action(act) => {
                            for e in action_exprs(act) {
                                let _ = read_expr(
                                    e,
                                    scope,
                                    now,
                                    deadline,
                                    dropped_names,
                                    not_loaded,
                                    missing_vars,
                                    members_order,
                                    members,
                                )?;
                            }
                        }
                        AidenUiPropValueV1::Expr(e) => {
                            let result = read_expr(
                                e,
                                scope,
                                now,
                                deadline,
                                dropped_names,
                                not_loaded,
                                missing_vars,
                                members_order,
                                members,
                            )?;
                            if let Some(shape) = list_shape_for(&node.t, prop)
                                && let Some(finding) = list_shape_finding(node, prop, e, result.as_ref(), shape, scope)
                            {
                                add_unique(findings, finding);
                            }
                        }
                    }
                }
            }
            if !preserve_whitespace(&node.t) {
                walk(
                    node.c.as_deref(),
                    scope,
                    now,
                    deadline,
                    dropped_names,
                    not_loaded,
                    missing_vars,
                    members_order,
                    members,
                    findings,
                    unchecked,
                    hidden_branches,
                    cut_short,
                    budget_nodes,
                    budget_iterations,
                )?;
            }
        }
        Ok(())
    }

    let root_scope = AidenUiScope { vars, ..AidenUiScope::default() };
    if walk(
        visual.tree.c.as_deref(),
        &root_scope,
        now,
        deadline,
        &dropped_names,
        &not_loaded,
        &mut missing_vars,
        &mut members_order,
        &mut members,
        &mut findings,
        &mut unchecked,
        &mut hidden_branches,
        &mut cut_short,
        &mut budget_nodes,
        &mut budget_iterations,
    )
    .is_err()
    {
        timed_out = true;
    }
    if timed_out {
        add_unique(&mut unchecked, "the rest of the page (the check ran out of time)".to_owned());
    }
    if cut_short {
        add_unique(&mut unchecked, "the rest of the page (too large to draw in full)".to_owned());
    }
    if hidden_branches > 0 {
        let plural = if hidden_branches == 1 { "" } else { "es" };
        add_unique(&mut unchecked, format!("{hidden_branches} <If> branch{plural} hidden with this data"));
    }

    let source_prefix = if sources.is_empty() { "" } else { "a source, " };
    for name in missing_vars {
        add_unique(
            &mut findings,
            format!("${name} is not {source_prefix}a <Data> value or a state key, so it is always empty."),
        );
    }
    for ptr in members_order {
        let Some(tally) = members.get(&ptr) else { continue };
        if tally.found > 0 || guards.contains(&ptr) {
            continue;
        }
        let where_str = describe_expr(tally.expr);
        let of_str = describe_expr(tally.of);
        if tally.on_list > 0 {
            let msg = if matches!(tally.key.as_ref(), Some(Value::String(s)) if s == "length") {
                format!("{where_str} is always empty: lists have no .length; use len({of_str}).")
            } else {
                format!(
                    "{where_str} is always empty: {of_str} is a list; loop over it with <Each> or pick one item by index."
                )
            };
            add_unique(&mut findings, msg);
        } else if tally.on_text > 0 {
            add_unique(&mut findings, format!("{where_str} is always empty: text has no .length; use len({of_str})."));
        } else if tally.missing > 0 {
            let key_label = match tally.key.as_ref() {
                Some(Value::String(s)) if SHOWABLE_NAME.is_match(s) => format!("\"{s}\""),
                _ => "that".to_owned(),
            };
            let has_str = if tally.fields.is_empty() {
                String::new()
            } else {
                format!(" (it has {})", list_names(tally.fields.iter().map(String::as_str)))
            };
            add_unique(
                &mut findings,
                format!("{where_str} is always empty: the data has no {key_label} field{has_str}."),
            );
        }
    }

    WorkspaceArtifactPageCheck { findings, unchecked }
}

/// `describeWorkspaceArtifactPageCheck(check)`.
pub fn describe_workspace_artifact_page_check(check: &WorkspaceArtifactPageCheck) -> String {
    format_check_report(&CheckReport {
        label: "Page check",
        findings: &check.findings,
        fix: "Fix them, then update the page.",
        unchecked: &check.unchecked,
        clean: check.unchecked.is_empty().then_some("every value the page reads was found"),
    })
}

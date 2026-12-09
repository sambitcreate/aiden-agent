//! AUM compiler (`renderer/shared/aiden-ui/compile.ts`).

use std::collections::HashSet;

use indexmap::IndexMap;
use serde_json::Value;

use crate::aiden_ui::catalog::{
    CatalogEntry, ChildrenPolicy, PropKind, catalog_entry, is_aiden_ui_icon, preserves_whitespace,
};
use crate::aiden_ui::evaluate::AidenUiScope;
use crate::aiden_ui::expression::{ParsedExpression, is_aiden_ui_name, parse_expression};
use crate::aiden_ui::fallback_text::{FallbackTextOptions, fallback_text_for};
use crate::aiden_ui::parse::{AumAttr, AumAttrValue, AumElement, AumNode, parse_aum};
use crate::aiden_ui::types::{
    AIDEN_UI_LIMITS, AidenUiActionV1, AidenUiDiagnostic, AidenUiDiagnosticCode, AidenUiExprV1, AidenUiNodeV1,
    AidenUiPropValueV1,
};
use crate::aiden_ui::visual::keys_are_wire_safe_serde;

/// `MAX_TEXT_CHARS`.
pub const MAX_TEXT_CHARS: usize = 8000;
/// `MAX_RUN_ARGUMENTS`.
pub const MAX_RUN_ARGUMENTS: usize = 8;
/// `INLINE_ELEMENTS`.
pub const INLINE_ELEMENTS: [&str; 4] = ["Kbd", "Badge", "Icon", "Math"];
/// `RESERVED_DATA_NAMES`.
pub const RESERVED_DATA_NAMES: [&str; 3] = ["__proto__", "constructor", "prototype"];

/// `RUN_ACTION_NAME`.
pub fn is_run_action_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 40
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

/// Options for `compile_aum`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CompileAumOptions {
    /// Draft mode suppresses some diagnostics.
    pub draft: bool,
    /// Allow `compose()` and `run()` workspace artifact actions.
    pub artifact_actions: bool,
    /// Fallback text formatting options.
    pub fallback: FallbackTextOptions,
}

/// Result of `compile_aum`.
#[derive(Debug, Clone)]
pub struct CompiledAum {
    /// Compiled root `<Visual>` tree, if non-empty and within limits.
    pub tree: Option<AidenUiNodeV1>,
    /// Serialized `<Data>` JSON object, if any.
    pub data_json: Option<String>,
    /// Initial local state, if declared.
    pub state: Option<IndexMap<String, Value>>,
    /// Literal title from `<Visual title="...">`, if present.
    pub title: Option<String>,
    /// Repair and validation diagnostics.
    pub diagnostics: Vec<AidenUiDiagnostic>,
    /// Plain-text fallback rendering.
    pub fallback_text: String,
}

struct Context {
    diagnostics: Vec<AidenUiDiagnostic>,
    draft: bool,
    nodes: usize,
    limit_reported: bool,
    data: IndexMap<String, Value>,
    state_keys: HashSet<String>,
    unknown_reported: HashSet<String>,
    artifact_actions: bool,
}

impl Context {
    fn report(&mut self, code: AidenUiDiagnosticCode, message: String, at: Option<&str>) {
        if self.diagnostics.len() < 200 {
            self.diagnostics.push(AidenUiDiagnostic { code, message, at: at.map(str::to_owned) });
        }
    }

    fn report_limit(&mut self, message: String) {
        if self.limit_reported {
            return;
        }
        self.limit_reported = true;
        self.diagnostics.push(AidenUiDiagnostic { code: AidenUiDiagnosticCode::Limit, message, at: None });
    }
}

fn is_event_or_style_prop(name: &str) -> bool {
    matches!(name, "className" | "style" | "class")
        || (name.starts_with("on") && name.as_bytes().get(2).is_some_and(u8::is_ascii_uppercase))
}

fn collapse_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    out
}

fn invalid_prop(ctx: &mut Context, element: &str, attr_name: &str, msg: String) -> Option<AidenUiPropValueV1> {
    ctx.report(AidenUiDiagnosticCode::InvalidLiteral, format!("{element}.{attr_name}: {msg}"), Some(element));
    None
}

fn compile_prop(element: &str, attr: &AumAttr, kind: PropKind, ctx: &mut Context) -> Option<AidenUiPropValueV1> {
    if kind == PropKind::Action {
        let AumAttrValue::Expr(source) = &attr.value else {
            return invalid_prop(
                ctx,
                element,
                &attr.name,
                r#"actions are written as {sendPrompt("…")}, {setState("key", value)}, {openUrl("https://…")} or {copy(…)}"#
                    .to_owned(),
            );
        };
        let action = match parse_expression(source) {
            ParsedExpression::Action(a) => a,
            ParsedExpression::Error(e) => {
                ctx.report(
                    AidenUiDiagnosticCode::InvalidExpression,
                    format!("{element}.{}: {e}", attr.name),
                    Some(element),
                );
                return None;
            }
            ParsedExpression::Expr(_) => {
                ctx.report(
                    AidenUiDiagnosticCode::InvalidExpression,
                    format!("{element}.{}: expected an action", attr.name),
                    Some(element),
                );
                return None;
            }
        };
        match &action {
            AidenUiActionV1::Open { url: AidenUiExprV1::Lit { v } } => {
                if !v.as_str().is_some_and(|s| s.starts_with("https://")) {
                    return invalid_prop(ctx, element, &attr.name, "openUrl only accepts https:// links".to_owned());
                }
            }
            AidenUiActionV1::Compose { .. } if !ctx.artifact_actions => {
                return invalid_prop(
                    ctx,
                    element,
                    &attr.name,
                    r#"compose() works only in workspace artifacts; use sendPrompt("…") here"#.to_owned(),
                );
            }
            AidenUiActionV1::Run { name, a } => {
                if !ctx.artifact_actions {
                    return invalid_prop(
                        ctx,
                        element,
                        &attr.name,
                        r#"run() works only in workspace artifacts; use sendPrompt("…") here"#.to_owned(),
                    );
                }
                if !is_run_action_name(name) || a.len() > MAX_RUN_ARGUMENTS {
                    let preview: String = name.chars().take(40).collect();
                    return invalid_prop(
                        ctx,
                        element,
                        &attr.name,
                        format!(
                            r#"run("{preview}") needs an action name from the artifact's actions and at most {MAX_RUN_ARGUMENTS} values"#
                        ),
                    );
                }
            }
            AidenUiActionV1::Set { key, .. } if !ctx.state_keys.contains(key) => {
                return invalid_prop(
                    ctx,
                    element,
                    &attr.name,
                    format!(r#"setState("{key}") needs "{key}" declared in <Visual state={{{{…}}}}>"#),
                );
            }
            _ => {}
        }
        return Some(AidenUiPropValueV1::Action(action));
    }

    if kind == PropKind::StateKey {
        let AumAttrValue::String(text) = &attr.value else {
            return invalid_prop(
                ctx,
                element,
                &attr.name,
                r#"bind takes a state key name, like bind="tab""#.to_owned(),
            );
        };
        if !ctx.state_keys.contains(text) {
            return invalid_prop(
                ctx,
                element,
                &attr.name,
                format!(r#"bind="{text}" needs "{text}" declared in <Visual state={{{{…}}}}>"#),
            );
        }
        return Some(AidenUiPropValueV1::Expr(AidenUiExprV1::Lit { v: Value::String(text.clone()) }));
    }

    match &attr.value {
        AumAttrValue::Bare => {
            if kind == PropKind::Boolean {
                Some(AidenUiPropValueV1::Expr(AidenUiExprV1::Lit { v: Value::Bool(true) }))
            } else {
                invalid_prop(ctx, element, &attr.name, "needs a value".to_owned())
            }
        }
        AumAttrValue::String(text) => match kind {
            PropKind::Number => {
                let parsed = text.trim().parse::<f64>().ok().filter(|n| n.is_finite());
                match parsed {
                    Some(n) => {
                        let v = if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
                            Value::Number(serde_json::Number::from(n as i64))
                        } else {
                            serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
                        };
                        Some(AidenUiPropValueV1::Expr(AidenUiExprV1::Lit { v }))
                    }
                    None => invalid_prop(ctx, element, &attr.name, format!("\"{text}\" is not a number")),
                }
            }
            PropKind::Boolean => match text.as_str() {
                "true" => Some(AidenUiPropValueV1::Expr(AidenUiExprV1::Lit { v: Value::Bool(true) })),
                "false" => Some(AidenUiPropValueV1::Expr(AidenUiExprV1::Lit { v: Value::Bool(false) })),
                _ => invalid_prop(ctx, element, &attr.name, format!("\"{text}\" is not true or false")),
            },
            PropKind::Icon => {
                if is_aiden_ui_icon(text) {
                    Some(AidenUiPropValueV1::Expr(AidenUiExprV1::Lit { v: Value::String(text.clone()) }))
                } else {
                    invalid_prop(ctx, element, &attr.name, format!("unknown icon \"{text}\""))
                }
            }
            PropKind::Enum(values) => {
                if values.contains(&text.as_str()) {
                    Some(AidenUiPropValueV1::Expr(AidenUiExprV1::Lit { v: Value::String(text.clone()) }))
                } else {
                    invalid_prop(ctx, element, &attr.name, format!("\"{text}\" is not one of {}", values.join(", ")))
                }
            }
            _ => Some(AidenUiPropValueV1::Expr(AidenUiExprV1::Lit { v: Value::String(text.clone()) })),
        },
        AumAttrValue::Expr(source) => match parse_expression(source) {
            ParsedExpression::Action(_) => {
                invalid_prop(ctx, element, &attr.name, "an action is only allowed in action props".to_owned())
            }
            ParsedExpression::Error(e) => {
                ctx.report(
                    AidenUiDiagnosticCode::InvalidExpression,
                    format!("{element}.{}: {e}", attr.name),
                    Some(element),
                );
                None
            }
            ParsedExpression::Expr(expr) => {
                if let AidenUiExprV1::Json { v } = &expr
                    && !keys_are_wire_safe_serde(v, 0)
                {
                    return invalid_prop(ctx, element, &attr.name, "uses a reserved key name".to_owned());
                }
                if let AidenUiExprV1::Lit { v } = &expr {
                    match kind {
                        PropKind::Number if !v.is_number() => {
                            return invalid_prop(ctx, element, &attr.name, "expected a number".to_owned());
                        }
                        PropKind::Boolean if !v.is_boolean() => {
                            return invalid_prop(ctx, element, &attr.name, "expected true or false".to_owned());
                        }
                        PropKind::Icon if !v.as_str().is_some_and(is_aiden_ui_icon) => {
                            return invalid_prop(ctx, element, &attr.name, format!("unknown icon \"{v}\""));
                        }
                        PropKind::Enum(values) if !v.as_str().is_some_and(|s| values.contains(&s)) => {
                            return invalid_prop(
                                ctx,
                                element,
                                &attr.name,
                                format!("{v} is not one of {}", values.join(", ")),
                            );
                        }
                        _ => {}
                    }
                }
                Some(AidenUiPropValueV1::Expr(expr))
            }
        },
    }
}

fn compile_props(
    element: &AumElement,
    entry: &CatalogEntry,
    ctx: &mut Context,
) -> Option<IndexMap<String, AidenUiPropValueV1>> {
    let mut props = IndexMap::new();
    for attr in &element.attrs {
        let Some(kind) = entry.prop_kind(&attr.name) else {
            let hint = if is_event_or_style_prop(&attr.name) {
                " (use catalog props and actions; styling and handlers are not supported)"
            } else {
                ""
            };
            ctx.report(
                AidenUiDiagnosticCode::UnknownProp,
                format!("{}.{} is not a known prop{hint}", element.name, attr.name),
                Some(&element.name),
            );
            continue;
        };
        if element.name == "Visual" && attr.name == "state" {
            continue;
        }
        if let Some(val) = compile_prop(&element.name, attr, kind, ctx) {
            props.insert(attr.name.clone(), val);
        }
    }
    if !ctx.draft {
        for &req in entry.required {
            if !props.contains_key(req) {
                ctx.report(
                    AidenUiDiagnosticCode::InvalidLiteral,
                    format!("{} needs the {req} prop", element.name),
                    Some(&element.name),
                );
            }
        }
    }
    if props.is_empty() { None } else { Some(props) }
}

fn read_state(visual: &AumElement, ctx: &mut Context) -> Option<IndexMap<String, Value>> {
    let attr = visual.attrs.iter().find(|a| a.name == "state")?;
    let state_val = match &attr.value {
        AumAttrValue::Expr(source) => match parse_expression(source) {
            ParsedExpression::Expr(AidenUiExprV1::Json { v }) => Some(v),
            _ => None,
        },
        _ => None,
    };
    let Some(Value::Object(map)) = state_val else {
        ctx.report(
            AidenUiDiagnosticCode::InvalidLiteral,
            r#"Visual.state must be a constant object like state={{tab: "a"}}"#.to_owned(),
            Some("Visual"),
        );
        return None;
    };
    let as_val = Value::Object(map.clone());
    let serialized = serde_json::to_string(&as_val).unwrap_or_default();
    if !keys_are_wire_safe_serde(&as_val, 0) || serialized.len() > AIDEN_UI_LIMITS.state_bytes {
        ctx.report(
            AidenUiDiagnosticCode::InvalidLiteral,
            "Visual.state is too large or uses a reserved key name".to_owned(),
            Some("Visual"),
        );
        return None;
    }
    let mut out = IndexMap::new();
    for (k, v) in map {
        ctx.state_keys.insert(k.clone());
        out.insert(k, v);
    }
    Some(out)
}

fn text_of(nodes: &[AumNode]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            AumNode::Text(s) => out.push_str(s),
            AumNode::Element(el) => out.push_str(&text_of(&el.children)),
            AumNode::Expr(_) => {}
        }
    }
    out
}

fn collect_data(element: &AumElement, ctx: &mut Context) {
    let name = element.attrs.iter().find(|a| a.name == "name").and_then(|a| match &a.value {
        AumAttrValue::String(s) => Some(s.as_str()),
        _ => None,
    });
    let Some(name) = name.filter(|n| is_aiden_ui_name(n) && !RESERVED_DATA_NAMES.contains(n)) else {
        ctx.report(
            AidenUiDiagnosticCode::DataInvalid,
            r#"Data needs a name like <Data name="data">"#.to_owned(),
            Some("Data"),
        );
        return;
    };
    let body = text_of(&element.children);
    match serde_json::from_str::<Value>(body.trim()) {
        Ok(val) => {
            ctx.data.insert(name.to_owned(), val);
        }
        Err(_) => {
            ctx.data.insert(name.to_owned(), Value::Null);
            if !ctx.draft || element.closed {
                ctx.report(
                    AidenUiDiagnosticCode::DataInvalid,
                    format!("Data \"{name}\" is not valid JSON"),
                    Some("Data"),
                );
            }
        }
    }
}

fn compile_children(
    nodes: &[AumNode],
    policy: ChildrenPolicy,
    parent: &str,
    depth: usize,
    ctx: &mut Context,
) -> Vec<AidenUiNodeV1> {
    let mut children = Vec::new();
    let preserve = preserves_whitespace(parent);

    let push_node = |node: AidenUiNodeV1, children: &mut Vec<AidenUiNodeV1>, ctx: &mut Context| {
        if depth > AIDEN_UI_LIMITS.depth {
            ctx.report_limit(format!(
                "Visuals nest at most {} levels deep; deeper content was dropped",
                AIDEN_UI_LIMITS.depth
            ));
            return;
        }
        if ctx.nodes >= AIDEN_UI_LIMITS.nodes {
            ctx.report_limit(format!(
                "Visuals hold at most {} components; the rest were dropped",
                AIDEN_UI_LIMITS.nodes
            ));
            return;
        }
        ctx.nodes += 1;
        children.push(node);
    };

    let push_inline = |node: AidenUiNodeV1, children: &mut Vec<AidenUiNodeV1>, ctx: &mut Context| {
        if policy == ChildrenPolicy::None {
            ctx.report(AidenUiDiagnosticCode::BadChild, format!("{parent} does not take content"), Some(parent));
            return;
        }
        if policy == ChildrenPolicy::Text {
            push_node(node, children, ctx);
            return;
        }
        if depth + 1 > AIDEN_UI_LIMITS.depth || ctx.nodes + 2 > AIDEN_UI_LIMITS.nodes {
            push_node(node, children, ctx);
            return;
        }
        ctx.nodes += 2;
        children.push(AidenUiNodeV1 {
            t: "Text".to_owned(),
            k: String::new(),
            p: None,
            c: Some(vec![node]),
            s: None,
            e: None,
        });
    };

    for node in nodes {
        match node {
            AumNode::Text(raw) => {
                let text = if preserve { raw.clone() } else { collapse_text(raw) };
                let text: String = text.chars().take(MAX_TEXT_CHARS).collect();
                if text.trim().is_empty() {
                    continue;
                }
                push_inline(
                    AidenUiNodeV1 { t: "#text".to_owned(), k: String::new(), p: None, c: None, s: Some(text), e: None },
                    &mut children,
                    ctx,
                );
            }
            AumNode::Expr(source) => match parse_expression(source) {
                ParsedExpression::Expr(expr) => {
                    push_inline(
                        AidenUiNodeV1 {
                            t: "#expr".to_owned(),
                            k: String::new(),
                            p: None,
                            c: None,
                            s: None,
                            e: Some(expr),
                        },
                        &mut children,
                        ctx,
                    );
                }
                ParsedExpression::Error(err) => {
                    let preview: String = source.chars().take(60).collect();
                    ctx.report(AidenUiDiagnosticCode::InvalidExpression, format!("{{{preview}}}: {err}"), Some(parent));
                }
                ParsedExpression::Action(_) => {
                    let preview: String = source.chars().take(60).collect();
                    ctx.report(
                        AidenUiDiagnosticCode::InvalidExpression,
                        format!("{{{preview}}}: expected an expression"),
                        Some(parent),
                    );
                }
            },
            AumNode::Element(el) => {
                if el.name == "Data" {
                    collect_data(el, ctx);
                    continue;
                }
                let entry = catalog_entry(&el.name);
                if entry.is_none() || el.name == "Visual" {
                    if ctx.unknown_reported.insert(el.name.clone()) {
                        ctx.report(
                            AidenUiDiagnosticCode::UnknownElement,
                            format!("<{}> is not a catalog component; its content was kept", el.name),
                            Some(&el.name),
                        );
                    }
                    children.extend(compile_children(&el.children, policy, parent, depth + 1, ctx));
                    continue;
                }
                let Some(entry) = entry else { continue };
                if policy == ChildrenPolicy::None
                    || (policy == ChildrenPolicy::Text && !INLINE_ELEMENTS.contains(&el.name.as_str()))
                {
                    ctx.report(
                        AidenUiDiagnosticCode::BadChild,
                        format!("<{}> cannot go inside {parent}", el.name),
                        Some(&el.name),
                    );
                    if policy == ChildrenPolicy::Text {
                        children.extend(compile_children(&el.children, policy, parent, depth + 1, ctx));
                    }
                    continue;
                }
                let props = compile_props(el, &entry, ctx);
                let before = children.len();
                push_node(
                    AidenUiNodeV1 { t: el.name.clone(), k: String::new(), p: props, c: None, s: None, e: None },
                    &mut children,
                    ctx,
                );
                if children.len() == before {
                    continue;
                }
                let grandchildren = compile_children(&el.children, entry.children, &el.name, depth + 1, ctx);
                if !grandchildren.is_empty()
                    && let Some(last) = children.last_mut()
                {
                    last.c = Some(grandchildren);
                }
            }
        }
    }
    children
}

fn assign_keys(node: &mut AidenUiNodeV1, key: String) {
    node.k = key;
    if let Some(children) = &mut node.c {
        for (index, child) in children.iter_mut().enumerate() {
            assign_keys(child, format!("{}.{index}", node.k));
        }
    }
}

/// `compileAum`.
pub fn compile_aum(markup: &str, options: CompileAumOptions) -> CompiledAum {
    let (parsed_nodes, parsed_diags) = parse_aum(markup);
    let mut ctx = Context {
        diagnostics: if options.draft { Vec::new() } else { parsed_diags },
        draft: options.draft,
        nodes: 0,
        limit_reported: false,
        data: IndexMap::new(),
        state_keys: HashSet::new(),
        unknown_reported: HashSet::new(),
        artifact_actions: options.artifact_actions,
    };

    let meaningful: Vec<&AumNode> =
        parsed_nodes.iter().filter(|n| !matches!(n, AumNode::Text(t) if t.trim().is_empty())).collect();
    let root_element = match meaningful.as_slice() {
        [AumNode::Element(el)] if el.name == "Visual" => Some(el),
        _ => None,
    };
    if root_element.is_none() && !meaningful.is_empty() && !options.draft {
        ctx.report(
            AidenUiDiagnosticCode::Recovered,
            r#"The markup was wrapped in <Visual>; start visuals with <Visual title="…">"#.to_owned(),
            None,
        );
    }

    let state = root_element.and_then(|el| read_state(el, &mut ctx));
    let root_props = root_element.and_then(|el| {
        let entry = catalog_entry("Visual")?;
        compile_props(el, &entry, &mut ctx)
    });
    ctx.nodes = 1;
    let source_children = root_element.map_or(parsed_nodes.as_slice(), |el| el.children.as_slice());
    let children = compile_children(source_children, ChildrenPolicy::Nodes, "Visual", 1, &mut ctx);

    let title = root_props.as_ref().and_then(|p| p.get("title")).and_then(|v| match v {
        AidenUiPropValueV1::Expr(AidenUiExprV1::Lit { v: Value::String(s) }) => Some(s.clone()),
        _ => None,
    });

    let mut data_json = None;
    if !ctx.data.is_empty() {
        let serialized = serde_json::to_string(&ctx.data).unwrap_or_default();
        if serialized.len() > AIDEN_UI_LIMITS.data_bytes {
            ctx.report_limit(format!(
                "Data is limited to {} KiB per visual; it was dropped",
                AIDEN_UI_LIMITS.data_bytes / 1024
            ));
        } else {
            data_json = Some(serialized);
        }
    }

    if children.is_empty() {
        return CompiledAum {
            tree: None,
            data_json,
            state,
            title,
            diagnostics: ctx.diagnostics,
            fallback_text: String::new(),
        };
    }

    let mut tree =
        AidenUiNodeV1 { t: "Visual".to_owned(), k: "0".to_owned(), p: root_props, c: Some(children), s: None, e: None };
    assign_keys(&mut tree, "0".to_owned());
    let serialized_tree = serde_json::to_string(&tree).unwrap_or_default();
    if serialized_tree.len() > AIDEN_UI_LIMITS.tree_bytes {
        ctx.report_limit(format!(
            "The visual exceeds {} KiB; simplify it or move rows into <Data>",
            AIDEN_UI_LIMITS.tree_bytes / 1024
        ));
        return CompiledAum {
            tree: None,
            data_json,
            state,
            title,
            diagnostics: ctx.diagnostics,
            fallback_text: String::new(),
        };
    }

    let mut vars = IndexMap::new();
    if let Some(dj) = &data_json
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(dj)
    {
        for (k, v) in map {
            vars.insert(k, v);
        }
    }
    if let Some(st) = &state {
        for (k, v) in st {
            vars.insert(k.clone(), v.clone());
        }
    }
    let scope = AidenUiScope { vars, locale: None, max_steps: None };
    let fallback_text = fallback_text_for(&tree, &scope, options.fallback);
    CompiledAum { tree: Some(tree), data_json, state, title, diagnostics: ctx.diagnostics, fallback_text }
}

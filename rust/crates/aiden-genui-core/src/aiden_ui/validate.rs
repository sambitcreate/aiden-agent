//! Strict validator for already-compiled AUM trees (`renderer/shared/aiden-ui/validate.ts`).

use std::collections::HashSet;

use aiden_json::Value;
use indexmap::IndexMap;

use crate::aiden_ui::catalog::{CatalogEntry, ChildrenPolicy, PropKind, catalog_entry, is_aiden_ui_icon};
use crate::aiden_ui::compile::{
    INLINE_ELEMENTS, MAX_RUN_ARGUMENTS, MAX_TEXT_CHARS, RESERVED_DATA_NAMES, is_run_action_name,
};
use crate::aiden_ui::expression::{AIDEN_UI_BINARY_OPERATORS, AIDEN_UI_FUNCTIONS, is_aiden_ui_name};
use crate::aiden_ui::types::{AIDEN_UI_LIMITS, AidenUiActionV1, AidenUiExprV1, AidenUiNodeV1, AidenUiPropValueV1};
use crate::aiden_ui::visual::{keys_are_wire_safe_serde, parse_aiden_ui_state};

/// Options for `validate_compiled_aum`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValidateCompiledAumOptions {
    /// Allow `compose()` and `run()`.
    pub artifact_actions: bool,
}

/// Parts of a compiled AUM page to validate.
#[derive(Debug, Clone)]
pub struct CompiledAumParts<'a> {
    /// Tree JSON value.
    pub tree: &'a Value,
    /// Optional `dataJson` value.
    pub data_json: Option<&'a Value>,
    /// Optional `state` value.
    pub state: Option<&'a Value>,
}

/// Validation result.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant, reason = "transient compile result")]
pub enum ValidatedCompiledAum {
    /// Validated & rebuilt page.
    Ok {
        /// Rebuilt tree with fresh keys.
        tree: AidenUiNodeV1,
        /// Re-serialized dataJson.
        data_json: Option<String>,
        /// Validated state.
        state: Option<IndexMap<String, serde_json::Value>>,
    },
    /// Refused with reason.
    Err(String),
}

struct Walk {
    state_keys: HashSet<String>,
    artifact_actions: bool,
    nodes: usize,
}

fn shown(name: &str) -> String {
    let bytes = name.as_bytes();
    if !bytes.is_empty()
        && bytes.len() <= 40
        && bytes[0].is_ascii_alphabetic()
        && bytes[1..].iter().all(u8::is_ascii_alphanumeric)
    {
        format!("<{name}>")
    } else {
        "a component".to_owned()
    }
}

fn aiden_to_serde(value: &Value) -> Result<serde_json::Value, String> {
    serde_json::from_str(&aiden_json::to_string(value))
        .map_err(|_| "it has a constant that isn’t plain data.".to_owned())
}

fn validate_expr(value: &Value, depth: usize) -> Result<AidenUiExprV1, String> {
    if depth > 1000 {
        return Err("an expression is nested too deeply.".to_owned());
    }
    let obj = value.as_object().ok_or_else(|| "it has a value that isn’t an expression.".to_owned())?;
    let op =
        obj.get("op").and_then(Value::as_str).ok_or_else(|| "it has a value that isn’t an expression.".to_owned())?;
    match op {
        "lit" => {
            let v = obj
                .get("v")
                .ok_or_else(|| "it has a literal that isn’t text, a number, true, false or null.".to_owned())?;
            match v {
                Value::Null | Value::Bool(_) | Value::String(_) => Ok(AidenUiExprV1::Lit { v: aiden_to_serde(v)? }),
                Value::Number(n) if n.is_finite() => Ok(AidenUiExprV1::Lit { v: aiden_to_serde(v)? }),
                _ => Err("it has a literal that isn’t text, a number, true, false or null.".to_owned()),
            }
        }
        "var" => {
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|n| is_aiden_ui_name(n))
                .ok_or_else(|| "it reads a name that isn’t valid.".to_owned())?;
            Ok(AidenUiExprV1::Var { name: name.to_owned() })
        }
        "get" => Ok(AidenUiExprV1::Get {
            of: Box::new(validate_expr(obj.get("of").unwrap_or(&Value::Null), depth + 1)?),
            key: Box::new(validate_expr(obj.get("key").unwrap_or(&Value::Null), depth + 1)?),
        }),
        "bin" => {
            let o = obj
                .get("o")
                .and_then(Value::as_str)
                .filter(|o| AIDEN_UI_BINARY_OPERATORS.contains(o))
                .ok_or_else(|| "it uses an operator Aiden doesn’t have.".to_owned())?;
            Ok(AidenUiExprV1::Bin {
                o: o.to_owned(),
                l: Box::new(validate_expr(obj.get("l").unwrap_or(&Value::Null), depth + 1)?),
                r: Box::new(validate_expr(obj.get("r").unwrap_or(&Value::Null), depth + 1)?),
            })
        }
        "not" => {
            Ok(AidenUiExprV1::Not { e: Box::new(validate_expr(obj.get("e").unwrap_or(&Value::Null), depth + 1)?) })
        }
        "if" => Ok(AidenUiExprV1::If {
            test: Box::new(validate_expr(obj.get("test").unwrap_or(&Value::Null), depth + 1)?),
            then: Box::new(validate_expr(obj.get("then").unwrap_or(&Value::Null), depth + 1)?),
            otherwise: Box::new(validate_expr(obj.get("else").unwrap_or(&Value::Null), depth + 1)?),
        }),
        "call" => {
            let func = obj
                .get("fn")
                .and_then(Value::as_str)
                .filter(|f| AIDEN_UI_FUNCTIONS.contains(f))
                .ok_or_else(|| "it calls a function Aiden doesn’t have.".to_owned())?;
            let a = obj
                .get("a")
                .and_then(Value::as_array)
                .ok_or_else(|| "a function call has no argument list.".to_owned())?;
            let mut args = Vec::with_capacity(a.len());
            for item in a {
                args.push(validate_expr(item, depth + 1)?);
            }
            Ok(AidenUiExprV1::Call { func: func.to_owned(), a: args })
        }
        "json" => {
            let v = aiden_to_serde(obj.get("v").unwrap_or(&Value::Null))?;
            if !keys_are_wire_safe_serde(&v, 0) {
                return Err("it has a constant that isn’t plain data, or uses a reserved key.".to_owned());
            }
            Ok(AidenUiExprV1::Json { v })
        }
        _ => Err("it has an expression Aiden doesn’t understand.".to_owned()),
    }
}

fn validate_action(obj: &aiden_json::Object, walk: &Walk) -> Result<AidenUiActionV1, String> {
    let act = obj.get("act").and_then(Value::as_str).unwrap_or("");
    match act {
        "send" => Ok(AidenUiActionV1::Send { text: validate_expr(obj.get("text").unwrap_or(&Value::Null), 1)? }),
        "copy" => Ok(AidenUiActionV1::Copy { text: validate_expr(obj.get("text").unwrap_or(&Value::Null), 1)? }),
        "open" => {
            let url = validate_expr(obj.get("url").unwrap_or(&Value::Null), 1)?;
            if let AidenUiExprV1::Lit { v } = &url
                && !v.as_str().is_some_and(|s| s.starts_with("https://"))
            {
                return Err("openUrl only accepts https:// links.".to_owned());
            }
            Ok(AidenUiActionV1::Open { url })
        }
        "compose" => {
            if !walk.artifact_actions {
                return Err("compose() works only in workspace artifacts.".to_owned());
            }
            Ok(AidenUiActionV1::Compose { text: validate_expr(obj.get("text").unwrap_or(&Value::Null), 1)? })
        }
        "run" => {
            if !walk.artifact_actions {
                return Err("run() works only in workspace artifacts.".to_owned());
            }
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .filter(|n| is_run_action_name(n))
                .ok_or_else(|| "a button runs an action whose name isn’t valid.".to_owned())?;
            let a =
                obj.get("a").and_then(Value::as_array).filter(|a| a.len() <= MAX_RUN_ARGUMENTS).ok_or_else(|| {
                    format!("a button passes more than {MAX_RUN_ARGUMENTS} values, or none in a list.")
                })?;
            let mut args = Vec::with_capacity(a.len());
            for item in a {
                args.push(validate_expr(item, 1)?);
            }
            Ok(AidenUiActionV1::Run { name: name.to_owned(), a: args })
        }
        "set" => {
            let key = obj
                .get("key")
                .and_then(Value::as_str)
                .filter(|k| walk.state_keys.contains(*k))
                .ok_or_else(|| "setState() names a key the page doesn’t declare.".to_owned())?;
            Ok(AidenUiActionV1::Set {
                key: key.to_owned(),
                value: validate_expr(obj.get("value").unwrap_or(&Value::Null), 1)?,
            })
        }
        _ => Err("it has an action Aiden doesn’t have.".to_owned()),
    }
}

fn validate_prop(component: &str, kind: PropKind, value: &Value, walk: &Walk) -> Result<AidenUiPropValueV1, String> {
    let obj = value.as_object().ok_or_else(|| format!("{} has a setting that isn’t a value.", shown(component)))?;
    if kind == PropKind::Action {
        if obj.get("act").and_then(Value::as_str).is_none() || obj.contains_key("op") {
            return Err(format!("{} has an action that isn’t one.", shown(component)));
        }
        return Ok(AidenUiPropValueV1::Action(validate_action(obj, walk)?));
    }
    if obj.contains_key("act") {
        return Err(format!("{} has an action where a value belongs.", shown(component)));
    }
    let expr = validate_expr(value, 0)?;
    if kind == PropKind::StateKey {
        if let AidenUiExprV1::Lit { v: serde_json::Value::String(s) } = &expr
            && walk.state_keys.contains(s)
        {
            return Ok(AidenUiPropValueV1::Expr(expr));
        }
        return Err(format!("{} binds a key the page doesn’t declare.", shown(component)));
    }
    if let AidenUiExprV1::Lit { v } = &expr {
        match kind {
            PropKind::Number if !v.is_number() => return Err(format!("{} expects a number.", shown(component))),
            PropKind::Boolean if !v.is_boolean() => return Err(format!("{} expects true or false.", shown(component))),
            PropKind::Icon if !v.as_str().is_some_and(is_aiden_ui_icon) => {
                return Err(format!("{} names an icon Aiden doesn’t have.", shown(component)));
            }
            PropKind::Enum(values) if !v.as_str().is_some_and(|s| values.contains(&s)) => {
                return Err(format!("{} has a choice that isn’t one of its options.", shown(component)));
            }
            _ => {}
        }
    }
    Ok(AidenUiPropValueV1::Expr(expr))
}

fn validate_children(
    value: Option<&Value>,
    policy: ChildrenPolicy,
    parent: &str,
    depth: usize,
    walk: &mut Walk,
) -> Result<Option<Vec<AidenUiNodeV1>>, String> {
    let Some(value) = value else { return Ok(None) };
    let arr = value.as_array().ok_or_else(|| format!("{} has children that aren’t a list.", shown(parent)))?;
    if arr.is_empty() {
        return Ok(None);
    }
    if policy == ChildrenPolicy::None {
        return Err(format!("{} cannot hold anything.", shown(parent)));
    }
    let mut out = Vec::with_capacity(arr.len());
    for child in arr {
        out.push(validate_node(child, policy, parent, depth + 1, walk)?);
    }
    Ok(Some(out))
}

fn validate_node(
    value: &Value,
    policy: ChildrenPolicy,
    parent: &str,
    depth: usize,
    walk: &mut Walk,
) -> Result<AidenUiNodeV1, String> {
    let obj = value.as_object().ok_or_else(|| "it has a component that isn’t one.".to_owned())?;
    let t = obj.get("t").and_then(Value::as_str).ok_or_else(|| "it has a component that isn’t one.".to_owned())?;
    walk.nodes += 1;
    if walk.nodes > AIDEN_UI_LIMITS.nodes || depth > AIDEN_UI_LIMITS.depth {
        return Err("it is larger or deeper than a page may be.".to_owned());
    }
    if t == "#text" || t == "#expr" {
        if obj.contains_key("p") || obj.contains_key("c") {
            return Err("inline text cannot hold settings or children.".to_owned());
        }
        if t == "#text" {
            let s = obj
                .get("s")
                .and_then(Value::as_str)
                .filter(|s| s.encode_utf16().count() <= MAX_TEXT_CHARS)
                .ok_or_else(|| "it has inline text that is missing or too long.".to_owned())?;
            return Ok(AidenUiNodeV1 {
                t: "#text".to_owned(),
                k: String::new(),
                p: None,
                c: None,
                s: Some(s.to_owned()),
                e: None,
            });
        }
        let e = validate_expr(obj.get("e").unwrap_or(&Value::Null), 0)?;
        return Ok(AidenUiNodeV1 { t: "#expr".to_owned(), k: String::new(), p: None, c: None, s: None, e: Some(e) });
    }
    let Some(entry) = catalog_entry(t) else {
        return Err(format!("it uses {}, which isn’t one of Aiden’s components here.", shown(t)));
    };
    if t == "Data" || t == "Visual" {
        return Err(format!("it uses {}, which isn’t one of Aiden’s components here.", shown(t)));
    }
    if policy == ChildrenPolicy::Text && !INLINE_ELEMENTS.contains(&t) {
        return Err(format!("{} cannot go inside {}.", shown(t), shown(parent)));
    }
    validate_element(obj, t, &entry, depth, walk)
}

fn validate_element(
    obj: &aiden_json::Object,
    name: &str,
    entry: &CatalogEntry,
    depth: usize,
    walk: &mut Walk,
) -> Result<AidenUiNodeV1, String> {
    if obj.contains_key("s") || obj.contains_key("e") {
        return Err(format!("{} carries inline content it can’t have.", shown(name)));
    }
    let mut props = None;
    if let Some(p_val) = obj.get("p") {
        let p_obj =
            p_val.as_object().ok_or_else(|| format!("{} has settings that aren’t a list of values.", shown(name)))?;
        let mut map = IndexMap::new();
        for (k, v) in p_obj.iter() {
            let Some(kind) = entry.prop_kind(k) else {
                return Err(format!("{} has a setting Aiden doesn’t know.", shown(name)));
            };
            if name == "Visual" && k == "state" {
                return Err(format!("{} has a setting Aiden doesn’t know.", shown(name)));
            }
            map.insert(k.clone(), validate_prop(name, kind, v, walk)?);
        }
        if !map.is_empty() {
            props = Some(map);
        }
    }
    for &req in entry.required {
        if !props.as_ref().is_some_and(|m| m.contains_key(req)) {
            return Err(format!("{} is missing a setting it needs.", shown(name)));
        }
    }
    let c = validate_children(obj.get("c"), entry.children, name, depth, walk)?;
    Ok(AidenUiNodeV1 { t: name.to_owned(), k: String::new(), p: props, c, s: None, e: None })
}

fn assign_keys(node: &mut AidenUiNodeV1, key: String) {
    node.k = key;
    if let Some(children) = &mut node.c {
        for (index, child) in children.iter_mut().enumerate() {
            assign_keys(child, format!("{}.{index}", node.k));
        }
    }
}

/// `validateCompiledAum`.
pub fn validate_compiled_aum(parts: CompiledAumParts<'_>, options: ValidateCompiledAumOptions) -> ValidatedCompiledAum {
    let state = if let Some(state_val) = parts.state {
        match parse_aiden_ui_state(state_val) {
            Some(s) => Some(s),
            None => return ValidatedCompiledAum::Err("its state is too large or uses a reserved key name.".to_owned()),
        }
    } else {
        None
    };
    let state_keys: HashSet<String> = state.as_ref().map(|s| s.keys().cloned().collect()).unwrap_or_default();
    let mut walk = Walk { state_keys, artifact_actions: options.artifact_actions, nodes: 1 };
    let Some(root_obj) = parts.tree.as_object() else {
        return ValidatedCompiledAum::Err("the page must start with <Visual>.".to_owned());
    };
    if root_obj.get("t").and_then(Value::as_str) != Some("Visual") {
        return ValidatedCompiledAum::Err("the page must start with <Visual>.".to_owned());
    }
    let Some(visual_entry) = catalog_entry("Visual") else {
        return ValidatedCompiledAum::Err("the page is invalid.".to_owned());
    };
    let mut tree = match validate_element(root_obj, "Visual", &visual_entry, 0, &mut walk) {
        Ok(t) => t,
        Err(e) => return ValidatedCompiledAum::Err(e),
    };
    if tree.c.as_ref().is_none_or(Vec::is_empty) {
        return ValidatedCompiledAum::Err("the page is empty.".to_owned());
    }
    assign_keys(&mut tree, "0".to_owned());
    let serialized = serde_json::to_string(&tree).unwrap_or_default();
    if serialized.len() > AIDEN_UI_LIMITS.tree_bytes {
        return ValidatedCompiledAum::Err("the page is larger than it may be.".to_owned());
    }
    let data_json = if let Some(dj_val) = parts.data_json {
        let Some(dj_str) = dj_val.as_str() else {
            return ValidatedCompiledAum::Err("its data isn’t JSON text.".to_owned());
        };
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(dj_str) else {
            return ValidatedCompiledAum::Err("its data isn’t valid JSON.".to_owned());
        };
        let serde_json::Value::Object(map) = parsed else {
            return ValidatedCompiledAum::Err("its data must be an object of named values.".to_owned());
        };
        for name in map.keys() {
            if !is_aiden_ui_name(name) || RESERVED_DATA_NAMES.contains(&name.as_str()) {
                return ValidatedCompiledAum::Err("its data uses a name that isn’t valid.".to_owned());
            }
        }
        let reserialized = serde_json::to_string(&serde_json::Value::Object(map)).unwrap_or_default();
        if reserialized.len() > AIDEN_UI_LIMITS.data_bytes {
            return ValidatedCompiledAum::Err("its data is larger than a page may hold.".to_owned());
        }
        Some(reserialized)
    } else {
        None
    };
    ValidatedCompiledAum::Ok { tree, data_json, state }
}

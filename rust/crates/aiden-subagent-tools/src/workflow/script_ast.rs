//! Layer 1 Defense-in-Depth: Static OXC AST Gate & Workflow Input Bounds
//! (1:1 port of `main/services/subagents/workflow-script-ast.ts`).

use std::collections::HashSet;

use aiden_json::Value;
use oxc_allocator::Allocator;
use oxc_parser::{ParseOptions, Parser};
use oxc_span::SourceType;

pub const MAX_WORKFLOW_SCRIPT_BYTES: usize = 65_536;
pub const MAX_WORKFLOW_ARGS_BYTES: usize = 16_384;
pub const MAX_WORKFLOW_ARGS_FIELDS: usize = 16;
pub const MAX_WORKFLOW_ARGS_ITEMS: usize = 64;
pub const MAX_WORKFLOW_ARGS_DEPTH: usize = 8;
pub const MAX_WORKFLOW_SCRIPT_CHILD_CALLS: usize = 32;
pub const MAX_WORKFLOW_SCRIPT_HOST_CALLS: usize = 16;
pub const MAX_WORKFLOW_SCRIPT_LOG_EVENTS: usize = 64;
pub const MAX_WORKFLOW_SCRIPT_LOG_CHARS: usize = 256;
pub const WORKFLOW_SCRIPT_CPU_SLICE_TIMEOUT_MS: u64 = 5_000;
pub const WORKFLOW_SCRIPT_HOST_COMMAND_MAX_CHARS: usize = 16_384;
pub const WORKFLOW_SCRIPT_HOST_TIMEOUT_MS: u64 = 120_000;

pub const ERR_SCRIPT_TOO_LARGE: &str = "WORKFLOW_SCRIPT_TOO_LARGE";
pub const ERR_SCRIPT_SYNTAX_ERROR: &str = "WORKFLOW_SCRIPT_SYNTAX_ERROR";
pub const ERR_SCRIPT_AST_REJECTED: &str = "WORKFLOW_SCRIPT_AST_REJECTED";
pub const ERR_ARGS_INVALID: &str = "WORKFLOW_ARGS_INVALID";
pub const ERR_UNAWAITED_LAUNCH: &str = "WORKFLOW_UNAWAITED_LAUNCH";
pub const ERR_HOST_FORBIDDEN_IN_ADHOC_SCRIPT: &str = "WORKFLOW_HOST_FORBIDDEN_IN_ADHOC_SCRIPT";
pub const ERR_HOST_APPROVAL_REQUIRED: &str = "WORKFLOW_HOST_APPROVAL_REQUIRED";
pub const ERR_HOST_DIGEST_CHANGED: &str = "WORKFLOW_HOST_DIGEST_CHANGED";
pub const ERR_CPU_TIMEOUT: &str = "WORKFLOW_SCRIPT_CPU_TIMEOUT";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct WorkflowScriptValidationError {
    pub code: &'static str,
    pub message: String,
}

impl WorkflowScriptValidationError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

const BANNED_IDENTIFIERS: &[&str] = &[
    "eval",
    "Function",
    "AsyncFunction",
    "GeneratorFunction",
    "AsyncGeneratorFunction",
    "WebAssembly",
    "process",
    "require",
    "module",
    "exports",
    "Buffer",
    "SharedArrayBuffer",
    "Atomics",
    "fetch",
    "global",
    "globalThis",
    "setTimeout",
    "setInterval",
    "setImmediate",
    "clearTimeout",
    "clearInterval",
    "clearImmediate",
    "queueMicrotask",
    "Proxy",
    "Reflect",
];

const BANNED_PROPERTY_NAMES: &[&str] = &[
    "constructor",
    "__proto__",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "prepareStackTrace",
];

const AST_SKIP_KEYS: &[&str] = &["type", "start", "end", "loc", "range", "raw"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedWorkflowAstSummary {
    pub byte_length: usize,
    pub uses_host_call: bool,
    pub uses_child_call: bool,
}

fn reject_ast(reason: impl Into<String>) -> WorkflowScriptValidationError {
    WorkflowScriptValidationError::new(
        ERR_SCRIPT_AST_REJECTED,
        format!("workflowScript validation failed before launch: {}", reason.into()),
    )
}

fn node_type(val: &Value) -> Option<&str> {
    val.as_object()?.get("type")?.as_str()
}

fn is_plain_property_name_key(parent: Option<&aiden_json::Object>, parent_key: Option<&str>) -> bool {
    let (Some(p), Some(pk)) = (parent, parent_key) else {
        return false;
    };
    let ptype = p.get("type").and_then(Value::as_str).unwrap_or("");
    if ptype == "Property" && pk == "key" {
        return p.get("computed").and_then(Value::as_bool) != Some(true)
            && p.get("shorthand").and_then(Value::as_bool) != Some(true);
    }
    if ptype == "MemberExpression" && pk == "property" {
        return p.get("computed").and_then(Value::as_bool) != Some(true);
    }
    if matches!(ptype, "LabeledStatement" | "BreakStatement" | "ContinueStatement") && pk == "label" {
        return true;
    }
    if ptype == "MethodDefinition" && pk == "key" {
        return p.get("computed").and_then(Value::as_bool) != Some(true);
    }
    false
}

struct AstWalkState {
    uses_host_call: bool,
    uses_child_call: bool,
    runs_aliases: HashSet<String>,
    wrapper_start: Option<f64>,
    wrapper_end: Option<f64>,
}

impl AstWalkState {
    fn is_runs_ref(&self, node: Option<&Value>) -> bool {
        let Some(obj) = node.and_then(Value::as_object) else {
            return false;
        };
        if obj.get("type").and_then(Value::as_str) != Some("Identifier") {
            return false;
        }
        obj.get("name").and_then(Value::as_str).is_some_and(|n| self.runs_aliases.contains(n))
    }

    fn inspect_object_pattern_on_runs(&mut self, pattern: &aiden_json::Object) {
        let Some(props) = pattern.get("properties").and_then(Value::as_array) else {
            return;
        };
        for prop_val in props {
            let Some(prop) = prop_val.as_object() else {
                continue;
            };
            let pt = prop.get("type").and_then(Value::as_str).unwrap_or("");
            if pt == "RestElement" {
                self.uses_host_call = true;
                return;
            }
            if pt != "Property" {
                continue;
            }
            if prop.get("computed").and_then(Value::as_bool) == Some(true) {
                self.uses_host_call = true;
                return;
            }
            let key = prop.get("key").and_then(Value::as_object);
            let key_name = key.and_then(|k| match k.get("type").and_then(Value::as_str) {
                Some("Identifier") => k.get("name").and_then(Value::as_str),
                Some("Literal") => k.get("value").and_then(Value::as_str),
                _ => None,
            });
            match key_name {
                Some("host") => self.uses_host_call = true,
                Some("run" | "all") => self.uses_child_call = true,
                _ => {}
            }
        }
    }

    fn walk(
        &mut self,
        node: &Value,
        parent: Option<&aiden_json::Object>,
        parent_key: Option<&str>,
    ) -> Result<(), WorkflowScriptValidationError> {
        if let Some(arr) = node.as_array() {
            for item in arr {
                self.walk(item, parent, parent_key)?;
            }
            return Ok(());
        }
        let Some(rec) = node.as_object() else {
            return Ok(());
        };
        let Some(ty) = rec.get("type").and_then(Value::as_str) else {
            return Ok(());
        };

        match ty {
            "ImportDeclaration" | "ExportNamedDeclaration" | "ExportDefaultDeclaration" | "ExportAllDeclaration" => {
                return Err(reject_ast("import/export declarations are not allowed in workflow scripts."));
            }
            "ImportExpression" => {
                return Err(reject_ast("dynamic import() is not allowed in workflow scripts."));
            }
            "MetaProperty" => {
                return Err(reject_ast(
                    "import.meta and new.target meta-properties are not allowed in workflow scripts.",
                ));
            }
            "WithStatement" => {
                return Err(reject_ast("with statements are not allowed in workflow scripts."));
            }
            "DebuggerStatement" => {
                return Err(reject_ast("debugger statements are not allowed in workflow scripts."));
            }
            "FunctionDeclaration" | "FunctionExpression" | "ArrowFunctionExpression" => {
                let is_wrapper = ty == "ArrowFunctionExpression"
                    && rec.get("start").and_then(Value::as_f64) == self.wrapper_start
                    && rec.get("end").and_then(Value::as_f64) == self.wrapper_end;
                if !is_wrapper {
                    if rec.get("async").and_then(Value::as_bool) == Some(true) {
                        return Err(reject_ast(
                            "nested async functions/arrows are not allowed; use top-level await or plain helpers returning runs.run(...)/Promise chains.",
                        ));
                    }
                    if rec.get("generator").and_then(Value::as_bool) == Some(true) {
                        return Err(reject_ast("generator functions are not allowed in workflow scripts."));
                    }
                }
            }
            "Identifier" => {
                if let Some(name) = rec.get("name").and_then(Value::as_str)
                    && !is_plain_property_name_key(parent, parent_key)
                {
                    if BANNED_IDENTIFIERS.contains(&name) {
                        return Err(reject_ast(format!("reference to \"{name}\" is not allowed in workflow scripts.")));
                    }
                    if name == "__proto__" {
                        return Err(reject_ast("reference to \"__proto__\" is not allowed in workflow scripts."));
                    }
                }
            }
            "Property" => {
                if rec.get("computed").and_then(Value::as_bool) != Some(true)
                    && let Some(key_node) = rec.get("key").and_then(Value::as_object)
                {
                    let prop_name: Option<String> = match key_node.get("type").and_then(Value::as_str) {
                        Some("Identifier") => key_node.get("name").and_then(Value::as_str).map(str::to_owned),
                        Some("Literal") => key_node.get("value").and_then(|v| match v {
                            Value::String(s) => Some(s.as_str().to_owned()),
                            Value::Number(n) => Some(n.to_string()),
                            _ => None,
                        }),
                        _ => None,
                    };
                    if let Some(ref p) = prop_name
                        && BANNED_PROPERTY_NAMES.contains(&p.as_str())
                    {
                        return Err(reject_ast(format!("object property \"{p}\" is not allowed in workflow scripts.")));
                    }
                }
            }
            "VariableDeclarator" => {
                if self.is_runs_ref(rec.get("init"))
                    && let Some(id) = rec.get("id").and_then(Value::as_object)
                {
                    match id.get("type").and_then(Value::as_str) {
                        Some("Identifier") => {
                            if let Some(name) = id.get("name").and_then(Value::as_str) {
                                self.runs_aliases.insert(name.to_owned());
                            }
                        }
                        Some("ObjectPattern") => self.inspect_object_pattern_on_runs(id),
                        _ => {}
                    }
                }
            }
            "AssignmentExpression" => {
                if self.is_runs_ref(rec.get("right"))
                    && let Some(left) = rec.get("left").and_then(Value::as_object)
                {
                    match left.get("type").and_then(Value::as_str) {
                        Some("Identifier") => {
                            if let Some(name) = left.get("name").and_then(Value::as_str) {
                                self.runs_aliases.insert(name.to_owned());
                            }
                        }
                        Some("ObjectPattern") => self.inspect_object_pattern_on_runs(left),
                        _ => {}
                    }
                }
            }
            "MemberExpression" => {
                let computed = rec.get("computed").and_then(Value::as_bool) == Some(true);
                let prop_node = rec.get("property").and_then(Value::as_object);
                let obj_node = rec.get("object");
                let prop_name: Option<&str> = if !computed {
                    prop_node
                        .filter(|p| p.get("type").and_then(Value::as_str) == Some("Identifier"))
                        .and_then(|p| p.get("name").and_then(Value::as_str))
                } else {
                    prop_node
                        .filter(|p| p.get("type").and_then(Value::as_str) == Some("Literal"))
                        .and_then(|p| p.get("value").and_then(Value::as_str))
                };
                if let Some(p) = prop_name {
                    if BANNED_PROPERTY_NAMES.contains(&p) {
                        return Err(reject_ast(format!(
                            "property access \".{p}\" is not allowed in workflow scripts."
                        )));
                    }
                    if self.is_runs_ref(obj_node) {
                        if p == "host" {
                            self.uses_host_call = true;
                        }
                        if p == "run" || p == "all" {
                            self.uses_child_call = true;
                        }
                    }
                } else if computed && self.is_runs_ref(obj_node) {
                    self.uses_host_call = true;
                }
            }
            "CallExpression" => {
                if let Some(callee) = rec.get("callee").and_then(Value::as_object)
                    && callee.get("type").and_then(Value::as_str) == Some("Identifier")
                    && callee.get("name").and_then(Value::as_str) == Some("eval")
                {
                    return Err(reject_ast("eval() is not allowed in workflow scripts."));
                }
            }
            _ => {}
        }

        for (k, v) in rec.iter() {
            if AST_SKIP_KEYS.contains(&k.as_str()) {
                continue;
            }
            self.walk(v, Some(rec), Some(k.as_str()))?;
        }
        Ok(())
    }
}

/// Layer 1 static AST gate (`validateWorkflowScriptAst`).
pub fn validate_workflow_script_ast(
    source: &str,
) -> Result<ValidatedWorkflowAstSummary, WorkflowScriptValidationError> {
    if source.contains('\0') {
        return Err(reject_ast("NUL bytes are not allowed in workflow scripts."));
    }
    let byte_length = source.len();
    if byte_length == 0 || source.trim().is_empty() {
        return Err(reject_ast("workflowScript must not be empty."));
    }
    if byte_length > MAX_WORKFLOW_SCRIPT_BYTES {
        return Err(WorkflowScriptValidationError::new(
            ERR_SCRIPT_TOO_LARGE,
            format!("workflowScript exceeds the {MAX_WORKFLOW_SCRIPT_BYTES}-byte limit ({byte_length} bytes)."),
        ));
    }

    let wrapped = format!("(async () => {{\n\"use strict\";\n{source}\n}})()");
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &wrapped, SourceType::cjs())
        .with_options(ParseOptions { preserve_parens: false, ..ParseOptions::default() })
        .parse();
    if !parsed.diagnostics.is_empty() {
        let msg = parsed.diagnostics.first().map(|e| e.to_string()).unwrap_or_else(|| "syntax error".to_owned());
        return Err(WorkflowScriptValidationError::new(
            ERR_SCRIPT_SYNTAX_ERROR,
            format!("workflowScript syntax error: {msg}"),
        ));
    }

    let estree_json = parsed.program.to_estree_json(false, false);
    let program = aiden_json::parse(&estree_json).map_err(|e| {
        WorkflowScriptValidationError::new(ERR_SCRIPT_SYNTAX_ERROR, format!("workflowScript ESTree error: {e}"))
    })?;

    if node_type(&program) != Some("Program") {
        return Err(reject_ast("workflowScript must be a single self-contained async body."));
    }
    let body = program
        .as_object()
        .and_then(|o| o.get("body"))
        .and_then(Value::as_array)
        .ok_or_else(|| reject_ast("workflowScript must be a single self-contained async body."))?;
    if body.len() != 1 {
        return Err(reject_ast("workflowScript must be a single self-contained async body."));
    }
    let top_stmt = &body[0];
    let expr = top_stmt
        .as_object()
        .filter(|o| o.get("type").and_then(Value::as_str) == Some("ExpressionStatement"))
        .and_then(|o| o.get("expression"))
        .and_then(Value::as_object)
        .filter(|o| o.get("type").and_then(Value::as_str) == Some("CallExpression"))
        .filter(|o| o.get("arguments").and_then(Value::as_array).is_some_and(Vec::is_empty))
        .ok_or_else(|| reject_ast("workflowScript wrapper invariant violated."))?;
    let mut callee_opt = expr.get("callee").and_then(Value::as_object);
    while callee_opt.and_then(|o| o.get("type")).and_then(Value::as_str) == Some("ParenthesizedExpression") {
        callee_opt = callee_opt.and_then(|o| o.get("expression")).and_then(Value::as_object);
    }
    let callee = callee_opt
        .filter(|o| o.get("type").and_then(Value::as_str) == Some("ArrowFunctionExpression"))
        .filter(|o| o.get("async").and_then(Value::as_bool) == Some(true))
        .ok_or_else(|| reject_ast("workflowScript wrapper invariant violated."))?;

    let mut state = AstWalkState {
        uses_host_call: false,
        uses_child_call: false,
        runs_aliases: HashSet::from(["runs".to_owned()]),
        wrapper_start: callee.get("start").and_then(Value::as_f64),
        wrapper_end: callee.get("end").and_then(Value::as_f64),
    };
    state.walk(&program, None, None)?;

    Ok(ValidatedWorkflowAstSummary {
        byte_length,
        uses_host_call: state.uses_host_call,
        uses_child_call: state.uses_child_call,
    })
}

fn check_safe_plain_json_args(
    value: &Value,
    depth: usize,
    field_count: &mut usize,
    item_count: &mut usize,
) -> Result<(), WorkflowScriptValidationError> {
    if depth > MAX_WORKFLOW_ARGS_DEPTH {
        return Err(WorkflowScriptValidationError::new(
            ERR_ARGS_INVALID,
            format!("Workflow args exceed maximum nesting depth ({MAX_WORKFLOW_ARGS_DEPTH})."),
        ));
    }
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => Ok(()),
        Value::Number(n) => {
            if !n.is_finite() {
                return Err(WorkflowScriptValidationError::new(
                    ERR_ARGS_INVALID,
                    "Workflow args cannot contain NaN or Infinity.",
                ));
            }
            Ok(())
        }
        Value::Array(arr) => {
            if arr.len() > MAX_WORKFLOW_ARGS_ITEMS {
                return Err(WorkflowScriptValidationError::new(
                    ERR_ARGS_INVALID,
                    format!("Workflow args array exceeds maximum length ({MAX_WORKFLOW_ARGS_ITEMS})."),
                ));
            }
            for item in arr {
                *item_count += 1;
                if *item_count > MAX_WORKFLOW_ARGS_ITEMS {
                    return Err(WorkflowScriptValidationError::new(
                        ERR_ARGS_INVALID,
                        format!("Workflow args exceed maximum total array items ({MAX_WORKFLOW_ARGS_ITEMS})."),
                    ));
                }
                check_safe_plain_json_args(item, depth + 1, field_count, item_count)?;
            }
            Ok(())
        }
        Value::Object(obj) => {
            if obj.len() > MAX_WORKFLOW_ARGS_FIELDS {
                return Err(WorkflowScriptValidationError::new(
                    ERR_ARGS_INVALID,
                    format!("Workflow args object exceeds maximum fields ({MAX_WORKFLOW_ARGS_FIELDS})."),
                ));
            }
            for (k, v) in obj.iter() {
                if matches!(k.as_str(), "__proto__" | "constructor" | "prototype") {
                    return Err(WorkflowScriptValidationError::new(
                        ERR_ARGS_INVALID,
                        format!("Workflow args cannot use reserved key \"{k}\"."),
                    ));
                }
                *field_count += 1;
                if *field_count > MAX_WORKFLOW_ARGS_FIELDS * 4 {
                    return Err(WorkflowScriptValidationError::new(
                        ERR_ARGS_INVALID,
                        "Workflow args contain too many total object fields.",
                    ));
                }
                check_safe_plain_json_args(v, depth + 1, field_count, item_count)?;
            }
            Ok(())
        }
    }
}

/// Validate plain JSON workflow `args` (`validateAndFreezeWorkflowArgs`).
pub fn validate_and_freeze_workflow_args(raw: Option<&Value>) -> Result<Value, WorkflowScriptValidationError> {
    let Some(val) = raw else {
        return Ok(Value::Object(aiden_json::Object::new()));
    };
    if !matches!(val, Value::Object(_)) {
        return Err(WorkflowScriptValidationError::new(ERR_ARGS_INVALID, "Workflow args must be a plain JSON object."));
    }
    let mut field_count = 0usize;
    let mut item_count = 0usize;
    check_safe_plain_json_args(val, 0, &mut field_count, &mut item_count)?;
    let serialized = aiden_json::to_string(val);
    if serialized.len() > MAX_WORKFLOW_ARGS_BYTES {
        return Err(WorkflowScriptValidationError::new(
            ERR_ARGS_INVALID,
            format!("Workflow args exceed the {MAX_WORKFLOW_ARGS_BYTES}-byte limit ({} bytes).", serialized.len()),
        ));
    }
    Ok(val.clone())
}

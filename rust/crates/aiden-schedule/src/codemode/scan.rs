//! Static scan of a scheduled check (`scanScheduledCodemodeAst` in
//! `main/services/scheduled-codemode.ts`): parse with a real JavaScript parser, walk the ESTree
//! with lexical scopes, and collect the tools the check calls.

use std::collections::HashSet;

use aiden_core::utf16_len;
use aiden_json::{Object, Value};
use oxc_allocator::Allocator;
use oxc_parser::{ParseOptions, Parser};
use oxc_span::SourceType;

use super::early_errors::first_early_error;
use super::{AstLocation, CodemodeAstScanResult, is_forbidden_scheduled_tool, sha256_hex};
use crate::trigger::CODEMODE_MAX_CODE_CHARS;

const FORBIDDEN_IDENTIFIERS: &[&str] = &["eval", "Function", "WebAssembly", "process", "require", "globalThis"];
const RESERVED_TOOL_SEGMENTS: &[&str] = &["__proto__", "constructor", "prototype"];
const AST_SKIP_KEYS: &[&str] = &["type", "start", "end", "loc", "range", "raw"];

/// Stack of the parsing thread. The parser recurses once per nested expression, and a check can
/// nest one level per character.
const SCAN_STACK_BYTES: usize = 512 * 1024 * 1024;
/// Trees nested past this are refused; main's parser runs out of stack on them.
const MAX_TREE_DEPTH: usize = 4_000;
const TOO_DEEP: &str = "Codemode check syntax error: Maximum call stack size exceeded";

type Scope = HashSet<String>;

struct Rejection {
    message: String,
    start: Option<usize>,
}

fn node(value: Option<&Value>) -> Option<&Object> {
    value.and_then(Value::as_object).filter(|object| object.get("type").and_then(Value::as_str).is_some())
}

fn kind(object: &Object) -> &str {
    object.get("type").and_then(Value::as_str).unwrap_or_default()
}

fn flag(object: &Object, key: &str) -> bool {
    object.get(key).and_then(Value::as_bool) == Some(true)
}

fn list<'a>(object: &'a Object, key: &str) -> &'a [Value] {
    object.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn identifier_name<'a>(object: &'a Object, key: &str) -> Option<&'a str> {
    node(object.get(key))?.get("name").and_then(Value::as_str)
}

fn extract_pattern_bindings(pattern: Option<&Value>, target: &mut Scope) {
    let Some(pattern) = node(pattern) else { return };
    match kind(pattern) {
        "Identifier" => {
            if let Some(name) = pattern.get("name").and_then(Value::as_str) {
                target.insert(name.to_owned());
            }
        }
        "RestElement" => extract_pattern_bindings(pattern.get("argument"), target),
        "AssignmentPattern" => extract_pattern_bindings(pattern.get("left"), target),
        "ArrayPattern" => {
            for element in list(pattern, "elements") {
                extract_pattern_bindings(Some(element), target);
            }
        }
        "ObjectPattern" => {
            for property in list(pattern, "properties") {
                let Some(property) = node(Some(property)) else { continue };
                match kind(property) {
                    "RestElement" => extract_pattern_bindings(property.get("argument"), target),
                    "Property" => extract_pattern_bindings(property.get("value"), target),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// `collectHoistedVarBindings`: every `var` up to the next function or static block.
fn collect_hoisted_var_bindings(value: &Value, target: &mut Scope) {
    if let Some(items) = value.as_array() {
        for item in items {
            collect_hoisted_var_bindings(item, target);
        }
        return;
    }
    let Some(object) = node(Some(value)) else { return };
    match kind(object) {
        "FunctionDeclaration" | "FunctionExpression" | "ArrowFunctionExpression" | "StaticBlock" => {}
        "VariableDeclaration" if object.get("kind").and_then(Value::as_str) == Some("var") => {
            collect_declared(object, target);
        }
        _ => {
            for (key, child) in object.iter() {
                if !AST_SKIP_KEYS.contains(&key.as_str()) {
                    collect_hoisted_var_bindings(child, target);
                }
            }
        }
    }
}

fn collect_declared(declaration: &Object, target: &mut Scope) {
    for declarator in list(declaration, "declarations") {
        if let Some(declarator) = node(Some(declarator)) {
            extract_pattern_bindings(declarator.get("id"), target);
        }
    }
}

fn collect_block_lexical_bindings(statements: &[Value], target: &mut Scope) {
    for statement in statements {
        let Some(statement) = node(Some(statement)) else { continue };
        match kind(statement) {
            "VariableDeclaration" if statement.get("kind").and_then(Value::as_str) != Some("var") => {
                collect_declared(statement, target);
            }
            "FunctionDeclaration" | "ClassDeclaration" => {
                if let Some(name) = identifier_name(statement, "id") {
                    target.insert(name.to_owned());
                }
            }
            _ => {}
        }
    }
}

/// `const`/`let` declared in a loop head.
fn loop_scope(head: Option<&Value>) -> Scope {
    let mut scope = Scope::new();
    if let Some(head) = node(head)
        && kind(head) == "VariableDeclaration"
        && head.get("kind").and_then(Value::as_str) != Some("var")
    {
        collect_declared(head, &mut scope);
    }
    scope
}

#[derive(Default)]
struct Scanner {
    scopes: Vec<Scope>,
    tools: Vec<String>,
}

impl Scanner {
    fn is_shadowed(&self, name: &str) -> bool {
        self.scopes.iter().any(|scope| scope.contains(name))
    }

    fn reject<T>(message: impl Into<String>, at: &Object) -> Result<T, Rejection> {
        let start = at.get("start").and_then(Value::as_i64).and_then(|start| usize::try_from(start).ok());
        Err(Rejection { message: message.into(), start })
    }

    /// `extractStaticToolsPath`: the segments of a direct `tools.x`, `tools["x"]` or
    /// `tools.group.x` callee, when `tools` is not shadowed.
    fn static_tools_path(&self, callee: Option<&Value>) -> Option<Vec<String>> {
        let mut cursor = node(callee)?;
        let mut segments = Vec::new();
        while kind(cursor) == "MemberExpression" {
            if flag(cursor, "optional") {
                return None;
            }
            let property = node(cursor.get("property"))?;
            let segment = match (flag(cursor, "computed"), kind(property)) {
                (false, "Identifier") => property.get("name").and_then(Value::as_str)?,
                (true, "Literal") => property.get("value").and_then(Value::as_str).filter(|s| !s.trim().is_empty())?,
                _ => return None,
            };
            if segment.is_empty() || RESERVED_TOOL_SEGMENTS.contains(&segment) {
                return None;
            }
            segments.push(segment.to_owned());
            let object = node(cursor.get("object"))?;
            if kind(object) == "Identifier" {
                if object.get("name").and_then(Value::as_str) != Some("tools") || self.is_shadowed("tools") {
                    return None;
                }
                segments.reverse();
                return Some(segments);
            }
            cursor = object;
        }
        None
    }

    fn walk_pattern(&mut self, pattern: Option<&Value>) -> Result<(), Rejection> {
        let Some(value) = pattern else { return Ok(()) };
        let Some(object) = node(pattern) else { return Ok(()) };
        match kind(object) {
            "Identifier" => Ok(()),
            "RestElement" => self.walk_pattern(object.get("argument")),
            "AssignmentPattern" => {
                self.walk_pattern(object.get("left"))?;
                self.walk(object.get("right"))
            }
            "ArrayPattern" => {
                for element in list(object, "elements") {
                    self.walk_pattern(Some(element))?;
                }
                Ok(())
            }
            "ObjectPattern" => {
                for property in list(object, "properties") {
                    let Some(property) = node(Some(property)) else { continue };
                    match kind(property) {
                        "RestElement" => self.walk_pattern(property.get("argument"))?,
                        "Property" => {
                            if flag(property, "computed") {
                                self.walk(property.get("key"))?;
                            }
                            self.walk_pattern(property.get("value"))?;
                        }
                        _ => {}
                    }
                }
                Ok(())
            }
            _ => self.walk(Some(value)),
        }
    }

    fn walk_function(&mut self, function: &Object, bind_name: bool) -> Result<(), Rejection> {
        let outer = self.scopes.len();
        if bind_name && let Some(name) = identifier_name(function, "id") {
            self.scopes.push(Scope::from([name.to_owned()]));
        }
        self.scopes.push(Scope::new());
        for parameter in list(function, "params") {
            // A default sees only the parameters before it.
            self.walk_pattern(Some(parameter))?;
            if let Some(scope) = self.scopes.last_mut() {
                extract_pattern_bindings(Some(parameter), scope);
            }
        }
        let mut body_scope = Scope::new();
        let body = node(function.get("body"));
        if let Some(block) = body.filter(|body| kind(body) == "BlockStatement") {
            if let Some(statements) = block.get("body") {
                collect_hoisted_var_bindings(statements, &mut body_scope);
            }
            collect_block_lexical_bindings(list(block, "body"), &mut body_scope);
            self.scopes.push(body_scope);
            self.walk(block.get("body"))?;
        } else {
            self.scopes.push(body_scope);
            self.walk(function.get("body"))?;
        }
        self.scopes.truncate(outer);
        Ok(())
    }

    fn walk_in(&mut self, scope: Scope, children: &[Option<&Value>]) -> Result<(), Rejection> {
        self.scopes.push(scope);
        for child in children {
            self.walk(*child)?;
        }
        self.scopes.pop();
        Ok(())
    }

    fn walk(&mut self, value: Option<&Value>) -> Result<(), Rejection> {
        let Some(value) = value else { return Ok(()) };
        if let Some(items) = value.as_array() {
            for item in items {
                self.walk(Some(item))?;
            }
            return Ok(());
        }
        let Some(object) = node(Some(value)) else { return Ok(()) };
        match kind(object) {
            "Program" | "StaticBlock" => {
                let mut scope = Scope::new();
                if let Some(body) = object.get("body") {
                    collect_hoisted_var_bindings(body, &mut scope);
                }
                collect_block_lexical_bindings(list(object, "body"), &mut scope);
                self.walk_in(scope, &[object.get("body")])
            }
            "BlockStatement" => {
                let mut scope = Scope::new();
                collect_block_lexical_bindings(list(object, "body"), &mut scope);
                self.walk_in(scope, &[object.get("body")])
            }
            "SwitchStatement" => {
                self.walk(object.get("discriminant"))?;
                let mut scope = Scope::new();
                let cases: Vec<&Object> = list(object, "cases").iter().filter_map(|case| node(Some(case))).collect();
                for case in &cases {
                    collect_block_lexical_bindings(list(case, "consequent"), &mut scope);
                }
                self.scopes.push(scope);
                for case in cases {
                    self.walk(case.get("test"))?;
                    self.walk(case.get("consequent"))?;
                }
                self.scopes.pop();
                Ok(())
            }
            "ForStatement" => self.walk_in(
                loop_scope(object.get("init")),
                &[object.get("init"), object.get("test"), object.get("update"), object.get("body")],
            ),
            "ForInStatement" | "ForOfStatement" => self.walk_in(
                loop_scope(object.get("left")),
                &[object.get("left"), object.get("right"), object.get("body")],
            ),
            "CatchClause" => {
                self.walk_pattern(object.get("param"))?;
                let mut scope = Scope::new();
                extract_pattern_bindings(object.get("param"), &mut scope);
                self.walk_in(scope, &[object.get("body")])
            }
            "FunctionExpression" => self.walk_function(object, true),
            "FunctionDeclaration" | "ArrowFunctionExpression" => self.walk_function(object, false),
            "ClassDeclaration" => {
                self.walk(object.get("superClass"))?;
                self.walk(object.get("body"))
            }
            "ClassExpression" => {
                self.walk(object.get("superClass"))?;
                let scope = identifier_name(object, "id").map(str::to_owned).into_iter().collect();
                self.walk_in(scope, &[object.get("body")])
            }
            "MethodDefinition" | "PropertyDefinition" | "Property" => {
                if flag(object, "computed") {
                    self.walk(object.get("key"))?;
                }
                self.walk(object.get("value"))
            }
            "VariableDeclaration" => {
                for declarator in list(object, "declarations") {
                    let Some(declarator) = node(Some(declarator)) else { continue };
                    self.walk_pattern(declarator.get("id"))?;
                    self.walk(declarator.get("init"))?;
                }
                Ok(())
            }
            "LabeledStatement" => self.walk(object.get("body")),
            "BreakStatement" | "ContinueStatement" => Ok(()),
            "ImportDeclaration" | "ExportNamedDeclaration" | "ExportDefaultDeclaration" | "ExportAllDeclaration" => {
                Self::reject("Import/export declarations are not allowed in scheduled codemode checks.", object)
            }
            "ImportExpression" => Self::reject("Dynamic import() is not allowed in scheduled codemode checks.", object),
            "MetaProperty" => Self::reject("Meta-properties are not allowed in scheduled codemode checks.", object),
            "WithStatement" => Self::reject("with statements are not allowed in scheduled codemode checks.", object),
            "CallExpression" => {
                if !flag(object, "optional")
                    && let Some(segments) = self.static_tools_path(object.get("callee"))
                {
                    let tool_name = segments.join(".");
                    if is_forbidden_scheduled_tool(&tool_name) {
                        return Self::reject(
                            format!("Tool \"{tool_name}\" is not allowed in scheduled codemode checks."),
                            object,
                        );
                    }
                    if !self.tools.contains(&tool_name) {
                        self.tools.push(tool_name);
                    }
                    return self.walk(object.get("arguments"));
                }
                self.walk(object.get("callee"))?;
                self.walk(object.get("arguments"))
            }
            "MemberExpression" => {
                self.walk(object.get("object"))?;
                if flag(object, "computed") {
                    self.walk(object.get("property"))?;
                }
                Ok(())
            }
            "Identifier" => {
                let name = object.get("name").and_then(Value::as_str).unwrap_or_default();
                if FORBIDDEN_IDENTIFIERS.contains(&name) {
                    return Self::reject(
                        format!("Identifier \"{name}\" is not allowed in scheduled codemode checks."),
                        object,
                    );
                }
                if name == "tools" && !self.is_shadowed("tools") {
                    return Self::reject(
                        "Every reference to \"tools\" must be a direct static call like tools.name(...) or tools[\"name\"](...).",
                        object,
                    );
                }
                Ok(())
            }
            _ => {
                for (key, child) in object.iter() {
                    if !AST_SKIP_KEYS.contains(&key.as_str()) {
                        self.walk(Some(child))?;
                    }
                }
                Ok(())
            }
        }
    }
}

/// Line (from 1) and UTF-16 column (from 0) of a byte offset, as acorn counts them.
fn location_at(code: &str, offset: usize) -> AstLocation {
    let mut end = offset.min(code.len());
    while !code.is_char_boundary(end) {
        end -= 1;
    }
    let before = &code[..end];
    let mut line = 1;
    let mut line_start = 0;
    let mut previous = '\0';
    for (index, ch) in before.char_indices() {
        let breaks = matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}');
        if breaks {
            // `\r\n` is one line end.
            if !(ch == '\n' && previous == '\r') {
                line += 1;
            }
            line_start = index + ch.len_utf8();
        }
        previous = ch;
    }
    AstLocation { line, column: utf16_len(&before[line_start..]) }
}

fn syntax_error(problem: &str, at: Option<AstLocation>) -> (String, Option<AstLocation>) {
    let place = at.as_ref().map(|at| format!(" ({}:{})", at.line, at.column)).unwrap_or_default();
    (format!("Codemode check syntax error: {problem}{place}"), at)
}

fn scan_tree(code: &str) -> Result<Vec<String>, (String, Option<AstLocation>)> {
    let allocator = Allocator::default();
    // Module goal for top-level `await`; checks run in strict mode, as a module does. `return`
    // is legal because the check is the body of a function.
    let parsed = Parser::new(&allocator, code, SourceType::mjs())
        .with_options(ParseOptions {
            allow_return_outside_function: true,
            preserve_parens: false,
            ..ParseOptions::default()
        })
        .parse();
    if let Some(problem) = parsed.diagnostics.first() {
        let at = problem.labels.as_ref().first().map(|label| location_at(code, label.offset() as usize));
        return Err(syntax_error(&problem.message, at));
    }
    let program = aiden_json::parse_with_max_depth(&parsed.program.to_estree_json(false, false), MAX_TREE_DEPTH)
        .map_err(|_| (TOO_DEEP.to_owned(), None))?;
    let mut scanner = Scanner::default();
    if let Err(rejection) = scanner.walk(Some(&program)) {
        return Err((rejection.message, rejection.start.map(|start| location_at(code, start))));
    }
    match first_early_error(code) {
        None => Ok(scanner.tools),
        Some((problem, at)) => Err(syntax_error(&problem, at)),
    }
}

/// Statically parse and validate a scheduled check. Collects its tools in first-seen order and
/// the SHA-256 digest of its code.
pub fn scan_scheduled_codemode_ast(code: &str) -> CodemodeAstScanResult {
    let refuse = |error: String, location| CodemodeAstScanResult::Err { error, location };
    if code.contains('\0') {
        return refuse("Codemode check code cannot contain null bytes.".to_owned(), None);
    }
    if code.trim().is_empty() {
        return refuse("Codemode check code must not be empty.".to_owned(), None);
    }
    if utf16_len(code) > CODEMODE_MAX_CODE_CHARS {
        return refuse(format!("Codemode check code exceeds the {CODEMODE_MAX_CODE_CHARS}-character limit."), None);
    }
    let scanned = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("codemode-scan".to_owned())
            .stack_size(SCAN_STACK_BYTES)
            .spawn_scoped(scope, || scan_tree(code))
            .ok()
            .and_then(|thread| thread.join().ok())
    });
    match scanned {
        Some(Ok(tools)) => CodemodeAstScanResult::Ok { tools, digest: sha256_hex(code.as_bytes()) },
        Some(Err((error, location))) => refuse(error, location),
        None => refuse(TOO_DEEP.to_owned(), None),
    }
}

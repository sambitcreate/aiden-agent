//! Claude Code matcher semantics (`main/services/hooks/hook-matcher.ts`).

use std::collections::BTreeSet;
use std::sync::LazyLock;

use fancy_regex::Regex as FancyRegex;
use regex::Regex;

use crate::aliases::tool_name_spellings;

const MAX_MATCHER_LENGTH: usize = 512;

static EXACT_LIST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_\- ,|]+$").unwrap_or_else(|e| unreachable!("valid regex: {e}")));

/// Compiled hook matcher.
#[derive(Debug, Clone)]
pub enum CompiledHookMatcher {
    All,
    List(BTreeSet<String>),
    Regex(Box<FancyRegex>),
}

/// Result of compiling a hook matcher.
#[derive(Debug, Clone)]
pub enum HookMatcherCompileResult {
    Ok(CompiledHookMatcher),
    Err(String),
}

impl HookMatcherCompileResult {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    pub fn ok(self) -> Option<CompiledHookMatcher> {
        match self {
            Self::Ok(m) => Some(m),
            Self::Err(_) => None,
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Ok(_) => None,
            Self::Err(reason) => Some(reason.as_str()),
        }
    }
}

/// Compile a matcher string using Claude Code semantics.
pub fn compile_hook_matcher(matcher: Option<&str>) -> HookMatcherCompileResult {
    let value = matcher.unwrap_or("").trim();
    if value.is_empty() || value == "*" {
        return HookMatcherCompileResult::Ok(CompiledHookMatcher::All);
    }
    if value.chars().count() > MAX_MATCHER_LENGTH {
        return HookMatcherCompileResult::Err(format!("The matcher is longer than {MAX_MATCHER_LENGTH} characters."));
    }
    if EXACT_LIST.is_match(value) {
        let names: BTreeSet<String> =
            value.split(['|', ',']).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned).collect();
        if names.is_empty() {
            return HookMatcherCompileResult::Ok(CompiledHookMatcher::All);
        }
        return HookMatcherCompileResult::Ok(CompiledHookMatcher::List(names));
    }
    match FancyRegex::new(&format!("^(?:{value})$")) {
        Ok(regex) => HookMatcherCompileResult::Ok(CompiledHookMatcher::Regex(Box::new(regex))),
        Err(error) => HookMatcherCompileResult::Err(format!("The matcher is not a valid regular expression: {error}")),
    }
}

fn matches_value(matcher: &CompiledHookMatcher, value: &str) -> bool {
    match matcher {
        CompiledHookMatcher::All => true,
        CompiledHookMatcher::List(names) => names.contains(value),
        CompiledHookMatcher::Regex(regex) => regex.is_match(value).unwrap_or(false),
    }
}

/// Does `matcher` select this tool, by its Aiden name or a Claude alias?
pub fn matcher_matches_tool(matcher: &CompiledHookMatcher, tool_name: &str) -> bool {
    tool_name_spellings(tool_name).iter().any(|spelling| matches_value(matcher, spelling))
}

/// Does `matcher` select a plain value (a SessionStart source, a PreCompact trigger)?
pub fn matcher_matches_value(matcher: &CompiledHookMatcher, value: Option<&str>) -> bool {
    if matches!(matcher, CompiledHookMatcher::All) {
        return true;
    }
    let Some(value) = value else {
        return false;
    };
    matches_value(matcher, value)
}

/// Convenience: compile and match; an invalid matcher matches nothing.
pub fn hook_matcher_matches(matcher: Option<&str>, tool_name: &str) -> bool {
    match compile_hook_matcher(matcher) {
        HookMatcherCompileResult::Ok(compiled) => matcher_matches_tool(&compiled, tool_name),
        HookMatcherCompileResult::Err(_) => false,
    }
}

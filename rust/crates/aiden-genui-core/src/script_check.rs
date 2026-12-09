//! render_artifact's Script check (`main/services/generative-ui-script-check.ts`) and the shared
//! check report (`main/services/check-report.ts`).
//!
//! TS compiles each inline script with `node:vm` (`new Script`) and quotes V8's SyntaxError.
//! Here oxc's parser reads the script as a classic (sloppy) script without running anything,
//! and the error is worded as V8 words it where the two agree on the token: "Unexpected
//! identifier 'x'", "Unexpected token 'x'", "Unexpected string", "Unexpected number" and
//! "Unexpected end of input". Other errors keep oxc's own message (recorded deviation, see
//! `docs/plans/rust-rune-port/transcript.md`).

use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::html_scan::HtmlScanner;

/// Scripts past this many are counted as not checked.
const MAX_SCRIPTS_CHECKED: usize = 64;
const MAX_MESSAGE_CHARS: usize = 200;
/// Nesting past this many brackets is reported as too deeply nested to read (V8 throws a
/// RangeError for deep nesting; oxc would recurse as deep as the script).
const MAX_SCRIPT_NESTING: usize = 1_000;
/// Stack for the parser thread, so a script nested up to the cap cannot overflow it.
const PARSER_STACK_BYTES: usize = 64 * 1024 * 1024;

/// The `type` values a browser runs as a classic script.
const CLASSIC_TYPES: [&str; 17] = [
    "",
    "application/ecmascript",
    "application/javascript",
    "application/x-ecmascript",
    "application/x-javascript",
    "text/ecmascript",
    "text/javascript",
    "text/javascript1.0",
    "text/javascript1.1",
    "text/javascript1.2",
    "text/javascript1.3",
    "text/javascript1.4",
    "text/javascript1.5",
    "text/jscript",
    "text/livescript",
    "text/x-ecmascript",
    "text/x-javascript",
];

/// `GenerativeUiScriptCheck`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GenerativeUiScriptCheck {
    /// One sentence per script that will not run, naming its line in the HTML.
    pub findings: Vec<String>,
    /// Scripts that were not checked, and why.
    pub unchecked: Vec<String>,
    /// How many inline scripts were compiled.
    pub checked: usize,
}

/// JavaScript's `\s`.
fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `clippedUnicode`: `value` itself when it fits in `max` UTF-16 units, otherwise cut and
/// ended with `…`, never splitting a surrogate pair.
pub fn clipped_unicode(value: &str, max: usize) -> String {
    let units = value.encode_utf16().count();
    if units <= max {
        return value.to_owned();
    }
    let budget = max.saturating_sub(1);
    let mut out = String::new();
    let mut used = 0;
    for c in value.chars() {
        let width = c.len_utf16();
        if used + width > budget {
            break;
        }
        out.push(c);
        used += width;
    }
    out.push('…');
    out
}

fn clip(text: &str) -> String {
    let mut flat = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if js_space(c) {
            if !space {
                flat.push(' ');
            }
            space = true;
        } else {
            flat.push(c);
            space = false;
        }
    }
    clipped_unicode(flat.trim_matches(js_space), MAX_MESSAGE_CHARS)
}

fn attribute<'a>(attrs: &'a [crate::html_scan::ScriptAttr], name: &str) -> Option<&'a str> {
    attrs.iter().find(|a| a.name == name).map(|a| a.value.as_str())
}

/// The script's type as a browser works it out: its `type`, or `text/` and its `language`.
fn script_type(attrs: &[crate::html_scan::ScriptAttr]) -> String {
    if let Some(kind) = attribute(attrs, "type") {
        return js_trim(kind).to_lowercase();
    }
    match attribute(attrs, "language") {
        Some(language) if !language.is_empty() => js_trim(&format!("text/{language}")).to_lowercase(),
        _ => String::new(),
    }
}

fn js_trim(value: &str) -> &str {
    value.trim_matches(js_space)
}

/// The 1-based HTML line of character offset `at` (HTML ends lines at `\n`, `\r\n` and `\r`).
fn line_of(chars: &[char], at: usize) -> usize {
    let mut line = 1;
    let mut index = 0;
    while index < at.min(chars.len()) {
        match chars[index] {
            '\n' => line += 1,
            '\r' => {
                line += 1;
                if chars.get(index + 1) == Some(&'\n') && index + 1 < at {
                    index += 1;
                }
            }
            _ => {}
        }
        index += 1;
    }
    line
}

/// How deep brackets nest in `text`, counted naively (strings and comments included).
fn naive_nesting(text: &str) -> usize {
    let mut depth = 0usize;
    let mut deepest = 0;
    for c in text.chars() {
        match c {
            '(' | '[' | '{' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

enum Compiled {
    Ok,
    /// V8-style message and the byte offset in the script where it was found.
    SyntaxError(String, usize),
    TooDeep,
}

/// The token at byte `at` as V8 names it in "Unexpected …".
fn unexpected_at(text: &str, at: usize) -> Option<String> {
    let rest = text.get(at..)?;
    let rest = rest.trim_start_matches(js_space);
    let mut chars = rest.chars();
    let Some(first) = chars.next() else { return Some("Unexpected end of input".to_owned()) };
    if first == '$' || first == '_' || unicode_id_start::is_id_start(first) {
        let name: String = rest
            .chars()
            .take_while(|&c| {
                c == '$' || c == '_' || c == '\u{200C}' || c == '\u{200D}' || unicode_id_start::is_id_continue(c)
            })
            .collect();
        const KEYWORDS: [&str; 36] = [
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "debugger",
            "default",
            "delete",
            "do",
            "else",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "function",
            "if",
            "import",
            "in",
            "instanceof",
            "new",
            "null",
            "return",
            "super",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "typeof",
            "var",
            "void",
            "while",
            "with",
            "enum",
        ];
        if KEYWORDS.contains(&name.as_str()) {
            return Some(format!("Unexpected token '{name}'"));
        }
        return Some(format!("Unexpected identifier '{name}'"));
    }
    if first == '"' || first == '\'' {
        return Some("Unexpected string".to_owned());
    }
    if first == '`' {
        return Some("Unexpected template string".to_owned());
    }
    if first.is_ascii_digit() || (first == '.' && chars.next().is_some_and(|c| c.is_ascii_digit())) {
        return Some("Unexpected number".to_owned());
    }
    const PUNCTUATORS: [&str; 30] = [
        ">>>=", "...", "===", "!==", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=", "=>", "==", "!=", "<=", ">=",
        "&&", "||", "??", "?.", "++", "--", "+=", "-=", "*=", "/=", "%=", "<<", ">>", "**",
    ];
    for punctuator in PUNCTUATORS {
        if rest.starts_with(punctuator) {
            return Some(format!("Unexpected token '{punctuator}'"));
        }
    }
    Some(format!("Unexpected token '{first}'"))
}

/// Parses `text` as a classic script without running it.
fn compile(text: &str) -> Compiled {
    if naive_nesting(text) > MAX_SCRIPT_NESTING {
        return Compiled::TooDeep;
    }
    let owned = text.to_owned();
    let parse = move || {
        let allocator = Allocator::default();
        let parsed = Parser::new(&allocator, &owned, SourceType::script()).parse();
        let Some(error) = parsed.diagnostics.first() else { return Compiled::Ok };
        let at = error.labels.as_ref().first().map_or(owned.len(), |label| label.offset() as usize);
        let message = error.message.to_string();
        let worded = if message.starts_with("Unexpected token") || message.starts_with("Expected a semicolon") {
            unexpected_at(&owned, at).unwrap_or(message)
        } else if message.contains("end of file") || message.contains("Unexpected end") {
            "Unexpected end of input".to_owned()
        } else {
            message
        };
        Compiled::SyntaxError(worded, at)
    };
    match std::thread::Builder::new().stack_size(PARSER_STACK_BYTES).spawn(parse) {
        Ok(handle) => handle.join().unwrap_or(Compiled::TooDeep),
        Err(_) => Compiled::TooDeep,
    }
}

/// `checkGenerativeUiScripts`: compiles every inline script a raw HTML visual would run,
/// without running any of them.
pub fn check_generative_ui_scripts(html: &str) -> GenerativeUiScriptCheck {
    let mut check = GenerativeUiScriptCheck::default();
    let mut scanner = HtmlScanner::new_unchecked();
    scanner.write(html);
    scanner.finish();
    let scripts = scanner.scripts();
    let chars: Vec<char> = html.chars().collect();
    let mut seen = 0;
    let mut modules = 0;
    let mut skipped = 0;
    for script in scripts {
        if attribute(&script.attrs, "src").is_some() {
            continue;
        }
        let kind = script_type(&script.attrs);
        let essence = kind.find(';').map(|end| js_trim(&kind[..end]).to_owned());
        if let Some(essence) = &essence
            && !essence.is_empty()
            && CLASSIC_TYPES.contains(&essence.as_str())
        {
            let line = script.location.map_or(1, |(start, _)| line_of(&chars, start));
            let written = attribute(&script.attrs, "type").map_or_else(|| kind.clone(), str::to_owned);
            check.findings.push(format!(
                "The script on line {line} will not run: its type \"{}\" has parameters, and a browser runs a script only when its type is a JavaScript type with nothing after it. Remove the parameters or the type attribute.",
                clip(&written)
            ));
            continue;
        }
        if kind == "module" {
            modules += 1;
            continue;
        }
        if !CLASSIC_TYPES.contains(&kind.as_str()) {
            continue;
        }
        let text = script.text;
        if js_trim(&text).is_empty() {
            continue;
        }
        seen += 1;
        if seen > MAX_SCRIPTS_CHECKED {
            skipped += 1;
            continue;
        }
        let line = script.location.map_or(1, |(start, end)| line_of(&chars, if text.is_empty() { start } else { end }));
        match compile(&text) {
            Compiled::Ok => {}
            Compiled::SyntaxError(message, at) => {
                let script_chars: Vec<char> = text.chars().collect();
                let at_chars = text.get(..at).map_or(script_chars.len(), |before| before.chars().count());
                let error_line = line + line_of(&script_chars, at_chars) - 1;
                check.findings.push(format!(
                    "The script starting on line {line} will not run: {} (line {error_line}). The reader sees the visual without anything that script draws or wires up.",
                    clip(&message)
                ));
            }
            Compiled::TooDeep => {
                check.unchecked.push(format!("the script starting on line {line}, which is too deeply nested to read"));
            }
        }
    }
    if skipped > 0 {
        check.unchecked.push(format!(
            "{skipped} more script{} past the first {MAX_SCRIPTS_CHECKED}",
            if skipped == 1 { "" } else { "s" }
        ));
    }
    if modules > 0 {
        check
            .unchecked
            .push(format!("{modules} module script{} (type=\"module\")", if modules == 1 { "" } else { "s" }));
    }
    check.checked = seen.min(MAX_SCRIPTS_CHECKED);
    check
}

/// `describeGenerativeUiScriptCheck`: the check as text for the end of render_artifact's
/// result; empty when there were no scripts to check and nothing to report.
pub fn describe_generative_ui_script_check(check: &GenerativeUiScriptCheck, rerun: &str) -> String {
    if check.checked == 0 && check.unchecked.is_empty() && check.findings.is_empty() {
        return String::new();
    }
    let clean = match check.checked {
        0 => "no inline script could be compiled here".to_owned(),
        1 => "its inline script compiles".to_owned(),
        count => format!("all {count} inline scripts compile"),
    };
    format_check_report(&CheckReport {
        label: "Script check",
        findings: &check.findings,
        fix: &format!("The visual is shown as written. Fix them and {rerun}."),
        unchecked: &check.unchecked,
        clean: Some(&clean),
    })
}

/// Problems listed before the rest are only counted.
pub const CHECK_REPORT_MAX_FINDINGS: usize = 10;
/// A report longer than this is cut.
pub const CHECK_REPORT_MAX_CHARS: usize = 3_000;
const MAX_UNCHECKED_CHARS: usize = 600;
const MIN_FINDING_CHARS: usize = 80;

/// `CheckReport`.
pub struct CheckReport<'a> {
    pub label: &'a str,
    pub findings: &'a [String],
    pub fix: &'a str,
    pub unchecked: &'a [String],
    pub clean: Option<&'a str>,
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn finding_cap(lengths: &[usize], budget: i64) -> usize {
    let mut sorted = lengths.to_vec();
    sorted.sort_unstable();
    let mut left = budget;
    for (index, &length) in sorted.iter().enumerate() {
        let share = (left as f64 / (sorted.len() - index) as f64).floor() as i64;
        if length as i64 > share {
            return MIN_FINDING_CHARS.max(share.max(0) as usize);
        }
        left -= length as i64;
    }
    usize::MAX
}

/// `formatCheckReport`: the report as text, starting on a new line.
pub fn format_check_report(report: &CheckReport<'_>) -> String {
    let mut head = Vec::new();
    let mut tail = Vec::new();
    let count = report.findings.len();
    let shown = &report.findings[..count.min(CHECK_REPORT_MAX_FINDINGS)];
    if count > 0 {
        head.push(format!(
            "{}: {count} problem{} found. {}",
            report.label,
            if count == 1 { "" } else { "s" },
            report.fix
        ));
        if count > CHECK_REPORT_MAX_FINDINGS {
            tail.push(format!("- …and {} more", count - CHECK_REPORT_MAX_FINDINGS));
        }
    } else {
        let clean = report.clean.filter(|c| !c.is_empty()).map_or(String::new(), |c| format!("; {c}"));
        head.push(format!("{}: no problems found{clean}.", report.label));
    }
    if !report.unchecked.is_empty() {
        tail.push(clipped_unicode(&format!("Not checked: {}.", report.unchecked.join("; ")), MAX_UNCHECKED_CHARS));
    }
    let fixed: usize = head.iter().chain(&tail).map(|line| utf16_len(line) + 1).sum::<usize>() + shown.len() * 3;
    let cap = finding_cap(
        &shown.iter().map(|f| utf16_len(f)).collect::<Vec<_>>(),
        CHECK_REPORT_MAX_CHARS as i64 - fixed as i64,
    );
    let findings = shown.iter().map(|f| format!("- {}", clipped_unicode(f, cap)));
    let lines: Vec<String> = head.into_iter().chain(findings).chain(tail).collect();
    clipped_unicode(&format!("\n{}", lines.join("\n")), CHECK_REPORT_MAX_CHARS)
}

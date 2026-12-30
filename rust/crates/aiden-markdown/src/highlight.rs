//! `renderer/lib/syntax-highlight.ts`: fence labels to grammars, and code to the six
//! `--syntax-*` token colours of `styles.css`.
//!
//! The TS build loads highlight.js grammars on demand; here every grammar is compiled in
//! (rune-kit's built-in Highlights lexers), driven incrementally through
//! `rune_kit::syntax::SyntaxSessionPool` with 12-byte [`PackedSpan`] storage (see
//! [`crate::syntax_pool`]). Loading is a registration step with the same observable contract:
//! nothing highlights before its grammar registers, concurrent loads of one grammar notify
//! subscribers once, and the version counter moves. Lexer kinds map onto the hljs classes
//! `styles.css` colours (transcript.md 2.4); `ini` (and `toml`, which the TS table aliases to it)
//! has no Highlights lexer and uses the small line highlighter below.

use std::collections::BTreeSet;
use std::ops::Range;

use rune_kit::syntax::Syntax;

pub use crate::syntax_pool::{
    AidenSyntaxPool, DEFAULT_SYNTAX_POOL_BYTES, DEFAULT_SYNTAX_POOL_SESSIONS, PACKED_SPAN_CUSTOM_FLAG, PackedSpan,
    UI_STEP_BUDGET_BYTES, UI_STEP_BUDGET_LINES, UpdateKind, clear_syntax_pool, highlight_fence_packed,
    highlight_grammar_packed, pack_spans, trim_syntax_pool, ui_step_budget, unpack_spans,
};

/// The grammars the TS table registers, sorted.
pub const GRAMMARS: [&str; 39] = [
    "bash",
    "c",
    "cpp",
    "csharp",
    "css",
    "dart",
    "diff",
    "dockerfile",
    "elixir",
    "go",
    "graphql",
    "haskell",
    "ini",
    "java",
    "javascript",
    "json",
    "kotlin",
    "less",
    "lua",
    "makefile",
    "markdown",
    "objectivec",
    "perl",
    "php",
    "plaintext",
    "powershell",
    "protobuf",
    "python",
    "r",
    "ruby",
    "rust",
    "scala",
    "scss",
    "shell",
    "sql",
    "swift",
    "typescript",
    "xml",
    "yaml",
];

/// Grammars that embed another grammar.
pub const EMBEDDED: [(&str, &[&str]); 4] =
    [("markdown", &["xml"]), ("php", &["xml"]), ("shell", &["bash"]), ("xml", &["javascript", "css"])];

/// Fence labels mapped onto the grammar the full highlight.js build resolves them to, sorted.
pub const ALIASES: [(&str, &str); 61] = [
    ("atom", "xml"),
    ("c#", "csharp"),
    ("c++", "cpp"),
    ("cc", "cpp"),
    ("cfg", "ini"),
    ("cjs", "javascript"),
    ("conf", "ini"),
    ("console", "shell"),
    ("cs", "csharp"),
    ("cts", "typescript"),
    ("cxx", "cpp"),
    ("docker", "dockerfile"),
    ("ex", "elixir"),
    ("exs", "elixir"),
    ("gemspec", "ruby"),
    ("golang", "go"),
    ("gql", "graphql"),
    ("h", "c"),
    ("hh", "cpp"),
    ("hpp", "cpp"),
    ("hs", "haskell"),
    ("htm", "xml"),
    ("html", "xml"),
    ("hxx", "cpp"),
    ("js", "javascript"),
    ("jsonc", "json"),
    ("jsx", "javascript"),
    ("kt", "kotlin"),
    ("kts", "kotlin"),
    ("m", "objectivec"),
    ("make", "makefile"),
    ("md", "markdown"),
    ("mjs", "javascript"),
    ("mk", "makefile"),
    ("mkdown", "markdown"),
    ("mm", "objectivec"),
    ("mts", "typescript"),
    ("objc", "objectivec"),
    ("patch", "diff"),
    ("pl", "perl"),
    ("plist", "xml"),
    ("pm", "perl"),
    ("proto", "protobuf"),
    ("ps", "powershell"),
    ("ps1", "powershell"),
    ("psm1", "powershell"),
    ("py", "python"),
    ("rb", "ruby"),
    ("rs", "rust"),
    ("rss", "xml"),
    ("sh", "bash"),
    ("shellsession", "shell"),
    ("svg", "xml"),
    ("text", "plaintext"),
    ("toml", "ini"),
    ("ts", "typescript"),
    ("tsx", "typescript"),
    ("txt", "plaintext"),
    ("xhtml", "xml"),
    ("yml", "yaml"),
    ("zsh", "bash"),
];

/// `resolveHighlightLanguage`: a fence label to a supported grammar, or `None` for plain text.
/// Only the tables' own entries match (`__proto__` is not a grammar).
pub fn resolve_highlight_language(label: Option<&str>) -> Option<&'static str> {
    let label = label?;
    if label.is_empty() {
        return None;
    }
    let normalized = label.trim().to_lowercase();
    let language = ALIASES
        .binary_search_by(|(alias, _)| (*alias).cmp(normalized.as_str()))
        .ok()
        .map_or(normalized.as_str(), |i| ALIASES[i].1);
    GRAMMARS.binary_search(&language).ok().map(|i| GRAMMARS[i])
}

/// `SPECIAL_FILENAMES`: files known by their whole name, sorted.
const SPECIAL_FILENAMES: [(&str, &str); 10] = [
    (".bash_profile", "bash"),
    (".bashrc", "bash"),
    (".zprofile", "bash"),
    (".zshrc", "bash"),
    ("dockerfile", "dockerfile"),
    ("gemfile", "ruby"),
    ("gnumakefile", "makefile"),
    ("makefile", "makefile"),
    ("podfile", "ruby"),
    ("rakefile", "ruby"),
];

/// `resolveHighlightLanguageForPath`: the grammar of a workspace file by its name or extension, or
/// `None` for plain text.
pub fn resolve_highlight_language_for_path(path: &str) -> Option<&'static str> {
    let name = path.trim().rsplit(['/', '\\']).next()?.to_lowercase();
    if let Ok(at) = SPECIAL_FILENAMES.binary_search_by(|(special, _)| (*special).cmp(name.as_str())) {
        return Some(SPECIAL_FILENAMES[at].1);
    }
    if name.starts_with("dockerfile.") {
        return Some("dockerfile");
    }
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => resolve_highlight_language(Some(extension)),
        _ => None,
    }
}

/// The `styles.css` hljs token a range is coloured as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SyntaxToken {
    /// `.hljs-comment`, `.hljs-quote` → `--syntax-comment`, italic.
    Comment,
    /// `.hljs-keyword`, `selector-tag`, `literal`, `type` → `--syntax-keyword`.
    Keyword,
    /// `.hljs-string`, `attr`, `regexp`, `addition` → `--syntax-string`.
    String,
    /// `.hljs-number`, `built_in`, `symbol` → `--syntax-number`.
    Number,
    /// `.hljs-title`, `section`, `name` → `--syntax-title`.
    Title,
    /// `.hljs-variable`, `template-variable`, `attribute` → `--syntax-variable`.
    Variable,
    /// `.hljs-deletion` → `--support-red`.
    Deletion,
}

impl SyntaxToken {
    /// The hljs class `styles.css` selects (the first of its group).
    pub fn class(self) -> &'static str {
        match self {
            SyntaxToken::Comment => "hljs-comment",
            SyntaxToken::Keyword => "hljs-keyword",
            SyntaxToken::String => "hljs-string",
            SyntaxToken::Number => "hljs-number",
            SyntaxToken::Title => "hljs-title",
            SyntaxToken::Variable => "hljs-variable",
            SyntaxToken::Deletion => "hljs-deletion",
        }
    }

    /// The token an hljs class is coloured as, per `styles.css` (`None`: the code's own colour).
    pub fn from_class(class: &str) -> Option<SyntaxToken> {
        let base = class.strip_prefix("hljs-").unwrap_or(class);
        let base = base.split('.').next().unwrap_or(base);
        Some(match base {
            "comment" | "quote" => SyntaxToken::Comment,
            "keyword" | "selector-tag" | "literal" | "type" => SyntaxToken::Keyword,
            "string" | "attr" | "regexp" | "addition" => SyntaxToken::String,
            "number" | "built_in" | "builtin-name" | "symbol" => SyntaxToken::Number,
            "title" | "section" | "name" => SyntaxToken::Title,
            "variable" | "template-variable" | "attribute" => SyntaxToken::Variable,
            "deletion" => SyntaxToken::Deletion,
            _ => return None,
        })
    }

    /// The Rune syntax kind the token paints through ([`crate::MarkdownTheme`] colours each).
    pub fn kind(self) -> Syntax {
        match self {
            SyntaxToken::Comment => Syntax::Comment,
            SyntaxToken::Keyword => Syntax::Keyword,
            SyntaxToken::String => Syntax::String,
            SyntaxToken::Number => Syntax::Number,
            SyntaxToken::Title => Syntax::Heading,
            SyntaxToken::Variable => Syntax::Variable,
            SyntaxToken::Deletion => Syntax::Deleted,
        }
    }
}

/// A highlighted byte range of the code.
pub type TokenSpan = (Range<usize>, SyntaxToken);

/// The Highlights lexer a grammar runs on.
pub(crate) fn lexer_for_grammar(grammar: &'static str) -> Option<&'static str> {
    Some(match grammar {
        "plaintext" | "ini" => return None,
        "objectivec" => "objective-c",
        "protobuf" => "proto",
        "shell" => "bash",
        // The Highlights XML lexer does not embed scripts; its HTML lexer does, as the hljs
        // `xml` grammar does with its embedded `javascript` and `css`.
        "xml" => "html",
        other => other,
    })
}

const LITERALS: [&str; 12] =
    ["true", "false", "null", "nil", "None", "True", "False", "undefined", "NULL", "TRUE", "FALSE", "nullptr"];

/// The macros highlight.js's Rust grammar lists as `built_in` (`languages/rust.js`, `BUILTINS`).
const RUST_BUILT_IN_MACROS: [&str; 35] = [
    "assert",
    "assert_eq",
    "bitflags",
    "bytes",
    "cfg",
    "col",
    "concat",
    "concat_idents",
    "debug_assert",
    "debug_assert_eq",
    "env",
    "eprintln",
    "panic",
    "file",
    "format",
    "format_args",
    "include_bytes",
    "include_str",
    "line",
    "local_data_key",
    "module_path",
    "option_env",
    "print",
    "println",
    "select",
    "stringify",
    "try",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
    "macro_rules",
    "assert_ne",
    "debug_assert_ne",
];

fn is_word(s: &str) -> bool {
    s.chars().any(|c| c.is_alphanumeric() || c == '_')
}

/// The hljs token of one Highlights kind in `grammar`.
/// `tag` is true for a keyword that names an element (`<div`, `</div`): hljs `name`.
pub(crate) fn map_syntax_token(grammar: &str, kind: Syntax, text: &str, tag: bool) -> Option<SyntaxToken> {
    let shell = matches!(grammar, "bash" | "shell" | "powershell" | "makefile" | "dockerfile");
    let sigil = matches!(grammar, "bash" | "shell" | "php" | "perl" | "powershell" | "makefile");
    let data = matches!(grammar, "json" | "yaml" | "ini");
    match kind {
        Syntax::Comment => Some(SyntaxToken::Comment),
        Syntax::Keyword if tag => is_word(text).then_some(SyntaxToken::Title),
        Syntax::Keyword | Syntax::Type => is_word(text).then_some(SyntaxToken::Keyword),
        Syntax::String | Syntax::Regex | Syntax::Inserted => Some(SyntaxToken::String),
        Syntax::Number if LITERALS.contains(&text) => Some(SyntaxToken::Keyword),
        Syntax::Number => Some(SyntaxToken::Number),
        Syntax::Function if shell => Some(SyntaxToken::Number),
        Syntax::Function if grammar == "rust" && RUST_BUILT_IN_MACROS.contains(&text.trim_end_matches('!')) => {
            Some(SyntaxToken::Number)
        }
        Syntax::Function | Syntax::Heading => Some(SyntaxToken::Title),
        Syntax::Property if data => Some(SyntaxToken::String),
        Syntax::Attribute if grammar == "xml" => Some(SyntaxToken::String),
        Syntax::Attribute => Some(SyntaxToken::Variable),
        Syntax::Variable if sigil && text.starts_with(['$', '@', '%']) => Some(SyntaxToken::Variable),
        Syntax::Deleted => Some(SyntaxToken::Deletion),
        _ => None,
    }
}

/// Pushes a packed span, merging it into the previous span of the same token when they touch.
pub(crate) fn push_packed(out: &mut Vec<PackedSpan>, range: Range<usize>, token: SyntaxToken) {
    if range.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.token() == Some(token)
        && last.end() == range.start
        && last.extend_end(range.end)
    {
        return;
    }
    if let Some(packed) = PackedSpan::new(range, token) {
        out.push(packed);
    }
}

/// Trims surrounding whitespace off a range of `code` (hljs spans never carry it).
pub(crate) fn trimmed_range(code: &str, range: Range<usize>) -> Range<usize> {
    let Some(slice) = code.get(range.clone()) else { return range.start..range.start };
    let lead = slice.len() - slice.trim_start().len();
    let trail = slice.len() - slice.trim_end().len();
    let start = range.start + lead;
    start..(range.end - trail).max(start)
}

pub(crate) fn highlight_ini_into(code: &str, base_offset: usize, out: &mut Vec<PackedSpan>) {
    let mut offset = base_offset;
    for line in code.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let lead = body.len() - body.trim_start().len();
        let rest = body.trim();
        let at = offset + lead;
        if rest.starts_with([';', '#']) {
            push_packed(out, at..at + rest.len(), SyntaxToken::Comment);
        } else if rest.starts_with('[') && rest.ends_with(']') {
            push_packed(out, at..at + rest.len(), SyntaxToken::Title);
        } else if let Some(eq) = rest.find('=') {
            let key = rest[..eq].trim_end();
            push_packed(out, at..at + key.len(), SyntaxToken::String);
            let value = rest[eq + 1..].trim();
            let value_at = at + rest.len() - rest[eq + 1..].trim_start().len();
            let token = if value.starts_with(['"', '\'']) {
                Some(SyntaxToken::String)
            } else if value.parse::<f64>().is_ok() {
                Some(SyntaxToken::Number)
            } else if matches!(value, "true" | "false" | "on" | "off" | "yes" | "no") {
                Some(SyntaxToken::Keyword)
            } else {
                None
            };
            if let Some(token) = token {
                push_packed(out, value_at..value_at + value.len(), token);
            }
        }
        offset += line.len();
    }
}

/// Every highlighted range of `code` in `grammar` (a name [`resolve_highlight_language`]
/// returned), in order and not overlapping. Empty for `plaintext`.
///
/// Backed by the incremental [`AidenSyntaxPool`] and 12-byte [`PackedSpan`] representation.
pub fn highlight_grammar(grammar: &'static str, code: &str) -> Vec<TokenSpan> {
    unpack_spans(&highlight_grammar_packed(grammar, code))
}

/// Escapes text for HTML, as hljs does.
fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            c => out.push(c),
        }
    }
}

/// The highlighted code as hljs-style HTML (`<span class="hljs-keyword">const</span>`), source
/// markup escaped. What `highlightCode` returns; used by the fixture agreement test and copy.
pub fn spans_to_html(code: &str, spans: &[TokenSpan]) -> String {
    let mut out = String::with_capacity(code.len() + spans.len() * 32);
    let mut at = 0;
    for (range, token) in spans {
        escape(code.get(at..range.start).unwrap_or_default(), &mut out);
        out.push_str("<span class=\"");
        out.push_str(token.class());
        out.push_str("\">");
        escape(code.get(range.clone()).unwrap_or_default(), &mut out);
        out.push_str("</span>");
        at = range.end;
    }
    escape(code.get(at..).unwrap_or_default(), &mut out);
    out
}

/// The grammars a load registers: the grammar and what it embeds, transitively.
fn with_embedded(grammar: &'static str) -> Vec<&'static str> {
    let mut all = vec![grammar];
    let mut i = 0;
    while i < all.len() {
        if let Some((_, embedded)) = EMBEDDED.iter().find(|(host, _)| *host == all[i]) {
            for e in *embedded {
                if !all.contains(e) {
                    all.push(e);
                }
            }
        }
        i += 1;
    }
    all
}

/// Which grammars are registered, and who hears when that changes (`subscribeHighlightLanguages`).
#[derive(Default)]
pub struct HighlightLanguages {
    registered: BTreeSet<&'static str>,
    version: u64,
    listeners: Vec<(u64, Box<dyn FnMut()>)>,
    next_listener: u64,
}

impl std::fmt::Debug for HighlightLanguages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HighlightLanguages")
            .field("registered", &self.registered)
            .field("version", &self.version)
            .finish()
    }
}

impl HighlightLanguages {
    /// Nothing registered yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every grammar registered: the app's state, since every lexer is compiled in.
    pub fn all() -> Self {
        Self { registered: GRAMMARS.iter().copied().collect(), version: 1, ..Self::default() }
    }

    /// `highlightLanguagesVersion`.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// `subscribeHighlightLanguages`: returns the id [`Self::unsubscribe`] takes.
    pub fn subscribe(&mut self, f: impl FnMut() + 'static) -> u64 {
        self.next_listener += 1;
        self.listeners.push((self.next_listener, Box::new(f)));
        self.next_listener
    }

    /// Drops a listener.
    pub fn unsubscribe(&mut self, id: u64) {
        self.listeners.retain(|(i, _)| *i != id);
    }

    /// `loadHighlightLanguage`: registers the label's grammar (and what it embeds). `false` for
    /// an unknown label. Subscribers hear once per load that registered something new.
    pub fn load(&mut self, label: &str) -> bool {
        let Some(grammar) = resolve_highlight_language(Some(label)) else { return false };
        let mut added = false;
        for g in with_embedded(grammar) {
            added |= self.registered.insert(g);
        }
        if added {
            self.version += 1;
            for (_, f) in &mut self.listeners {
                f();
            }
        }
        true
    }

    /// Whether the label's grammar is registered.
    pub fn is_loaded(&self, label: &str) -> bool {
        resolve_highlight_language(Some(label)).is_some_and(|g| self.registered.contains(g))
    }

    /// The token spans of `code`, or `None` when the label is unknown or not loaded yet.
    pub fn spans(&self, code: &str, label: &str) -> Option<Vec<TokenSpan>> {
        let grammar = resolve_highlight_language(Some(label))?;
        self.registered.contains(grammar).then(|| highlight_grammar(grammar, code))
    }

    /// `highlightCode`: hljs-style HTML, or `None` (the TS `null`) when nothing highlights.
    pub fn highlight_code(&self, code: &str, label: &str) -> Option<String> {
        self.spans(code, label).map(|spans| spans_to_html(code, &spans))
    }
}

/// The spans for a fence's language as written: what the Markdown highlighter paints.
pub fn highlight_fence(language: Option<&str>, code: &str) -> Vec<TokenSpan> {
    resolve_highlight_language(language).map(|g| highlight_grammar(g, code)).unwrap_or_default()
}

//! The tree builder the admission scan reads HTML with. TS reads guest HTML through parse5 7.3
//! (`node_modules/parse5/dist/parser/index.js`) with hooks on its tree adapter, start and end
//! tags; the refusals in `generative-ui-html-scan.ts` are defined against what parse5 builds.
//! This module ports parse5's tree construction rules function by function (insertion modes,
//! open element stack, active formatting list, adoption agency, foster parenting, foreign
//! content) over a minimal DOM, with the scan's hooks built in. Tokens come from html5ever's
//! spec tokenizer (`super::HtmlScanner`), which this builder switches between its text states
//! exactly where parse5 switches its own tokenizer.
//!
//! Left out, because nothing the scan reads depends on them: parse errors, source locations,
//! the first-newline skip after `<pre>`/`<textarea>`, SVG and MathML attribute case adjustment
//! (the scan compares attribute names in lower case), and limited-quirks detection from
//! public identifiers (quirks only decides whether `<table>` closes an open `<p>`).

use super::{
    FOREIGN_END_LIMIT, MAX_HTML_ELEMENT_ATTRIBUTES, MAX_HTML_ELEMENTS, MAX_HTML_FOSTER_PARENTED,
    MAX_HTML_NESTING_DEPTH, SELECT_FOREIGN_LIMIT, SELECT_RAW_TEXT_LIMIT,
};

/// A structure limit (TS `StructureLimit`): the message ends the scan.
#[derive(Debug, Clone)]
pub(crate) struct Limit(pub String);

type R = Result<(), Limit>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ns {
    Html,
    Svg,
    MathMl,
}

/// What the tokenizer reads next, set by the tree builder (parse5 sets `tokenizer.state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextState {
    Rcdata,
    Rawtext,
    ScriptData,
    Plaintext,
}

#[derive(Debug, Clone)]
pub(crate) struct Attr {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone)]
pub(crate) struct TagToken {
    pub name: String,
    pub attrs: Vec<Attr>,
    pub self_closing: bool,
}

impl TagToken {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.name == name).map(|a| a.value.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CharKind {
    Character,
    Whitespace,
    Null,
}

#[derive(Debug, Clone)]
pub(crate) enum Token {
    Chars(CharKind, String),
    Comment,
    Doctype { name: Option<String>, force_quirks: bool },
    Start(TagToken),
    End(TagToken),
    Eof,
}

#[derive(Debug)]
enum NodeKind {
    Document,
    Fragment,
    Element { name: String, ns: Ns, attrs: Vec<Attr>, content: Option<usize> },
    Text(String),
    Comment,
}

#[derive(Debug)]
struct Node {
    kind: NodeKind,
    parent: Option<usize>,
    children: Vec<usize>,
    /// A `<script>`'s start tag, as character offsets of its `<` and after its `>`.
    location: Option<(usize, usize)>,
}

/// A `<script>` element as the script check reads it.
#[derive(Debug, Clone)]
pub(crate) struct ScriptElement {
    pub attrs: Vec<Attr>,
    pub text: String,
    /// Character offsets of the start tag's `<` and of what follows its `>`.
    pub location: Option<(usize, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoScript,
    AfterHead,
    InBody,
    Text,
    InTable,
    InTableText,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InSelect,
    InSelectInTable,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
    AfterAfterBody,
    AfterAfterFrameset,
}

#[derive(Debug, Clone)]
enum Entry {
    Marker,
    Element { element: usize, token: TagToken },
}

/// parse5's `TAG_NAMES`: a name outside this list has the UNKNOWN tag id.
const KNOWN_TAGS: &[&str] = &[
    "a",
    "address",
    "annotation-xml",
    "applet",
    "area",
    "article",
    "aside",
    "b",
    "base",
    "basefont",
    "bgsound",
    "big",
    "blockquote",
    "body",
    "br",
    "button",
    "caption",
    "center",
    "code",
    "col",
    "colgroup",
    "dd",
    "desc",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "em",
    "embed",
    "fieldset",
    "figcaption",
    "figure",
    "font",
    "footer",
    "foreignObject",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "i",
    "img",
    "image",
    "input",
    "iframe",
    "keygen",
    "label",
    "li",
    "link",
    "listing",
    "main",
    "malignmark",
    "marquee",
    "math",
    "menu",
    "meta",
    "mglyph",
    "mi",
    "mo",
    "mn",
    "ms",
    "mtext",
    "nav",
    "nobr",
    "noframes",
    "noembed",
    "noscript",
    "object",
    "ol",
    "optgroup",
    "option",
    "p",
    "param",
    "plaintext",
    "pre",
    "rb",
    "rp",
    "rt",
    "rtc",
    "ruby",
    "s",
    "script",
    "search",
    "section",
    "select",
    "source",
    "small",
    "span",
    "strike",
    "strong",
    "style",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "template",
    "textarea",
    "tfoot",
    "td",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "tt",
    "u",
    "ul",
    "svg",
    "var",
    "wbr",
    "xmp",
];

fn known(name: &str) -> bool {
    KNOWN_TAGS.contains(&name)
}

/// Two tag ids are equal: same name, both known or both unknown (parse5 `getTagID`).
fn same_id(a: &str, b: &str) -> bool {
    a == b && known(a) == known(b)
}

const SPECIAL_HTML: &[&str] = &[
    "address",
    "applet",
    "area",
    "article",
    "aside",
    "base",
    "basefont",
    "bgsound",
    "blockquote",
    "body",
    "br",
    "button",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dir",
    "div",
    "dl",
    "dt",
    "embed",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "iframe",
    "img",
    "input",
    "li",
    "link",
    "listing",
    "main",
    "marquee",
    "menu",
    "meta",
    "nav",
    "noembed",
    "noframes",
    "noscript",
    "object",
    "ol",
    "p",
    "param",
    "plaintext",
    "pre",
    "script",
    "section",
    "select",
    "source",
    "style",
    "summary",
    "table",
    "tbody",
    "td",
    "template",
    "textarea",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "ul",
    "wbr",
    "xmp",
];

fn is_special(name: &str, ns: Ns) -> bool {
    match ns {
        Ns::Html => SPECIAL_HTML.contains(&name),
        Ns::MathMl => matches!(name, "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml"),
        Ns::Svg => matches!(name, "title" | "foreignObject" | "desc"),
    }
}

const NUMBERED_HEADERS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
const IMPLICIT_END: &[&str] = &["dd", "dt", "li", "optgroup", "option", "p", "rb", "rp", "rt", "rtc"];
const IMPLICIT_END_THOROUGH: &[&str] = &[
    "dd", "dt", "li", "optgroup", "option", "p", "rb", "rp", "rt", "rtc", "caption", "colgroup", "tbody", "td",
    "tfoot", "th", "thead", "tr",
];
const SCOPING_HTML: &[&str] = &["applet", "caption", "html", "marquee", "object", "table", "td", "template", "th"];
const TABLE_STRUCTURE: &[&str] = &["table", "tbody", "tfoot", "thead", "tr"];
const TABLE_VOID: &[&str] = &["caption", "col", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr"];
const EXITS_FOREIGN: &[&str] = &[
    "b",
    "big",
    "blockquote",
    "body",
    "br",
    "center",
    "code",
    "dd",
    "div",
    "dl",
    "dt",
    "em",
    "embed",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "hr",
    "i",
    "img",
    "li",
    "listing",
    "menu",
    "meta",
    "nobr",
    "ol",
    "p",
    "pre",
    "ruby",
    "s",
    "small",
    "span",
    "strong",
    "strike",
    "sub",
    "sup",
    "table",
    "tt",
    "u",
    "ul",
    "var",
];
const SVG_TAG_NAMES: &[&str] = &[
    "altGlyph",
    "altGlyphDef",
    "altGlyphItem",
    "animateColor",
    "animateMotion",
    "animateTransform",
    "clipPath",
    "feBlend",
    "feColorMatrix",
    "feComponentTransfer",
    "feComposite",
    "feConvolveMatrix",
    "feDiffuseLighting",
    "feDisplacementMap",
    "feDistantLight",
    "feFlood",
    "feFuncA",
    "feFuncB",
    "feFuncG",
    "feFuncR",
    "feGaussianBlur",
    "feImage",
    "feMerge",
    "feMergeNode",
    "feMorphology",
    "feOffset",
    "fePointLight",
    "feSpecularLighting",
    "feSpotLight",
    "feTile",
    "feTurbulence",
    "foreignObject",
    "glyphRef",
    "linearGradient",
    "radialGradient",
    "textPath",
];

/// `foreignContent.causesExit`.
pub(crate) fn causes_exit(token: &TagToken) -> bool {
    (token.name == "font" && token.attrs.iter().any(|a| a.name == "color" || a.name == "size" || a.name == "face"))
        || EXITS_FOREIGN.contains(&token.name.as_str())
}

/// Hooks the scanner runs from inside the tree builder (TS: the tree adapter and parser patches).
pub(crate) trait Hooks {
    /// A start tag as the tokenizer emitted it (TS `onStartTag`, before any tree building).
    fn check_tag(&mut self, name: &str, attrs: &[Attr]);
    /// An element whose attributes were adopted (TS `adoptAttributes`).
    fn check_adopted(&mut self, name: &str, attrs: &[Attr]);
    /// A `<script>` or `<style>` element's text, at its pop (TS `checkRawText`).
    fn check_raw_text(&mut self, name: &str, text: &str);
    /// Whether the host's closing markup is being read (TS `closing`).
    fn closing(&self) -> bool;
}

pub(crate) struct TreeBuilder {
    nodes: Vec<Node>,
    document: usize,
    items: Vec<usize>,
    tmpl_count: usize,
    mode: Mode,
    original_mode: Mode,
    template_modes: Vec<Mode>,
    head: Option<usize>,
    form: Option<usize>,
    formatting: Vec<Entry>,
    bookmark: Option<usize>,
    pending_chars: Vec<(CharKind, String)>,
    pending_non_whitespace: bool,
    frameset_ok: bool,
    foster_parenting: bool,
    quirks: bool,
    scripting: bool,
    current_not_in_html: bool,
    in_foreign_node: bool,
    stopped: bool,
    /// The tokenizer state a start tag switched to; read and cleared by the scanner.
    pub(crate) next_state: Option<TextState>,
    /// Where the start tag being built was written, when the scanner tracks it.
    pub(crate) next_location: Option<(usize, usize)>,
    elements: usize,
    foster_parented: usize,
    /// Open `<script>` and `<style>` elements whose text has not been checked.
    raw_text: Vec<usize>,
}

impl TreeBuilder {
    pub(crate) fn new(scripting: bool) -> Self {
        let document = Node { kind: NodeKind::Document, parent: None, children: Vec::new(), location: None };
        Self {
            nodes: vec![document],
            document: 0,
            items: Vec::new(),
            tmpl_count: 0,
            mode: Mode::Initial,
            original_mode: Mode::Initial,
            template_modes: Vec::new(),
            head: None,
            form: None,
            formatting: Vec::new(),
            bookmark: None,
            pending_chars: Vec::new(),
            pending_non_whitespace: false,
            frameset_ok: true,
            foster_parenting: false,
            quirks: false,
            scripting,
            current_not_in_html: false,
            in_foreign_node: false,
            stopped: false,
            next_state: None,
            next_location: None,
            elements: 0,
            foster_parented: 0,
            raw_text: Vec::new(),
        }
    }

    /// parse5's `tokenizer.inForeignNode`: CDATA sections are read only here.
    pub(crate) fn in_foreign_node(&self) -> bool {
        self.in_foreign_node
    }

    /// Open `<script>`/`<style>` elements still unchecked, with their text so far (TS `finish`).
    pub(crate) fn unchecked_raw_text(&self) -> Vec<(String, String)> {
        self.raw_text.iter().map(|&element| (self.name(element).to_owned(), self.text_of(element))).collect()
    }

    /// Every `<script>` in the document in tree order, outside `<template>` contents.
    pub(crate) fn scripts(&self) -> Vec<ScriptElement> {
        let mut scripts = Vec::new();
        let mut stack = vec![self.document];
        while let Some(node) = stack.pop() {
            if self.name(node) == "script" {
                scripts.push(ScriptElement {
                    attrs: self.attrs(node).to_vec(),
                    text: self.text_of(node),
                    location: self.nodes[node].location,
                });
            }
            stack.extend(self.nodes[node].children.iter().rev());
        }
        scripts
    }

    // --- DOM ------------------------------------------------------------------------------

    fn element(&self, node: usize) -> Option<(&str, Ns, &[Attr])> {
        match &self.nodes[node].kind {
            NodeKind::Element { name, ns, attrs, .. } => Some((name.as_str(), *ns, attrs.as_slice())),
            _ => None,
        }
    }

    fn name(&self, node: usize) -> &str {
        self.element(node).map_or("", |e| e.0)
    }

    fn ns(&self, node: usize) -> Ns {
        self.element(node).map_or(Ns::Html, |e| e.1)
    }

    fn attrs(&self, node: usize) -> &[Attr] {
        self.element(node).map_or(&[], |e| e.2)
    }

    fn is(&self, node: usize, name: &str) -> bool {
        same_id(self.name(node), name)
    }

    fn text_of(&self, element: usize) -> String {
        let mut text = String::new();
        for &child in &self.nodes[element].children {
            if let NodeKind::Text(value) = &self.nodes[child].kind {
                text.push_str(value);
            }
        }
        text
    }

    fn new_node(&mut self, kind: NodeKind) -> usize {
        self.nodes.push(Node { kind, parent: None, children: Vec::new(), location: None });
        self.nodes.len() - 1
    }

    /// TS adapter `createElement`: counts elements and refuses deep nesting.
    fn create_element(&mut self, name: &str, ns: Ns, attrs: Vec<Attr>) -> Result<usize, Limit> {
        self.elements += 1;
        if self.elements > MAX_HTML_ELEMENTS {
            return Err(Limit(format!("it builds more than {} elements", group_thousands(MAX_HTML_ELEMENTS))));
        }
        if self.items.len() >= MAX_HTML_NESTING_DEPTH {
            return Err(Limit(format!("elements nest more than {MAX_HTML_NESTING_DEPTH} deep")));
        }
        let content = if ns == Ns::Html && name == "template" { Some(self.new_node(NodeKind::Fragment)) } else { None };
        let element = self.new_node(NodeKind::Element { name: name.to_owned(), ns, attrs, content });
        let lower = name.to_lowercase();
        if lower == "script" || lower == "style" {
            self.raw_text.push(element);
        }
        if name == "script" {
            self.nodes[element].location = self.next_location.take();
        }
        Ok(element)
    }

    fn append_child(&mut self, parent: usize, child: usize) {
        self.nodes[child].parent = Some(parent);
        self.nodes[parent].children.push(child);
    }

    fn detach(&mut self, node: usize) {
        if let Some(parent) = self.nodes[node].parent.take()
            && let Some(index) = self.nodes[parent].children.iter().rposition(|&c| c == node)
        {
            self.nodes[parent].children.remove(index);
        }
    }

    fn insert_before(&mut self, parent: usize, node: usize, reference: usize) -> R {
        self.foster_parent_count()?;
        let index = self.nodes[parent].children.iter().rposition(|&c| c == reference).unwrap_or(0);
        self.nodes[parent].children.insert(index, node);
        self.nodes[node].parent = Some(parent);
        Ok(())
    }

    fn insert_text(&mut self, parent: usize, text: &str) {
        if let Some(&last) = self.nodes[parent].children.last()
            && let NodeKind::Text(value) = &mut self.nodes[last].kind
        {
            value.push_str(text);
            return;
        }
        let node = self.new_node(NodeKind::Text(text.to_owned()));
        self.append_child(parent, node);
    }

    fn insert_text_before(&mut self, parent: usize, text: &str, reference: usize) -> R {
        let index = self.nodes[parent].children.iter().rposition(|&c| c == reference).unwrap_or(0);
        if index > 0 {
            let previous = self.nodes[parent].children[index - 1];
            if let NodeKind::Text(value) = &mut self.nodes[previous].kind {
                value.push_str(text);
                return Ok(());
            }
        }
        self.foster_parent_count()?;
        let node = self.new_node(NodeKind::Text(text.to_owned()));
        self.nodes[parent].children.insert(index, node);
        self.nodes[node].parent = Some(parent);
        Ok(())
    }

    fn foster_parent_count(&mut self) -> R {
        self.foster_parented += 1;
        if self.foster_parented > MAX_HTML_FOSTER_PARENTED {
            return Err(Limit(format!(
                "it moves more than {} pieces of content out of tables",
                group_thousands(MAX_HTML_FOSTER_PARENTED)
            )));
        }
        Ok(())
    }

    fn template_content(&self, node: usize) -> Option<usize> {
        match &self.nodes[node].kind {
            NodeKind::Element { content, .. } => *content,
            _ => None,
        }
    }

    fn adopt_attributes(&mut self, recipient: usize, attrs: &[Attr], hooks: &mut dyn Hooks) -> R {
        let existing = self.attrs(recipient).len();
        if existing + attrs.len() > MAX_HTML_ELEMENT_ATTRIBUTES {
            return Err(attribute_limit());
        }
        if let NodeKind::Element { attrs: list, .. } = &mut self.nodes[recipient].kind {
            for attr in attrs {
                if !list.iter().any(|a| a.name == attr.name) {
                    list.push(attr.clone());
                }
            }
        }
        let name = self.name(recipient).to_owned();
        let merged = self.attrs(recipient).to_vec();
        hooks.check_adopted(&name, &merged);
        Ok(())
    }

    // --- open element stack ---------------------------------------------------------------

    fn current(&self) -> Option<usize> {
        self.items.last().copied()
    }

    fn current_name(&self) -> Option<&str> {
        self.current().map(|c| self.name(c))
    }

    fn current_is(&self, name: &str) -> bool {
        self.current().is_some_and(|c| self.is(c, name))
    }

    fn is_in_template(&self) -> bool {
        self.current().is_some_and(|c| self.is(c, "template") && self.ns(c) == Ns::Html)
    }

    fn current_tmpl_content_or_node(&self) -> usize {
        match self.current() {
            Some(current) if self.is_in_template() => self.template_content(current).unwrap_or(current),
            Some(current) => current,
            None => self.document,
        }
    }

    fn push(&mut self, element: usize) {
        self.items.push(element);
        if self.is_in_template() {
            self.tmpl_count += 1;
        }
        self.set_context_modes();
    }

    fn pop(&mut self, hooks: &mut dyn Hooks) {
        let Some(popped) = self.items.last().copied() else { return };
        if self.tmpl_count > 0 && self.is_in_template() {
            self.tmpl_count -= 1;
        }
        self.items.pop();
        self.on_item_pop(popped, hooks);
        self.set_context_modes();
    }

    fn on_item_pop(&mut self, popped: usize, hooks: &mut dyn Hooks) {
        if let Some(index) = self.raw_text.iter().position(|&e| e == popped) {
            self.raw_text.remove(index);
            let name = self.name(popped).to_owned();
            let text = self.text_of(popped);
            hooks.check_raw_text(&name, &text);
        }
    }

    fn shorten_to_length(&mut self, length: usize, hooks: &mut dyn Hooks) {
        while self.items.len() > length {
            self.pop(hooks);
        }
    }

    fn index_of(&self, element: usize) -> Option<usize> {
        self.items.iter().rposition(|&e| e == element)
    }

    fn contains(&self, element: usize) -> bool {
        self.index_of(element).is_some()
    }

    fn remove(&mut self, element: usize, hooks: &mut dyn Hooks) {
        if let Some(index) = self.index_of(element) {
            if index + 1 == self.items.len() {
                self.pop(hooks);
            } else {
                self.items.remove(index);
                self.on_item_pop(element, hooks);
                self.set_context_modes();
            }
        }
    }

    fn replace(&mut self, old: usize, new: usize) {
        if let Some(index) = self.index_of(old) {
            self.items[index] = new;
            self.set_context_modes();
        }
    }

    fn insert_after(&mut self, reference: usize, element: usize) {
        let index = self.index_of(reference).map_or(0, |i| i + 1);
        self.items.insert(index, element);
        self.set_context_modes();
    }

    fn pop_until_tag_name_popped(&mut self, name: &str, hooks: &mut dyn Hooks) {
        let mut target = None;
        for index in (0..self.items.len()).rev() {
            if self.is(self.items[index], name) {
                target = Some(index);
                if index == 0 || self.ns(self.items[index]) == Ns::Html {
                    break;
                }
            }
        }
        // parse5 keeps looking below a foreign match; index 0 ends the search.
        let target = match target {
            Some(index) if self.ns(self.items[index]) == Ns::Html || index == 0 => index,
            _ => 0,
        };
        self.shorten_to_length(target, hooks);
    }

    fn pop_until_popped(&mut self, names: &[&str], hooks: &mut dyn Hooks) {
        let index = (0..self.items.len())
            .rev()
            .find(|&i| names.iter().any(|n| self.is(self.items[i], n)) && self.ns(self.items[i]) == Ns::Html);
        self.shorten_to_length(index.unwrap_or(0), hooks);
    }

    fn clear_back_to(&mut self, names: &[&str], hooks: &mut dyn Hooks) {
        let index = (0..self.items.len())
            .rev()
            .find(|&i| names.iter().any(|n| self.is(self.items[i], n)) && self.ns(self.items[i]) == Ns::Html);
        self.shorten_to_length(index.map_or(0, |i| i + 1), hooks);
    }

    fn generate_implied_end_tags(&mut self, hooks: &mut dyn Hooks) {
        while self.current_name().is_some_and(|n| IMPLICIT_END.contains(&n) && known(n)) {
            self.pop(hooks);
        }
    }

    fn generate_implied_end_tags_thoroughly(&mut self, hooks: &mut dyn Hooks) {
        while self.current_name().is_some_and(|n| IMPLICIT_END_THOROUGH.contains(&n)) {
            self.pop(hooks);
        }
    }

    fn generate_implied_end_tags_with_exclusion(&mut self, exclusion: &str, hooks: &mut dyn Hooks) {
        while self.current_name().is_some_and(|n| !same_id(n, exclusion) && IMPLICIT_END_THOROUGH.contains(&n)) {
            self.pop(hooks);
        }
    }

    fn has_in_dynamic_scope(&self, name: &str, extra: &[&str]) -> bool {
        for &item in self.items.iter().rev() {
            let (tag, ns) = (self.name(item), self.ns(item));
            match ns {
                Ns::Html => {
                    if same_id(tag, name) {
                        return true;
                    }
                    if SCOPING_HTML.contains(&tag) || extra.contains(&tag) {
                        return false;
                    }
                }
                Ns::Svg => {
                    if matches!(tag, "desc" | "foreignObject" | "title") {
                        return false;
                    }
                }
                Ns::MathMl => {
                    if matches!(tag, "annotation-xml" | "mi" | "mn" | "mo" | "ms" | "mtext") {
                        return false;
                    }
                }
            }
        }
        true
    }

    pub(crate) fn has_in_scope(&self, name: &str) -> bool {
        self.has_in_dynamic_scope(name, &[])
    }

    fn has_in_list_item_scope(&self, name: &str) -> bool {
        self.has_in_dynamic_scope(name, &["ol", "ul"])
    }

    fn has_in_button_scope(&self, name: &str) -> bool {
        self.has_in_dynamic_scope(name, &["button"])
    }

    fn has_numbered_header_in_scope(&self) -> bool {
        for &item in self.items.iter().rev() {
            let (tag, ns) = (self.name(item), self.ns(item));
            match ns {
                Ns::Html => {
                    if NUMBERED_HEADERS.contains(&tag) {
                        return true;
                    }
                    if SCOPING_HTML.contains(&tag) {
                        return false;
                    }
                }
                Ns::Svg => {
                    if matches!(tag, "desc" | "foreignObject" | "title") {
                        return false;
                    }
                }
                Ns::MathMl => {
                    if matches!(tag, "annotation-xml" | "mi" | "mn" | "mo" | "ms" | "mtext") {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn has_in_table_scope(&self, name: &str) -> bool {
        for &item in self.items.iter().rev() {
            if self.ns(item) != Ns::Html {
                continue;
            }
            let tag = self.name(item);
            if same_id(tag, name) {
                return true;
            }
            if tag == "table" || tag == "html" {
                return false;
            }
        }
        true
    }

    fn has_table_body_context_in_table_scope(&self) -> bool {
        for &item in self.items.iter().rev() {
            if self.ns(item) != Ns::Html {
                continue;
            }
            match self.name(item) {
                "tbody" | "thead" | "tfoot" => return true,
                "table" | "html" => return false,
                _ => {}
            }
        }
        true
    }

    pub(crate) fn has_in_select_scope(&self, name: &str) -> bool {
        for &item in self.items.iter().rev() {
            if self.ns(item) != Ns::Html {
                continue;
            }
            let tag = self.name(item);
            if same_id(tag, name) {
                return true;
            }
            if tag != "option" && tag != "optgroup" {
                return false;
            }
        }
        true
    }

    fn common_ancestor(&self, element: usize) -> Option<usize> {
        let index = self.index_of(element)?;
        if index >= 1 { Some(self.items[index - 1]) } else { None }
    }

    fn properly_nested_body(&self) -> Option<usize> {
        (self.items.len() >= 2 && self.is(self.items[1], "body")).then(|| self.items[1])
    }

    // --- context ----------------------------------------------------------------------------

    fn is_integration_point(&self, element: usize, foreign_ns: Option<Ns>) -> bool {
        let (tag, ns, attrs) = match self.element(element) {
            Some(e) => e,
            None => return false,
        };
        let html_point = || {
            if ns == Ns::MathMl && tag == "annotation-xml" {
                if let Some(attr) = attrs.iter().find(|a| a.name == "encoding") {
                    let value = attr.value.to_lowercase();
                    return value == "text/html" || value == "application/xhtml+xml";
                }
                return false;
            }
            ns == Ns::Svg && matches!(tag, "foreignObject" | "desc" | "title")
        };
        let mathml_point = || ns == Ns::MathMl && matches!(tag, "mi" | "mo" | "mn" | "ms" | "mtext");
        ((foreign_ns.is_none() || foreign_ns == Some(Ns::Html)) && html_point())
            || ((foreign_ns.is_none() || foreign_ns == Some(Ns::MathMl)) && mathml_point())
    }

    fn set_context_modes(&mut self) {
        match self.current() {
            None => {
                self.current_not_in_html = false;
                self.in_foreign_node = false;
            }
            Some(current) => {
                let is_html = self.ns(current) == Ns::Html;
                self.current_not_in_html = !is_html;
                self.in_foreign_node = !is_html && !self.is_integration_point(current, None);
            }
        }
    }

    /// parse5 `shouldProcessStartTagTokenInForeignContent`.
    pub(crate) fn should_process_in_foreign_content(&self, token: &TagToken) -> bool {
        if !self.current_not_in_html {
            return false;
        }
        let Some(current) = self.current() else { return false };
        if token.name == "svg" && self.name(current) == "annotation-xml" && self.ns(current) == Ns::MathMl {
            return false;
        }
        self.in_foreign_node
            || ((token.name == "mglyph" || token.name == "malignmark")
                && !self.is_integration_point(current, Some(Ns::Html)))
    }

    pub(crate) fn mode(&self) -> Mode {
        self.mode
    }

    pub(crate) fn in_select_mode(&self) -> bool {
        matches!(self.mode, Mode::InSelect | Mode::InSelectInTable)
    }

    // --- the scan's stack questions -----------------------------------------------------------

    /// Whether an SVG or MathML element is open inside the innermost open `<select>`.
    pub(crate) fn foreign_above_select(&self) -> bool {
        for &item in self.items.iter().skip(1).rev() {
            if self.ns(item) != Ns::Html {
                return true;
            }
            if self.name(item) == "select" {
                return false;
            }
        }
        false
    }

    /// Whether an end tag named `tag` matches an open SVG or MathML element above the
    /// innermost open HTML element.
    pub(crate) fn ends_foreign_element(&self, tag: &str) -> bool {
        for &item in self.items.iter().skip(1).rev() {
            if self.ns(item) == Ns::Html {
                return false;
            }
            if self.name(item).to_lowercase() == tag {
                return true;
            }
        }
        false
    }

    /// TS `endsForeignAroundHtml`.
    pub(crate) fn ends_foreign_around_html(&self, tag: &str) -> bool {
        let mut foreign_run = true;
        let mut any_foreign_named = false;
        for &item in &self.items {
            if self.ns(item) != Ns::Html && self.name(item) == tag {
                any_foreign_named = true;
                break;
            }
        }
        if !any_foreign_named {
            return false;
        }
        for &item in self.items.iter().skip(1).rev() {
            let (name, ns) = (self.name(item), self.ns(item));
            if foreign_run {
                if ns == Ns::Html {
                    foreign_run = false;
                } else if name.to_lowercase() == tag {
                    return false;
                }
            }
            if same_id(tag, name) {
                return ns != Ns::Html;
            }
            if is_special(name, ns) {
                return false;
            }
        }
        false
    }

    // --- insertion ----------------------------------------------------------------------------

    fn should_foster_parent_on_insertion(&self) -> bool {
        self.foster_parenting && self.current_name().is_some_and(|n| TABLE_STRUCTURE.contains(&n))
    }

    fn foster_parenting_location(&self) -> (usize, Option<usize>) {
        for index in (0..self.items.len()).rev() {
            let item = self.items[index];
            if self.is(item, "template") && self.ns(item) == Ns::Html {
                return (self.template_content(item).unwrap_or(item), None);
            }
            if self.is(item, "table") {
                return match self.nodes[item].parent {
                    Some(parent) => (parent, Some(item)),
                    None => (self.items[index.saturating_sub(1)], None),
                };
            }
        }
        (self.items.first().copied().unwrap_or(self.document), None)
    }

    fn foster_parent_element(&mut self, element: usize) -> R {
        let (parent, before) = self.foster_parenting_location();
        match before {
            Some(before) => self.insert_before(parent, element, before)?,
            None => self.append_child(parent, element),
        }
        Ok(())
    }

    fn attach_element_to_tree(&mut self, element: usize) -> R {
        if self.should_foster_parent_on_insertion() {
            self.foster_parent_element(element)
        } else {
            let parent = self.current_tmpl_content_or_node();
            self.append_child(parent, element);
            Ok(())
        }
    }

    fn append_element(&mut self, token: &TagToken, ns: Ns) -> R {
        let element = self.create_element(&token.name, ns, token.attrs.clone())?;
        self.attach_element_to_tree(element)
    }

    fn insert_element(&mut self, token: &TagToken, ns: Ns) -> R {
        let element = self.create_element(&token.name, ns, token.attrs.clone())?;
        self.attach_element_to_tree(element)?;
        self.push(element);
        Ok(())
    }

    fn insert_fake_element(&mut self, name: &str) -> R {
        let element = self.create_element(name, Ns::Html, Vec::new())?;
        self.attach_element_to_tree(element)?;
        self.push(element);
        Ok(())
    }

    fn insert_template(&mut self, token: &TagToken) -> R {
        let element = self.create_element(&token.name, Ns::Html, token.attrs.clone())?;
        self.attach_element_to_tree(element)?;
        self.push(element);
        Ok(())
    }

    fn insert_fake_root_element(&mut self) -> R {
        let element = self.create_element("html", Ns::Html, Vec::new())?;
        let parent = self.current().unwrap_or(self.document);
        self.append_child(parent, element);
        self.push(element);
        Ok(())
    }

    fn insert_characters(&mut self, text: &str) -> R {
        if self.should_foster_parent_on_insertion() {
            let (parent, before) = self.foster_parenting_location();
            match before {
                Some(before) => self.insert_text_before(parent, text, before)?,
                None => self.insert_text(parent, text),
            }
        } else {
            let parent = self.current_tmpl_content_or_node();
            self.insert_text(parent, text);
        }
        Ok(())
    }

    fn append_comment(&mut self) {
        let parent = self.current_tmpl_content_or_node();
        let node = self.new_node(NodeKind::Comment);
        self.append_child(parent, node);
    }

    fn switch_to_text_parsing(&mut self, token: &TagToken, state: TextState) -> R {
        self.insert_element(token, Ns::Html)?;
        self.next_state = Some(state);
        self.original_mode = self.mode;
        self.mode = Mode::Text;
        Ok(())
    }

    fn reconstruct_active_formatting_elements(&mut self) -> R {
        if self.formatting.is_empty() {
            return Ok(());
        }
        let end_index = self.formatting.iter().position(|entry| match entry {
            Entry::Marker => true,
            Entry::Element { element, .. } => self.contains(*element),
        });
        let unopen = match end_index {
            None => self.formatting.len() as i64 - 1,
            Some(end) => end as i64 - 1,
        };
        let mut index = unopen;
        while index >= 0 {
            let i = index as usize;
            if let Entry::Element { element, token } = self.formatting[i].clone() {
                let ns = self.ns(element);
                self.insert_element(&token, ns)?;
                let Some(current) = self.current() else { return Ok(()) };
                self.formatting[i] = Entry::Element { element: current, token };
            }
            index -= 1;
        }
        Ok(())
    }

    fn close_table_cell(&mut self, hooks: &mut dyn Hooks) {
        self.generate_implied_end_tags(hooks);
        self.pop_until_popped(&["td", "th"], hooks);
        self.clear_to_last_marker();
        self.mode = Mode::InRow;
    }

    fn close_p_element(&mut self, hooks: &mut dyn Hooks) {
        self.generate_implied_end_tags_with_exclusion("p", hooks);
        self.pop_until_tag_name_popped("p", hooks);
    }

    fn reset_insertion_mode(&mut self) {
        for index in (0..self.items.len()).rev() {
            let item = self.items[index];
            match self.name(item) {
                "tr" => {
                    self.mode = Mode::InRow;
                    return;
                }
                "tbody" | "thead" | "tfoot" => {
                    self.mode = Mode::InTableBody;
                    return;
                }
                "caption" => {
                    self.mode = Mode::InCaption;
                    return;
                }
                "colgroup" => {
                    self.mode = Mode::InColumnGroup;
                    return;
                }
                "table" => {
                    self.mode = Mode::InTable;
                    return;
                }
                "body" => {
                    self.mode = Mode::InBody;
                    return;
                }
                "frameset" => {
                    self.mode = Mode::InFrameset;
                    return;
                }
                "select" => {
                    self.reset_insertion_mode_for_select(index);
                    return;
                }
                "template" => {
                    self.mode = self.template_modes.first().copied().unwrap_or(Mode::InBody);
                    return;
                }
                "html" => {
                    self.mode = if self.head.is_some() { Mode::AfterHead } else { Mode::BeforeHead };
                    return;
                }
                "td" | "th" if index > 0 => {
                    self.mode = Mode::InCell;
                    return;
                }
                "head" if index > 0 => {
                    self.mode = Mode::InHead;
                    return;
                }
                _ => {}
            }
        }
        self.mode = Mode::InBody;
    }

    fn reset_insertion_mode_for_select(&mut self, select_index: usize) {
        if select_index > 0 {
            for index in (1..select_index).rev() {
                match self.name(self.items[index]) {
                    "template" => break,
                    "table" => {
                        self.mode = Mode::InSelectInTable;
                        return;
                    }
                    _ => {}
                }
            }
        }
        self.mode = Mode::InSelect;
    }

    // --- active formatting elements ------------------------------------------------------------

    fn insert_marker(&mut self) {
        self.formatting.insert(0, Entry::Marker);
        self.bookmark = self.bookmark.map(|b| b + 1);
    }

    fn push_formatting(&mut self, element: usize, token: TagToken) {
        self.ensure_noah_ark(element);
        self.formatting.insert(0, Entry::Element { element, token });
        self.bookmark = self.bookmark.map(|b| b + 1);
    }

    fn ensure_noah_ark(&mut self, element: usize) {
        if self.formatting.len() < 3 {
            return;
        }
        let (name, ns, attrs) = match self.element(element) {
            Some((n, ns, a)) => (n.to_owned(), ns, a.to_vec()),
            None => return,
        };
        let mut candidates: Vec<(usize, Vec<Attr>)> = Vec::new();
        for (index, entry) in self.formatting.iter().enumerate() {
            match entry {
                Entry::Marker => break,
                Entry::Element { element, .. } => {
                    if let Some((n, e_ns, e_attrs)) = self.element(*element)
                        && n == name
                        && e_ns == ns
                        && e_attrs.len() == attrs.len()
                    {
                        candidates.push((index, e_attrs.to_vec()));
                    }
                }
            }
        }
        if candidates.len() < 3 {
            return;
        }
        let mut valid = 0;
        let mut remove: Vec<usize> = Vec::new();
        for (index, candidate) in candidates {
            if candidate.iter().all(|c| attrs.iter().find(|a| a.name == c.name).is_some_and(|a| a.value == c.value)) {
                valid += 1;
                if valid >= 3 {
                    remove.push(index);
                }
            }
        }
        // parse5 splices while iterating with stale indexes; each splice shifts later entries.
        for (removed, index) in remove.into_iter().enumerate() {
            let at = index - removed.min(index);
            if at < self.formatting.len() {
                self.formatting.remove(at);
            }
        }
    }

    fn clear_to_last_marker(&mut self) {
        match self.formatting.iter().position(|e| matches!(e, Entry::Marker)) {
            None => self.formatting.clear(),
            Some(index) => {
                self.formatting.drain(0..=index);
            }
        }
        self.bookmark = None;
    }

    fn formatting_entry_in_scope_with_tag_name(&self, name: &str) -> Option<usize> {
        let index = self.formatting.iter().position(|entry| match entry {
            Entry::Marker => true,
            Entry::Element { element, .. } => self.name(*element) == name,
        })?;
        matches!(self.formatting[index], Entry::Element { .. }).then_some(index)
    }

    fn formatting_entry_of(&self, element: usize) -> Option<usize> {
        self.formatting.iter().position(|e| matches!(e, Entry::Element { element: x, .. } if *x == element))
    }

    fn remove_formatting_entry(&mut self, index: usize) {
        if index < self.formatting.len() {
            self.formatting.remove(index);
            if let Some(bookmark) = self.bookmark {
                if bookmark > index {
                    self.bookmark = Some(bookmark - 1);
                } else if bookmark == index {
                    self.bookmark = None;
                }
            }
        }
    }

    fn entry_element(&self, index: usize) -> Option<usize> {
        match self.formatting.get(index) {
            Some(Entry::Element { element, .. }) => Some(*element),
            _ => None,
        }
    }

    // --- adoption agency ----------------------------------------------------------------------

    fn call_adoption_agency(&mut self, token: &TagToken, hooks: &mut dyn Hooks) -> R {
        for _ in 0..8 {
            // aaObtainFormattingElementEntry
            let Some(mut entry) = self.formatting_entry_in_scope_with_tag_name(&token.name) else {
                self.generic_end_tag_in_body(token, hooks);
                return Ok(());
            };
            let Some(formatting_element) = self.entry_element(entry) else { return Ok(()) };
            if !self.contains(formatting_element) {
                self.remove_formatting_entry(entry);
                return Ok(());
            }
            if !self.has_in_scope(&token.name) {
                return Ok(());
            }
            // aaObtainFurthestBlock
            let mut furthest_block = None;
            let mut index = self.items.len() as i64 - 1;
            while index >= 0 {
                let element = self.items[index as usize];
                if element == formatting_element {
                    break;
                }
                if is_special(self.name(element), self.ns(element)) {
                    furthest_block = Some(element);
                }
                index -= 1;
            }
            let Some(furthest_block) = furthest_block else {
                self.shorten_to_length(index.max(0) as usize, hooks);
                self.remove_formatting_entry(entry);
                return Ok(());
            };
            self.bookmark = Some(entry);
            // aaInnerLoop
            let mut last_element = furthest_block;
            let mut next_element = self.common_ancestor(furthest_block);
            let mut i = 0;
            let mut element = next_element;
            while let Some(current) = element {
                if current == formatting_element {
                    break;
                }
                next_element = self.common_ancestor(current);
                let element_entry = self.formatting_entry_of(current);
                let counter_overflow = element_entry.is_some() && i >= 3;
                if let Some(e) = element_entry.filter(|_| !counter_overflow) {
                    let recreated = self.aa_recreate(e)?;
                    if last_element == furthest_block {
                        self.bookmark = Some(e);
                    }
                    self.detach(last_element);
                    self.append_child(recreated, last_element);
                    last_element = recreated;
                } else {
                    if counter_overflow && let Some(e) = element_entry {
                        self.remove_formatting_entry(e);
                    }
                    self.remove(current, hooks);
                }
                i += 1;
                element = next_element;
            }
            // The formatting entry may have moved in the list.
            entry = self.formatting_entry_of(formatting_element).unwrap_or(entry);
            let common_ancestor = self.common_ancestor(formatting_element);
            self.detach(last_element);
            if let Some(common_ancestor) = common_ancestor {
                if TABLE_STRUCTURE.contains(&self.name(common_ancestor)) {
                    self.foster_parent_element(last_element)?;
                } else {
                    let target = if self.is(common_ancestor, "template") && self.ns(common_ancestor) == Ns::Html {
                        self.template_content(common_ancestor).unwrap_or(common_ancestor)
                    } else {
                        common_ancestor
                    };
                    self.append_child(target, last_element);
                }
            }
            // aaReplaceFormattingElement
            let ns = self.ns(formatting_element);
            let Some(Entry::Element { token: entry_token, .. }) = self.formatting.get(entry).cloned() else {
                return Ok(());
            };
            let new_element = self.create_element(&entry_token.name, ns, entry_token.attrs.clone())?;
            let children = std::mem::take(&mut self.nodes[furthest_block].children);
            for child in children {
                self.nodes[child].parent = None;
                self.append_child(new_element, child);
            }
            self.append_child(furthest_block, new_element);
            let insert_at = self.bookmark.unwrap_or(0).min(self.formatting.len());
            self.formatting.insert(insert_at, Entry::Element { element: new_element, token: entry_token });
            let old_entry = self.formatting_entry_of(formatting_element);
            if let Some(old) = old_entry {
                self.formatting.remove(old);
            }
            self.bookmark = None;
            self.remove(formatting_element, hooks);
            self.insert_after(furthest_block, new_element);
        }
        Ok(())
    }

    fn aa_recreate(&mut self, entry: usize) -> Result<usize, Limit> {
        let Some(Entry::Element { element, token }) = self.formatting.get(entry).cloned() else {
            return Err(Limit("adoption agency lost its entry".to_owned()));
        };
        let ns = self.ns(element);
        let new_element = self.create_element(&token.name, ns, token.attrs.clone())?;
        self.replace(element, new_element);
        self.formatting[entry] = Entry::Element { element: new_element, token };
        Ok(new_element)
    }

    // --- token dispatch -------------------------------------------------------------------------

    /// One token from the tokenizer, with the scan's start and end tag hooks.
    pub(crate) fn process(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        if self.stopped {
            return Ok(());
        }
        match token {
            Token::Start(tag) => self.on_start_tag_hooked(tag, hooks),
            Token::End(tag) => self.on_end_tag_hooked(tag, hooks),
            other => self.process_token(other, hooks),
        }
    }

    fn on_start_tag_hooked(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        if token.attrs.len() > MAX_HTML_ELEMENT_ATTRIBUTES {
            return Err(attribute_limit());
        }
        hooks.check_tag(&token.name, &token.attrs);
        let select = self.in_select_mode();
        let foreign = self.should_process_in_foreign_content(&token);
        if super::SELECT_RAW_TEXT.contains(&token.name.as_str()) && select && !foreign {
            return Err(Limit(format!("<{}> {SELECT_RAW_TEXT_LIMIT}", token.name)));
        }
        if select && self.foreign_above_select() && (!foreign || causes_exit(&token)) {
            return Err(Limit(format!("<{}> {SELECT_FOREIGN_LIMIT}", token.name)));
        }
        if super::SELECT_BODY_CONTENT.contains(&token.name.as_str()) && select && !foreign {
            let select_mode = self.mode;
            self.mode = Mode::InBody;
            self.process_start_tag(token, hooks)?;
            if self.mode == Mode::Text {
                self.original_mode = select_mode;
            } else {
                self.mode = select_mode;
            }
            return Ok(());
        }
        self.process_start_tag(token, hooks)
    }

    pub(crate) fn on_end_tag_hooked(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        let tag = token.name.as_str();
        if !hooks.closing() && self.in_select_mode() {
            let kept = if self.foreign_above_select() {
                (tag != "p" && tag != "br" && self.ends_foreign_element(tag))
                    || (tag == "select" && self.has_in_scope("select") && self.has_in_select_scope("select"))
            } else {
                tag != "select" || self.has_in_scope("select")
            };
            if !kept {
                return Err(Limit(format!("</{tag}> {SELECT_FOREIGN_LIMIT}")));
            }
        }
        if !hooks.closing() && tag != "p" && tag != "br" && self.ends_foreign_around_html(tag) {
            return Err(Limit(format!("</{tag}> {FOREIGN_END_LIMIT}")));
        }
        self.on_end_tag(token, hooks)
    }

    fn process_token(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        match token {
            Token::Chars(CharKind::Character, text) => self.on_character(&text, hooks),
            Token::Chars(CharKind::Null, text) => self.on_null_character(&text, hooks),
            Token::Chars(CharKind::Whitespace, text) => self.on_whitespace_character(&text, hooks),
            Token::Comment => self.on_comment(hooks),
            Token::Doctype { name, force_quirks } => self.on_doctype(name, force_quirks, hooks),
            Token::Start(tag) => self.process_start_tag(tag, hooks),
            Token::End(tag) => self.on_end_tag(tag, hooks),
            Token::Eof => self.on_eof(hooks),
        }
    }

    fn on_character(&mut self, text: &str, hooks: &mut dyn Hooks) -> R {
        if self.in_foreign_node {
            self.insert_characters(text)?;
            self.frameset_ok = false;
            return Ok(());
        }
        let token = Token::Chars(CharKind::Character, text.to_owned());
        match self.mode {
            Mode::Initial => self.token_in_initial_mode(token, hooks),
            Mode::BeforeHtml => self.token_before_html(token, hooks),
            Mode::BeforeHead => self.token_before_head(token, hooks),
            Mode::InHead => self.token_in_head(token, hooks),
            Mode::InHeadNoScript => self.token_in_head_no_script(token, hooks),
            Mode::AfterHead => self.token_after_head(token, hooks),
            Mode::InBody | Mode::InCaption | Mode::InCell | Mode::InTemplate => {
                self.reconstruct_active_formatting_elements()?;
                self.insert_characters(text)?;
                self.frameset_ok = false;
                Ok(())
            }
            Mode::Text | Mode::InSelect | Mode::InSelectInTable => self.insert_characters(text),
            Mode::InTable | Mode::InTableBody | Mode::InRow => self.character_in_table(token, hooks),
            Mode::InTableText => {
                self.pending_chars.push((CharKind::Character, text.to_owned()));
                self.pending_non_whitespace = true;
                Ok(())
            }
            Mode::InColumnGroup => self.token_in_column_group(token, hooks),
            Mode::AfterBody => self.token_after_body(token, hooks),
            Mode::AfterAfterBody => self.token_after_after_body(token, hooks),
            _ => Ok(()),
        }
    }

    fn on_null_character(&mut self, text: &str, hooks: &mut dyn Hooks) -> R {
        if self.in_foreign_node {
            return self.insert_characters("\u{FFFD}");
        }
        let token = Token::Chars(CharKind::Null, text.to_owned());
        match self.mode {
            Mode::Initial => self.token_in_initial_mode(token, hooks),
            Mode::BeforeHtml => self.token_before_html(token, hooks),
            Mode::BeforeHead => self.token_before_head(token, hooks),
            Mode::InHead => self.token_in_head(token, hooks),
            Mode::InHeadNoScript => self.token_in_head_no_script(token, hooks),
            Mode::AfterHead => self.token_after_head(token, hooks),
            Mode::Text => self.insert_characters(text),
            Mode::InTable | Mode::InTableBody | Mode::InRow => self.character_in_table(token, hooks),
            Mode::InColumnGroup => self.token_in_column_group(token, hooks),
            Mode::AfterBody => self.token_after_body(token, hooks),
            Mode::AfterAfterBody => self.token_after_after_body(token, hooks),
            _ => Ok(()),
        }
    }

    fn on_whitespace_character(&mut self, text: &str, hooks: &mut dyn Hooks) -> R {
        if self.in_foreign_node {
            return self.insert_characters(text);
        }
        match self.mode {
            Mode::InHead
            | Mode::InHeadNoScript
            | Mode::AfterHead
            | Mode::Text
            | Mode::InColumnGroup
            | Mode::InSelect
            | Mode::InSelectInTable
            | Mode::InFrameset
            | Mode::AfterFrameset => self.insert_characters(text),
            Mode::InBody
            | Mode::InCaption
            | Mode::InCell
            | Mode::InTemplate
            | Mode::AfterBody
            | Mode::AfterAfterBody
            | Mode::AfterAfterFrameset => {
                self.reconstruct_active_formatting_elements()?;
                self.insert_characters(text)
            }
            Mode::InTable | Mode::InTableBody | Mode::InRow => {
                self.character_in_table(Token::Chars(CharKind::Whitespace, text.to_owned()), hooks)
            }
            Mode::InTableText => {
                self.pending_chars.push((CharKind::Whitespace, text.to_owned()));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn on_comment(&mut self, hooks: &mut dyn Hooks) -> R {
        if self.current_not_in_html {
            self.append_comment();
            return Ok(());
        }
        match self.mode {
            Mode::InTableText => self.token_in_table_text(Token::Comment, hooks),
            Mode::AfterBody | Mode::AfterAfterBody | Mode::AfterAfterFrameset => Ok(()),
            _ => {
                self.append_comment();
                Ok(())
            }
        }
    }

    fn on_doctype(&mut self, name: Option<String>, force_quirks: bool, hooks: &mut dyn Hooks) -> R {
        match self.mode {
            Mode::Initial => {
                self.quirks = force_quirks || name.as_deref() != Some("html");
                self.mode = Mode::BeforeHtml;
                Ok(())
            }
            Mode::InTableText => self.token_in_table_text(Token::Doctype { name, force_quirks }, hooks),
            _ => Ok(()),
        }
    }

    fn process_start_tag(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        if self.should_process_in_foreign_content(&token) {
            self.start_tag_in_foreign_content(token, hooks)
        } else {
            self.start_tag_outside_foreign_content(token, hooks)
        }
    }

    fn start_tag_outside_foreign_content(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match self.mode {
            Mode::Initial => self.token_in_initial_mode(Token::Start(token), hooks),
            Mode::BeforeHtml => {
                if token.name == "html" {
                    self.insert_element(&token, Ns::Html)?;
                    self.mode = Mode::BeforeHead;
                    Ok(())
                } else {
                    self.token_before_html(Token::Start(token), hooks)
                }
            }
            Mode::BeforeHead => match token.name.as_str() {
                "html" => self.start_tag_in_body(token, hooks),
                "head" => {
                    self.insert_element(&token, Ns::Html)?;
                    self.head = self.current();
                    self.mode = Mode::InHead;
                    Ok(())
                }
                _ => self.token_before_head(Token::Start(token), hooks),
            },
            Mode::InHead => self.start_tag_in_head(token, hooks),
            Mode::InHeadNoScript => self.start_tag_in_head_no_script(token, hooks),
            Mode::AfterHead => self.start_tag_after_head(token, hooks),
            Mode::InBody => self.start_tag_in_body(token, hooks),
            Mode::InTable => self.start_tag_in_table(token, hooks),
            Mode::InTableText => self.token_in_table_text(Token::Start(token), hooks),
            Mode::InCaption => self.start_tag_in_caption(token, hooks),
            Mode::InColumnGroup => self.start_tag_in_column_group(token, hooks),
            Mode::InTableBody => self.start_tag_in_table_body(token, hooks),
            Mode::InRow => self.start_tag_in_row(token, hooks),
            Mode::InCell => self.start_tag_in_cell(token, hooks),
            Mode::InSelect => self.start_tag_in_select(token, hooks),
            Mode::InSelectInTable => self.start_tag_in_select_in_table(token, hooks),
            Mode::InTemplate => self.start_tag_in_template(token, hooks),
            Mode::AfterBody => {
                if token.name == "html" {
                    self.start_tag_in_body(token, hooks)
                } else {
                    self.token_after_body(Token::Start(token), hooks)
                }
            }
            Mode::InFrameset => match token.name.as_str() {
                "html" => self.start_tag_in_body(token, hooks),
                "frameset" => self.insert_element(&token, Ns::Html),
                "frame" => self.append_element(&token, Ns::Html),
                "noframes" => self.start_tag_in_head(token, hooks),
                _ => Ok(()),
            },
            Mode::AfterFrameset | Mode::AfterAfterFrameset => match token.name.as_str() {
                "html" => self.start_tag_in_body(token, hooks),
                "noframes" => self.start_tag_in_head(token, hooks),
                _ => Ok(()),
            },
            Mode::AfterAfterBody => {
                if token.name == "html" {
                    self.start_tag_in_body(token, hooks)
                } else {
                    self.token_after_after_body(Token::Start(token), hooks)
                }
            }
            Mode::Text => Ok(()),
        }
    }

    fn on_end_tag(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        if self.current_not_in_html {
            self.end_tag_in_foreign_content(token, hooks)
        } else {
            self.end_tag_outside_foreign_content(token, hooks)
        }
    }

    fn end_tag_outside_foreign_content(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        let tag = token.name.clone();
        match self.mode {
            Mode::Initial => self.token_in_initial_mode(Token::End(token), hooks),
            Mode::BeforeHtml => {
                if matches!(tag.as_str(), "html" | "head" | "body" | "br") {
                    self.token_before_html(Token::End(token), hooks)
                } else {
                    Ok(())
                }
            }
            Mode::BeforeHead => {
                if matches!(tag.as_str(), "head" | "body" | "html" | "br") {
                    self.token_before_head(Token::End(token), hooks)
                } else {
                    Ok(())
                }
            }
            Mode::InHead => match tag.as_str() {
                "head" => {
                    self.pop(hooks);
                    self.mode = Mode::AfterHead;
                    Ok(())
                }
                "body" | "br" | "html" => self.token_in_head(Token::End(token), hooks),
                "template" => {
                    self.template_end_tag_in_head(hooks);
                    Ok(())
                }
                _ => Ok(()),
            },
            Mode::InHeadNoScript => match tag.as_str() {
                "noscript" => {
                    self.pop(hooks);
                    self.mode = Mode::InHead;
                    Ok(())
                }
                "br" => self.token_in_head_no_script(Token::End(token), hooks),
                _ => Ok(()),
            },
            Mode::AfterHead => match tag.as_str() {
                "body" | "html" | "br" => self.token_after_head(Token::End(token), hooks),
                "template" => {
                    self.template_end_tag_in_head(hooks);
                    Ok(())
                }
                _ => Ok(()),
            },
            Mode::InBody => self.end_tag_in_body(token, hooks),
            Mode::Text => {
                self.pop(hooks);
                self.mode = self.original_mode;
                Ok(())
            }
            Mode::InTable => self.end_tag_in_table(token, hooks),
            Mode::InTableText => self.token_in_table_text(Token::End(token), hooks),
            Mode::InCaption => self.end_tag_in_caption(token, hooks),
            Mode::InColumnGroup => self.end_tag_in_column_group(token, hooks),
            Mode::InTableBody => self.end_tag_in_table_body(token, hooks),
            Mode::InRow => self.end_tag_in_row(token, hooks),
            Mode::InCell => self.end_tag_in_cell(token, hooks),
            Mode::InSelect => self.end_tag_in_select(token, hooks),
            Mode::InSelectInTable => self.end_tag_in_select_in_table(token, hooks),
            Mode::InTemplate => {
                if tag == "template" {
                    self.template_end_tag_in_head(hooks);
                }
                Ok(())
            }
            Mode::AfterBody => {
                if tag == "html" {
                    self.mode = Mode::AfterAfterBody;
                    Ok(())
                } else {
                    self.token_after_body(Token::End(token), hooks)
                }
            }
            Mode::InFrameset => {
                if tag == "frameset" && !(self.items.len() == 1 && self.is(self.items[0], "html")) {
                    self.pop(hooks);
                    if !self.current_is("frameset") {
                        self.mode = Mode::AfterFrameset;
                    }
                }
                Ok(())
            }
            Mode::AfterFrameset => {
                if tag == "html" {
                    self.mode = Mode::AfterAfterFrameset;
                }
                Ok(())
            }
            Mode::AfterAfterBody => self.token_after_after_body(Token::End(token), hooks),
            Mode::AfterAfterFrameset => Ok(()),
        }
    }

    fn on_eof(&mut self, hooks: &mut dyn Hooks) -> R {
        match self.mode {
            Mode::Initial => self.token_in_initial_mode(Token::Eof, hooks),
            Mode::BeforeHtml => self.token_before_html(Token::Eof, hooks),
            Mode::BeforeHead => self.token_before_head(Token::Eof, hooks),
            Mode::InHead => self.token_in_head(Token::Eof, hooks),
            Mode::InHeadNoScript => self.token_in_head_no_script(Token::Eof, hooks),
            Mode::AfterHead => self.token_after_head(Token::Eof, hooks),
            Mode::InBody
            | Mode::InTable
            | Mode::InCaption
            | Mode::InColumnGroup
            | Mode::InTableBody
            | Mode::InRow
            | Mode::InCell
            | Mode::InSelect
            | Mode::InSelectInTable => self.eof_in_body(hooks),
            Mode::Text => {
                self.pop(hooks);
                self.mode = self.original_mode;
                self.on_eof(hooks)
            }
            Mode::InTableText => self.token_in_table_text(Token::Eof, hooks),
            Mode::InTemplate => self.eof_in_template(hooks),
            _ => {
                self.stopped = true;
                Ok(())
            }
        }
    }

    // --- modes before the body ------------------------------------------------------------------

    fn token_in_initial_mode(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        self.quirks = true;
        self.mode = Mode::BeforeHtml;
        self.process_token(token, hooks)
    }

    fn token_before_html(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        self.insert_fake_root_element()?;
        self.mode = Mode::BeforeHead;
        self.process_token(token, hooks)
    }

    fn token_before_head(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        self.insert_fake_element("head")?;
        self.head = self.current();
        self.mode = Mode::InHead;
        self.process_token(token, hooks)
    }

    fn start_tag_in_head(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "html" => self.start_tag_in_body(token, hooks),
            "base" | "basefont" | "bgsound" | "link" | "meta" => self.append_element(&token, Ns::Html),
            "title" => self.switch_to_text_parsing(&token, TextState::Rcdata),
            "noscript" => {
                if self.scripting {
                    self.switch_to_text_parsing(&token, TextState::Rawtext)
                } else {
                    self.insert_element(&token, Ns::Html)?;
                    self.mode = Mode::InHeadNoScript;
                    Ok(())
                }
            }
            "noframes" | "style" => self.switch_to_text_parsing(&token, TextState::Rawtext),
            "script" => self.switch_to_text_parsing(&token, TextState::ScriptData),
            "template" => {
                self.insert_template(&token)?;
                self.insert_marker();
                self.frameset_ok = false;
                self.mode = Mode::InTemplate;
                self.template_modes.insert(0, Mode::InTemplate);
                Ok(())
            }
            "head" => Ok(()),
            _ => self.token_in_head(Token::Start(token), hooks),
        }
    }

    fn template_end_tag_in_head(&mut self, hooks: &mut dyn Hooks) {
        if self.tmpl_count > 0 {
            self.generate_implied_end_tags_thoroughly(hooks);
            self.pop_until_tag_name_popped("template", hooks);
            self.clear_to_last_marker();
            if !self.template_modes.is_empty() {
                self.template_modes.remove(0);
            }
            self.reset_insertion_mode();
        }
    }

    fn token_in_head(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        self.pop(hooks);
        self.mode = Mode::AfterHead;
        self.process_token(token, hooks)
    }

    fn start_tag_in_head_no_script(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "html" => self.start_tag_in_body(token, hooks),
            "basefont" | "bgsound" | "head" | "link" | "meta" | "noframes" | "style" => {
                self.start_tag_in_head(token, hooks)
            }
            "noscript" => Ok(()),
            _ => self.token_in_head_no_script(Token::Start(token), hooks),
        }
    }

    fn token_in_head_no_script(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        self.pop(hooks);
        self.mode = Mode::InHead;
        self.process_token(token, hooks)
    }

    fn start_tag_after_head(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "html" => self.start_tag_in_body(token, hooks),
            "body" => {
                self.insert_element(&token, Ns::Html)?;
                self.frameset_ok = false;
                self.mode = Mode::InBody;
                Ok(())
            }
            "frameset" => {
                self.insert_element(&token, Ns::Html)?;
                self.mode = Mode::InFrameset;
                Ok(())
            }
            "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template"
            | "title" => {
                let Some(head) = self.head else { return self.start_tag_in_head(token, hooks) };
                self.push(head);
                self.start_tag_in_head(token, hooks)?;
                self.remove(head, hooks);
                Ok(())
            }
            "head" => Ok(()),
            _ => self.token_after_head(Token::Start(token), hooks),
        }
    }

    fn token_after_head(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        self.insert_fake_element("body")?;
        self.mode = Mode::InBody;
        self.mode_in_body(token, hooks)
    }

    fn mode_in_body(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        match token {
            Token::Chars(CharKind::Character, text) => {
                self.reconstruct_active_formatting_elements()?;
                self.insert_characters(&text)?;
                self.frameset_ok = false;
                Ok(())
            }
            Token::Chars(CharKind::Whitespace, text) => {
                self.reconstruct_active_formatting_elements()?;
                self.insert_characters(&text)
            }
            Token::Chars(CharKind::Null, _) | Token::Doctype { .. } => Ok(()),
            Token::Comment => {
                self.append_comment();
                Ok(())
            }
            Token::Start(tag) => self.start_tag_in_body(tag, hooks),
            Token::End(tag) => self.end_tag_in_body(tag, hooks),
            Token::Eof => self.eof_in_body(hooks),
        }
    }

    // --- in body -------------------------------------------------------------------------------

    fn start_tag_in_body(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        let name = token.name.clone();
        match name.as_str() {
            "i" | "s" | "b" | "u" | "em" | "tt" | "big" | "code" | "font" | "small" | "strike" | "strong" => {
                self.reconstruct_active_formatting_elements()?;
                self.insert_element(&token, Ns::Html)?;
                let Some(current) = self.current() else { return Ok(()) };
                self.push_formatting(current, token);
                Ok(())
            }
            "a" => {
                if let Some(entry) = self.formatting_entry_in_scope_with_tag_name("a") {
                    let Some(element) = self.entry_element(entry) else { return Ok(()) };
                    self.call_adoption_agency(&token, hooks)?;
                    self.remove(element, hooks);
                    if let Some(entry) = self.formatting_entry_of(element) {
                        self.remove_formatting_entry(entry);
                    }
                }
                self.reconstruct_active_formatting_elements()?;
                self.insert_element(&token, Ns::Html)?;
                let Some(current) = self.current() else { return Ok(()) };
                self.push_formatting(current, token);
                Ok(())
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                if self.has_in_button_scope("p") {
                    self.close_p_element(hooks);
                }
                if self.current_name().is_some_and(|n| NUMBERED_HEADERS.contains(&n)) {
                    self.pop(hooks);
                }
                self.insert_element(&token, Ns::Html)
            }
            "p" | "dl" | "ol" | "ul" | "div" | "dir" | "nav" | "main" | "menu" | "aside" | "center" | "figure"
            | "footer" | "header" | "hgroup" | "dialog" | "details" | "address" | "article" | "search" | "section"
            | "summary" | "fieldset" | "blockquote" | "figcaption" => {
                if self.has_in_button_scope("p") {
                    self.close_p_element(hooks);
                }
                self.insert_element(&token, Ns::Html)
            }
            "li" | "dd" | "dt" => {
                self.frameset_ok = false;
                for index in (0..self.items.len()).rev() {
                    let item = self.items[index];
                    let element_name = self.name(item).to_owned();
                    if (name == "li" && element_name == "li")
                        || ((name == "dd" || name == "dt") && (element_name == "dd" || element_name == "dt"))
                    {
                        self.generate_implied_end_tags_with_exclusion(&element_name, hooks);
                        self.pop_until_tag_name_popped(&element_name, hooks);
                        break;
                    }
                    if element_name != "address"
                        && element_name != "div"
                        && element_name != "p"
                        && is_special(&element_name, self.ns(item))
                    {
                        break;
                    }
                }
                if self.has_in_button_scope("p") {
                    self.close_p_element(hooks);
                }
                self.insert_element(&token, Ns::Html)
            }
            "br" | "img" | "wbr" | "area" | "embed" | "keygen" => {
                self.reconstruct_active_formatting_elements()?;
                self.append_element(&token, Ns::Html)?;
                self.frameset_ok = false;
                Ok(())
            }
            "hr" => {
                if self.has_in_button_scope("p") {
                    self.close_p_element(hooks);
                }
                self.append_element(&token, Ns::Html)?;
                self.frameset_ok = false;
                Ok(())
            }
            "rb" | "rtc" => {
                if self.has_in_scope("ruby") {
                    self.generate_implied_end_tags(hooks);
                }
                self.insert_element(&token, Ns::Html)
            }
            "rt" | "rp" => {
                if self.has_in_scope("ruby") {
                    self.generate_implied_end_tags_with_exclusion("rtc", hooks);
                }
                self.insert_element(&token, Ns::Html)
            }
            "pre" | "listing" => {
                if self.has_in_button_scope("p") {
                    self.close_p_element(hooks);
                }
                self.insert_element(&token, Ns::Html)?;
                self.frameset_ok = false;
                Ok(())
            }
            "xmp" => {
                if self.has_in_button_scope("p") {
                    self.close_p_element(hooks);
                }
                self.reconstruct_active_formatting_elements()?;
                self.frameset_ok = false;
                self.switch_to_text_parsing(&token, TextState::Rawtext)
            }
            "svg" | "math" => {
                self.reconstruct_active_formatting_elements()?;
                let ns = if name == "svg" { Ns::Svg } else { Ns::MathMl };
                if token.self_closing { self.append_element(&token, ns) } else { self.insert_element(&token, ns) }
            }
            "html" => {
                if self.tmpl_count == 0
                    && let Some(&root) = self.items.first()
                {
                    self.adopt_attributes(root, &token.attrs, hooks)?;
                }
                Ok(())
            }
            "base" | "link" | "meta" | "style" | "title" | "script" | "bgsound" | "basefont" | "template" => {
                self.start_tag_in_head(token, hooks)
            }
            "body" => {
                if let Some(body) = self.properly_nested_body()
                    && self.tmpl_count == 0
                {
                    self.frameset_ok = false;
                    self.adopt_attributes(body, &token.attrs, hooks)?;
                }
                Ok(())
            }
            "form" => {
                let in_template = self.tmpl_count > 0;
                if self.form.is_none() || in_template {
                    if self.has_in_button_scope("p") {
                        self.close_p_element(hooks);
                    }
                    self.insert_element(&token, Ns::Html)?;
                    if !in_template {
                        self.form = self.current();
                    }
                }
                Ok(())
            }
            "nobr" => {
                self.reconstruct_active_formatting_elements()?;
                if self.has_in_scope("nobr") {
                    self.call_adoption_agency(&token, hooks)?;
                    self.reconstruct_active_formatting_elements()?;
                }
                self.insert_element(&token, Ns::Html)?;
                let Some(current) = self.current() else { return Ok(()) };
                self.push_formatting(current, token);
                Ok(())
            }
            "table" => {
                if !self.quirks && self.has_in_button_scope("p") {
                    self.close_p_element(hooks);
                }
                self.insert_element(&token, Ns::Html)?;
                self.frameset_ok = false;
                self.mode = Mode::InTable;
                Ok(())
            }
            "input" => {
                self.reconstruct_active_formatting_elements()?;
                self.append_element(&token, Ns::Html)?;
                if !is_hidden_input(&token) {
                    self.frameset_ok = false;
                }
                Ok(())
            }
            "param" | "track" | "source" => self.append_element(&token, Ns::Html),
            "image" => {
                let token = TagToken { name: "img".to_owned(), ..token };
                self.reconstruct_active_formatting_elements()?;
                self.append_element(&token, Ns::Html)?;
                self.frameset_ok = false;
                Ok(())
            }
            "button" => {
                if self.has_in_scope("button") {
                    self.generate_implied_end_tags(hooks);
                    self.pop_until_tag_name_popped("button", hooks);
                }
                self.reconstruct_active_formatting_elements()?;
                self.insert_element(&token, Ns::Html)?;
                self.frameset_ok = false;
                Ok(())
            }
            "applet" | "object" | "marquee" => {
                self.reconstruct_active_formatting_elements()?;
                self.insert_element(&token, Ns::Html)?;
                self.insert_marker();
                self.frameset_ok = false;
                Ok(())
            }
            "iframe" => {
                self.frameset_ok = false;
                self.switch_to_text_parsing(&token, TextState::Rawtext)
            }
            "select" => {
                self.reconstruct_active_formatting_elements()?;
                self.insert_element(&token, Ns::Html)?;
                self.frameset_ok = false;
                self.mode = if matches!(
                    self.mode,
                    Mode::InTable | Mode::InCaption | Mode::InTableBody | Mode::InRow | Mode::InCell
                ) {
                    Mode::InSelectInTable
                } else {
                    Mode::InSelect
                };
                Ok(())
            }
            "option" | "optgroup" => {
                if self.current_is("option") {
                    self.pop(hooks);
                }
                self.reconstruct_active_formatting_elements()?;
                self.insert_element(&token, Ns::Html)
            }
            "noembed" | "noframes" => self.switch_to_text_parsing(&token, TextState::Rawtext),
            "frameset" => {
                if self.frameset_ok
                    && let Some(body) = self.properly_nested_body()
                {
                    self.detach(body);
                    self.tmpl_count = 0;
                    self.shorten_to_length(1, hooks);
                    self.insert_element(&token, Ns::Html)?;
                    self.mode = Mode::InFrameset;
                }
                Ok(())
            }
            "textarea" => {
                self.insert_element(&token, Ns::Html)?;
                self.next_state = Some(TextState::Rcdata);
                self.original_mode = self.mode;
                self.frameset_ok = false;
                self.mode = Mode::Text;
                Ok(())
            }
            "noscript" => {
                if self.scripting {
                    self.switch_to_text_parsing(&token, TextState::Rawtext)
                } else {
                    self.reconstruct_active_formatting_elements()?;
                    self.insert_element(&token, Ns::Html)
                }
            }
            "plaintext" => {
                if self.has_in_button_scope("p") {
                    self.close_p_element(hooks);
                }
                self.insert_element(&token, Ns::Html)?;
                self.next_state = Some(TextState::Plaintext);
                Ok(())
            }
            "col" | "th" | "td" | "tr" | "head" | "frame" | "tbody" | "tfoot" | "thead" | "caption" | "colgroup" => {
                Ok(())
            }
            _ => {
                self.reconstruct_active_formatting_elements()?;
                self.insert_element(&token, Ns::Html)
            }
        }
    }

    fn end_tag_in_body(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        let name = token.name.clone();
        match name.as_str() {
            "a" | "b" | "i" | "s" | "u" | "em" | "tt" | "big" | "code" | "font" | "nobr" | "small" | "strike"
            | "strong" => self.call_adoption_agency(&token, hooks),
            "p" => {
                if !self.has_in_button_scope("p") {
                    self.insert_fake_element("p")?;
                }
                self.close_p_element(hooks);
                Ok(())
            }
            "dl" | "ul" | "ol" | "dir" | "div" | "nav" | "pre" | "main" | "menu" | "aside" | "button" | "center"
            | "figure" | "footer" | "header" | "hgroup" | "dialog" | "address" | "article" | "details" | "search"
            | "section" | "summary" | "listing" | "fieldset" | "blockquote" | "figcaption" => {
                if self.has_in_scope(&name) {
                    self.generate_implied_end_tags(hooks);
                    self.pop_until_tag_name_popped(&name, hooks);
                }
                Ok(())
            }
            "li" => {
                if self.has_in_list_item_scope("li") {
                    self.generate_implied_end_tags_with_exclusion("li", hooks);
                    self.pop_until_tag_name_popped("li", hooks);
                }
                Ok(())
            }
            "dd" | "dt" => {
                if self.has_in_scope(&name) {
                    self.generate_implied_end_tags_with_exclusion(&name, hooks);
                    self.pop_until_tag_name_popped(&name, hooks);
                }
                Ok(())
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                if self.has_numbered_header_in_scope() {
                    self.generate_implied_end_tags(hooks);
                    self.pop_until_popped(NUMBERED_HEADERS, hooks);
                }
                Ok(())
            }
            "br" => {
                self.reconstruct_active_formatting_elements()?;
                self.insert_fake_element("br")?;
                self.pop(hooks);
                self.frameset_ok = false;
                Ok(())
            }
            "body" => {
                if self.has_in_scope("body") {
                    self.mode = Mode::AfterBody;
                }
                Ok(())
            }
            "html" => {
                if self.has_in_scope("body") {
                    self.mode = Mode::AfterBody;
                    self.mode = Mode::AfterAfterBody;
                }
                Ok(())
            }
            "form" => {
                let in_template = self.tmpl_count > 0;
                let form = self.form;
                if !in_template {
                    self.form = None;
                }
                if (form.is_some() || in_template) && self.has_in_scope("form") {
                    self.generate_implied_end_tags(hooks);
                    if in_template {
                        self.pop_until_tag_name_popped("form", hooks);
                    } else if let Some(form) = form {
                        self.remove(form, hooks);
                    }
                }
                Ok(())
            }
            "applet" | "object" | "marquee" => {
                if self.has_in_scope(&name) {
                    self.generate_implied_end_tags(hooks);
                    self.pop_until_tag_name_popped(&name, hooks);
                    self.clear_to_last_marker();
                }
                Ok(())
            }
            "template" => {
                self.template_end_tag_in_head(hooks);
                Ok(())
            }
            _ => {
                self.generic_end_tag_in_body(&token, hooks);
                Ok(())
            }
        }
    }

    fn generic_end_tag_in_body(&mut self, token: &TagToken, hooks: &mut dyn Hooks) {
        let mut index = self.items.len().saturating_sub(1);
        while index > 0 {
            let element = self.items[index];
            let element_name = self.name(element).to_owned();
            if same_id(&token.name, &element_name) {
                self.generate_implied_end_tags_with_exclusion(&token.name, hooks);
                if self.items.len() > index {
                    self.shorten_to_length(index, hooks);
                }
                return;
            }
            if is_special(&element_name, self.ns(element)) {
                return;
            }
            index -= 1;
        }
    }

    fn eof_in_body(&mut self, hooks: &mut dyn Hooks) -> R {
        if !self.template_modes.is_empty() {
            self.eof_in_template(hooks)
        } else {
            self.stopped = true;
            Ok(())
        }
    }

    // --- tables --------------------------------------------------------------------------------

    fn character_in_table(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        if self.current_name().is_some_and(|n| TABLE_STRUCTURE.contains(&n)) {
            self.pending_chars.clear();
            self.pending_non_whitespace = false;
            self.original_mode = self.mode;
            self.mode = Mode::InTableText;
            match token {
                Token::Chars(CharKind::Character, text) => {
                    self.pending_chars.push((CharKind::Character, text));
                    self.pending_non_whitespace = true;
                }
                Token::Chars(CharKind::Whitespace, text) => {
                    self.pending_chars.push((CharKind::Whitespace, text));
                }
                _ => {}
            }
            Ok(())
        } else {
            self.token_in_table(token, hooks)
        }
    }

    fn token_in_table(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        let saved = self.foster_parenting;
        self.foster_parenting = true;
        let result = self.mode_in_body(token, hooks);
        self.foster_parenting = saved;
        result
    }

    fn token_in_table_text(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        let pending = std::mem::take(&mut self.pending_chars);
        if self.pending_non_whitespace {
            for (kind, text) in pending {
                self.token_in_table(Token::Chars(kind, text), hooks)?;
            }
        } else {
            for (_, text) in pending {
                self.insert_characters(&text)?;
            }
        }
        self.mode = self.original_mode;
        self.process_token(token, hooks)
    }

    fn start_tag_in_table(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "td" | "th" | "tr" => {
                self.clear_back_to(&["table", "template", "html"], hooks);
                self.insert_fake_element("tbody")?;
                self.mode = Mode::InTableBody;
                self.start_tag_in_table_body(token, hooks)
            }
            "style" | "script" | "template" => self.start_tag_in_head(token, hooks),
            "col" => {
                self.clear_back_to(&["table", "template", "html"], hooks);
                self.insert_fake_element("colgroup")?;
                self.mode = Mode::InColumnGroup;
                self.start_tag_in_column_group(token, hooks)
            }
            "form" => {
                if self.form.is_none() && self.tmpl_count == 0 {
                    self.insert_element(&token, Ns::Html)?;
                    self.form = self.current();
                    self.pop(hooks);
                }
                Ok(())
            }
            "table" => {
                if self.has_in_table_scope("table") {
                    self.pop_until_tag_name_popped("table", hooks);
                    self.reset_insertion_mode();
                    self.process_start_tag(token, hooks)?;
                }
                Ok(())
            }
            "tbody" | "tfoot" | "thead" => {
                self.clear_back_to(&["table", "template", "html"], hooks);
                self.insert_element(&token, Ns::Html)?;
                self.mode = Mode::InTableBody;
                Ok(())
            }
            "input" => {
                if is_hidden_input(&token) {
                    self.append_element(&token, Ns::Html)
                } else {
                    self.token_in_table(Token::Start(token), hooks)
                }
            }
            "caption" => {
                self.clear_back_to(&["table", "template", "html"], hooks);
                self.insert_marker();
                self.insert_element(&token, Ns::Html)?;
                self.mode = Mode::InCaption;
                Ok(())
            }
            "colgroup" => {
                self.clear_back_to(&["table", "template", "html"], hooks);
                self.insert_element(&token, Ns::Html)?;
                self.mode = Mode::InColumnGroup;
                Ok(())
            }
            _ => self.token_in_table(Token::Start(token), hooks),
        }
    }

    fn end_tag_in_table(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "table" => {
                if self.has_in_table_scope("table") {
                    self.pop_until_tag_name_popped("table", hooks);
                    self.reset_insertion_mode();
                }
                Ok(())
            }
            "template" => {
                self.template_end_tag_in_head(hooks);
                Ok(())
            }
            "body" | "caption" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {
                Ok(())
            }
            _ => self.token_in_table(Token::End(token), hooks),
        }
    }

    fn start_tag_in_caption(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        if TABLE_VOID.contains(&token.name.as_str()) {
            if self.has_in_table_scope("caption") {
                self.generate_implied_end_tags(hooks);
                self.pop_until_tag_name_popped("caption", hooks);
                self.clear_to_last_marker();
                self.mode = Mode::InTable;
                return self.start_tag_in_table(token, hooks);
            }
            Ok(())
        } else {
            self.start_tag_in_body(token, hooks)
        }
    }

    fn end_tag_in_caption(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "caption" | "table" => {
                if self.has_in_table_scope("caption") {
                    self.generate_implied_end_tags(hooks);
                    self.pop_until_tag_name_popped("caption", hooks);
                    self.clear_to_last_marker();
                    self.mode = Mode::InTable;
                    if token.name == "table" {
                        return self.end_tag_in_table(token, hooks);
                    }
                }
                Ok(())
            }
            "body" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => Ok(()),
            _ => self.end_tag_in_body(token, hooks),
        }
    }

    fn start_tag_in_column_group(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "html" => self.start_tag_in_body(token, hooks),
            "col" => self.append_element(&token, Ns::Html),
            "template" => self.start_tag_in_head(token, hooks),
            _ => self.token_in_column_group(Token::Start(token), hooks),
        }
    }

    fn end_tag_in_column_group(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "colgroup" => {
                if self.current_is("colgroup") {
                    self.pop(hooks);
                    self.mode = Mode::InTable;
                }
                Ok(())
            }
            "template" => {
                self.template_end_tag_in_head(hooks);
                Ok(())
            }
            "col" => Ok(()),
            _ => self.token_in_column_group(Token::End(token), hooks),
        }
    }

    fn token_in_column_group(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        if self.current_is("colgroup") {
            self.pop(hooks);
            self.mode = Mode::InTable;
            self.process_token(token, hooks)
        } else {
            Ok(())
        }
    }

    fn start_tag_in_table_body(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "tr" => {
                self.clear_back_to(&["tbody", "tfoot", "thead", "template", "html"], hooks);
                self.insert_element(&token, Ns::Html)?;
                self.mode = Mode::InRow;
                Ok(())
            }
            "th" | "td" => {
                self.clear_back_to(&["tbody", "tfoot", "thead", "template", "html"], hooks);
                self.insert_fake_element("tr")?;
                self.mode = Mode::InRow;
                self.start_tag_in_row(token, hooks)
            }
            "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" => {
                if self.has_table_body_context_in_table_scope() {
                    self.clear_back_to(&["tbody", "tfoot", "thead", "template", "html"], hooks);
                    self.pop(hooks);
                    self.mode = Mode::InTable;
                    return self.start_tag_in_table(token, hooks);
                }
                Ok(())
            }
            _ => self.start_tag_in_table(token, hooks),
        }
    }

    fn end_tag_in_table_body(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        let name = token.name.clone();
        match name.as_str() {
            "tbody" | "tfoot" | "thead" => {
                if self.has_in_table_scope(&name) {
                    self.clear_back_to(&["tbody", "tfoot", "thead", "template", "html"], hooks);
                    self.pop(hooks);
                    self.mode = Mode::InTable;
                }
                Ok(())
            }
            "table" => {
                if self.has_table_body_context_in_table_scope() {
                    self.clear_back_to(&["tbody", "tfoot", "thead", "template", "html"], hooks);
                    self.pop(hooks);
                    self.mode = Mode::InTable;
                    return self.end_tag_in_table(token, hooks);
                }
                Ok(())
            }
            "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" | "tr" => Ok(()),
            _ => self.end_tag_in_table(token, hooks),
        }
    }

    fn start_tag_in_row(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "th" | "td" => {
                self.clear_back_to(&["tr", "template", "html"], hooks);
                self.insert_element(&token, Ns::Html)?;
                self.mode = Mode::InCell;
                self.insert_marker();
                Ok(())
            }
            "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "tr" => {
                if self.has_in_table_scope("tr") {
                    self.clear_back_to(&["tr", "template", "html"], hooks);
                    self.pop(hooks);
                    self.mode = Mode::InTableBody;
                    return self.start_tag_in_table_body(token, hooks);
                }
                Ok(())
            }
            _ => self.start_tag_in_table(token, hooks),
        }
    }

    fn end_tag_in_row(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        let name = token.name.clone();
        match name.as_str() {
            "tr" => {
                if self.has_in_table_scope("tr") {
                    self.clear_back_to(&["tr", "template", "html"], hooks);
                    self.pop(hooks);
                    self.mode = Mode::InTableBody;
                }
                Ok(())
            }
            "table" => {
                if self.has_in_table_scope("tr") {
                    self.clear_back_to(&["tr", "template", "html"], hooks);
                    self.pop(hooks);
                    self.mode = Mode::InTableBody;
                    return self.end_tag_in_table_body(token, hooks);
                }
                Ok(())
            }
            "tbody" | "tfoot" | "thead" => {
                if self.has_in_table_scope(&name) || self.has_in_table_scope("tr") {
                    self.clear_back_to(&["tr", "template", "html"], hooks);
                    self.pop(hooks);
                    self.mode = Mode::InTableBody;
                    return self.end_tag_in_table_body(token, hooks);
                }
                Ok(())
            }
            "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" => Ok(()),
            _ => self.end_tag_in_table(token, hooks),
        }
    }

    fn start_tag_in_cell(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        if TABLE_VOID.contains(&token.name.as_str()) {
            if self.has_in_table_scope("td") || self.has_in_table_scope("th") {
                self.close_table_cell(hooks);
                return self.start_tag_in_row(token, hooks);
            }
            Ok(())
        } else {
            self.start_tag_in_body(token, hooks)
        }
    }

    fn end_tag_in_cell(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        let name = token.name.clone();
        match name.as_str() {
            "td" | "th" => {
                if self.has_in_table_scope(&name) {
                    self.generate_implied_end_tags(hooks);
                    self.pop_until_tag_name_popped(&name, hooks);
                    self.clear_to_last_marker();
                    self.mode = Mode::InRow;
                }
                Ok(())
            }
            "table" | "tbody" | "tfoot" | "thead" | "tr" => {
                if self.has_in_table_scope(&name) {
                    self.close_table_cell(hooks);
                    return self.end_tag_in_row(token, hooks);
                }
                Ok(())
            }
            "body" | "caption" | "col" | "colgroup" | "html" => Ok(()),
            _ => self.end_tag_in_body(token, hooks),
        }
    }

    // --- select, template, after body -----------------------------------------------------------

    fn start_tag_in_select(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "html" => self.start_tag_in_body(token, hooks),
            "option" => {
                if self.current_is("option") {
                    self.pop(hooks);
                }
                self.insert_element(&token, Ns::Html)
            }
            "optgroup" => {
                if self.current_is("option") {
                    self.pop(hooks);
                }
                if self.current_is("optgroup") {
                    self.pop(hooks);
                }
                self.insert_element(&token, Ns::Html)
            }
            "hr" => {
                if self.current_is("option") {
                    self.pop(hooks);
                }
                if self.current_is("optgroup") {
                    self.pop(hooks);
                }
                self.append_element(&token, Ns::Html)
            }
            "input" | "keygen" | "textarea" | "select" => {
                if self.has_in_select_scope("select") {
                    self.pop_until_tag_name_popped("select", hooks);
                    self.reset_insertion_mode();
                    if token.name != "select" {
                        self.process_start_tag(token, hooks)?;
                    }
                }
                Ok(())
            }
            "script" | "template" => self.start_tag_in_head(token, hooks),
            _ => Ok(()),
        }
    }

    fn end_tag_in_select(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        match token.name.as_str() {
            "optgroup" => {
                let n = self.items.len();
                if n > 1 && self.current_is("option") && self.is(self.items[n - 2], "optgroup") {
                    self.pop(hooks);
                }
                if self.current_is("optgroup") {
                    self.pop(hooks);
                }
                Ok(())
            }
            "option" => {
                if self.current_is("option") {
                    self.pop(hooks);
                }
                Ok(())
            }
            "select" => {
                if self.has_in_select_scope("select") {
                    self.pop_until_tag_name_popped("select", hooks);
                    self.reset_insertion_mode();
                }
                Ok(())
            }
            "template" => {
                self.template_end_tag_in_head(hooks);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn start_tag_in_select_in_table(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        if matches!(token.name.as_str(), "caption" | "table" | "tbody" | "tfoot" | "thead" | "tr" | "td" | "th") {
            self.pop_until_tag_name_popped("select", hooks);
            self.reset_insertion_mode();
            self.process_start_tag(token, hooks)
        } else {
            self.start_tag_in_select(token, hooks)
        }
    }

    fn end_tag_in_select_in_table(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        if matches!(token.name.as_str(), "caption" | "table" | "tbody" | "tfoot" | "thead" | "tr" | "td" | "th") {
            if self.has_in_table_scope(&token.name) {
                self.pop_until_tag_name_popped("select", hooks);
                self.reset_insertion_mode();
                return self.on_end_tag_hooked(token, hooks);
            }
            Ok(())
        } else {
            self.end_tag_in_select(token, hooks)
        }
    }

    fn start_tag_in_template(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        let set = |builder: &mut Self, mode: Mode| {
            if let Some(first) = builder.template_modes.first_mut() {
                *first = mode;
            }
            builder.mode = mode;
        };
        match token.name.as_str() {
            "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style" | "template"
            | "title" => self.start_tag_in_head(token, hooks),
            "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => {
                set(self, Mode::InTable);
                self.start_tag_in_table(token, hooks)
            }
            "col" => {
                set(self, Mode::InColumnGroup);
                self.start_tag_in_column_group(token, hooks)
            }
            "tr" => {
                set(self, Mode::InTableBody);
                self.start_tag_in_table_body(token, hooks)
            }
            "td" | "th" => {
                set(self, Mode::InRow);
                self.start_tag_in_row(token, hooks)
            }
            _ => {
                set(self, Mode::InBody);
                self.start_tag_in_body(token, hooks)
            }
        }
    }

    fn eof_in_template(&mut self, hooks: &mut dyn Hooks) -> R {
        if self.tmpl_count > 0 {
            self.pop_until_tag_name_popped("template", hooks);
            self.clear_to_last_marker();
            if !self.template_modes.is_empty() {
                self.template_modes.remove(0);
            }
            self.reset_insertion_mode();
            self.on_eof(hooks)
        } else {
            self.stopped = true;
            Ok(())
        }
    }

    fn token_after_body(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        self.mode = Mode::InBody;
        self.mode_in_body(token, hooks)
    }

    fn token_after_after_body(&mut self, token: Token, hooks: &mut dyn Hooks) -> R {
        self.mode = Mode::InBody;
        self.mode_in_body(token, hooks)
    }

    // --- foreign content -----------------------------------------------------------------------

    fn pop_until_html_or_integration_point(&mut self, hooks: &mut dyn Hooks) {
        while let Some(current) = self.current() {
            if self.ns(current) == Ns::Html || self.is_integration_point(current, None) {
                break;
            }
            self.pop(hooks);
        }
    }

    fn start_tag_in_foreign_content(&mut self, mut token: TagToken, hooks: &mut dyn Hooks) -> R {
        if causes_exit(&token) {
            self.pop_until_html_or_integration_point(hooks);
            return self.start_tag_outside_foreign_content(token, hooks);
        }
        let Some(current) = self.current() else { return Ok(()) };
        let ns = self.ns(current);
        if ns == Ns::Svg
            && let Some(adjusted) = SVG_TAG_NAMES.iter().find(|n| n.to_lowercase() == token.name)
        {
            token.name = (*adjusted).to_owned();
        }
        if token.self_closing { self.append_element(&token, ns) } else { self.insert_element(&token, ns) }
    }

    fn end_tag_in_foreign_content(&mut self, token: TagToken, hooks: &mut dyn Hooks) -> R {
        if token.name == "p" || token.name == "br" {
            self.pop_until_html_or_integration_point(hooks);
            return self.end_tag_outside_foreign_content(token, hooks);
        }
        let mut index = self.items.len().saturating_sub(1);
        while index > 0 {
            let element = self.items[index];
            if self.ns(element) == Ns::Html {
                return self.end_tag_outside_foreign_content(token, hooks);
            }
            if self.name(element).to_lowercase() == token.name {
                self.shorten_to_length(index, hooks);
                return Ok(());
            }
            index -= 1;
        }
        Ok(())
    }
}

fn is_hidden_input(token: &TagToken) -> bool {
    token.attr("type").is_some_and(|t| t.to_lowercase() == "hidden")
}

fn attribute_limit() -> Limit {
    Limit(format!("an element has more than {MAX_HTML_ELEMENT_ATTRIBUTES} attributes"))
}

/// `Number.toLocaleString("en-US")` for the limits.
pub(crate) fn group_thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, c) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

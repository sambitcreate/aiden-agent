//! Pure-Rust QuickJS (`rquickjs`) DOM + Window + CSSOM + `postMessage` test harness.
//!
//! Runs the real shipped `resources/design-bridge.js` (`design_bridge_source()`) and the real
//! shipped `canvas_inspect` probe JS (`design_inspect_probe_script()`) without Node or JSDOM.

use std::sync::Mutex;

use aiden_design_canvas::canvas_tools::bridge_source::design_bridge_source;
use aiden_design_canvas::canvas_tools::inspect::design_inspect_probe_script;
use aiden_design_core::bridge_messages::{DesignBridgeMessage, parse_design_bridge_message};
use aiden_json::Value;
use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{Attribute, ExpandedName, QualName, parse_document};
use rquickjs::{Context, Function, Runtime};
use serde_json::json;

// ── html5ever HTML -> JSON tree parser (for spec-accurate HTML5 parsing in tests) ──

#[derive(Debug, Clone)]
enum ParsedKind {
    Document,
    Element { tag: String, attrs: Vec<(String, String)> },
    Text(String),
    Other,
}

#[derive(Debug, Clone)]
struct ParsedNode {
    kind: ParsedKind,
    parent: Option<usize>,
    children: Vec<usize>,
}

struct JsonArenaSink {
    nodes: Mutex<Vec<ParsedNode>>,
    names: Mutex<Vec<QualName>>,
}

impl JsonArenaSink {
    fn new() -> Self {
        let doc = ParsedNode { kind: ParsedKind::Document, parent: None, children: Vec::new() };
        let dummy = QualName::new(None, html5ever::ns!(), html5ever::local_name!(""));
        Self { nodes: Mutex::new(vec![doc]), names: Mutex::new(vec![dummy]) }
    }

    fn alloc(&self, kind: ParsedKind, qname: QualName) -> usize {
        let mut nodes = self.nodes.lock().unwrap();
        let mut names = self.names.lock().unwrap();
        let id = nodes.len();
        nodes.push(ParsedNode { kind, parent: None, children: Vec::new() });
        names.push(qname);
        id
    }
}

impl TreeSink for JsonArenaSink {
    type Handle = usize;
    type Output = Vec<ParsedNode>;
    type ElemName<'a> = ExpandedName<'a>;

    fn finish(self) -> Self::Output {
        self.nodes.into_inner().unwrap()
    }

    fn parse_error(&self, _msg: std::borrow::Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        0
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        let names = self.names.lock().unwrap();
        let qn = &names[*target];
        let leaked: &'static QualName = Box::leak(Box::new(qn.clone()));
        leaked.expanded()
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, _flags: ElementFlags) -> Self::Handle {
        let tag = name.local.to_string().to_ascii_lowercase();
        let mut attr_list = Vec::with_capacity(attrs.len());
        for a in attrs {
            let k = a.name.local.to_string().to_ascii_lowercase();
            let v = a.value.to_string();
            if let Some(pos) = attr_list.iter().position(|(ek, _)| ek == &k) {
                attr_list[pos].1 = v;
            } else {
                attr_list.push((k, v));
            }
        }
        self.alloc(ParsedKind::Element { tag, attrs: attr_list }, name)
    }

    fn create_comment(&self, _text: html5ever::tendril::StrTendril) -> Self::Handle {
        self.alloc(ParsedKind::Other, QualName::new(None, html5ever::ns!(), html5ever::local_name!("")))
    }

    fn create_pi(
        &self,
        _target: html5ever::tendril::StrTendril,
        _data: html5ever::tendril::StrTendril,
    ) -> Self::Handle {
        self.alloc(ParsedKind::Other, QualName::new(None, html5ever::ns!(), html5ever::local_name!("")))
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        match child {
            NodeOrText::AppendNode(cid) => {
                let mut nodes = self.nodes.lock().unwrap();
                if let Some(old_p) = nodes[cid].parent {
                    nodes[old_p].children.retain(|&x| x != cid);
                }
                nodes[cid].parent = Some(*parent);
                nodes[*parent].children.push(cid);
            }
            NodeOrText::AppendText(text) => {
                let mut nodes = self.nodes.lock().unwrap();
                if let Some(&last_id) = nodes[*parent].children.last()
                    && let ParsedKind::Text(ref mut existing) = nodes[last_id].kind
                {
                    existing.push_str(&text);
                    return;
                }
                let id = nodes.len();
                nodes.push(ParsedNode {
                    kind: ParsedKind::Text(text.to_string()),
                    parent: Some(*parent),
                    children: Vec::new(),
                });
                nodes[*parent].children.push(id);
                drop(nodes);
                self.names.lock().unwrap().push(QualName::new(None, html5ever::ns!(), html5ever::local_name!("")));
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        let has_parent = self.nodes.lock().unwrap()[*element].parent.is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: html5ever::tendril::StrTendril,
        _public_id: html5ever::tendril::StrTendril,
        _system_id: html5ever::tendril::StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        *target
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        let parent = match self.nodes.lock().unwrap()[*sibling].parent {
            Some(p) => p,
            None => return,
        };
        let cid = match new_node {
            NodeOrText::AppendNode(id) => id,
            NodeOrText::AppendText(text) => self.alloc(
                ParsedKind::Text(text.to_string()),
                QualName::new(None, html5ever::ns!(), html5ever::local_name!("")),
            ),
        };
        let mut nodes = self.nodes.lock().unwrap();
        if let Some(old_p) = nodes[cid].parent {
            nodes[old_p].children.retain(|&x| x != cid);
        }
        nodes[cid].parent = Some(parent);
        if let Some(pos) = nodes[parent].children.iter().position(|&x| x == *sibling) {
            nodes[parent].children.insert(pos, cid);
        } else {
            nodes[parent].children.push(cid);
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let mut nodes = self.nodes.lock().unwrap();
        if let ParsedKind::Element { attrs: existing, .. } = &mut nodes[*target].kind {
            for a in attrs {
                let k = a.name.local.to_string().to_ascii_lowercase();
                if !existing.iter().any(|(ek, _)| ek == &k) {
                    existing.push((k, a.value.to_string()));
                }
            }
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        let mut nodes = self.nodes.lock().unwrap();
        if let Some(p) = nodes[*target].parent.take() {
            nodes[p].children.retain(|&x| x != *target);
        }
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        let mut nodes = self.nodes.lock().unwrap();
        let kids: Vec<usize> = std::mem::take(&mut nodes[*node].children);
        for cid in kids {
            nodes[cid].parent = Some(*new_parent);
            nodes[*new_parent].children.push(cid);
        }
    }
}

fn node_to_json(nodes: &[ParsedNode], id: usize) -> Option<serde_json::Value> {
    match &nodes[id].kind {
        ParsedKind::Document => {
            let children: Vec<serde_json::Value> =
                nodes[id].children.iter().filter_map(|&cid| node_to_json(nodes, cid)).collect();
            Some(json!({ "t": "doc", "children": children }))
        }
        ParsedKind::Element { tag, attrs } => {
            let children: Vec<serde_json::Value> =
                nodes[id].children.iter().filter_map(|&cid| node_to_json(nodes, cid)).collect();
            let attrs_json: Vec<serde_json::Value> = attrs.iter().map(|(k, v)| json!([k, v])).collect();
            Some(json!({ "t": "el", "tag": tag, "attrs": attrs_json, "children": children }))
        }
        ParsedKind::Text(data) => Some(json!({ "t": "text", "data": data })),
        ParsedKind::Other => None,
    }
}

fn parse_html_to_json(html: &str) -> String {
    let nodes = parse_document(JsonArenaSink::new(), Default::default()).one(html);
    let tree = node_to_json(&nodes, 0).unwrap_or_else(|| json!({ "t": "doc", "children": [] }));
    serde_json::to_string(&tree).unwrap()
}

fn parse_html_fragment_to_json(html: &str) -> String {
    let wrapped = format!("<!doctype html><html><body>{html}</body></html>");
    let nodes = parse_document(JsonArenaSink::new(), Default::default()).one(wrapped);
    // Find <body> element and return its children.
    for (idx, n) in nodes.iter().enumerate() {
        if let ParsedKind::Element { tag, .. } = &n.kind
            && tag == "body"
        {
            let kids: Vec<serde_json::Value> =
                nodes[idx].children.iter().filter_map(|&cid| node_to_json(&nodes, cid)).collect();
            return serde_json::to_string(&kids).unwrap();
        }
    }
    "[]".to_owned()
}

/// Minimal browser DOM + Window + CSSOM + `postMessage` shim running inside QuickJS.
const JS_DOM_SHIM: &str = r###"
(function () {
  "use strict";

  const VOID_TAGS = new Set([
    "area", "base", "br", "col", "embed", "hr", "img", "input",
    "link", "meta", "param", "source", "track", "wbr"
  ]);
  const RAW_TEXT_TAGS = new Set(["style", "script", "xmp", "iframe", "noembed", "noframes", "plaintext"]);

  function escapeText(s) {
    return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }
  function escapeAttr(s) {
    return String(s).replace(/&/g, "&amp;").replace(/"/g, "&quot;");
  }

  function kebabToCamel(s) {
    return s.replace(/-([a-z0-9])/g, (_, ch) => ch.toUpperCase());
  }
  function camelToKebab(s) {
    if (s.startsWith("--")) return s;
    return s.replace(/[A-Z]/g, (m) => "-" + m.toLowerCase());
  }

  // ── URLSearchParams ──
  class URLSearchParams {
    constructor(init = "") {
      this._entries = [];
      let raw = String(init || "");
      if (raw.startsWith("?")) raw = raw.slice(1);
      if (!raw) return;
      for (const part of raw.split("&")) {
        if (!part) continue;
        const eq = part.indexOf("=");
        const rawKey = eq >= 0 ? part.slice(0, eq) : part;
        const rawVal = eq >= 0 ? part.slice(eq + 1) : "";
        const decode = (s) => {
          try { return decodeURIComponent(s.replace(/\+/g, " ")); } catch { return s; }
        };
        this._entries.push([decode(rawKey), decode(rawVal)]);
      }
    }
    get(name) {
      const key = String(name);
      for (const [k, v] of this._entries) {
        if (k === key) return v;
      }
      return null;
    }
  }
  globalThis.URLSearchParams = URLSearchParams;

  // ── CustomEvent ──
  class CustomEvent {
    constructor(type, init = {}) {
      this.type = String(type);
      this.detail = init && "detail" in init ? init.detail : null;
      this.defaultPrevented = false;
    }
    preventDefault() { this.defaultPrevented = true; }
    stopPropagation() {}
  }
  globalThis.CustomEvent = CustomEvent;

  // ── StyleDeclaration ──
  function parseStyleDecls(cssText) {
    const map = new Map();
    if (!cssText) return map;
    for (const part of String(cssText).split(";")) {
      const colon = part.indexOf(":");
      if (colon < 0) continue;
      const prop = part.slice(0, colon).trim();
      const val = part.slice(colon + 1).trim();
      if (prop) map.set(prop.startsWith("--") ? prop : prop.toLowerCase(), val);
    }
    return map;
  }

  function serializeStyleDecls(map) {
    const out = [];
    for (const [k, v] of map.entries()) {
      if (v !== "" && v !== null && v !== undefined) out.push(`${k}: ${v}`);
    }
    return out.join("; ");
  }

  class StyleDeclaration {
    constructor(owner) {
      this._owner = owner;
      this._map = new Map();
    }
    _syncFromAttr(raw) {
      this._map = parseStyleDecls(raw);
    }
    _syncToAttr() {
      const text = serializeStyleDecls(this._map);
      if (text) this._owner._attrs.set("style", text);
      else this._owner._attrs.delete("style");
    }
    getPropertyValue(prop) {
      const key = prop.startsWith("--") ? prop : String(prop).toLowerCase();
      return this._map.get(key) ?? "";
    }
    setProperty(prop, value) {
      const key = prop.startsWith("--") ? prop : String(prop).toLowerCase();
      const str = value === null || value === undefined ? "" : String(value);
      if (!str) this._map.delete(key);
      else this._map.set(key, str);
      this._syncToAttr();
    }
    removeProperty(prop) {
      const key = prop.startsWith("--") ? prop : String(prop).toLowerCase();
      const prev = this._map.get(key) ?? "";
      this._map.delete(key);
      this._syncToAttr();
      return prev;
    }
    get cssText() {
      return serializeStyleDecls(this._map);
    }
    set cssText(val) {
      this._map = parseStyleDecls(val);
      this._syncToAttr();
    }
    get colorScheme() {
      return this.getPropertyValue("color-scheme");
    }
    set colorScheme(v) {
      this.setProperty("color-scheme", v || "");
    }
    get textAlign() {
      return this.getPropertyValue("text-align");
    }
    set textAlign(v) {
      this.setProperty("text-align", v || "");
    }
  }

  // ── CSS Selector Engine ──
  function splitTopLevel(input, delimiter) {
    const parts = [];
    let cur = "";
    let brackets = 0;
    let parens = 0;
    let quote = null;
    for (let i = 0; i < input.length; i++) {
      const ch = input[i];
      if (quote) {
        cur += ch;
        if (ch === "\\" && i + 1 < input.length) { cur += input[++i]; continue; }
        if (ch === quote) quote = null;
        continue;
      }
      if (ch === '"' || ch === "'") { quote = ch; cur += ch; continue; }
      if (ch === "[") brackets++;
      else if (ch === "]") { brackets--; if (brackets < 0) throw new SyntaxError("Unmatched ]"); }
      else if (ch === "(") parens++;
      else if (ch === ")") { parens--; if (parens < 0) throw new SyntaxError("Unmatched )"); }
      else if (ch === delimiter && brackets === 0 && parens === 0) {
        parts.push(cur);
        cur = "";
        continue;
      }
      cur += ch;
    }
    if (quote || brackets !== 0 || parens !== 0) throw new SyntaxError("Unclosed selector delimiter");
    parts.push(cur);
    return parts;
  }

  function parseCompound(raw) {
    const tokens = [];
    let i = 0;
    const s = raw.trim();
    if (!s) throw new SyntaxError("Empty selector");
    while (i < s.length) {
      const ch = s[i];
      if (ch === "*") {
        tokens.push({ type: "any" });
        i++;
      } else if (ch === "#") {
        i++;
        const start = i;
        while (i < s.length && /[A-Za-z0-9_-]/.test(s[i])) i++;
        if (i === start) throw new SyntaxError("Invalid #id");
        tokens.push({ type: "id", value: s.slice(start, i) });
      } else if (ch === ".") {
        i++;
        const start = i;
        while (i < s.length && /[A-Za-z0-9_-]/.test(s[i])) i++;
        if (i === start) throw new SyntaxError("Invalid .class");
        tokens.push({ type: "class", value: s.slice(start, i) });
      } else if (ch === "[") {
        const end = (() => {
          let q = null;
          for (let j = i + 1; j < s.length; j++) {
            if (q) { if (s[j] === q) q = null; continue; }
            if (s[j] === '"' || s[j] === "'") { q = s[j]; continue; }
            if (s[j] === "]") return j;
          }
          return -1;
        })();
        if (end < 0) throw new SyntaxError("Unclosed [");
        const inside = s.slice(i + 1, end).trim();
        const eq = inside.indexOf("=");
        if (eq < 0) {
          if (!/^[A-Za-z0-9_-]+$/.test(inside)) throw new SyntaxError("Invalid attr");
          tokens.push({ type: "attr", name: inside.toLowerCase(), value: null });
        } else {
          const name = inside.slice(0, eq).trim().toLowerCase();
          let val = inside.slice(eq + 1).trim();
          if ((val.startsWith('"') && val.endsWith('"')) || (val.startsWith("'") && val.endsWith("'"))) {
            val = val.slice(1, -1);
          }
          if (!/^[A-Za-z0-9_-]+$/.test(name)) throw new SyntaxError("Invalid attr name");
          tokens.push({ type: "attr", name, value: val });
        }
        i = end + 1;
      } else if (ch === ":") {
        if (s[i + 1] === ":") throw new SyntaxError("Unsupported pseudo-element");
        i++;
        const start = i;
        while (i < s.length && /[A-Za-z0-9_-]/.test(s[i])) i++;
        const pseudo = s.slice(start, i).toLowerCase();
        if (!pseudo) throw new SyntaxError("Empty pseudo");
        let arg = null;
        if (s[i] === "(") {
          let depth = 1;
          let j = i + 1;
          while (j < s.length && depth > 0) {
            if (s[j] === "(") depth++;
            else if (s[j] === ")") depth--;
            j++;
          }
          if (depth !== 0) throw new SyntaxError("Unclosed (");
          arg = s.slice(i + 1, j - 1).trim();
          i = j;
        }
        if (pseudo === "nth-of-type") {
          const n = Number(arg);
          if (!Number.isInteger(n) || n < 1) throw new SyntaxError("Invalid nth-of-type");
          tokens.push({ type: "nth-of-type", n });
        } else if (pseudo === "not") {
          tokens.push({ type: "not", inner: parseCompound(arg || "") });
        } else if (pseudo === "root") {
          tokens.push({ type: "root" });
        } else if (pseudo === "focus" || pseudo === "hover") {
          tokens.push({ type: "never" });
        } else {
          throw new SyntaxError("Unknown pseudo :" + pseudo);
        }
      } else if (/[A-Za-z]/.test(ch)) {
        const start = i;
        while (i < s.length && /[A-Za-z0-9_-]/.test(s[i])) i++;
        tokens.push({ type: "tag", value: s.slice(start, i).toLowerCase() });
      } else {
        throw new SyntaxError("Unexpected char in selector: " + ch);
      }
    }
    return tokens;
  }

  function parseComplex(raw) {
    // Tokenize into compound parts separated by `>` or whitespace.
    const trimmed = raw.trim();
    if (!trimmed) throw new SyntaxError("Empty selector");
    const steps = [];
    let cur = "";
    let brackets = 0;
    let parens = 0;
    let quote = null;
    let pendingComb = null;
    const flush = () => {
      if (cur) {
        steps.push({ compound: parseCompound(cur), combinator: pendingComb });
        cur = "";
        pendingComb = null;
      }
    };
    for (let i = 0; i < trimmed.length; i++) {
      const ch = trimmed[i];
      if (quote) {
        cur += ch;
        if (ch === quote) quote = null;
        continue;
      }
      if (ch === '"' || ch === "'") { quote = ch; cur += ch; continue; }
      if (ch === "[") { brackets++; cur += ch; continue; }
      if (ch === "]") { brackets--; if (brackets < 0) throw new SyntaxError("]"); cur += ch; continue; }
      if (ch === "(") { parens++; cur += ch; continue; }
      if (ch === ")") { parens--; if (parens < 0) throw new SyntaxError(")"); cur += ch; continue; }
      if (brackets === 0 && parens === 0) {
        if (ch === ">") {
          flush();
          if (pendingComb === ">") throw new SyntaxError("Duplicate >");
          pendingComb = ">";
          continue;
        }
        if (/\s/.test(ch)) {
          flush();
          if (!pendingComb && steps.length > 0) pendingComb = " ";
          continue;
        }
      }
      cur += ch;
    }
    flush();
    if (pendingComb !== null || steps.length === 0) throw new SyntaxError("Trailing combinator");
    return steps;
  }

  function parseSelectorList(selector) {
    const raw = String(selector || "").trim();
    if (!raw) throw new SyntaxError("Empty selector");
    return splitTopLevel(raw, ",").map((part) => parseComplex(part));
  }

  function matchesCompound(el, tokens) {
    if (!el || el.nodeType !== 1) return false;
    for (const tok of tokens) {
      if (tok.type === "any") continue;
      if (tok.type === "tag") {
        if (el._tag !== tok.value) return false;
      } else if (tok.type === "id") {
        if (el.getAttribute("id") !== tok.value) return false;
      } else if (tok.type === "class") {
        const cls = (el.getAttribute("class") || "").trim().split(/\s+/);
        if (!cls.includes(tok.value)) return false;
      } else if (tok.type === "attr") {
        if (!el.hasAttribute(tok.name)) return false;
        if (tok.value !== null && el.getAttribute(tok.name) !== tok.value) return false;
      } else if (tok.type === "nth-of-type") {
        const p = el.parentElement;
        if (!p) return false;
        let idx = 0;
        for (const child of p.children) {
          if (child._tag === el._tag) {
            idx++;
            if (child === el) break;
          }
        }
        if (idx !== tok.n) return false;
      } else if (tok.type === "not") {
        if (matchesCompound(el, tok.inner)) return false;
      } else if (tok.type === "root") {
        if (el !== document.documentElement) return false;
      } else if (tok.type === "never") {
        return false;
      }
    }
    return true;
  }

  function matchesComplex(el, steps, stepIdx) {
    const step = steps[stepIdx];
    if (!matchesCompound(el, step.compound)) return false;
    if (stepIdx === 0) return true;
    const comb = step.combinator;
    if (comb === ">") {
      return el.parentElement ? matchesComplex(el.parentElement, steps, stepIdx - 1) : false;
    }
    for (let anc = el.parentElement; anc; anc = anc.parentElement) {
      if (matchesComplex(anc, steps, stepIdx - 1)) return true;
    }
    return false;
  }

  function matchesParsed(el, list) {
    for (const steps of list) {
      if (matchesComplex(el, steps, steps.length - 1)) return true;
    }
    return false;
  }

  // ── DOM Nodes ──
  class Node {
    constructor(nodeType) {
      this.nodeType = nodeType;
      this.parentNode = null;
      this.childNodes = [];
    }
    get parentElement() {
      return this.parentNode && this.parentNode.nodeType === 1 ? this.parentNode : null;
    }
    get children() {
      return this.childNodes.filter((c) => c.nodeType === 1);
    }
    get firstChild() {
      return this.childNodes[0] || null;
    }
    get lastChild() {
      return this.childNodes.length ? this.childNodes[this.childNodes.length - 1] : null;
    }
    get firstElementChild() {
      for (const c of this.childNodes) if (c.nodeType === 1) return c;
      return null;
    }
    get nextSibling() {
      if (!this.parentNode) return null;
      const idx = this.parentNode.childNodes.indexOf(this);
      return idx >= 0 && idx + 1 < this.parentNode.childNodes.length ? this.parentNode.childNodes[idx + 1] : null;
    }
    get previousSibling() {
      if (!this.parentNode) return null;
      const idx = this.parentNode.childNodes.indexOf(this);
      return idx > 0 ? this.parentNode.childNodes[idx - 1] : null;
    }
    get nextElementSibling() {
      let cur = this.nextSibling;
      while (cur) { if (cur.nodeType === 1) return cur; cur = cur.nextSibling; }
      return null;
    }
    get previousElementSibling() {
      let cur = this.previousSibling;
      while (cur) { if (cur.nodeType === 1) return cur; cur = cur.previousSibling; }
      return null;
    }
    get isConnected() {
      let cur = this;
      while (cur) {
        if (cur === document) return true;
        cur = cur.parentNode;
      }
      return false;
    }
    contains(other) {
      let cur = other;
      while (cur) {
        if (cur === this) return true;
        cur = cur.parentNode;
      }
      return false;
    }
    appendChild(child) {
      if (child.parentNode) child.parentNode.removeChild(child);
      child.parentNode = this;
      this.childNodes.push(child);
      return child;
    }
    removeChild(child) {
      const idx = this.childNodes.indexOf(child);
      if (idx >= 0) {
        this.childNodes.splice(idx, 1);
        child.parentNode = null;
      }
      return child;
    }
    insertBefore(newNode, refNode) {
      if (!refNode) return this.appendChild(newNode);
      if (newNode.parentNode) newNode.parentNode.removeChild(newNode);
      const idx = this.childNodes.indexOf(refNode);
      if (idx < 0) return this.appendChild(newNode);
      newNode.parentNode = this;
      this.childNodes.splice(idx, 0, newNode);
      return newNode;
    }
    remove() {
      if (this.parentNode) this.parentNode.removeChild(this);
    }
    replaceWith(...nodes) {
      const parent = this.parentNode;
      if (!parent) return;
      for (const n of nodes) {
        const node = typeof n === "string" ? new Text(n) : n;
        parent.insertBefore(node, this);
      }
      parent.removeChild(this);
    }
    replaceChildren(...nodes) {
      while (this.childNodes.length) {
        const c = this.childNodes.pop();
        c.parentNode = null;
      }
      for (const n of nodes) {
        const node = typeof n === "string" ? new Text(n) : n;
        this.appendChild(node);
      }
    }
    normalize() {
      let i = 0;
      while (i < this.childNodes.length) {
        const c = this.childNodes[i];
        if (c.nodeType === 3) {
          if (c.data === "") {
            this.removeChild(c);
            continue;
          }
          if (i + 1 < this.childNodes.length && this.childNodes[i + 1].nodeType === 3) {
            c.data += this.childNodes[i + 1].data;
            this.removeChild(this.childNodes[i + 1]);
            continue;
          }
        } else if (c.nodeType === 1) {
          c.normalize();
        }
        i++;
      }
    }
  }

  class Text extends Node {
    constructor(data = "") {
      super(3);
      this.data = String(data);
    }
    get nodeValue() { return this.data; }
    set nodeValue(v) { this.data = String(v ?? ""); }
    get textContent() { return this.data; }
    set textContent(v) { this.data = String(v ?? ""); }
    cloneNode() { return new Text(this.data); }
  }

  class Element extends Node {
    constructor(tag) {
      super(1);
      this._tag = String(tag).toLowerCase();
      this._attrs = new Map();
      this.style = new StyleDeclaration(this);
      this._rect = null;
      this.scrollWidth = 0;
      this.scrollHeight = 0;
      this.dataset = new Proxy({}, {
        get: (_, prop) => {
          if (typeof prop !== "string") return undefined;
          const attr = "data-" + camelToKebab(prop);
          return this._attrs.has(attr) ? this._attrs.get(attr) : undefined;
        },
        set: (_, prop, value) => {
          if (typeof prop !== "string") return true;
          this.setAttribute("data-" + camelToKebab(prop), String(value));
          return true;
        },
        deleteProperty: (_, prop) => {
          if (typeof prop !== "string") return true;
          this.removeAttribute("data-" + camelToKebab(prop));
          return true;
        },
      });
    }
    get tagName() { return this._tag.toUpperCase(); }
    get id() { return this._attrs.get("id") ?? ""; }
    set id(v) { this.setAttribute("id", String(v)); }
    get className() { return this._attrs.get("class") ?? ""; }
    set className(v) { this.setAttribute("class", String(v)); }
    get attributes() {
      const list = [];
      for (const [name, value] of this._attrs.entries()) list.push({ name, value });
      return list;
    }
    getAttribute(name) {
      const k = String(name).toLowerCase();
      return this._attrs.has(k) ? this._attrs.get(k) : null;
    }
    setAttribute(name, value) {
      const k = String(name).toLowerCase();
      const v = String(value);
      this._attrs.set(k, v);
      if (k === "style") this.style._syncFromAttr(v);
    }
    removeAttribute(name) {
      const k = String(name).toLowerCase();
      this._attrs.delete(k);
      if (k === "style") this.style._syncFromAttr("");
    }
    hasAttribute(name) {
      return this._attrs.has(String(name).toLowerCase());
    }
    get textContent() {
      let out = "";
      for (const c of this.childNodes) {
        if (c.nodeType === 3) out += c.data;
        else if (c.nodeType === 1) out += c.textContent;
      }
      return out;
    }
    set textContent(val) {
      const str = val === null || val === undefined ? "" : String(val);
      this.replaceChildren();
      if (str.length > 0) this.appendChild(new Text(str));
    }
    get innerHTML() {
      let out = "";
      const raw = RAW_TEXT_TAGS.has(this._tag);
      for (const c of this.childNodes) {
        if (c.nodeType === 3) out += raw ? c.data : escapeText(c.data);
        else if (c.nodeType === 1) out += c.outerHTML;
      }
      return out;
    }
    set innerHTML(html) {
      this.replaceChildren();
      const parsed = JSON.parse(__parseHtmlFragment(String(html || "")));
      for (const item of parsed) this.appendChild(hydrate(item));
    }
    get outerHTML() {
      let open = "<" + this._tag;
      for (const [k, v] of this._attrs.entries()) {
        open += ` ${k}="${escapeAttr(v)}"`;
      }
      open += ">";
      if (VOID_TAGS.has(this._tag)) return open;
      return open + this.innerHTML + `</${this._tag}>`;
    }
    cloneNode(deep = false) {
      const copy = new Element(this._tag);
      for (const [k, v] of this._attrs.entries()) copy.setAttribute(k, v);
      if (deep) {
        for (const c of this.childNodes) copy.appendChild(c.cloneNode(true));
      }
      return copy;
    }
    matches(selector) {
      return matchesParsed(this, parseSelectorList(selector));
    }
    closest(selector) {
      const parsed = parseSelectorList(selector);
      for (let cur = this; cur && cur.nodeType === 1; cur = cur.parentElement) {
        if (matchesParsed(cur, parsed)) return cur;
      }
      return null;
    }
    querySelectorAll(selector) {
      const parsed = parseSelectorList(selector);
      const out = [];
      const walk = (node) => {
        for (const c of node.childNodes) {
          if (c.nodeType === 1) {
            if (matchesParsed(c, parsed)) out.push(c);
            walk(c);
          }
        }
      };
      walk(this);
      return out;
    }
    querySelector(selector) {
      const all = this.querySelectorAll(selector);
      return all.length ? all[0] : null;
    }
    getElementsByTagName(tag) {
      const want = String(tag).toLowerCase();
      const out = [];
      const walk = (node) => {
        for (const c of node.childNodes) {
          if (c.nodeType === 1) {
            if (want === "*" || c._tag === want) out.push(c);
            walk(c);
          }
        }
      };
      walk(this);
      return out;
    }
    getBoundingClientRect() {
      if (this._rect) return this._rect;
      return { left: 0, top: 0, right: 100, bottom: 20, width: 100, height: 20 };
    }
    focus() {}
  }

  function hydrate(spec) {
    if (spec.t === "text") return new Text(spec.data);
    const el = new Element(spec.tag);
    for (const [k, v] of spec.attrs || []) el.setAttribute(k, v);
    for (const c of spec.children || []) el.appendChild(hydrate(c));
    return el;
  }

  // ── EventTarget mixin ──
  function makeEmitter(obj) {
    const listeners = new Map();
    obj.addEventListener = (type, fn, opts) => {
      const once = Boolean(opts && typeof opts === "object" ? opts.once : false);
      const list = listeners.get(type) || [];
      list.push({ fn, once });
      listeners.set(type, list);
    };
    obj.removeEventListener = (type, fn) => {
      const list = listeners.get(type);
      if (!list) return;
      listeners.set(type, list.filter((e) => e.fn !== fn));
    };
    obj.dispatchEvent = (event) => {
      const list = (listeners.get(event.type) || []).slice();
      for (const entry of list) {
        if (entry.once) obj.removeEventListener(event.type, entry.fn);
        entry.fn(event);
      }
      return !event.defaultPrevented;
    };
  }

  // ── CSS stylesheet rule splitter & getComputedStyle ──
  function splitCssRules(css) {
    const rules = [];
    let cur = "";
    let depth = 0;
    for (let i = 0; i < css.length; i++) {
      const ch = css[i];
      if (ch === "/" && css[i + 1] === "*") {
        const end = css.indexOf("*/", i + 2);
        if (end < 0) break;
        i = end + 1;
        continue;
      }
      cur += ch;
      if (ch === "{") depth++;
      else if (ch === "}") {
        depth = Math.max(0, depth - 1);
        if (depth === 0) {
          const trimmed = cur.trim();
          if (trimmed) rules.push(trimmed);
          cur = "";
        }
      }
    }
    return rules;
  }

  function parseRuleDecls(ruleText) {
    const brace = ruleText.indexOf("{");
    const close = ruleText.lastIndexOf("}");
    if (brace < 0 || close < brace) return null;
    const selector = ruleText.slice(0, brace).trim();
    const body = ruleText.slice(brace + 1, close);
    return { selector, decls: parseStyleDecls(body) };
  }

  // ── Document & Window ──
  const document = new Node(9);
  document.readyState = "loading";
  document._pointSelector = null;
  document.fonts = { forEach() {} };
  makeEmitter(document);

  Object.defineProperty(document, "documentElement", {
    get() { return this.childNodes.find((c) => c.nodeType === 1 && c._tag === "html") || this.childNodes.find((c) => c.nodeType === 1) || null; }
  });
  Object.defineProperty(document, "head", {
    get() {
      const root = this.documentElement;
      return root ? root.childNodes.find((c) => c.nodeType === 1 && c._tag === "head") || null : null;
    }
  });
  Object.defineProperty(document, "body", {
    get() {
      const root = this.documentElement;
      return root ? root.childNodes.find((c) => c.nodeType === 1 && c._tag === "body") || null : null;
    }
  });
  Object.defineProperty(document, "styleSheets", {
    get() {
      return this.querySelectorAll("style").map((el) => ({
        cssRules: splitCssRules(el.textContent || "").map((cssText) => ({ cssText }))
      }));
    }
  });

  document.createElement = (tag) => new Element(tag);
  document.createTextNode = (data) => new Text(data);
  document.querySelectorAll = (selector) => {
    const parsed = parseSelectorList(selector);
    const out = [];
    const walk = (node) => {
      for (const c of node.childNodes) {
        if (c.nodeType === 1) {
          if (matchesParsed(c, parsed)) out.push(c);
          walk(c);
        }
      }
    };
    walk(document);
    return out;
  };
  document.querySelector = (selector) => {
    const all = document.querySelectorAll(selector);
    return all.length ? all[0] : null;
  };
  document.getElementsByTagName = (tag) => {
    const want = String(tag).toLowerCase();
    const out = [];
    const walk = (node) => {
      for (const c of node.childNodes) {
        if (c.nodeType === 1) {
          if (want === "*" || c._tag === want) out.push(c);
          walk(c);
        }
      }
    };
    walk(document);
    return out;
  };
  document.elementFromPoint = (_x, _y) => {
    if (!document._pointSelector) return null;
    try { return document.querySelector(document._pointSelector); } catch { return null; }
  };
  document.createTreeWalker = (root, whatToShow) => {
    const nodes = [];
    const showText = (whatToShow & 4) !== 0;
    const showElem = (whatToShow & 1) !== 0;
    const walk = (n) => {
      for (const c of n.childNodes) {
        if ((c.nodeType === 3 && showText) || (c.nodeType === 1 && showElem)) nodes.push(c);
        if (c.nodeType === 1) walk(c);
      }
    };
    walk(root);
    let idx = -1;
    return {
      nextNode() {
        idx += 1;
        return idx < nodes.length ? nodes[idx] : null;
      }
    };
  };
  document.execCommand = () => false;

  const posted = [];
  const actions = [];

  const window = globalThis;
  window.window = window;
  window.document = document;
  window.CustomEvent = CustomEvent;
  window.scrollX = 0;
  window.scrollY = 0;
  window.location = { href: "about:blank", search: "" };
  window.requestAnimationFrame = (cb) => { cb(0); return 1; };
  window.ResizeObserver = class ResizeObserver { observe() {} disconnect() {} };
  window.getSelection = () => ({ rangeCount: 0, removeAllRanges() {}, addRange() {}, getRangeAt() { return null; } });
  window.getComputedStyle = (el) => {
    const props = new Map();
    props.set("overflow-x", "visible");
    for (const sheet of document.styleSheets) {
      for (const rule of sheet.cssRules) {
        const parsed = parseRuleDecls(rule.cssText);
        if (!parsed) continue;
        try {
          if (el && el.matches && el.matches(parsed.selector)) {
            for (const [k, v] of parsed.decls.entries()) props.set(k, v);
          }
        } catch {}
      }
    }
    if (el && el.style && el.style._map) {
      for (const [k, v] of el.style._map.entries()) props.set(k, v);
    }
    return new Proxy({}, {
      get(_, prop) {
        if (typeof prop !== "string") return undefined;
        if (prop === "getPropertyValue") return (p) => props.get(String(p).toLowerCase()) ?? "";
        const kebab = camelToKebab(prop);
        return props.get(kebab) ?? "";
      }
    });
  };
  makeEmitter(window);
  window.addEventListener("aiden-tweak-action", (ev) => {
    if (ev && ev.detail && typeof ev.detail.id === "string") actions.push(ev.detail.id);
  });

  window.__aidenTest = {
    posted,
    actions,
    init(htmlJson, url, standalone) {
      const qIdx = url.indexOf("?");
      window.location = { href: url, search: qIdx >= 0 ? url.slice(qIdx) : "" };
      window.parent = standalone
        ? window
        : {
            postMessage(msg) {
              posted.push(JSON.parse(JSON.stringify(msg)));
            }
          };
      const tree = JSON.parse(htmlJson);
      document.replaceChildren();
      for (const c of tree.children || []) document.appendChild(hydrate(c));
    },
    pointAt(sel) {
      document._pointSelector = sel;
    },
    receiveMessage(data, fromParent) {
      window.dispatchEvent({
        type: "message",
        data,
        source: fromParent ? window.parent : {},
        defaultPrevented: false,
        preventDefault() { this.defaultPrevented = true; },
        stopPropagation() {},
      });
    },
    dispatchDomContentLoaded() {
      document.readyState = "interactive";
      document.dispatchEvent({ type: "DOMContentLoaded", defaultPrevented: false, preventDefault() {}, stopPropagation() {} });
    },
    dispatchLoad() {
      document.readyState = "complete";
      window.dispatchEvent({ type: "load", defaultPrevented: false, preventDefault() {}, stopPropagation() {} });
    },
    dblclick(selector) {
      const target = document.querySelector(selector);
      if (!target) throw new Error("dblclick target not found: " + selector);
      document.dispatchEvent({ type: "dblclick", target, defaultPrevented: false, preventDefault() { this.defaultPrevented = true; }, stopPropagation() {} });
    },
    keydown(key) {
      document.dispatchEvent({ type: "keydown", key, shiftKey: false, defaultPrevented: false, preventDefault() { this.defaultPrevented = true; }, stopPropagation() {} });
    },
  };
})();
"###;

/// Live QuickJS page executing the real `resources/design-bridge.js` bundle against our DOM shim.
pub struct JsBridgePage {
    _runtime: Runtime,
    context: Context,
}

impl JsBridgePage {
    /// Load `html` at `url` and execute the real `design_bridge_source()` script.
    pub fn new(html: &str, url: &str, standalone: bool) -> Self {
        let runtime = Runtime::new().expect("rquickjs runtime");
        let context = Context::full(&runtime).expect("rquickjs context");
        let tree_json = parse_html_to_json(html);
        context.with(|ctx| {
            let parse_frag = Function::new(ctx.clone(), |raw: String| parse_html_fragment_to_json(&raw))
                .expect("register __parseHtmlFragment");
            ctx.globals().set("__parseHtmlFragment", parse_frag).expect("set __parseHtmlFragment");
            eval_void(&ctx, JS_DOM_SHIM, "js_dom_shim");
            let init_code = format!(
                "window.__aidenTest.init({}, {}, {});",
                serde_json::to_string(&tree_json).unwrap(),
                serde_json::to_string(url).unwrap(),
                standalone,
            );
            eval_void(&ctx, &init_code, "init");
            eval_void(&ctx, design_bridge_source(), "design-bridge.js");
        });
        Self { _runtime: runtime, context }
    }

    fn eval_json(&self, expr: &str) -> serde_json::Value {
        self.context.with(|ctx| {
            let wrapped = format!("JSON.stringify((() => {{ return ({expr}); }})() ?? null)");
            match ctx.eval::<String, _>(wrapped) {
                Ok(s) => serde_json::from_str(&s).expect("valid JSON from JS"),
                Err(e) => panic!("JS eval error in `{expr}`: {}", format_js_error(&ctx, e)),
            }
        })
    }

    fn exec(&self, stmt: &str) {
        self.context.with(|ctx| eval_void(&ctx, stmt, stmt));
    }

    /// Point `document.elementFromPoint` at the first element matching `selector` (or `None`).
    pub fn point_at(&mut self, selector: Option<&str>) {
        let arg = match selector {
            Some(s) => serde_json::to_string(s).unwrap(),
            None => "null".to_owned(),
        };
        self.exec(&format!("window.__aidenTest.pointAt({arg});"));
    }

    /// Deliver a `message` event to the bridge window.
    pub fn receive_message(&mut self, data: &Value, from_parent: bool) {
        let json_str = aiden_json::to_string(data);
        self.exec(&format!("window.__aidenTest.receiveMessage({json_str}, {from_parent});"));
    }

    /// All valid `DesignBridgeMessage` values posted to `window.parent` so far.
    pub fn sent(&self) -> Vec<DesignBridgeMessage> {
        let raw = self.eval_json("window.__aidenTest.posted");
        let arr = raw.as_array().expect("posted array");
        arr.iter()
            .map(|v| {
                let s = serde_json::to_string(v).unwrap();
                let av = aiden_json::parse(&s).expect("aiden_json parse");
                parse_design_bridge_message(Some(&av))
                    .unwrap_or_else(|| panic!("bridge posted unparseable message: {s}"))
            })
            .collect()
    }

    /// Count of elements matching `selector`.
    pub fn query_selector_all_texts(&self, selector: &str) -> Vec<String> {
        let sel = serde_json::to_string(selector).unwrap();
        let val = self.eval_json(&format!("document.querySelectorAll({sel}).map((e) => e.textContent)"));
        val.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect()
    }

    /// Text content of first element matching `selector`.
    pub fn text_content(&self, selector: &str) -> String {
        let sel = serde_json::to_string(selector).unwrap();
        self.eval_json(&format!("document.querySelector({sel}).textContent")).as_str().unwrap().to_owned()
    }

    /// Inner HTML of first element matching `selector`.
    pub fn inner_html(&self, selector: &str) -> String {
        let sel = serde_json::to_string(selector).unwrap();
        self.eval_json(&format!("document.querySelector({sel}).innerHTML")).as_str().unwrap().to_owned()
    }

    /// Attribute on first element matching `selector`.
    pub fn attr(&self, selector: &str, name: &str) -> Option<String> {
        let sel = serde_json::to_string(selector).unwrap();
        let attr = serde_json::to_string(name).unwrap();
        self.eval_json(&format!("document.querySelector({sel}).getAttribute({attr})")).as_str().map(str::to_owned)
    }

    /// Set attribute on first element matching `selector`.
    pub fn set_attr(&mut self, selector: &str, name: &str, value: &str) {
        let sel = serde_json::to_string(selector).unwrap();
        let attr = serde_json::to_string(name).unwrap();
        let val = serde_json::to_string(value).unwrap();
        self.exec(&format!("document.querySelector({sel}).setAttribute({attr}, {val});"));
    }

    /// Replace first text child's `.data` on first element matching `selector`.
    pub fn set_first_text_data(&mut self, selector: &str, value: &str) {
        let sel = serde_json::to_string(selector).unwrap();
        let val = serde_json::to_string(value).unwrap();
        self.exec(&format!("document.querySelector({sel}).firstChild.data = {val};"));
    }

    /// Set `.textContent` on first element matching `selector`.
    pub fn set_text_content(&mut self, selector: &str, value: &str) {
        let sel = serde_json::to_string(selector).unwrap();
        let val = serde_json::to_string(value).unwrap();
        self.exec(&format!("document.querySelector({sel}).textContent = {val};"));
    }

    /// Number of `[data-aiden-bridge]` elements currently connected in the document.
    pub fn bridge_box_count(&self) -> usize {
        self.eval_json("document.querySelectorAll('[data-aiden-bridge]').length").as_u64().unwrap() as usize
    }

    /// Attribute on `document.documentElement`.
    pub fn root_attr(&self, name: &str) -> Option<String> {
        let attr = serde_json::to_string(name).unwrap();
        self.eval_json(&format!("document.documentElement.getAttribute({attr})")).as_str().map(str::to_owned)
    }

    /// `document.documentElement.style.colorScheme`.
    pub fn root_color_scheme(&self) -> String {
        self.eval_json("document.documentElement.style.colorScheme").as_str().unwrap().to_owned()
    }

    /// `document.documentElement.style.getPropertyValue(var)`.
    pub fn root_style_var(&self, name: &str) -> String {
        let var = serde_json::to_string(name).unwrap();
        self.eval_json(&format!("document.documentElement.style.getPropertyValue({var})")).as_str().unwrap().to_owned()
    }

    /// Recorded `aiden-tweak-action` event detail ids.
    pub fn action_events(&self) -> Vec<String> {
        self.eval_json("window.__aidenTest.actions")
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    }

    /// Fire `DOMContentLoaded`.
    pub fn dispatch_dom_content_loaded(&mut self) {
        self.exec("window.__aidenTest.dispatchDomContentLoaded();");
    }

    /// Fire `window` `load`.
    pub fn dispatch_load(&mut self) {
        self.exec("window.__aidenTest.dispatchLoad();");
    }

    /// Fire `dblclick` on first element matching `selector`.
    pub fn dblclick(&mut self, selector: &str) {
        let sel = serde_json::to_string(selector).unwrap();
        self.exec(&format!("window.__aidenTest.dblclick({sel});"));
    }

    /// Fire `keydown` on `document`.
    pub fn keydown(&mut self, key: &str) {
        let k = serde_json::to_string(key).unwrap();
        self.exec(&format!("window.__aidenTest.keydown({k});"));
    }
}

/// Output parsed from executing the real `design_inspect_probe_script` JS inside QuickJS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsProbeResult {
    pub tweaks_read: Vec<String>,
    pub reads_theme: bool,
    pub hides_sideways: bool,
}

/// Execute the REAL shipped `design_inspect_probe_script(targets, width)` JS in QuickJS against `html`.
pub fn run_design_inspect_probe_js(html: &str, targets: &[&str], width: i64) -> JsProbeResult {
    let runtime = Runtime::new().expect("rquickjs runtime");
    let context = Context::full(&runtime).expect("rquickjs context");
    let tree_json = parse_html_to_json(html);
    let probe_script = design_inspect_probe_script(targets, width);
    context.with(|ctx| {
        let parse_frag = Function::new(ctx.clone(), |raw: String| parse_html_fragment_to_json(&raw))
            .expect("register __parseHtmlFragment");
        ctx.globals().set("__parseHtmlFragment", parse_frag).expect("set __parseHtmlFragment");
        eval_void(&ctx, JS_DOM_SHIM, "js_dom_shim");
        let init_code = format!(
            "window.__aidenTest.init({}, 'aiden-design://grant/design/page.html', true);",
            serde_json::to_string(&tree_json).unwrap(),
        );
        eval_void(&ctx, &init_code, "init");
        let wrapped = format!("JSON.stringify({probe_script})");
        let raw = match ctx.eval::<String, _>(wrapped) {
            Ok(s) => s,
            Err(e) => panic!("probe JS failed: {}", format_js_error(&ctx, e)),
        };
        let v: serde_json::Value = serde_json::from_str(&raw).expect("probe JSON");
        let tweaks_read = v["tweaksRead"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_owned()).collect();
        let reads_theme = v["readsTheme"].as_bool().unwrap();
        let hides_sideways = v["hidesSideways"].as_bool().unwrap();
        JsProbeResult { tweaks_read, reads_theme, hides_sideways }
    })
}

fn eval_void(ctx: &rquickjs::Ctx<'_>, code: &str, label: &str) {
    if let Err(e) = ctx.eval::<(), _>(code) {
        panic!("JS error in `{label}`: {}", format_js_error(ctx, e));
    }
}

fn format_js_error(ctx: &rquickjs::Ctx<'_>, err: rquickjs::Error) -> String {
    let caught = ctx.catch();
    if let Some(ex) = caught.as_exception() {
        let msg = ex.message().unwrap_or_default();
        let stack = ex.stack().unwrap_or_default();
        return format!("{msg}\n{stack}");
    }
    caught.as_string().and_then(|s| s.to_string().ok()).unwrap_or_else(|| err.to_string())
}

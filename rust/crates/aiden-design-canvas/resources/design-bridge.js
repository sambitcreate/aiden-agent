(() => {
  "use strict";
  const host = window.parent;
  const doc = window.document;
  const PREFIX = "aiden-design:";
  const send = (type, payload) => {
    try {
      host.postMessage(Object.assign({ type: PREFIX + type }, payload), "*");
    } catch {}
  };
  const height = () => {
    const root = doc.documentElement;
    return root ? Math.ceil(root.scrollHeight) : 0;
  };
  const post = (type) => send(type, { docHeight: height() });

  const root = doc.documentElement;
  const VAR_NAME = /^--[A-Za-z0-9_-]{1,60}$/;
  const ATTR_NAME = /^data-[a-z0-9-]{1,60}$/;
  const UNSAFE = /[;{}<>\\"']|\/\*|\*\/|url\(|expression\(/i;
  const MAX_TWEAKS = 24;
  const MAX_TEXT_FILLS = 200;
  const originals = new Map();
  let applied = new Set();
  const read = (key) => {
    if (key === "theme") return root.getAttribute("data-theme");
    if (key === "scheme") return root.style.colorScheme || "";
    if (key.indexOf("v:") === 0) return root.style.getPropertyValue(key.slice(2));
    return root.getAttribute(key.slice(2));
  };
  const write = (key, value) => {
    if (key === "theme") {
      if (value === null) root.removeAttribute("data-theme");
      else root.setAttribute("data-theme", value);
    } else if (key === "scheme") root.style.colorScheme = value || "";
    else if (key.indexOf("v:") === 0) {
      if (value) root.style.setProperty(key.slice(2), value);
      else root.style.removeProperty(key.slice(2));
    } else if (value === null) root.removeAttribute(key.slice(2));
    else root.setAttribute(key.slice(2), value);
  };
  const set = (next, key, value) => {
    if (!originals.has(key)) originals.set(key, read(key));
    write(key, value);
    next.add(key);
  };
  const safe = (value) => typeof value === "string" && value.length <= 100 && !UNSAFE.test(value);
  // A text tweak's words also fill each [data-aiden-text="<name>"] element,
  // where name is its attribute without "data-"; its own words come back
  // when the value goes, markup and all.
  let textAttrs = {};
  const textOriginals = new Map();
  const fillTexts = () => {
    const marked = doc.querySelectorAll("[data-aiden-text]");
    for (let index = 0; index < marked.length && index < MAX_TEXT_FILLS; index += 1) {
      const element = marked[index];
      if (element.closest("[data-aiden-bridge]")) continue;
      const key = "data-" + String(element.getAttribute("data-aiden-text") || "");
      const value = ATTR_NAME.test(key) && Object.prototype.hasOwnProperty.call(textAttrs, key) && safe(textAttrs[key]) ? textAttrs[key] : null;
      if (value !== null) {
        if (!textOriginals.has(element)) textOriginals.set(element, Array.from(element.childNodes));
        if (element.textContent !== value) element.textContent = value;
      } else if (textOriginals.has(element)) {
        element.replaceChildren(...textOriginals.get(element));
        textOriginals.delete(element);
      }
    }
  };
  const ACTION_ID = /^[A-Za-z0-9_-]{1,40}$/;
  const applyTweaks = (state) => {
    if (!root || !state || typeof state !== "object") return;
    const next = new Set();
    if (state.dark === true) {
      set(next, "theme", "dark");
      set(next, "scheme", "dark");
    }
    const vars = state.vars && typeof state.vars === "object" ? state.vars : {};
    for (const name of Object.keys(vars).slice(0, MAX_TWEAKS)) {
      if (VAR_NAME.test(name) && safe(vars[name])) set(next, "v:" + name, vars[name]);
    }
    const attrs = state.attrs && typeof state.attrs === "object" ? state.attrs : {};
    for (const name of Object.keys(attrs).slice(0, MAX_TWEAKS)) {
      if (ATTR_NAME.test(name) && safe(attrs[name])) set(next, "a:" + name, attrs[name]);
    }
    for (const key of applied) {
      if (next.has(key)) continue;
      write(key, originals.get(key));
      originals.delete(key);
    }
    applied = next;
    textAttrs = {};
    for (const key of next) {
      if (key.indexOf("a:") === 0) textAttrs[key.slice(2)] = read(key);
    }
    fillTexts();
  };
  try {
    const params = new URLSearchParams(window.location.search);
    const boot = { dark: params.get("aiden-dark") === "1" };
    const raw = params.get("aiden-tweaks");
    if (raw) {
      const parsed = JSON.parse(raw);
      if (parsed && typeof parsed === "object") Object.assign(boot, { vars: parsed.vars, attrs: parsed.attrs });
    }
    applyTweaks(boot);
  } catch {}
  // Words for elements the page hadn't parsed yet when the address's tweaks applied.
  if (doc.readyState === "loading") doc.addEventListener("DOMContentLoaded", () => fillTexts(), { once: true });
  // A page drawn on its own (an export, an inspect) takes its look from the
  // address above and talks to no one.
  if (!host || host === window) return;
  // One scroll right after ready (Phase 4a, S128), so a page left scrolled is
  // placed right before it scrolls again.
  const ready = () => {
    post("ready");
    send("scroll", { x: window.scrollX || 0, y: window.scrollY || 0 });
  };
  if (doc.readyState === "complete") ready();
  else window.addEventListener("load", ready, { once: true });
  let scheduled = false;
  const schedule = () => {
    if (scheduled) return;
    scheduled = true;
    window.requestAnimationFrame(() => {
      scheduled = false;
      post("resize");
    });
  };
  if (typeof window.ResizeObserver === "function" && doc.documentElement) {
    new window.ResizeObserver(schedule).observe(doc.documentElement);
  }
  let scrolling = false;
  window.addEventListener("scroll", () => {
    if (scrolling) return;
    scrolling = true;
    window.requestAnimationFrame(() => {
      scrolling = false;
      send("scroll", { x: window.scrollX || 0, y: window.scrollY || 0 });
    });
  }, { passive: true });

  const TEXT_CHARS = 200;
  const MAX_SCAN = 5000;
  const MAX_CANDIDATES = 150;
  const HTML_CHARS = 1500;
  const MAX_DEPTH = 12;
  const outlines = new Map();
  const outline = (name, element, style) => {
    let box = outlines.get(name);
    if (!element) {
      if (box) box.remove();
      outlines.delete(name);
      return;
    }
    if (!box) {
      box = doc.createElement("div");
      box.setAttribute("data-aiden-bridge", "");
      box.setAttribute("aria-hidden", "true");
      outlines.set(name, box);
    }
    const r = element.getBoundingClientRect();
    box.style.cssText = "position:fixed;pointer-events:none;z-index:2147483647;box-sizing:border-box;border-radius:3px;" + style +
      "left:" + (r.left - 2) + "px;top:" + (r.top - 2) + "px;width:" + (r.width + 4) + "px;height:" + (r.height + 4) + "px;";
    if (!box.isConnected) (doc.body || doc.documentElement).appendChild(box);
  };
  const ours = (element) => Boolean(element && element.closest && element.closest("[data-aiden-bridge]"));
  const squash = (text) => String(text || "").replace(/\s+/g, " ").trim();
  const textOf = (element) => {
    const text = squash(element.innerText !== undefined ? element.innerText : element.textContent);
    const extra = text || squash(element.getAttribute("aria-label") || element.getAttribute("alt") || element.getAttribute("placeholder") || element.getAttribute("title"));
    return extra.slice(0, TEXT_CHARS);
  };
  const tagOf = (element) => String(element.tagName || "").toLowerCase();
  const unique = (selector) => {
    try {
      return doc.querySelectorAll(selector).length === 1;
    } catch {
      return false;
    }
  };
  const idSelector = (id) => /^[A-Za-z][\w-]*$/.test(id) ? "#" + id : null;
  const selectorOf = (element) => {
    const parts = [];
    let node = element;
    while (node && node.nodeType === 1 && parts.length < MAX_DEPTH) {
      const tag = tagOf(node);
      if (tag === "html") break;
      const id = node.getAttribute("id");
      const byId = id ? idSelector(id) : null;
      if (byId && unique(byId)) {
        parts.unshift(byId);
        return parts.join(" > ");
      }
      if (tag === "body") {
        parts.unshift("body");
        break;
      }
      let part = tag;
      const parent = node.parentElement;
      if (parent) {
        const same = Array.prototype.filter.call(parent.children, (child) => tagOf(child) === tag);
        if (same.length > 1) part += ":nth-of-type(" + (same.indexOf(node) + 1) + ")";
      }
      parts.unshift(part);
      node = parent;
    }
    return parts.join(" > ");
  };
  const rectOf = (element) => {
    const r = element.getBoundingClientRect();
    const sx = window.scrollX || 0;
    const sy = window.scrollY || 0;
    return { x: Math.round(r.left + sx), y: Math.round(r.top + sy), w: Math.round(r.width), h: Math.round(r.height) };
  };
  // The element's markup as the page drew it, for a comment: Aiden's own
  // stamps and the bridge's overlays are left out, whitespace is collapsed and
  // the result is cut short, so a big section costs a bounded amount.
  const htmlOf = (element) => {
    try {
      const copy = element.cloneNode(true);
      const strip = (node) => {
        if (node.removeAttribute) {
          node.removeAttribute("data-aiden-src");
          node.removeAttribute("data-aiden-comment");
        }
      };
      strip(copy);
      const inner = copy.querySelectorAll ? copy.querySelectorAll("*") : [];
      for (let index = 0; index < inner.length; index += 1) {
        if (inner[index].hasAttribute && inner[index].hasAttribute("data-aiden-bridge")) inner[index].remove();
        else strip(inner[index]);
      }
      const html = String(copy.outerHTML || "").replace(/\s+/g, " ").trim();
      if (html.length <= HTML_CHARS) return html;
      // The cut falls before a surrogate pair rather than splitting it.
      let cut = HTML_CHARS - 1;
      const high = html.charCodeAt(cut - 1);
      if (high >= 0xd800 && high <= 0xdbff) cut -= 1;
      return html.slice(0, cut) + "\u2026";
    } catch {
      return "";
    }
  };
  const describe = (element, withHtml) => {
    const found = {
      selector: selectorOf(element),
      text: textOf(element),
      tag: tagOf(element),
      rect: rectOf(element),
    };
    if (withHtml) {
      const html = htmlOf(element);
      if (html) found.html = html;
    }
    const stamp = element.closest("[data-aiden-src]");
    if (stamp) found.sourcePath = String(stamp.getAttribute("data-aiden-src")).slice(0, 1024);
    const marked = element.closest("[data-aiden-comment]");
    if (marked) found.commentId = String(marked.getAttribute("data-aiden-comment")).split(/\s+/)[0].slice(0, 128);
    return found;
  };
  const at = (x, y) => {
    if (typeof x !== "number" || typeof y !== "number" || !isFinite(x) || !isFinite(y)) return null;
    const element = doc.elementFromPoint(x, y);
    if (!element || ours(element) || element === doc.documentElement) return null;
    return element;
  };
  const widen = (element) => {
    const parent = element.parentElement;
    return parent && parent !== doc.documentElement && parent !== doc.body ? parent : element;
  };
  const carries = (element, commentId) =>
    String(element.getAttribute("data-aiden-comment") || "").split(/\s+/).indexOf(commentId) !== -1;
  const byComment = (commentId) => {
    const marked = doc.querySelectorAll("[data-aiden-comment]");
    for (let index = 0; index < marked.length; index += 1) {
      if (carries(marked[index], commentId)) return marked[index];
    }
    return null;
  };
  const locate = (item) => {
    if (!item || typeof item.commentId !== "string") return null;
    const marked = byComment(item.commentId);
    if (marked) return { byId: describe(marked, true), candidates: [] };
    let bySelector = null;
    if (typeof item.selector === "string" && item.selector) {
      try {
        bySelector = doc.querySelector(item.selector);
      } catch {}
    }
    if (bySelector && ours(bySelector)) bySelector = null;
    const tag = typeof item.tag === "string" ? item.tag.toLowerCase() : "";
    const text = typeof item.text === "string" ? squash(item.text).slice(0, TEXT_CHARS) : "";
    const candidates = [];
    if (bySelector) candidates.push(Object.assign(describe(bySelector, true), { selectorMatch: true }));
    const all = (doc.body || doc.documentElement).getElementsByTagName("*");
    for (let index = 0; index < all.length && index < MAX_SCAN && candidates.length < MAX_CANDIDATES; index += 1) {
      const element = all[index];
      if (element === bySelector || ours(element)) continue;
      if (tagOf(element) === tag || (text && textOf(element) === text)) {
        candidates.push(Object.assign(describe(element), { selectorMatch: false }));
      }
    }
    return { candidates };
  };
  const NEUTRAL = "border:2px solid rgba(120,120,128,.9);box-shadow:0 0 0 1px rgba(255,255,255,.8);";
  const STRONG = "border:2px solid rgba(60,60,67,.95);background:rgba(120,120,128,.12);box-shadow:0 0 0 1px rgba(255,255,255,.9);";

  const handleCore = (type, data) => {
    if (type === "hover-at") {
      const element = data.clear ? null : at(data.x, data.y);
      outline("hover", element && data.wide ? widen(element) : element, NEUTRAL);
    } else if (type === "pick-at") {
      let element = at(data.x, data.y);
      if (element && data.wide) element = widen(element);
      outline("hover", null);
      const sx = window.scrollX || 0;
      const sy = window.scrollY || 0;
      send("picked", {
        requestId: data.requestId,
        element: element ? describe(element, true) : null,
        point: [Math.round(data.x + sx), Math.round(data.y + sy)],
      });
    } else if (type === "locate") {
      const items = Array.isArray(data.items) ? data.items.slice(0, 200) : [];
      const results = {};
      for (const item of items) {
        const found = locate(item);
        if (found) results[item.commentId] = found;
      }
      send("anchors", { requestId: data.requestId, results });
    } else if (type === "highlight") {
      const element = !data.clear && typeof data.commentId === "string" ? byComment(data.commentId) : null;
      const fallback = !element && !data.clear && typeof data.selector === "string" ? (() => {
        try {
          return doc.querySelector(data.selector);
        } catch {
          return null;
        }
      })() : null;
      outline("highlight", element || fallback, STRONG);
    } else return false;
    return true;
  };

  // Inspect (Phase 4a, S119): the shared core, with the nearest
  // data-aiden-src stamp as the element's source.
  const inspector = ((function (window, page, options) {
  "use strict";
  var VALUE = 64;
  var FAMILY = 80;
  var TEXT = 80;
  var CRUMBS = 6;
  var CRUMB = 60;
  var doc = window.document;
  var SKIP = { script: true, style: true, template: true, noscript: true, link: true, meta: true, head: true, title: true };
  var selected = null;

  function cut(value, max) {
    var text = "";
    try { text = String(value === undefined || value === null ? "" : value); } catch (error) { text = ""; }
    return text.slice(0, max);
  }
  function hold(element) {
    selected = element ? (typeof WeakRef === "function" ? new WeakRef(element) : { deref: function () { return element; } }) : null;
  }
  function current() {
    var element = selected ? selected.deref() : null;
    return element && element.isConnected ? element : null;
  }
  function usable(element) {
    return Boolean(element && element.nodeType === 1 && !SKIP[page.tagOf(element)] && !page.ours(element) && element !== doc.documentElement);
  }
  function crumbOf(element) {
    var text = page.tagOf(element);
    var id = element.getAttribute("id");
    if (id) text += "#" + id;
    var names = cut(element.getAttribute("class"), 200).split(/\s+/).filter(Boolean).slice(0, 2);
    for (var i = 0; i < names.length; i++) text += "." + names[i];
    return text.slice(0, CRUMB);
  }
  function crumbsOf(element) {
    var crumbs = [];
    for (var node = element; node && node.nodeType === 1 && node !== doc.documentElement && crumbs.length < CRUMBS; node = node.parentElement) {
      crumbs.unshift(crumbOf(node));
    }
    return crumbs;
  }
  function parentOf(element) {
    var parent = element.parentElement;
    return parent && parent !== doc.documentElement ? parent : null;
  }
  function sibling(element, forward) {
    for (var node = forward ? element.nextElementSibling : element.previousElementSibling; node; node = forward ? node.nextElementSibling : node.previousElementSibling) {
      if (usable(node)) return node;
    }
    return null;
  }
  function firstChild(element) {
    for (var node = element.firstElementChild; node; node = node.nextElementSibling) {
      if (usable(node)) return node;
    }
    return null;
  }
  function valuesOf(element) {
    var style = null;
    try { style = window.getComputedStyle(element); } catch (error) { style = null; }
    var read = function (name, max) {
      try { return cut(style ? style[name] : "", max || VALUE); } catch (error) { return ""; }
    };
    return {
      fontFamily: read("fontFamily", FAMILY),
      fontSize: read("fontSize"),
      fontWeight: read("fontWeight"),
      lineHeight: read("lineHeight"),
      letterSpacing: read("letterSpacing"),
      paddingTop: read("paddingTop"),
      paddingRight: read("paddingRight"),
      paddingBottom: read("paddingBottom"),
      paddingLeft: read("paddingLeft"),
      display: read("display"),
      rowGap: read("rowGap"),
      columnGap: read("columnGap"),
      alignItems: read("alignItems"),
      justifyContent: read("justifyContent"),
      radiusTopLeft: read("borderTopLeftRadius"),
      radiusTopRight: read("borderTopRightRadius"),
      radiusBottomRight: read("borderBottomRightRadius"),
      radiusBottomLeft: read("borderBottomLeftRadius"),
      color: read("color"),
      backgroundColor: read("backgroundColor")
    };
  }
  /** An element's name, enough to find it again (4c, S196). */
  function brief(element) {
    return { selector: page.selectorOf(element), tag: page.tagOf(element), text: cut(page.textOf(element), TEXT) };
  }
  /** One of its direct child nodes is non-blank text (5a, S256): its colour and type are its own. */
  function ownText(element) {
    try {
      for (var node = element.firstChild; node; node = node.nextSibling) {
        if (node.nodeType === 3 && /\S/.test(String(node.nodeValue || ""))) return true;
      }
    } catch (error) {}
    return false;
  }
  /** The raw description of one element; the source is added by the bridge. */
  function describe(element) {
    var found = {
      selector: page.selectorOf(element),
      tag: page.tagOf(element),
      text: cut(page.textOf(element), TEXT),
      rect: page.rectOf(element),
      crumbs: crumbsOf(element),
      values: valuesOf(element),
      ownText: ownText(element),
      steps: {
        parent: Boolean(parentOf(element)),
        child: Boolean(firstChild(element)),
        previous: Boolean(sibling(element, false)),
        next: Boolean(sibling(element, true))
      }
    };
    var parent = parentOf(element);
    if (parent) {
      found.parentRect = page.rectOf(parent);
      found.parent = brief(parent);
    }
    var editable = false;
    try { editable = Boolean(options && typeof options.editable === "function" && options.editable(element) === true); } catch (error) { editable = false; }
    if (editable) found.editable = true;
    return found;
  }
  function inspect(element) {
    if (!usable(element)) {
      hold(null);
      return null;
    }
    hold(element);
    return describe(element);
  }
  function root() {
    var body = doc.body;
    return body ? inspect(firstChild(body)) : null;
  }
  /** Moves the selection one step; null (keeping the selection) when it can't go there. */
  function step(direction) {
    var from = current();
    if (!from) return null;
    var to = direction === "parent" ? parentOf(from)
      : direction === "child" ? firstChild(from)
      : direction === "previous" ? sibling(from, false)
      : direction === "next" ? sibling(from, true)
      : null;
    return to ? inspect(to) : null;
  }
  /** The hovered element's rect and name, and whether it contains the selected element. */
  function measure(element) {
    var from = current();
    if (!from || !usable(element) || element === from) return { target: null, contains: false };
    var contains = false;
    try { contains = element.contains(from); } catch (error) { contains = false; }
    return { target: page.rectOf(element), contains: contains, element: brief(element) };
  }
  function clear() {
    hold(null);
  }
  return { inspect: inspect, root: root, step: step, measure: measure, clear: clear, selected: current };
}))(window, { selectorOf: selectorOf, textOf: textOf, tagOf: tagOf, rectOf: rectOf, ours: ours });
  const stampOf = (element) => {
    const stamped = element && element.closest ? element.closest("[data-aiden-src]") : null;
    if (!stamped) return { owners: [] };
    const value = String(stamped.getAttribute("data-aiden-src") || "").slice(0, 1024);
    const match = /^(.*):(\d{1,7})$/.exec(value);
    return match ? { owners: [], path: match[1], line: Number(match[2]) } : { owners: [], path: value };
  };
  const inspected = (requestId, found) =>
    send("inspected", { requestId, element: found ? Object.assign(found, { source: stampOf(inspector.selected()) }) : null });
  const inspectCommand = (type, data) => {
    if (type === "inspect-at") {
      const element = at(data.x, data.y);
      inspected(data.requestId, element ? inspector.inspect(element) : null);
    } else if (type === "inspect-root") {
      inspected(data.requestId, inspector.root());
    } else if (type === "inspect-step") {
      inspected(data.requestId, inspector.step(data.step));
    } else if (type === "measure-at") {
      const element = at(data.x, data.y);
      const measured = element ? inspector.measure(element) : { target: null, contains: false };
      send("measured", { requestId: data.requestId, target: measured.target, contains: measured.contains, element: measured.element });
    } else if (type === "inspect-clear") {
      inspector.clear();
    } else return false;
    return true;
  };

  // Editing words in place, only while the canvas allows it. A double-click
  // makes one element editable; Enter or a click elsewhere keeps the edit, Esc
  // throws it away. Nothing here writes a file: the canvas decides that.
  // The helpers are the shared text-edit core's (Phase 4b, S163); the flow,
  // retag and runEdit stay v1's own, so its behaviour doesn't change.
  const textCore = ((function (window, page, options) {
  "use strict";
  var doc = window.document;
  var EDIT_CHARS = 4000;
  var MAX_TEXT_NODES = 20;
  var MAX_NODES = 200;
  var EDITABLE = /^(h[1-6]|p|a|button|li|span|strong|em|b|i|u|small|label|td|th|dt|dd|figcaption|blockquote|caption|summary|legend|q|cite|mark|time|div)$/;
  var EDIT_STYLE = "border:2px solid rgba(60,60,67,.95);box-shadow:0 0 0 1px rgba(255,255,255,.9);";
  var drain = options && typeof options.drain === "function" ? options.drain : function () {};
  var editing = null;
  var focusStyle = null;

  function textsOf(element) {
    var texts = [];
    var walker = doc.createTreeWalker(element, 4);
    for (var node = walker.nextNode(); node; node = walker.nextNode()) texts.push(node.data);
    return texts;
  }
  function shapeOf(element) {
    var copy = element.cloneNode(true);
    var walker = doc.createTreeWalker(copy, 4);
    var nodes = [];
    for (var node = walker.nextNode(); node; node = walker.nextNode()) nodes.push(node);
    for (var i = 0; i < nodes.length; i++) nodes[i].data = "";
    copy.removeAttribute("contenteditable");
    copy.removeAttribute("data-aiden-editing");
    return copy.outerHTML;
  }
  function outerOf(element) {
    var copy = element.cloneNode(true);
    copy.removeAttribute("contenteditable");
    return copy.outerHTML.slice(0, EDIT_CHARS);
  }
  function ownText(node) {
    return Array.prototype.some.call(node.childNodes, function (child) { return child.nodeType === 3 && /\S/.test(child.data); });
  }
  /** A normalized copy, so the live DOM's text nodes are never merged. */
  function normalized(element) {
    var copy = element.cloneNode(true);
    copy.normalize();
    return copy;
  }

  /** S172: the inspected element itself, with no ancestor walk or promotion. */
  function editableAt(element) {
    try {
      if (!element || element.nodeType !== 1 || !element.isConnected || page.ours(element)) return false;
      if (element === doc.body || element === doc.documentElement) return false;
      if (!EDITABLE.test(page.tagOf(element)) || !ownText(element)) return false;
      if (element.querySelector("input, textarea, select, [contenteditable]")) return false;
      var texts = 0;
      var nodes = 0;
      var walker = doc.createTreeWalker(element, 0xFFFFFFFF);
      for (var node = walker.nextNode(); node; node = walker.nextNode()) {
        nodes += 1;
        if (node.nodeType === 3) texts += 1;
        if (nodes > MAX_NODES || texts > MAX_TEXT_NODES) return false;
      }
      return true;
    } catch (error) {
      return false;
    }
  }

  function snapshot(element) {
    var elements = [element].concat(Array.prototype.slice.call(element.querySelectorAll("*")));
    var entries = [];
    for (var i = 0; i < elements.length; i++) {
      var el = elements[i];
      entries.push({
        element: el,
        children: Array.prototype.slice.call(el.childNodes),
        style: el.getAttribute("style"),
        editable: el.getAttribute("contenteditable")
      });
    }
    var texts = [];
    var walker = doc.createTreeWalker(element, 4);
    for (var node = walker.nextNode(); node; node = walker.nextNode()) texts.push({ node: node, data: node.data });
    return { entries: entries, texts: texts };
  }
  function putAttribute(element, name, value) {
    if (value === null) element.removeAttribute(name);
    else if (element.getAttribute(name) !== value) element.setAttribute(name, value);
  }
  /** From the deepest element up: its own nodes, then each text, then attributes. */
  function restore(saved) {
    for (var i = saved.entries.length - 1; i >= 0; i--) {
      var entry = saved.entries[i];
      try { entry.element.replaceChildren.apply(entry.element, entry.children); } catch (error) {}
    }
    for (var t = 0; t < saved.texts.length; t++) {
      var text = saved.texts[t];
      try { if (text.node.data !== text.data) text.node.data = text.data; } catch (error) {}
    }
    for (var a = 0; a < saved.entries.length; a++) {
      var each = saved.entries[a];
      try {
        putAttribute(each.element, "style", each.style);
        putAttribute(each.element, "contenteditable", each.editable);
      } catch (error) {}
    }
  }

  function begin(element) {
    if (editing || !editableAt(element)) return false;
    var copy = normalized(element);
    editing = {
      element: element,
      saved: snapshot(element),
      texts: textsOf(copy),
      shape: shapeOf(copy)
    };
    element.setAttribute("contenteditable", "true");
    element.setAttribute("data-aiden-editing", "");
    if (!focusStyle) {
      // The bridge's own outline marks the element, not the browser's focus ring.
      focusStyle = doc.createElement("style");
      focusStyle.setAttribute("data-aiden-bridge", "");
      focusStyle.textContent = "[data-aiden-editing]:focus{outline:none}";
    }
    (doc.head || doc.documentElement).appendChild(focusStyle);
    try { element.focus({ preventScroll: true }); } catch (error) {}
    page.outline("edit", element, EDIT_STYLE);
    drain();
    return true;
  }

  /** Ends the edit and puts the page back: {cancelled, plain, changes, text?}, or null when none was open. */
  function finish(cancel) {
    if (!editing) return null;
    var current = editing;
    editing = null;
    var element = current.element;
    page.outline("edit", null);
    if (focusStyle) focusStyle.remove();
    element.removeAttribute("data-aiden-editing");
    var result;
    if (cancel) {
      result = { cancelled: true, plain: true, changes: [] };
    } else {
      var copy = normalized(element);
      copy.removeAttribute("contenteditable");
      // Typing a space at a line's end gives a no-break space; the source means a space.
      var texts = textsOf(copy).map(function (text, index) {
        return String(current.texts[index] || "").indexOf("\u00a0") === -1 ? text.replace(/\u00a0/g, " ") : text;
      });
      var plain = shapeOf(copy) === current.shape && texts.length === current.texts.length && texts.length <= MAX_TEXT_NODES;
      var changes = [];
      if (plain) {
        for (var i = 0; i < texts.length; i++) {
          if (texts[i] !== current.texts[i]) changes.push({ before: current.texts[i].slice(0, EDIT_CHARS), after: texts[i].slice(0, EDIT_CHARS) });
        }
      }
      result = { cancelled: false, plain: plain, changes: changes };
      if (!plain) result.text = String(copy.textContent || "").replace(/\u00a0/g, " ").slice(0, EDIT_CHARS);
    }
    restore(current.saved);
    drain();
    return result;
  }

  /** Paste inserts plain text only, as one line (S172). */
  function paste(event) {
    if (!editing) return;
    var target = event.target;
    if (!target || !editing.element.contains(target.nodeType === 1 ? target : target.parentNode)) return;
    event.preventDefault();
    var text = "";
    try { text = String(event.clipboardData ? event.clipboardData.getData("text/plain") : ""); } catch (error) { text = ""; }
    text = text.replace(/\s*[\r\n]+\s*/g, " ").slice(0, EDIT_CHARS);
    if (!text) return;
    var done = false;
    try { done = typeof doc.execCommand === "function" && doc.execCommand("insertText", false, text) === true; } catch (error) { done = false; }
    if (done) return;
    var node = doc.createTextNode(text);
    var selection = typeof window.getSelection === "function" ? window.getSelection() : null;
    var range = selection && selection.rangeCount > 0 ? selection.getRangeAt(0) : null;
    if (range && editing.element.contains(range.commonAncestorContainer)) {
      range.deleteContents();
      range.insertNode(node);
      range.setStartAfter(node);
      range.collapse(true);
    } else {
      editing.element.appendChild(node);
    }
  }

  return {
    EDIT_CHARS: EDIT_CHARS,
    MAX_TEXT_NODES: MAX_TEXT_NODES,
    EDITABLE: EDITABLE,
    EDIT_STYLE: EDIT_STYLE,
    textsOf: textsOf,
    shapeOf: shapeOf,
    outerOf: outerOf,
    ownText: ownText,
    editableAt: editableAt,
    begin: begin,
    finish: finish,
    paste: paste,
    editing: function () { return editing !== null; },
    element: function () { return editing ? editing.element : null; }
  };
}))(window, { tagOf: tagOf, ours: ours, outline: outline }, {});
  const EDIT_CHARS = textCore.EDIT_CHARS;
  const MAX_TEXT_NODES = textCore.MAX_TEXT_NODES;
  const EDITABLE = textCore.EDITABLE;
  const INLINE = /^(strong|em|b|i|u|span|small|mark|q|cite|time|a)$/;
  const BLOCK = /^(h[1-6]|p|li|a|button|label|td|th|dt|dd|figcaption|blockquote|caption|summary|legend)$/;
  const EDIT_STYLE = textCore.EDIT_STYLE;
  let editAllowed = false;
  let editing = null;
  const textsOf = textCore.textsOf;
  const shapeOf = textCore.shapeOf;
  const outerOf = textCore.outerOf;
  const ownText = textCore.ownText;
  const editableFrom = (target) => {
    let node = target && target.nodeType === 1 ? target : target && target.parentElement;
    for (let depth = 0; node && depth < 6; depth += 1, node = node.parentElement) {
      if (node === doc.body || node === doc.documentElement || ours(node)) return null;
      if (!ownText(node) || !EDITABLE.test(tagOf(node))) continue;
      // A bold word or a span is edited with the paragraph or heading it sits in.
      let block = node;
      while (INLINE.test(tagOf(block)) && block.parentElement && BLOCK.test(tagOf(block.parentElement))) block = block.parentElement;
      return block;
    }
    return null;
  };
  let editFocusStyle = null;
  const startEdit = (element) => {
    element.normalize();
    editing = {
      original: element,
      element,
      html: element.innerHTML,
      outer: outerOf(element),
      style: element.getAttribute("style"),
      texts: textsOf(element),
      shape: shapeOf(element),
      range: null,
    };
    element.setAttribute("contenteditable", "true");
    element.setAttribute("data-aiden-editing", "");
    if (!editFocusStyle) {
      // The bridge's own outline marks the element, not the browser's focus ring.
      editFocusStyle = doc.createElement("style");
      editFocusStyle.setAttribute("data-aiden-bridge", "");
      editFocusStyle.textContent = "[data-aiden-editing]:focus{outline:none}";
    }
    (doc.head || doc.documentElement).appendChild(editFocusStyle);
    element.focus({ preventScroll: true });
    outline("edit", element, EDIT_STYLE);
    send("edit-start", { element: describe(element) });
  };
  const restoreStyle = (element, style) => {
    if (style === null) element.removeAttribute("style");
    else element.setAttribute("style", style);
  };
  const finishEdit = (cancel) => {
    if (!editing) return;
    const current = editing;
    editing = null;
    outline("edit", null);
    let element = current.element;
    element.removeAttribute("contenteditable");
    element.removeAttribute("data-aiden-editing");
    if (editFocusStyle) editFocusStyle.remove();
    if (cancel) {
      if (element !== current.original) {
        element.replaceWith(current.original);
        element = current.original;
      }
      element.innerHTML = current.html;
      restoreStyle(element, current.style);
      send("edit-end", { cancelled: true, plain: true, changes: [], beforeHtml: "", afterHtml: "", element: describe(element) });
      return;
    }
    element.normalize();
    // Typing can leave an empty style attribute behind; it means no style.
    if (current.style === null && String(element.getAttribute("style") || "").trim() === "") element.removeAttribute("style");
    // Typing a space at a line's end gives a no-break space; the file means a space.
    const texts = textsOf(element).map((text, index) =>
      String(current.texts[index] || "").indexOf(" ") === -1 ? text.replace(/ /g, " ") : text);
    const plain = element === current.original &&
      element.getAttribute("style") === current.style &&
      shapeOf(element) === current.shape &&
      texts.length === current.texts.length &&
      texts.length <= MAX_TEXT_NODES;
    const changes = [];
    if (plain) {
      for (let index = 0; index < texts.length; index += 1) {
        if (texts[index] !== current.texts[index]) {
          changes.push({ before: current.texts[index].slice(0, EDIT_CHARS), after: texts[index].slice(0, EDIT_CHARS) });
        }
      }
    }
    const afterHtml = outerOf(element);
    send("edit-end", {
      cancelled: false,
      plain,
      changes,
      beforeHtml: current.outer,
      afterHtml,
      element: describe(element),
    });
  };
  const retag = (tag) => {
    const old = editing.element;
    if (tagOf(old) === tag) return;
    const next = doc.createElement(tag);
    for (const attribute of Array.prototype.slice.call(old.attributes)) next.setAttribute(attribute.name, attribute.value);
    while (old.firstChild) next.appendChild(old.firstChild);
    old.replaceWith(next);
    editing.element = next;
    next.focus({ preventScroll: true });
    outline("edit", next, EDIT_STYLE);
  };
  const runEdit = (command, value) => {
    if (!editing) return;
    const element = editing.element;
    element.focus({ preventScroll: true });
    const selection = window.getSelection();
    if (editing.range && selection) {
      selection.removeAllRanges();
      selection.addRange(editing.range);
    }
    if (/^(bold|italic|underline|unlink|insertUnorderedList|insertOrderedList)$/.test(command)) doc.execCommand(command);
    else if (command === "link" && typeof value === "string" && /^(https?:|mailto:|#|\/)/i.test(value) && value.length <= 2000) {
      doc.execCommand("createLink", false, value);
    } else if (command === "align" && /^(left|center|right)$/.test(value)) element.style.textAlign = value;
    else if (command === "block" && /^(p|h1|h2|h3|h4)$/.test(value)) retag(value);
    if (editing) outline("edit", editing.element, EDIT_STYLE);
  };
  doc.addEventListener("dblclick", (event) => {
    if (!editAllowed || editing) return;
    const element = editableFrom(event.target);
    if (!element) return;
    event.preventDefault();
    event.stopPropagation();
    startEdit(element);
  }, true);
  doc.addEventListener("mousedown", (event) => {
    if (editing && !editing.element.contains(event.target)) finishEdit(false);
  }, true);
  doc.addEventListener("click", (event) => {
    // A link being edited is words, not a way out of the page.
    if (editing && editing.element.contains(event.target)) event.preventDefault();
  }, true);
  doc.addEventListener("keydown", (event) => {
    if (!editing) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      finishEdit(true);
    } else if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      event.stopPropagation();
      finishEdit(false);
    }
  }, true);
  doc.addEventListener("input", () => {
    // The outline follows the element as its words grow or shrink.
    if (editing) outline("edit", editing.element, EDIT_STYLE);
  }, true);
  doc.addEventListener("selectionchange", () => {
    if (!editing) return;
    const selection = window.getSelection();
    if (selection && selection.rangeCount > 0 && editing.element.contains(selection.getRangeAt(0).commonAncestorContainer)) {
      editing.range = selection.getRangeAt(0).cloneRange();
    }
  });

  window.addEventListener("message", (event) => {
    if (event.source !== host) return;
    const data = event.data;
    if (!data || typeof data !== "object" || typeof data.type !== "string") return;
    const type = data.type.indexOf(PREFIX) === 0 ? data.type.slice(PREFIX.length) : "";
    if (handleCore(type, data) || inspectCommand(type, data)) return;
    if (type === "set-tweaks") {
      applyTweaks(data);
    } else if (type === "tweak-action") {
      if (typeof data.id !== "string" || !ACTION_ID.test(data.id)) return;
      try {
        window.dispatchEvent(new window.CustomEvent("aiden-tweak-action", { detail: { id: data.id } }));
      } catch {}
    } else if (type === "edit-enable") {
      editAllowed = data.on === true;
      if (!editAllowed) finishEdit(false);
    } else if (type === "edit-command") {
      runEdit(String(data.command || ""), data.value);
    } else if (type === "edit-finish") {
      finishEdit(data.cancel === true);
    }
  });
})();

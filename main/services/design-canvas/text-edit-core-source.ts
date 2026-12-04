// The text-edit core (design mode v2 Phase 4b, S163, S172, S186): editing an
// element's words in place, shared by both bridges.
//
// It is a function expression `(window, page, options) => core`. `page` is the
// pick core's helpers (`tagOf`, `ours`, `outline`, `describe`, see
// `bridge-core-source.ts`); `options` is `{drain}`, the bridge's observer
// drain, called before `begin`, a restore or `finish` returns, so nothing the
// core does reaches the bridge's mutation count (S186).
//
// - v1's design bridge (`bridge-source.ts`) uses only the shared helpers
//   (`EDITABLE`, `textsOf`, `shapeOf`, `outerOf`, `ownText`) and keeps its own
//   double-click flow, `retag` and `runEdit`, so its behaviour is unchanged.
// - The app bridge uses `editableAt`, `begin` and `finish`. They never keep a
//   change: after any end, before the bridge posts `edit-end`, every element in
//   the edited subtree gets back its own child nodes (the same objects React
//   holds) and each text node its `data`, from the deepest element up. The
//   live DOM is never `normalize()`d; the words are diffed on normalized
//   copies (S172).
//
// The snapshot lives in this closure, never in a page global. Everything the
// core reports is page-reported and untrusted (S11): the renderer bounds and
// checks it.

export const TEXT_EDIT_CORE_SOURCE = String.raw`(function (window, page, options) {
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
})`;

/** The pick core's helpers as the text-edit core takes them, after `DESIGN_BRIDGE_CORE_SOURCE`. */
export const TEXT_EDIT_CORE_PAGE_HELPERS = "{ tagOf: tagOf, ours: ours, outline: outline }";

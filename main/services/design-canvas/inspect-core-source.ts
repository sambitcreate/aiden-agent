// The inspect core (design mode v2 Phase 4a, S119, S121, S122): reads an
// element's computed values, breadcrumb, steps and measure boxes inside a
// page. One source string is embedded by three users, so the person's
// popover and Aiden's `design_inspect` read the same values the same way:
//
// - the live app bridge (`app-frames/app-bridge-source.ts`, `aiden-app:`);
// - the design page bridge (`bridge-source.ts`, `aiden-design:`);
// - `design_inspect`'s probe (`app-frames/app-inspect-core.ts`).
//
// It is a function expression `(window, page, options) => core`, where `page`
// is the pick core's helpers (`selectorOf`, `textOf`, `tagOf`, `rectOf`,
// `ours`, see `bridge-core-source.ts`). `options.editable(element)`, which
// only the app bridge passes (Phase 4b, S189), marks the inspected element
// itself `editable: true` when the text-edit core could edit it; a `file`
// frame's element never carries the field. The selected element lives in this closure, as a
// WeakRef where the engine has one, never in a page-visible global.
//
// Everything it returns is page-reported and untrusted (S11): the page runs
// first and can replace `getComputedStyle` or any other global. Strings are
// cut here only as a first bound; `parseInspectedElement` in the renderer and
// main is the boundary. Every rect is in document CSS px, scroll included
// (S142), from the pick core's `rectOf`.

export const INSPECT_CORE_SOURCE = String.raw`(function (window, page, options) {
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
})`;

/**
 * The pick core's helpers as the inspect core takes them. A bridge embeds this
 * after `DESIGN_BRIDGE_CORE_SOURCE`, so `selectorOf` and the rest are in scope.
 */
export const INSPECT_CORE_PAGE_HELPERS =
  "{ selectorOf: selectorOf, textOf: textOf, tagOf: tagOf, rectOf: rectOf, ours: ours }";

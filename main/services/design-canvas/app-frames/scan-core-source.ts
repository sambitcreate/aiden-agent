// The visible-element scan (design mode v2 Phase 5a, S223, S258, S259): one
// bounded pass over a live app frame's visible elements, grouping the values
// the consistency check and the frequency scale judge. Request-only: the
// bridge answers `scan` with `scan()`.
//
// It is a function expression `(window, page) => core`, where `page` is the
// pick core's helpers (`selectorOf`, `textOf`, `tagOf`, `rectOf`, `ours`), as
// the inspect core takes them. An element counts when it is connected, not
// the bridge's own, not a skipped tag, not `display: none` (its subtree is
// skipped) or `visibility: hidden`, has a box larger than 0 × 0, and
// intersects the viewport. Elements are taken in document order.
//
// Properties, one use per distinct value in a family per element (S259):
// `padding` (four sides), `gap` (row and column, flex and grid only),
// `radius` (four corners), and, for an element with its own non-blank text,
// `fontSize`, `lineHeight` and `color`; `backgroundColor` when it isn't
// transparent. Always-on values (`0px`, a radius of 999 px or more, `normal`,
// an alpha-0 background) are never sent (S258).
//
// Caps: 1 500 elements and 80 ms by `performance.now()`, checked every 50;
// 300 groups of `{property, value ≤ 64, count, examples ≤ 3}`. Any cap hit
// sets `truncated`. Everything it returns is page-reported and untrusted
// (S11): `parseScanReply` is the boundary.

export const SCAN_CORE_SOURCE = String.raw`(function (window, page) {
  "use strict";
  var MAX_ELEMENTS = 1500;
  var MAX_MS = 80;
  var CHECK_EVERY = 50;
  var MAX_GROUPS = 300;
  var MAX_EXAMPLES = 3;
  var VALUE = 64;
  var TEXT = 80;
  var PILL = 999;
  var doc = window.document;
  var SKIP = { script: true, style: true, template: true, noscript: true, link: true, meta: true, head: true, title: true, svg: false };

  function now() {
    try { return Number(window.performance.now()); } catch (error) { return 0; }
  }
  function cut(value, max) {
    var text = "";
    try { text = String(value === undefined || value === null ? "" : value); } catch (error) { text = ""; }
    return text.slice(0, max);
  }
  function ownText(element) {
    for (var node = element.firstChild; node; node = node.nextSibling) {
      if (node.nodeType === 3 && /\S/.test(String(node.nodeValue || ""))) return true;
    }
    return false;
  }
  function pxOf(value) {
    var match = /^(-?\d*\.?\d+)px$/.exec(value);
    return match ? Number(match[1]) : null;
  }
  function alphaZero(value) {
    // Only a fourth (alpha) component of 0: rgb(255, 0, 0) is red, not transparent.
    return value === "transparent" ||
      /^rgba?\(\s*[^,()]+,[^,()]+,[^,()]+,\s*0(?:\.0+)?%?\s*\)$/.test(value) ||
      /^[a-z]+\([^()\/]*\/\s*0(?:\.0+)?%?\s*\)$/.test(value);
  }
  function alwaysOn(property, value) {
    if (!value || value === "normal") return true;
    if (property === "backgroundColor" || property === "color") return alphaZero(value);
    var px = pxOf(value);
    if (px === 0) return true;
    return property === "radius" && px !== null && px >= PILL;
  }

  function scan() {
    var start = now();
    var groups = [];
    var byKey = Object.create(null);
    var elements = 0;
    var truncated = false;
    var width = Number(window.innerWidth) || 0;
    var height = Number(window.innerHeight) || 0;

    function add(property, value, element, rect) {
      value = cut(value, VALUE).trim().toLowerCase();
      if (alwaysOn(property, value)) return;
      var key = property + "\u0000" + value;
      var group = byKey[key];
      if (!group) {
        if (groups.length >= MAX_GROUPS) {
          truncated = true;
          return;
        }
        group = { property: property, value: value, count: 0, examples: [] };
        byKey[key] = group;
        groups.push(group);
      }
      group.count += 1;
      if (group.examples.length < MAX_EXAMPLES) {
        group.examples.push({ selector: page.selectorOf(element), tag: page.tagOf(element), text: cut(page.textOf(element), TEXT), rect: rect });
      }
    }
    function family(property, values, element, rect) {
      var seen = Object.create(null);
      for (var index = 0; index < values.length; index += 1) {
        var value = cut(values[index], VALUE).trim().toLowerCase();
        if (seen[value]) continue;
        seen[value] = true;
        add(property, value, element, rect);
      }
    }
    function visit(element) {
      var style = null;
      try { style = window.getComputedStyle(element); } catch (error) { style = null; }
      if (!style) return true;
      var read = function (name) {
        try { return cut(style[name], VALUE); } catch (error) { return ""; }
      };
      var display = read("display").trim().toLowerCase();
      if (display === "none") return false;
      if (read("visibility").trim().toLowerCase() === "hidden") return true;
      var box = null;
      try { box = element.getBoundingClientRect(); } catch (error) { box = null; }
      if (!box || !(box.width > 0) || !(box.height > 0)) return true;
      if (box.right <= 0 || box.bottom <= 0 || box.left >= width || box.top >= height) return true;
      var rect = page.rectOf(element);
      family("padding", [read("paddingTop"), read("paddingRight"), read("paddingBottom"), read("paddingLeft")], element, rect);
      if (/(?:^|-)(?:flex|grid)$/.test(display)) family("gap", [read("rowGap"), read("columnGap")], element, rect);
      family("radius", [read("borderTopLeftRadius"), read("borderTopRightRadius"), read("borderBottomRightRadius"), read("borderBottomLeftRadius")], element, rect);
      if (ownText(element)) {
        add("fontSize", read("fontSize"), element, rect);
        add("lineHeight", read("lineHeight"), element, rect);
        add("color", read("color"), element, rect);
      }
      add("backgroundColor", read("backgroundColor"), element, rect);
      return true;
    }

    // Document order, depth first, with a skipped subtree for display: none.
    var stack = [];
    var root = doc.body;
    if (root) stack.push(root);
    while (stack.length > 0) {
      var element = stack.pop();
      if (!element || element.nodeType !== 1 || !element.isConnected) continue;
      var tag = page.tagOf(element);
      if (SKIP[tag] === true || page.ours(element)) continue;
      if (elements >= MAX_ELEMENTS) {
        truncated = true;
        break;
      }
      elements += 1;
      if (elements % CHECK_EVERY === 0 && now() - start > MAX_MS) {
        truncated = true;
        break;
      }
      var descend = element === root ? true : visit(element);
      if (!descend) continue;
      var children = element.children;
      for (var index = children ? children.length - 1 : -1; index >= 0; index -= 1) stack.push(children[index]);
    }
    return { groups: groups, elements: elements, truncated: truncated };
  }

  return { scan: scan };
})`;

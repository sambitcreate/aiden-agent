//! Bounded visible-element style scanner (`main/services/design-canvas/app-frames/scan-core-source.ts`).

/// Maximum elements scanned per pass.
pub const SCAN_MAX_ELEMENTS: usize = 1500;
/// Maximum wall-clock budget in milliseconds (checked every [`SCAN_CHECK_EVERY`] elements).
pub const SCAN_MAX_MS: f64 = 80.0;
/// Element interval between clock checks.
pub const SCAN_CHECK_EVERY: usize = 50;
/// Maximum distinct `(property, value)` groups emitted.
pub const SCAN_MAX_GROUPS: usize = 300;
/// Maximum example elements stored per group.
pub const SCAN_MAX_EXAMPLES: usize = 3;
/// Maximum value length.
pub const SCAN_VALUE_MAX: usize = 64;
/// Maximum example text length.
pub const SCAN_TEXT_MAX: usize = 80;
/// Border-radius px threshold treated as always-on pill radius.
pub const SCAN_PILL_PX: f64 = 999.0;

/// Exact in-page visible-element scanner script (`SCAN_CORE_SOURCE`).
pub const SCAN_CORE_SOURCE: &str = r##"(function (window, page) {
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
})"##;

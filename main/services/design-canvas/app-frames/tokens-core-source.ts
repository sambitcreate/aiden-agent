// The page's token collection (design mode v2 Phase 5a, S217): the CSS
// custom properties a live app frame's root carries, for token names in
// Inspect and for code drift. Request-only: the bridge answers `tokens-read`
// with `read()` and never sends tokens unasked.
//
// It is a function expression `(window, walk) => core`, where `walk` is
// `APP_SHEET_WALK_SOURCE`'s `{walk}`. Names come from two places, as a union
// in this order:
// - style rules whose selector list has a root selector (`:root`, `html` or
//   `:host`, alone or followed by classes or attributes, as in `:root.dark`
//   or `html[data-theme="dark"]`), or a theme selector on its own (`.dark`,
//   `.light`, `[data-theme…]`, `[data-mode…]`, `[data-color-scheme…]`), which
//   covers Tailwind v4's `@theme` (`:root, :host` in `@layer theme`) and
//   shadcn's variables;
// - every `--*` name `getComputedStyle(document.documentElement)` lists.
// Values are always the root's computed ones, so they are what the frame's
// current colour scheme and inline styles give; a name with no value there
// is left out. At most 400 names of `--[A-Za-z0-9_-]{1,98}`, values cut to
// 200 characters, `truncated` past the cap.
//
// Everything it returns is page-reported and untrusted (S11):
// `parseAppTokensReply` in the renderer and main is the boundary.

export const TOKENS_CORE_SOURCE = String.raw`(function (window, walk) {
  "use strict";
  var MAX_VARS = 400;
  var MAX_VALUE = 200;
  var NAME = /^--[A-Za-z0-9_-]{1,98}$/;
  var ROOT = /^(?::root|html|:host)(?:\.[A-Za-z0-9_-]+|\[[^\]]{0,200}\])*$/;
  var THEME = /^(?:\.(?:dark|light)|\[data-(?:theme|mode|color-scheme)(?:[~|^$*]?=[^\]]{0,200})?\])$/;
  var doc = window.document;

  function rootSelector(text) {
    if (typeof text !== "string" || text.length > 2000) return false;
    var parts = text.split(",");
    for (var index = 0; index < parts.length; index += 1) {
      var part = parts[index].trim();
      if (ROOT.test(part) || THEME.test(part)) return true;
    }
    return false;
  }

  function read() {
    var names = [];
    var seen = Object.create(null);
    var truncated = false;
    function add(name) {
      if (typeof name !== "string") return;
      name = name.trim();
      if (!NAME.test(name) || seen[name]) return;
      if (names.length >= MAX_VARS) {
        truncated = true;
        return;
      }
      seen[name] = true;
      names.push(name);
    }
    try {
      walk.walk(doc, function (rule) {
        var selector = "";
        try { selector = String(rule.selectorText || ""); } catch (error) { selector = ""; }
        if (!rootSelector(selector)) return;
        var style = rule.style;
        var length = 0;
        try { length = Number(style.length) || 0; } catch (error) { length = 0; }
        for (var index = 0; index < length && index < 4000; index += 1) {
          var name = "";
          try { name = String(style[index]); } catch (error) { name = ""; }
          if (name.indexOf("--") === 0) add(name);
        }
      });
    } catch (error) {}
    var computed = null;
    try { computed = window.getComputedStyle(doc.documentElement); } catch (error) { computed = null; }
    if (computed) {
      var count = 0;
      try { count = Number(computed.length) || 0; } catch (error) { count = 0; }
      for (var index = 0; index < count && index < 20000; index += 1) {
        var listed = "";
        try { listed = String(computed[index]); } catch (error) { listed = ""; }
        if (listed.indexOf("--") === 0) add(listed);
      }
    }
    var vars = [];
    for (var at = 0; at < names.length; at += 1) {
      var value = "";
      try { value = String(computed ? computed.getPropertyValue(names[at]) : "").trim(); } catch (error) { value = ""; }
      if (value) vars.push({ name: names[at], value: value.slice(0, MAX_VALUE) });
    }
    var size = NaN;
    try { size = parseFloat(computed ? computed.fontSize : ""); } catch (error) { size = NaN; }
    return { rootFontSize: isFinite(size) && size > 0 ? size : 16, vars: vars, truncated: truncated };
  }

  return { read: read };
})`;

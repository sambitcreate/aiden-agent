//! In-page CSS custom property (token) collection (`main/services/design-canvas/app-frames/tokens-core-source.ts`).

/// Maximum custom properties collected by `read_tokens`.
pub const TOKENS_MAX_VARS: usize = 400;
/// Maximum value character length per token.
pub const TOKENS_MAX_VALUE: usize = 200;

/// Exact in-page token reader script (`TOKENS_CORE_SOURCE`).
pub const TOKENS_CORE_SOURCE: &str = r##"(function (window, walk) {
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
})"##;

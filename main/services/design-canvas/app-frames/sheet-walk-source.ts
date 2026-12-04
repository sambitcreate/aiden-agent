// A bounded walk over a page's same-origin style rules (design mode v2 Phase
// 5a, S217), as a script evaluated to `{walk}`. It has the breakpoint
// walker's caps and reach (Phase 3c, S91; `APP_BREAKPOINTS_SOURCE`): at most
// 64 sheets, 4 000 rules and 8 levels of nesting; it skips a sheet whose
// `cssRules` throws (cross-origin) and recurses into media, supports,
// layer-block, scope and style rules and into an import's sheet, with a
// WeakSet of visited sheets. Container rules are skipped.
//
// `walk(document, onStyleRule)` calls `onStyleRule(rule)` for each style rule
// it reaches, in sheet order. Rule kinds come from the constructor's name or
// the legacy `type`, so it reads rule classes an engine doesn't expose as
// globals. Everything it touches is page-owned and read inside `try`.

export const APP_SHEET_WALK_SOURCE = String.raw`(function () {
  "use strict";
  var MAX_SHEETS = 64;
  var MAX_RULES = 4000;
  var MAX_DEPTH = 8;
  var Visited = WeakSet;
  function attempt(get) {
    try { return get(); } catch (error) { return null; }
  }
  function nameOf(rule) {
    return attempt(function () {
      var constructor = rule.constructor;
      return constructor && typeof constructor.name === "string" ? constructor.name : "";
    }) || "";
  }
  function typeOf(rule) {
    return attempt(function () { return typeof rule.type === "number" ? rule.type : 0; }) || 0;
  }
  var GROUPS = { CSSMediaRule: true, CSSSupportsRule: true, CSSLayerBlockRule: true, CSSScopeRule: true };
  function kindOf(rule) {
    var name = nameOf(rule);
    if (name === "CSSContainerRule") return "";
    var type = typeOf(rule);
    if (name === "CSSImportRule" || type === 3) return "import";
    if (name === "CSSStyleRule" || type === 1) return "style";
    if (GROUPS[name] === true || type === 4 || type === 12) return "group";
    return "";
  }
  function walk(doc, onStyleRule) {
    var visited = new Visited();
    var sheets = 0;
    var rules = 0;
    function visitList(list, depth) {
      if (!list || depth > MAX_DEPTH) return;
      var length = attempt(function () { return Number(list.length); }) || 0;
      for (var index = 0; index < length && rules < MAX_RULES; index += 1) {
        rules += 1;
        var rule = attempt(function () { return list[index]; });
        if (rule && typeof rule === "object") visitRule(rule, depth);
      }
    }
    function visitSheet(sheet, depth) {
      if (!sheet || typeof sheet !== "object" || sheets >= MAX_SHEETS || visited.has(sheet)) return;
      visited.add(sheet);
      sheets += 1;
      var list = attempt(function () { return sheet.cssRules; });
      visitList(list, depth);
    }
    function visitRule(rule, depth) {
      var kind = kindOf(rule);
      if (!kind) return;
      if (kind === "import") {
        visitSheet(attempt(function () { return rule.styleSheet; }), depth + 1);
        return;
      }
      if (kind === "style") {
        try { onStyleRule(rule); } catch (error) {}
      }
      visitList(attempt(function () { return rule.cssRules; }), depth + 1);
    }
    var list = attempt(function () { return doc.styleSheets; });
    var length = list ? attempt(function () { return Number(list.length); }) || 0 : 0;
    for (var index = 0; index < length && sheets < MAX_SHEETS; index += 1) {
      visitSheet(attempt(function () { return list[index]; }), 1);
    }
  }
  return { walk: walk };
})()`;

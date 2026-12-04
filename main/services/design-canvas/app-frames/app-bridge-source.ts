// The live app bridge (design mode v2 Phase 3a, D12, D13, S11): the script
// main runs in each admitted app frame's own document, in the page's main
// world, through `webFrameMain.executeJavaScript(code, false)`.
//
// It is a function of `(nonce, importer)`. The nonce is per frame document
// (main makes a new one on each committed navigation), so the two injection
// points install once per document; the importer is a closure argument, so the
// page can't intercept it. The injected expression is `void (...)(...)`, which
// evaluates to `undefined` whatever the page did to `Promise` first.
//
// Everything here is page-reported and untrusted: the page runs first and can
// replace any global. The canvas parses each message defensively
// (`parseAppBridgeMessage`), checks `event.source` and rate-limits; nothing
// security-related reads the bridge.
//
// Messages to the canvas (`aiden-app:` + type):
// - `ready` once the page has loaded;
// - `route` {path}: pathname plus search, at most 2 048 characters, at start
//   and after each `pushState`, `replaceState` and `popstate`;
// - `error` {kind, message, at?}: a thrown error, an unhandled rejection, the
//   Vite or Next.js error overlay, or a module that failed to load. The message
//   is at most 500 characters; `at` is the first app frame of the stack on the
//   frame's own origin, as a path relative to it, with the line only when the
//   module's inline source map gave one (Phase 4b, S157). Errors post in throw
//   order, each after at most 1 s of mapping (S177);
// - `hmr` {}: Vite applied an update (D13);
// - `breakpoints` {widths}: the page's viewport-width breakpoints (Phase 3c,
//   S91), read from its same-origin style rules at `ready` (on `load`) and
//   after each Vite update, sent only when the list changed;
// - `escape` {}: an unmodified Escape keydown, so the canvas can leave the
//   frame; never while a text edit is open (S172);
// - `settled` {requestId, changed}: the answer to `expect-update` (Phase 4b,
//   S153, S176): changed once the DOM went quiet for 400 ms after a mutation
//   newer than both the request's look-back and the last one reported, or at
//   5 s; childList and text changes only, never the bridge's own nodes, error
//   overlays or a text edit (S170, S186);
// - `edit-start` {requestId, element} and `edit-end` {requestId, cancelled,
//   plain, changes, text?, element}: a text edit the canvas began with
//   `edit-begin`, echoing its id, after the page is put back (S163, S172,
//   S173). Nothing posts edit-* unasked, and a double-click edits nothing;
// - `source` {requestId, component?, owners, path?, line?}: the React
//   component under a point (D14);
// - `picked` {requestId, element, point, source}: the pick core's element and
//   point, snapshot when the pick happened, plus the React walk on that
//   element (Phase 4a, S125);
// - `anchors`, as the design bridge's core sends them;
// - `scroll` {x, y}: once right after `ready`, then at most once per animation
//   frame while the page scrolls (S142);
// - `inspected` {requestId, element} and `measured` {requestId, target,
//   contains}: the inspect core's replies (S119, S121), with the React walk's
//   source on `inspected`;
// - `tokens` {requestId, rootFontSize, vars, truncated} and `scanned`
//   {requestId, groups, elements, truncated} (Phase 5a, S217, S223): the token
//   and scan cores' answers, sent only for a `tokens-read` or `scan`.
// Messages from the canvas:
// - `hover-at`, `locate`, `highlight`, as the design bridge's core;
// - `pick-at`, answered here with the walk (S125);
// - `inspect-at`, `inspect-root`, `inspect-step`, `measure-at`,
//   `inspect-clear` (Phase 4a);
// - `source-at` {requestId, x, y};
// - `set-scheme` {dark}: sets `color-scheme`, `data-theme="dark"` and
//   `class="dark"` on `<html>`, and puts back exactly what it changed when off;
// - `expect-update` {requestId, sinceMs} (Phase 4b, S153);
// - `edit-begin` {requestId}: edit the inspector's selected element's words;
//   Enter or blur commits, Esc cancels (S171, S172);
// - `edit-finish` {cancel}: the canvas ended the edit (leaving the frame);
// - `tokens-read` {requestId} and `scan` {requestId} (Phase 5a).

import { DESIGN_BRIDGE_CORE_SOURCE } from "../bridge-core-source.js";
import { INSPECT_CORE_PAGE_HELPERS, INSPECT_CORE_SOURCE } from "../inspect-core-source.js";
import { TEXT_EDIT_CORE_PAGE_HELPERS, TEXT_EDIT_CORE_SOURCE } from "../text-edit-core-source.js";
import { REACT_SOURCE_WALK_SOURCE } from "./react-source-walk.js";
import { SCAN_CORE_SOURCE } from "./scan-core-source.js";
import { APP_SHEET_WALK_SOURCE } from "./sheet-walk-source.js";
import { TOKENS_CORE_SOURCE } from "./tokens-core-source.js";

export const APP_BRIDGE_PREFIX = "aiden-app:";

// Breakpoints (Phase 3c, S91), as a script evaluated to
// `{breakpointsOf, collect}`:
//
// - `breakpointsOf(mediaText)` gives a tick for each `width`, `min-width` or
//   `max-width` comparison in `px`, `em` or `rem` (em and rem are x 16, the
//   initial font size media queries use): `min-width: N` and `width >= N` tick
//   at ceil(N), `max-width: N`, `width <= N` and `width > N` at floor(N) + 1,
//   `width < N` at ceil(N), and `N op width` as its mirror. A chained range
//   `A op width op B` ticks once per side. Every other feature is ignored, and
//   each width part of an `and`/`or`/`,` list counts. It is a small tokenizer
//   over the bounded, lower-cased text, with no regular expression.
// - `collect(document)` walks `document.styleSheets` within caps (64 sheets,
//   4 000 rules, 8 levels of nesting, media text up to 1 024 characters),
//   skipping a sheet whose `cssRules` throws (cross-origin). It recurses into
//   media, supports, layer-block, scope and style rules (CSS nesting, as
//   Tailwind v4 emits its breakpoints) and into an import's sheet after its
//   own media list, with a WeakSet of visited sheets; container rules are
//   skipped. It returns the ticks in 200–4000, deduplicated, ascending, at
//   most 24.
//
// Rule kinds come from the constructor's name or the legacy `type`, so the
// walk reads rule classes an engine doesn't expose as globals.
export const APP_BREAKPOINTS_SOURCE = String.raw`(function () {
  "use strict";
  const MAX_SHEETS = 64;
  const MAX_RULES = 4000;
  const MAX_DEPTH = 8;
  const MAX_MEDIA_TEXT = 1024;
  const MIN_TICK = 200;
  const MAX_TICK = 4000;
  const MAX_TICKS = 24;
  const FONT_SIZE = 16;
  const Visited = WeakSet;

  const isDigit = (code) => code >= 48 && code <= 57;
  const isNameCode = (code) => (code >= 97 && code <= 122) || isDigit(code) || code === 45 || code === 95;
  const isSpace = (code) => code === 32 || code === 9 || code === 10 || code === 12 || code === 13;

  const tokenize = (text) => {
    const tokens = [];
    let index = 0;
    while (index < text.length) {
      const code = text.charCodeAt(index);
      const next = text.charCodeAt(index + 1);
      if (isSpace(code)) {
        index += 1;
        continue;
      }
      const signed = (code === 43 || code === 45) && (isDigit(next) || (next === 46 && isDigit(text.charCodeAt(index + 2))));
      if (isDigit(code) || (code === 46 && isDigit(next)) || signed) {
        let end = index + 1;
        while (end < text.length && (isDigit(text.charCodeAt(end)) || text.charCodeAt(end) === 46)) end += 1;
        let unitEnd = end;
        while (unitEnd < text.length && isNameCode(text.charCodeAt(unitEnd))) unitEnd += 1;
        tokens.push({ kind: "number", value: Number(text.slice(index, end)), unit: text.slice(end, unitEnd) });
        index = unitEnd;
        continue;
      }
      if (isNameCode(code)) {
        let end = index + 1;
        while (end < text.length && isNameCode(text.charCodeAt(end))) end += 1;
        tokens.push({ kind: "name", text: text.slice(index, end) });
        index = end;
        continue;
      }
      if ((code === 60 || code === 62) && next === 61) {
        tokens.push({ kind: "op", text: text.slice(index, index + 2) });
        index += 2;
        continue;
      }
      tokens.push({ kind: code === 60 || code === 62 || code === 61 ? "op" : "char", text: text.charAt(index) });
      index += 1;
    }
    return tokens;
  };

  const pxOf = (token) => {
    if (!token || token.kind !== "number" || !isFinite(token.value)) return null;
    if (token.unit === "px") return token.value;
    if (token.unit === "em" || token.unit === "rem") return token.value * FONT_SIZE;
    return null;
  };
  // The first width where "width op N" changes.
  const tickOf = (op, token) => {
    const value = pxOf(token);
    if (value === null) return null;
    if (op === ">=" || op === "<") return Math.ceil(value);
    if (op === "<=" || op === ">") return Math.floor(value) + 1;
    return null;
  };
  const MIRROR = { "<": ">", ">": "<", "<=": ">=", ">=": "<=" };
  const isWidth = (token) => !!token && token.kind === "name" && token.text === "width";
  const isOp = (token) => !!token && token.kind === "op" && token.text !== "=";
  const push = (out, tick) => {
    if (tick !== null) out.push(tick);
  };

  // One parenthesised feature, with no parentheses inside it.
  const feature = (group, out) => {
    const [first, second, third, fourth, fifth] = group;
    if (group.length === 3 && first.kind === "name" && second.kind === "char" && second.text === ":") {
      if (first.text === "min-width") push(out, tickOf(">=", third));
      else if (first.text === "max-width") push(out, tickOf("<=", third));
      return;
    }
    if (group.length === 3 && isOp(second)) {
      if (isWidth(first)) push(out, tickOf(second.text, third));
      else if (isWidth(third)) push(out, tickOf(MIRROR[second.text], first));
      return;
    }
    if (group.length === 5 && isWidth(third) && isOp(second) && isOp(fourth)) {
      push(out, tickOf(MIRROR[second.text], first));
      push(out, tickOf(fourth.text, fifth));
    }
  };

  const breakpointsOf = (mediaText) => {
    const out = [];
    if (typeof mediaText !== "string" || mediaText.length > MAX_MEDIA_TEXT) return out;
    const tokens = tokenize(mediaText.toLowerCase());
    let group = null;
    for (let index = 0; index < tokens.length; index += 1) {
      const token = tokens[index];
      if (token.kind === "char" && token.text === "(") group = [];
      else if (token.kind === "char" && token.text === ")") {
        if (group) feature(group, out);
        group = null;
      } else if (group) group.push(token);
    }
    return out;
  };

  const nameOf = (rule) => {
    try {
      const constructor = rule.constructor;
      return constructor && typeof constructor.name === "string" ? constructor.name : "";
    } catch {
      return "";
    }
  };
  const typeOf = (rule) => {
    try {
      return typeof rule.type === "number" ? rule.type : 0;
    } catch {
      return 0;
    }
  };
  const GROUPS = { CSSSupportsRule: true, CSSLayerBlockRule: true, CSSScopeRule: true, CSSStyleRule: true };
  const kindOf = (rule) => {
    const name = nameOf(rule);
    if (name === "CSSContainerRule") return "";
    const type = typeOf(rule);
    if (name === "CSSImportRule" || type === 3) return "import";
    if (name === "CSSMediaRule" || type === 4) return "media";
    if (GROUPS[name] === true || type === 1 || type === 12) return "group";
    return "";
  };
  const attempt = (get) => {
    try {
      return get();
    } catch {
      return null;
    }
  };

  const collect = (doc) => {
    const marks = [];
    const visited = new Visited();
    let sheets = 0;
    let rules = 0;
    const mark = (mediaText) => {
      if (typeof mediaText !== "string" || mediaText.length > MAX_MEDIA_TEXT) return;
      const ticks = breakpointsOf(mediaText);
      for (let index = 0; index < ticks.length; index += 1) {
        const tick = ticks[index];
        if (tick >= MIN_TICK && tick <= MAX_TICK) marks[tick] = true;
      }
    };
    const visitList = (list, depth) => {
      if (!list || depth > MAX_DEPTH) return;
      const length = attempt(() => Number(list.length)) || 0;
      for (let index = 0; index < length && rules < MAX_RULES; index += 1) {
        rules += 1;
        const rule = attempt(() => list[index]);
        if (rule && typeof rule === "object") visitRule(rule, depth);
      }
    };
    const visitSheet = (sheet, depth) => {
      if (!sheet || typeof sheet !== "object" || sheets >= MAX_SHEETS || visited.has(sheet)) return;
      visited.add(sheet);
      sheets += 1;
      let list;
      try {
        list = sheet.cssRules;
      } catch {
        return;
      }
      visitList(list, depth);
    };
    const visitRule = (rule, depth) => {
      const kind = kindOf(rule);
      if (!kind) return;
      if (kind === "import" || kind === "media") mark(attempt(() => rule.media.mediaText));
      if (kind === "import") visitSheet(attempt(() => rule.styleSheet), depth + 1);
      else visitList(attempt(() => rule.cssRules), depth + 1);
    };
    const list = attempt(() => doc.styleSheets);
    const length = list ? attempt(() => Number(list.length)) || 0 : 0;
    for (let index = 0; index < length && sheets < MAX_SHEETS; index += 1) visitSheet(attempt(() => list[index]), 1);
    const widths = [];
    for (let width = MIN_TICK; width <= MAX_TICK && widths.length < MAX_TICKS; width += 1) {
      if (marks[width] === true) widths.push(width);
    }
    return widths;
  };

  return { breakpointsOf, collect };
})()`;

export const APP_BRIDGE_SOURCE = `(nonce, importer) => {
  "use strict";
  try {
    if (window.__aidenAppBridge === nonce) return;
    Object.defineProperty(window, "__aidenAppBridge", { value: nonce, configurable: true, writable: true });
  } catch {}
  const host = window.parent;
  const doc = window.document;
  const PREFIX = ${JSON.stringify(APP_BRIDGE_PREFIX)};
  if (!host || host === window) return;
  const send = (type, payload) => {
    try {
      host.postMessage(Object.assign({ type: PREFIX + type }, payload), "*");
    } catch {}
  };
${DESIGN_BRIDGE_CORE_SOURCE}
  const MAX_ROUTE = 2048;
  const MAX_MESSAGE = 500;
  const origin = () => {
    try {
      return String(window.location.origin);
    } catch {
      return "";
    }
  };
  const cut = (value, max) => {
    let text = "";
    try {
      text = String(value === undefined || value === null ? "" : value);
    } catch {}
    return text.slice(0, max);
  };
  const reactWalk = ${REACT_SOURCE_WALK_SOURCE};
  // The walk passes an AbortSignal and aborts it after 1 s (S148).
  const fetchText = (url, signal) =>
    window.fetch(url, signal ? { credentials: "same-origin", signal } : { credentials: "same-origin" }).then((response) => response.text());

  // Errors (Phase 4b, S157, S177): each takes its place in line at once, its
  // stack is mapped to the app's own source (at most 1 s), and posts leave in
  // throw order. A page that throws without end can't grow the line past 256.
  const MAX_WAITING = 256;
  const waiting = new Map();
  let nextReport = 0;
  let nextPost = 0;
  const postReports = () => {
    while (waiting.has(nextPost)) {
      const payload = waiting.get(nextPost);
      waiting.delete(nextPost);
      nextPost += 1;
      send("error", payload);
    }
  };
  const report = (kind, message, stack) => {
    if (nextReport - nextPost >= MAX_WAITING) return;
    const order = nextReport;
    nextReport += 1;
    const payload = { kind, message: cut(message, MAX_MESSAGE) };
    const mapped = stack
      ? Promise.resolve().then(() => reactWalk.mapStack(stack, origin(), fetchText)).catch(() => null)
      : Promise.resolve(null);
    mapped.then((at) => {
      if (at && typeof at.path === "string") payload.at = at.line ? { path: at.path, line: at.line } : { path: at.path };
      waiting.set(order, payload);
      postReports();
    });
  };

  // Breakpoints (S91): an unchanged list, or no breakpoints from the start,
  // isn't sent; a list that empties is sent once, as [].
  const breakpoints = ${APP_BREAKPOINTS_SOURCE};
  let sentBreakpoints = "";
  const postBreakpoints = () => {
    let widths;
    try {
      widths = breakpoints.collect(doc);
    } catch {
      return;
    }
    const key = widths.join(",");
    if (key === sentBreakpoints) return;
    sentBreakpoints = key;
    send("breakpoints", { widths });
  };

  const reportEarlyCardError = () => {
    try {
      const early = window.__aidenLastCardError;
      if (early && typeof early === "object" && !early.reportedAfterReady) {
        early.reported = true;
        early.reportedAfterReady = true;
        report("error", early.message || "Error", early.stack || null);
      }
    } catch {}
  };

  const postScroll = () => send("scroll", { x: window.scrollX || 0, y: window.scrollY || 0 });
  const onReady = () => {
    send("ready", {});
    postScroll();
    postBreakpoints();
    reportEarlyCardError();
  };
  if (doc.readyState === "complete") onReady();
  else window.addEventListener("load", onReady, { once: true });

  const postRoute = () => {
    try {
      send("route", { path: cut(window.location.pathname + window.location.search, MAX_ROUTE) });
    } catch {}
  };
  const history = window.history;
  for (const name of ["pushState", "replaceState"]) {
    const original = history && history[name];
    if (typeof original !== "function") continue;
    try {
      history[name] = function () {
        const result = original.apply(this, arguments);
        postRoute();
        return result;
      };
    } catch {}
  }
  window.addEventListener("popstate", postRoute);
  postRoute();

  // Scroll (S142): at most once per animation frame.
  let scrolling = false;
  window.addEventListener("scroll", () => {
    if (scrolling) return;
    scrolling = true;
    const next = typeof window.requestAnimationFrame === "function" ? window.requestAnimationFrame.bind(window) : (callback) => setTimeout(callback, 16);
    next(() => {
      scrolling = false;
      postScroll();
    });
  }, { passive: true });

  window.addEventListener("error", (event) => {
    const target = event.target;
    if (target && target !== window && target.nodeType === 1) {
      if (tagOf(target) === "script" && String(target.getAttribute("type") || "").toLowerCase() === "module") {
        report("module", "A module failed to load: " + cut(target.getAttribute("src"), MAX_MESSAGE));
      }
      return;
    }
    const error = event.error;
    report("error", event.message || (error && error.message) || "Error", error && error.stack);
  }, true);
  window.addEventListener("unhandledrejection", (event) => {
    let reason;
    try {
      reason = event.reason;
    } catch {}
    let message = "";
    let stack = null;
    try {
      message = reason && typeof reason === "object" && "message" in reason ? reason.message : reason;
      stack = reason && typeof reason === "object" ? reason.stack : null;
    } catch {}
    report("rejection", cut(message, MAX_MESSAGE) || "Unhandled rejection", stack);
  });
  const overlays = new WeakSet();
  const overlayText = (element) => {
    try {
      const shadow = element.shadowRoot;
      const body = shadow && shadow.querySelector(".message-body");
      return squash((body || shadow || element).textContent);
    } catch {
      return "";
    }
  };
  const checkOverlay = (node) => {
    if (!node || node.nodeType !== 1 || overlays.has(node)) return;
    const tag = tagOf(node);
    if (tag !== "vite-error-overlay" && tag !== "nextjs-portal") return;
    overlays.add(node);
    report("overlay", overlayText(node) || (tag === "vite-error-overlay" ? "Vite error overlay" : "Next.js error overlay"));
  };
  for (const node of doc.querySelectorAll("vite-error-overlay, nextjs-portal")) checkOverlay(node);

  // Mutations (Phase 4b, S153, S170, S176, S186): childList and text changes
  // count; records in or of an error overlay or the bridge's own nodes don't,
  // and neither does anything while a text edit is open or what the text-edit
  // core does (it drains the observer before it returns).
  let lastMutationAt = 0;
  let lastReportedMutationAt = 0;
  const expecting = new Map();
  const MAX_EXPECTING = 32;
  const QUIET_MS = 400;
  const EXPECT_MS = 5000;
  const MAX_SINCE_MS = 2500;
  const quietNode = (node) => {
    for (let at = node; at; at = at.parentNode) {
      if (at.nodeType !== 1) continue;
      const tag = tagOf(at);
      if (tag === "vite-error-overlay" || tag === "nextjs-portal") return true;
      if (typeof at.hasAttribute === "function" && at.hasAttribute("data-aiden-bridge")) return true;
    }
    return false;
  };
  const counts = (record) => {
    if (quietNode(record.target)) return false;
    if (record.type !== "childList") return true;
    const nodes = Array.prototype.slice.call(record.addedNodes).concat(Array.prototype.slice.call(record.removedNodes));
    return nodes.length === 0 || !nodes.every((node) => node.nodeType === 1 && quietNode(node));
  };
  const noteMutation = () => {
    lastMutationAt = Date.now();
    for (const wait of expecting.values()) wait.arm();
  };
  let textEdit = null;
  const takeRecords = (records, count) => {
    let changed = false;
    for (const record of records) {
      for (const node of record.addedNodes) checkOverlay(node);
      if (count && !changed && counts(record)) changed = true;
    }
    if (changed) noteMutation();
  };
  let observer = null;
  if (typeof window.MutationObserver === "function" && doc.documentElement) {
    observer = new window.MutationObserver((records) => takeRecords(records, !(textEdit && textEdit.editing())));
    observer.observe(doc.documentElement, { childList: true, characterData: true, subtree: true });
  }
  const drain = () => {
    if (!observer) return;
    try {
      takeRecords(observer.takeRecords(), false);
    } catch {}
  };
  const expectUpdate = (data) => {
    const requestId = data.requestId;
    if (typeof requestId !== "string" || !requestId || requestId.length > 128 || expecting.has(requestId)) return;
    if (expecting.size >= MAX_EXPECTING) return;
    const since = typeof data.sinceMs === "number" && isFinite(data.sinceMs) ? Math.min(Math.max(data.sinceMs, 0), MAX_SINCE_MS) : 0;
    const floor = Math.max(Date.now() - since, lastReportedMutationAt);
    let quiet = null;
    const answer = (changed) => {
      if (!expecting.has(requestId)) return;
      expecting.delete(requestId);
      clearTimeout(quiet);
      clearTimeout(deadline);
      if (changed) lastReportedMutationAt = Math.max(lastReportedMutationAt, lastMutationAt);
      send("settled", { requestId, changed });
    };
    const deadline = setTimeout(() => answer(lastMutationAt > Math.max(floor, lastReportedMutationAt)), EXPECT_MS);
    const wait = {
      arm: () => {
        clearTimeout(quiet);
        quiet = null;
        if (!(lastMutationAt > Math.max(floor, lastReportedMutationAt))) return;
        // Another wait may have counted this mutation while the timer ran (S176: once per save).
        quiet = setTimeout(() => {
          if (lastMutationAt > Math.max(floor, lastReportedMutationAt)) answer(true);
        }, Math.max(0, QUIET_MS - (Date.now() - lastMutationAt)));
      },
    };
    expecting.set(requestId, wait);
    wait.arm();
  };

  // HMR (D13): only the page's own Vite client, on the frame's own origin.
  try {
    const client = doc.querySelector('script[type="module"][src$="/@vite/client"]');
    if (client && typeof importer === "function") {
      const url = new window.URL(client.getAttribute("src"), window.location.href);
      if (url.origin === origin()) {
        Promise.resolve(importer(url.href)).then((module) => {
          const hot = module && typeof module.createHotContext === "function" ? module.createHotContext("/@aiden/bridge") : null;
          if (hot && typeof hot.on === "function") hot.on("vite:afterUpdate", () => {
            send("hmr", {});
            postBreakpoints();
          });
        }).catch(() => {});
      }
    }
  } catch {}

  doc.addEventListener("keydown", (event) => {
    if (textEdit && textEdit.editing()) {
      // While editing, Esc cancels and Enter commits; neither leaves the frame (S172).
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        finishTextEdit(true);
      } else if (event.key === "Enter" && !event.shiftKey) {
        event.preventDefault();
        event.stopPropagation();
        finishTextEdit(false);
      }
      return;
    }
    if (event.key === "Escape" && !event.shiftKey && !event.altKey && !event.ctrlKey && !event.metaKey) send("escape", {});
  }, true);

  // The Dark switch: put back exactly what was changed.
  const scheme = { style: null, theme: null, cls: false };
  const setScheme = (dark) => {
    const root = doc.documentElement;
    if (!root) return;
    if (dark) {
      if (!scheme.style && root.style.colorScheme !== "dark") {
        scheme.style = { prior: root.style.colorScheme || "" };
        root.style.colorScheme = "dark";
      }
      if (!scheme.theme && root.getAttribute("data-theme") !== "dark") {
        scheme.theme = { prior: root.getAttribute("data-theme") };
        root.setAttribute("data-theme", "dark");
      }
      if (!scheme.cls && !root.classList.contains("dark")) {
        scheme.cls = true;
        root.classList.add("dark");
      }
      return;
    }
    if (scheme.style) {
      if (root.style.colorScheme === "dark") root.style.colorScheme = scheme.style.prior;
      scheme.style = null;
    }
    if (scheme.theme) {
      if (root.getAttribute("data-theme") === "dark") {
        if (scheme.theme.prior === null) root.removeAttribute("data-theme");
        else root.setAttribute("data-theme", scheme.theme.prior);
      }
      scheme.theme = null;
    }
    if (scheme.cls) {
      root.classList.remove("dark");
      scheme.cls = false;
    }
  };

  const walkOf = (element) =>
    Promise.resolve()
      .then(() => reactWalk.walk(element, origin(), fetchText))
      .catch(() => ({ owners: [] }));

  // Inspect (Phase 4a): the values are read at once, so a later scroll or DOM
  // change can't move them; the walk's source joins them when it answers.
  // Text edits (Phase 4b, S163, S172): the shared core, which puts the page
  // back after any end and drains the observer before it returns.
  textEdit = (${TEXT_EDIT_CORE_SOURCE})(window, ${TEXT_EDIT_CORE_PAGE_HELPERS}, { drain });
  const inspector = (${INSPECT_CORE_SOURCE})(window, ${INSPECT_CORE_PAGE_HELPERS}, { editable: (element) => textEdit.editableAt(element) });
  let editRequest = null;
  const describeEdited = (element) => {
    const found = describe(element);
    delete found.sourcePath;
    return found;
  };
  const beginTextEdit = (data) => {
    const requestId = data.requestId;
    if (typeof requestId !== "string" || !requestId || requestId.length > 128 || textEdit.editing()) return;
    const element = inspector.selected();
    if (!element || !textEdit.begin(element)) return;
    editRequest = requestId;
    // The inspector's own outlines go; the edit outline marks the element (S171).
    outline("hover", null);
    send("edit-start", { requestId, element: describeEdited(element) });
  };
  function finishTextEdit(cancel) {
    const element = textEdit.element();
    const result = textEdit.finish(cancel);
    const requestId = editRequest;
    editRequest = null;
    if (!result || !element || requestId === null) return;
    send("edit-end", Object.assign({ requestId }, result, { element: element.isConnected ? describeEdited(element) : null }));
  }
  doc.addEventListener("paste", (event) => textEdit.paste(event), true);
  window.addEventListener("click", (event) => {
    // A link or button being edited is words: a click in it (or a Space on an
    // edited button) neither leaves the page nor reaches the page's handlers.
    const element = textEdit.element();
    if (!element || !element.contains(event.target)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  }, true);
  doc.addEventListener("focusout", (event) => {
    const element = textEdit.element();
    if (element && event.target === element) finishTextEdit(false);
  }, true);
  const sendInspected = (requestId, element, found) => {
    if (!found) {
      send("inspected", { requestId, element: null });
      return;
    }
    walkOf(element).then((source) => send("inspected", { requestId, element: Object.assign(found, { source }) }));
  };
  const inspectCommand = (type, data) => {
    if (type === "inspect-at") {
      const element = at(data.x, data.y);
      sendInspected(data.requestId, element, element ? inspector.inspect(element) : null);
    } else if (type === "inspect-root" || type === "inspect-step") {
      const found = type === "inspect-root" ? inspector.root() : inspector.step(data.step);
      sendInspected(data.requestId, inspector.selected(), found);
    } else if (type === "measure-at") {
      const element = at(data.x, data.y);
      const measured = element ? inspector.measure(element) : { target: null, contains: false };
      send("measured", { requestId: data.requestId, target: measured.target, contains: measured.contains, element: measured.element });
    } else if (type === "inspect-clear") {
      inspector.clear();
    } else return false;
    return true;
  };
  // A comment's pick (S125): the element and point are snapshot now, then the
  // walk on that same element answers, the parent with wide.
  const pickAt = (data) => {
    let element = at(data.x, data.y);
    if (element && data.wide) element = widen(element);
    outline("hover", null);
    const sx = window.scrollX || 0;
    const sy = window.scrollY || 0;
    const point = [Math.round(data.x + sx), Math.round(data.y + sy)];
    if (!element) {
      send("picked", { requestId: data.requestId, element: null, point });
      return;
    }
    const found = describe(element, true);
    delete found.sourcePath;
    walkOf(element).then((source) => send("picked", { requestId: data.requestId, element: found, point, source }));
  };
  // Tokens and the scan (Phase 5a, S217, S223): request-only, kept in this
  // closure, and answered with the request's own id.
  const tokensCore = (${TOKENS_CORE_SOURCE})(window, ${APP_SHEET_WALK_SOURCE});
  const scanCore = (${SCAN_CORE_SOURCE})(window, ${INSPECT_CORE_PAGE_HELPERS});
  const readCommand = (type, data) => {
    const requestId = data.requestId;
    if (typeof requestId !== "string" || !requestId || requestId.length > 128) return;
    if (type === "tokens-read") {
      let read = null;
      try { read = tokensCore.read(); } catch (error) { read = null; }
      send("tokens", Object.assign({ rootFontSize: 16, vars: [], truncated: true }, read, { requestId }));
    } else {
      let scanned = null;
      try { scanned = scanCore.scan(); } catch (error) { scanned = null; }
      send("scanned", Object.assign({ groups: [], elements: 0, truncated: true }, scanned, { requestId }));
    }
  };
  const sourceAt = (data) => {
    const requestId = data.requestId;
    const element = at(data.x, data.y);
    if (!element) {
      send("source", { requestId, owners: [] });
      return;
    }
    Promise.resolve()
      .then(() => reactWalk.walk(element, origin(), fetchText))
      .then((result) => send("source", Object.assign({}, result, { requestId })))
      .catch(() => send("source", { requestId, owners: [] }));
  };

  window.addEventListener("message", (event) => {
    if (event.source !== host) return;
    const data = event.data;
    if (!data || typeof data !== "object" || typeof data.type !== "string") return;
    const type = data.type.indexOf(PREFIX) === 0 ? data.type.slice(PREFIX.length) : "";
    if (!type) return;
    if (type === "pick-at") {
      pickAt(data);
      return;
    }
    if (inspectCommand(type, data) || handleCore(type, data)) return;
    if (type === "source-at") sourceAt(data);
    else if (type === "set-scheme") setScheme(data.dark === true);
    else if (type === "expect-update") expectUpdate(data);
    else if (type === "edit-begin") beginTextEdit(data);
    else if (type === "edit-finish") finishTextEdit(data.cancel === true);
    else if (type === "tokens-read" || type === "scan") readCommand(type, data);
  });
}`;

/** The expression main runs in an app frame: its value is always `undefined`. */
export function appBridgeInjection(nonce: string): string {
  return `void (${APP_BRIDGE_SOURCE})(${JSON.stringify(nonce)}, (url) => import(url))`;
}

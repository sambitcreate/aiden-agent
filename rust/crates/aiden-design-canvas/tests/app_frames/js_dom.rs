//! Lightweight pure-JS DOM, CSSOM, Window, Event, MutationObserver, and timer shim running
//! directly inside `rquickjs` so all `app_frames` behavioural tests execute the REAL shipped JS
//! scripts (`APP_BRIDGE_SOURCE`, `APP_BREAKPOINTS_SOURCE`, `REACT_SOURCE_WALK_SOURCE`,
//! `SCAN_CORE_SOURCE`, `TOKENS_CORE_SOURCE`, `APP_SHEET_WALK_SOURCE`, `DESIGN_BRIDGE_CORE_SOURCE`,
//! `INSPECT_CORE_SOURCE`, `TEXT_EDIT_CORE_SOURCE`, `app_inspect_probe_script`,
//! `app_draft_tokens_script`, `APP_EXPORT_DARK_SCRIPT`, `COMPONENT_SNAPSHOT_READY_SCRIPT`).

#![allow(dead_code)]

use aiden_design_canvas::app_frames::app_bridge_source::APP_BRIDGE_SOURCE;
use aiden_design_core::app_bridge_messages::{AppBridgeMessage, parse_app_bridge_message};
use rquickjs::{Context, Runtime};
use serde_json::Value;

const DOM_SHIM_JS: &str = r##"(function (global) {
  "use strict";

  // ---- UTF-8 TextEncoder ----
  global.TextEncoder = function TextEncoder() {};
  global.TextEncoder.prototype.encode = function encode(str) {
    const s = String(str ?? "");
    const bytes = [];
    for (let i = 0; i < s.length; i++) {
      let c = s.charCodeAt(i);
      if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length) {
        const next = s.charCodeAt(i + 1);
        if (next >= 0xdc00 && next <= 0xdfff) {
          c = 0x10000 + ((c - 0xd800) << 10) + (next - 0xdc00);
          i++;
        }
      }
      if (c < 0x80) bytes.push(c);
      else if (c < 0x800) bytes.push(0xc0 | (c >> 6), 0x80 | (c & 0x3f));
      else if (c < 0x10000) bytes.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 0x3f), 0x80 | (c & 0x3f));
      else bytes.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 0x3f), 0x80 | ((c >> 6) & 0x3f), 0x80 | (c & 0x3f));
    }
    return new Uint8Array(bytes);
  };

  // ---- Base64 atob / btoa ----
  const B64_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const B64_LOOKUP = new Int16Array(256).fill(-1);
  for (let i = 0; i < B64_CHARS.length; i++) B64_LOOKUP[B64_CHARS.charCodeAt(i)] = i;
  global.atob = function atob(input) {
    const s = String(input).replace(/[\t\n\f\r ]+/g, "");
    if (s.length % 4 === 1) throw new Error("InvalidCharacterError");
    let out = "";
    let buf = 0;
    let bits = 0;
    for (let i = 0; i < s.length; i++) {
      const ch = s.charCodeAt(i);
      if (ch === 61) break;
      const val = ch < 256 ? B64_LOOKUP[ch] : -1;
      if (val < 0) throw new Error("InvalidCharacterError");
      buf = (buf << 6) | val;
      bits += 6;
      if (bits >= 8) {
        bits -= 8;
        out += String.fromCharCode((buf >> bits) & 0xff);
      }
    }
    return out;
  };
  global.btoa = function btoa(input) {
    const s = String(input);
    let out = "";
    for (let i = 0; i < s.length; i += 3) {
      const a = s.charCodeAt(i);
      const b = i + 1 < s.length ? s.charCodeAt(i + 1) : 0;
      const c = i + 2 < s.length ? s.charCodeAt(i + 2) : 0;
      const tri = (a << 16) | (b << 8) | c;
      out += B64_CHARS[(tri >> 18) & 63];
      out += B64_CHARS[(tri >> 12) & 63];
      out += i + 1 < s.length ? B64_CHARS[(tri >> 6) & 63] : "=";
      out += i + 2 < s.length ? B64_CHARS[tri & 63] : "=";
    }
    return out;
  };

  // ---- Minimal WHATWG URL ----
  function parseUrlParts(raw, base) {
    let s = String(raw).trim();
    const schemeMatch = /^([a-zA-Z][a-zA-Z0-9+.-]*):/.exec(s);
    let protocol, rest;
    if (schemeMatch) {
      protocol = schemeMatch[1].toLowerCase() + ":";
      rest = s.slice(schemeMatch[0].length);
    } else if (base !== undefined) {
      const b = typeof base === "string" ? new URL(base) : base;
      protocol = b.protocol;
      if (s.startsWith("//")) {
        rest = s;
      } else if (s.startsWith("/")) {
        return parseUrlParts(b.origin + s);
      } else if (s.startsWith("?")) {
        return parseUrlParts(b.origin + b.pathname + s);
      } else if (s.startsWith("#")) {
        return parseUrlParts(b.origin + b.pathname + b.search + s);
      } else {
        const dir = b.pathname.replace(/\/[^/]*$/, "/");
        return parseUrlParts(b.origin + dir + s);
      }
    } else {
      throw new TypeError("Invalid URL: " + raw);
    }
    if (rest.startsWith("//")) {
      const afterSlashes = rest.slice(2);
      const pathIdx = afterSlashes.search(/[/?#]/);
      const authority = pathIdx < 0 ? afterSlashes : afterSlashes.slice(0, pathIdx);
      const tail = pathIdx < 0 ? "/" : afterSlashes.slice(pathIdx);
      let hostPort = authority;
      const atIdx = hostPort.lastIndexOf("@");
      if (atIdx >= 0) hostPort = hostPort.slice(atIdx + 1);
      let hostname = "";
      let port = "";
      if (hostPort.startsWith("[")) {
        const close = hostPort.indexOf("]");
        if (close < 0) throw new TypeError("Invalid IPv6 host");
        hostname = hostPort.slice(0, close + 1).toLowerCase();
        const rem = hostPort.slice(close + 1);
        if (rem.startsWith(":")) port = rem.slice(1);
      } else {
        const colon = hostPort.lastIndexOf(":");
        if (colon >= 0) {
          hostname = hostPort.slice(0, colon).toLowerCase();
          port = hostPort.slice(colon + 1);
        } else {
          hostname = hostPort.toLowerCase();
        }
      }
      if (!hostname) throw new TypeError("Empty host in URL: " + raw);
      if ((protocol === "http:" && port === "80") || (protocol === "https:" && port === "443")) port = "";
      const host = port ? hostname + ":" + port : hostname;
      const origin = (protocol === "http:" || protocol === "https:" || protocol === "ws:" || protocol === "wss:")
        ? protocol + "//" + host
        : "null";
      let hash = "";
      let search = "";
      let pathname = tail;
      const hashIdx = pathname.indexOf("#");
      if (hashIdx >= 0) {
        hash = pathname.slice(hashIdx);
        pathname = pathname.slice(0, hashIdx);
      }
      const qIdx = pathname.indexOf("?");
      if (qIdx >= 0) {
        search = pathname.slice(qIdx);
        pathname = pathname.slice(0, qIdx);
      }
      if (!pathname) pathname = "/";
      // Normalize dot segments
      const segs = pathname.split("/");
      const norm = [];
      for (let i = 0; i < segs.length; i++) {
        const seg = segs[i];
        if (seg === ".") continue;
        if (seg === "..") {
          if (norm.length > 1) norm.pop();
        } else {
          norm.push(seg);
        }
      }
      pathname = norm.join("/") || "/";
      if (!pathname.startsWith("/")) pathname = "/" + pathname;
      const href = protocol + "//" + host + pathname + search + hash;
      return { protocol, hostname, port, host, origin, pathname, search, hash, href };
    }
    return { protocol, hostname: "", port: "", host: "", origin: "null", pathname: rest, search: "", hash: "", href: s };
  }

  class URLShim {
    constructor(input, base) {
      const p = parseUrlParts(input, base);
      Object.assign(this, p);
    }
    toString() {
      return this.href;
    }
  }
  global.URL = URLShim;

  // ---- AbortController / AbortSignal ----
  class AbortSignalShim {
    constructor() {
      this.aborted = false;
      this.reason = undefined;
      this._listeners = [];
    }
    addEventListener(type, fn) {
      if (type === "abort" && typeof fn === "function") this._listeners.push(fn);
    }
    removeEventListener(type, fn) {
      if (type === "abort") this._listeners = this._listeners.filter((l) => l !== fn);
    }
    _fire(reason) {
      if (this.aborted) return;
      this.aborted = true;
      this.reason = reason;
      const list = this._listeners.slice();
      this._listeners = [];
      for (const fn of list) {
        try { fn({ type: "abort", target: this }); } catch {}
      }
    }
  }
  class AbortControllerShim {
    constructor() {
      this.signal = new AbortSignalShim();
    }
    abort(reason) {
      this.signal._fire(reason);
    }
  }
  global.AbortSignal = AbortSignalShim;
  global.AbortController = AbortControllerShim;

  // ---- Virtual Clock & Timers ----
  let clockNow = 10000;
  let perfNow = 0;
  let perfOverride = null;
  let nextTimerId = 1;
  const timers = new Map();
  let nextRafId = 1;
  const rafs = new Map();

  const OrigDate = global.Date;
  OrigDate.now = function now() { return clockNow; };
  global.performance = {
    now() {
      if (typeof perfOverride === "function") return perfOverride();
      return perfNow;
    },
  };
  global.__setPerfNow = (fn) => { perfOverride = fn; };
  global.__setClock = (ms) => { clockNow = ms; };
  global.__getClock = () => clockNow;
  global.__activeTimerCount = () => timers.size;

  global.setTimeout = function setTimeout(fn, ms) {
    const id = nextTimerId++;
    const delay = Math.max(0, Number(ms) || 0);
    timers.set(id, { id, fn, at: clockNow + delay });
    return id;
  };
  global.clearTimeout = function clearTimeout(id) {
    timers.delete(id);
  };
  global.requestAnimationFrame = function requestAnimationFrame(fn) {
    const id = nextRafId++;
    rafs.set(id, fn);
    return id;
  };
  global.cancelAnimationFrame = function cancelAnimationFrame(id) {
    rafs.delete(id);
  };
  global.__advanceTimers = function __advanceTimers(deltaMs) {
    const target = clockNow + Math.max(0, Number(deltaMs) || 0);
    while (true) {
      let next = null;
      for (const t of timers.values()) {
        if (t.at <= target && (!next || t.at < next.at || (t.at === next.at && t.id < next.id))) {
          next = t;
        }
      }
      if (!next) break;
      timers.delete(next.id);
      clockNow = next.at;
      next.fn();
    }
    clockNow = target;
  };
  global.__flushRaf = function __flushRaf() {
    const batch = Array.from(rafs.values());
    rafs.clear();
    for (const fn of batch) fn(clockNow);
  };

  // ---- Event & EventTarget ----
  class EventShim {
    constructor(type, init) {
      this.type = String(type);
      this.bubbles = Boolean(init && init.bubbles);
      this.cancelable = Boolean(init && init.cancelable);
      this.defaultPrevented = false;
      this._stopped = false;
      this._immediateStopped = false;
      this.target = null;
      this.currentTarget = null;
      if (init && typeof init === "object") {
        for (const k of Object.keys(init)) {
          if (!(k in this)) this[k] = init[k];
        }
      }
    }
    preventDefault() { this.defaultPrevented = true; }
    stopPropagation() { this._stopped = true; }
    stopImmediatePropagation() { this._stopped = true; this._immediateStopped = true; }
  }
  global.Event = EventShim;
  global.MessageEvent = class MessageEvent extends EventShim {
    constructor(type, init) { super(type, init); }
  };
  global.KeyboardEvent = class KeyboardEvent extends EventShim {
    constructor(type, init) { super(type, init); }
  };
  global.ErrorEvent = class ErrorEvent extends EventShim {
    constructor(type, init) { super(type, init); }
  };
  global.PromiseRejectionEvent = class PromiseRejectionEvent extends EventShim {
    constructor(type, init) { super(type, init); }
  };

  function makeEventTarget(obj) {
    obj._listeners = new Map();
    obj.addEventListener = function addEventListener(type, fn, opts) {
      if (typeof fn !== "function") return;
      const capture = typeof opts === "boolean" ? opts : Boolean(opts && opts.capture);
      const once = typeof opts === "object" && opts ? Boolean(opts.once) : false;
      let list = this._listeners.get(type);
      if (!list) { list = []; this._listeners.set(type, list); }
      list.push({ fn, capture, once });
    };
    obj.removeEventListener = function removeEventListener(type, fn, opts) {
      const capture = typeof opts === "boolean" ? opts : Boolean(opts && opts.capture);
      const list = this._listeners.get(type);
      if (!list) return;
      this._listeners.set(type, list.filter((e) => !(e.fn === fn && e.capture === capture)));
    };
    obj._invokeListeners = function _invokeListeners(event, capturePhase) {
      const list = this._listeners.get(event.type);
      if (!list) return;
      for (const entry of list.slice()) {
        if (event._immediateStopped) break;
        if (entry.capture !== capturePhase) continue;
        if (entry.once) this.removeEventListener(event.type, entry.fn, entry.capture);
        event.currentTarget = this;
        entry.fn.call(this, event);
      }
    };
    obj.dispatchEvent = function dispatchEvent(event) {
      if (!event.target) event.target = this;
      const path = [];
      let cur = this;
      while (cur) {
        path.push(cur);
        if (cur === global.document) cur = global;
        else if (cur === global) cur = null;
        else cur = cur.parentNode || null;
      }
      // Capture phase (top -> target)
      for (let i = path.length - 1; i >= 1 && !event._stopped; i--) {
        path[i]._invokeListeners(event, true);
      }
      // Target phase (both capture and bubble)
      if (!event._stopped) {
        this._invokeListeners(event, true);
        if (!event._stopped) this._invokeListeners(event, false);
      }
      // Bubble phase (parent -> top)
      if (event.bubbles) {
        for (let i = 1; i < path.length && !event._stopped; i++) {
          path[i]._invokeListeners(event, false);
        }
      }
      return !event.defaultPrevented;
    };
  }

  // ---- MutationObserver ----
  const activeObservers = new Set();
  function notifyMutations(record) {
    for (const obs of activeObservers) {
      if (obs._matches(record)) obs._enqueue(record);
    }
  }
  class MutationObserverShim {
    constructor(callback) {
      this._callback = callback;
      this._targets = [];
      this._records = [];
      this._scheduled = false;
    }
    observe(target, options) {
      this._targets.push({ target, options: options || {} });
      activeObservers.add(this);
    }
    disconnect() {
      this._targets = [];
      this._records = [];
      activeObservers.delete(this);
    }
    takeRecords() {
      const out = this._records.slice();
      this._records = [];
      return out;
    }
    _matches(record) {
      for (const entry of this._targets) {
        const opts = entry.options;
        if (record.type === "childList" && !opts.childList) continue;
        if (record.type === "characterData" && !opts.characterData) continue;
        if (record.target === entry.target) return true;
        if (opts.subtree) {
          let p = record.target.parentNode;
          while (p) {
            if (p === entry.target) return true;
            p = p.parentNode;
          }
        }
      }
      return false;
    }
    _enqueue(record) {
      this._records.push(record);
      if (!this._scheduled) {
        this._scheduled = true;
        Promise.resolve().then(() => {
          this._scheduled = false;
          const batch = this.takeRecords();
          if (batch.length > 0) this._callback(batch, this);
        });
      }
    }
  }
  global.MutationObserver = MutationObserverShim;

  // ---- CSSOM & CSS Parser ----
  function camelToKebab(name) {
    if (name.startsWith("--")) return name;
    return name.replace(/[A-Z]/g, (m) => "-" + m.toLowerCase());
  }
  function kebabToCamel(name) {
    if (name.startsWith("--")) return name;
    return name.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
  }

  function parseDeclarations(cssText) {
    const map = new Map();
    const text = String(cssText || "");
    let i = 0;
    while (i < text.length) {
      while (i < text.length && /[\s;]/.test(text[i])) i++;
      if (i >= text.length) break;
      const colon = text.indexOf(":", i);
      if (colon < 0) break;
      const prop = text.slice(i, colon).trim();
      let j = colon + 1;
      let depth = 0;
      let quote = "";
      while (j < text.length) {
        const ch = text[j];
        if (quote) {
          if (ch === "\\" && j + 1 < text.length) { j += 2; continue; }
          if (ch === quote) quote = "";
        } else if (ch === '"' || ch === "'") {
          quote = ch;
        } else if (ch === "(") {
          depth++;
        } else if (ch === ")") {
          if (depth > 0) depth--;
        } else if (ch === ";" && depth === 0) {
          break;
        }
        j++;
      }
      const val = text.slice(colon + 1, j).replace(/\s*!important\s*$/i, "").trim();
      if (prop && val) {
        const norm = prop.startsWith("--") ? prop : prop.toLowerCase();
        map.set(norm, val);
      }
      i = j + 1;
    }
    return map;
  }

  function makeCssStyleDecl(declsMap, onChange) {
    const target = {
      _map: declsMap,
      get cssText() {
        const parts = [];
        for (const [k, v] of this._map.entries()) parts.push(k + ": " + v);
        return parts.join("; ");
      },
      set cssText(val) {
        this._map.clear();
        for (const [k, v] of parseDeclarations(val).entries()) this._map.set(k, v);
        if (onChange) onChange();
      },
      getPropertyValue(prop) {
        const key = String(prop).startsWith("--") ? String(prop) : String(prop).toLowerCase();
        return this._map.get(key) || "";
      },
      setProperty(prop, value) {
        const key = String(prop).startsWith("--") ? String(prop) : String(prop).toLowerCase();
        if (value === "" || value === null || value === undefined) this._map.delete(key);
        else this._map.set(key, String(value));
        if (onChange) onChange();
      },
      removeProperty(prop) {
        const key = String(prop).startsWith("--") ? String(prop) : String(prop).toLowerCase();
        const prev = this._map.get(key) || "";
        this._map.delete(key);
        if (onChange) onChange();
        return prev;
      },
    };
    return new Proxy(target, {
      get(t, prop) {
        if (prop === "length") return t._map.size;
        if (typeof prop === "string" && /^\d+$/.test(prop)) {
          const idx = Number(prop);
          const keys = Array.from(t._map.keys());
          return idx < keys.length ? keys[idx] : undefined;
        }
        if (prop in t) return t[prop];
        if (typeof prop === "string") {
          const k = camelToKebab(prop);
          return t._map.get(k) || "";
        }
        return undefined;
      },
      set(t, prop, value) {
        if (prop === "cssText") { t.cssText = value; return true; }
        if (typeof prop === "string") {
          const k = camelToKebab(prop);
          t.setProperty(k, value);
          return true;
        }
        return false;
      },
    });
  }

  class CSSStyleRule {
    constructor(selectorText, declsMap, cssRules) {
      this.type = 1;
      this.selectorText = selectorText;
      this.style = makeCssStyleDecl(declsMap || new Map());
      this.cssRules = cssRules || [];
    }
  }
  class CSSImportRule {
    constructor(mediaText, styleSheet) {
      this.type = 3;
      this.media = { mediaText: mediaText || "" };
      this.styleSheet = styleSheet || null;
    }
  }
  class CSSMediaRule {
    constructor(mediaText, cssRules) {
      this.type = 4;
      this.media = { mediaText: mediaText || "" };
      this.cssRules = cssRules || [];
    }
  }
  class CSSSupportsRule {
    constructor(cssRules) {
      this.type = 12;
      this.cssRules = cssRules || [];
    }
  }
  class CSSLayerBlockRule {
    constructor(cssRules) {
      this.type = 0;
      this.cssRules = cssRules || [];
    }
  }
  class CSSScopeRule {
    constructor(cssRules) {
      this.type = 0;
      this.cssRules = cssRules || [];
    }
  }
  class CSSContainerRule {
    constructor(cssRules) {
      this.type = 0;
      this.cssRules = cssRules || [];
    }
  }
  class CSSStyleSheet {
    constructor(rules) {
      this.cssRules = rules || [];
    }
  }
  global.CSSStyleRule = CSSStyleRule;
  global.CSSImportRule = CSSImportRule;
  global.CSSMediaRule = CSSMediaRule;
  global.CSSSupportsRule = CSSSupportsRule;
  global.CSSLayerBlockRule = CSSLayerBlockRule;
  global.CSSScopeRule = CSSScopeRule;
  global.CSSContainerRule = CSSContainerRule;
  global.CSSStyleSheet = CSSStyleSheet;

  function stripCssComments(css) {
    return String(css || "").replace(/\/\*[\s\S]*?\*\//g, "");
  }

  function parseCssBlock(src, start, end) {
    const rules = [];
    const decls = new Map();
    let i = start;
    while (i < end) {
      while (i < end && /\s/.test(src[i])) i++;
      if (i >= end) break;
      if (src[i] === "@") {
        let j = i;
        let quote = "";
        while (j < end) {
          const ch = src[j];
          if (quote) { if (ch === quote) quote = ""; }
          else if (ch === '"' || ch === "'") quote = ch;
          else if (ch === "{" || ch === ";") break;
          j++;
        }
        const prelude = src.slice(i, j).trim();
        if (j < end && src[j] === ";") {
          const impMatch = /^@import\s+(?:url\([^)]*\)|"[^"]*"|'[^']*')\s*([\s\S]*)$/i.exec(prelude);
          if (impMatch) rules.push(new CSSImportRule(impMatch[1].trim(), null));
          i = j + 1;
          continue;
        }
        if (j < end && src[j] === "{") {
          const close = findMatchingBrace(src, j, end);
          const inner = parseCssBlock(src, j + 1, close);
          if (/^@media\b/i.test(prelude)) {
            rules.push(new CSSMediaRule(prelude.slice(6).trim(), inner.rules));
          } else if (/^@supports\b/i.test(prelude)) {
            rules.push(new CSSSupportsRule(inner.rules));
          } else if (/^@layer\b/i.test(prelude)) {
            rules.push(new CSSLayerBlockRule(inner.rules));
          } else if (/^@scope\b/i.test(prelude)) {
            rules.push(new CSSScopeRule(inner.rules));
          } else if (/^@container\b/i.test(prelude)) {
            rules.push(new CSSContainerRule(inner.rules));
          }
          i = close + 1;
          continue;
        }
        i = j + 1;
        continue;
      }
      // Scan forward to `;` or `{`
      let j = i;
      let quote = "";
      let parens = 0;
      while (j < end) {
        const ch = src[j];
        if (quote) {
          if (ch === "\\" && j + 1 < end) { j += 2; continue; }
          if (ch === quote) quote = "";
        } else if (ch === '"' || ch === "'") quote = ch;
        else if (ch === "(") parens++;
        else if (ch === ")" && parens > 0) parens--;
        else if (parens === 0 && (ch === ";" || ch === "{")) break;
        j++;
      }
      if (j < end && src[j] === "{") {
        const sel = src.slice(i, j).trim();
        const close = findMatchingBrace(src, j, end);
        const inner = parseCssBlock(src, j + 1, close);
        rules.push(new CSSStyleRule(sel, inner.decls, inner.rules));
        i = close + 1;
      } else {
        const chunk = src.slice(i, j).trim();
        const colon = chunk.indexOf(":");
        if (colon > 0) {
          const prop = chunk.slice(0, colon).trim();
          const val = chunk.slice(colon + 1).replace(/\s*!important\s*$/i, "").trim();
          if (prop && val) {
            const norm = prop.startsWith("--") ? prop : prop.toLowerCase();
            decls.set(norm, val);
          }
        }
        i = j + 1;
      }
    }
    return { rules, decls };
  }

  function findMatchingBrace(src, openIdx, end) {
    let depth = 0;
    let quote = "";
    for (let i = openIdx; i < end; i++) {
      const ch = src[i];
      if (quote) {
        if (ch === "\\" && i + 1 < end) { i++; continue; }
        if (ch === quote) quote = "";
      } else if (ch === '"' || ch === "'") quote = ch;
      else if (ch === "{") depth++;
      else if (ch === "}") {
        depth--;
        if (depth === 0) return i;
      }
    }
    return end;
  }

  function parseStylesheet(cssText) {
    const clean = stripCssComments(cssText);
    return new CSSStyleSheet(parseCssBlock(clean, 0, clean.length).rules);
  }

  // ---- CSS Selector Engine ----
  function splitSelectorList(sel) {
    const out = [];
    let cur = "";
    let bracket = 0;
    let paren = 0;
    let quote = "";
    for (let i = 0; i < sel.length; i++) {
      const ch = sel[i];
      if (quote) {
        cur += ch;
        if (ch === quote) quote = "";
      } else if (ch === '"' || ch === "'") {
        quote = ch; cur += ch;
      } else if (ch === "[") { bracket++; cur += ch; }
      else if (ch === "]") { bracket--; if (bracket < 0) throw new SyntaxError("Invalid selector"); cur += ch; }
      else if (ch === "(") { paren++; cur += ch; }
      else if (ch === ")") { paren--; if (paren < 0) throw new SyntaxError("Invalid selector"); cur += ch; }
      else if (ch === "," && bracket === 0 && paren === 0) {
        const t = cur.trim();
        if (!t) throw new SyntaxError("Invalid selector");
        out.push(t);
        cur = "";
      } else cur += ch;
    }
    if (bracket !== 0 || paren !== 0 || quote) throw new SyntaxError("Invalid selector");
    const last = cur.trim();
    if (!last) throw new SyntaxError("Invalid selector");
    out.push(last);
    return out;
  }

  function parseComplexSelector(sel) {
    const tokens = [];
    let i = 0;
    const n = sel.length;
    while (i < n) {
      let hadSpace = false;
      while (i < n && /\s/.test(sel[i])) { hadSpace = true; i++; }
      if (i >= n) break;
      const ch = sel[i];
      if (ch === ">" || ch === "+" || ch === "~") {
        if (tokens.length === 0 || tokens[tokens.length - 1].kind === "comb") {
          throw new SyntaxError("Invalid selector combinator");
        }
        tokens.push({ kind: "comb", op: ch });
        i++;
        continue;
      }
      if (hadSpace && tokens.length > 0 && tokens[tokens.length - 1].kind !== "comb") {
        tokens.push({ kind: "comb", op: " " });
      }
      const compound = parseCompound(sel, i);
      if (compound.next === i) throw new SyntaxError("Invalid selector at " + sel.slice(i));
      tokens.push({ kind: "compound", parts: compound.parts });
      i = compound.next;
    }
    if (tokens.length === 0 || tokens[tokens.length - 1].kind === "comb") {
      throw new SyntaxError("Invalid selector");
    }
    return tokens;
  }

  function parseCompound(sel, start) {
    let i = start;
    const n = sel.length;
    const parts = [];
    while (i < n && !/[\s>+~]/.test(sel[i])) {
      const ch = sel[i];
      if (ch === "*") {
        parts.push({ type: "any" });
        i++;
      } else if (ch === "#") {
        const m = /^#([A-Za-z0-9_-]+)/.exec(sel.slice(i));
        if (!m) throw new SyntaxError("Invalid id selector");
        parts.push({ type: "id", value: m[1] });
        i += m[0].length;
      } else if (ch === ".") {
        const m = /^\.([A-Za-z0-9_-]+)/.exec(sel.slice(i));
        if (!m) throw new SyntaxError("Invalid class selector");
        parts.push({ type: "class", value: m[1] });
        i += m[0].length;
      } else if (ch === "[") {
        const m = /^\[([A-Za-z0-9_:-]+)(?:([~|^$*]?=)(?:"([^"]*)"|'([^']*)'|([^\]]*)))?\]/.exec(sel.slice(i));
        if (!m) throw new SyntaxError("Invalid attr selector");
        const val = m[3] !== undefined ? m[3] : m[4] !== undefined ? m[4] : m[5];
        parts.push({ type: "attr", name: m[1].toLowerCase(), op: m[2] || "", value: val });
        i += m[0].length;
      } else if (ch === ":") {
        const m = /^:([a-z-]+)(?:\(([^)]*)\))?/i.exec(sel.slice(i));
        if (!m) throw new SyntaxError("Invalid pseudo selector");
        const pseudo = m[1].toLowerCase();
        if (!["root", "host", "first-child", "last-child", "nth-of-type", "focus", "hover"].includes(pseudo)) {
          throw new SyntaxError("Unknown pseudo selector :" + pseudo);
        }
        parts.push({ type: "pseudo", name: pseudo, arg: m[2] });
        i += m[0].length;
      } else if (/[A-Za-z]/.test(ch)) {
        const m = /^([A-Za-z][A-Za-z0-9_-]*)/.exec(sel.slice(i));
        if (!m) throw new SyntaxError("Invalid tag selector");
        parts.push({ type: "tag", value: m[1].toLowerCase() });
        i += m[0].length;
      } else {
        throw new SyntaxError("Unexpected selector char: " + ch);
      }
    }
    return { parts, next: i };
  }

  function matchesCompound(el, parts) {
    if (!el || el.nodeType !== 1) return false;
    for (const p of parts) {
      if (p.type === "any") continue;
      if (p.type === "tag") {
        if (el._tag !== p.value) return false;
      } else if (p.type === "id") {
        if (el.getAttribute("id") !== p.value) return false;
      } else if (p.type === "class") {
        const cls = (el.getAttribute("class") || "").split(/\s+/);
        if (!cls.includes(p.value)) return false;
      } else if (p.type === "attr") {
        if (!el.hasAttribute(p.name)) return false;
        if (p.op) {
          const actual = el.getAttribute(p.name) || "";
          if (p.op === "=" && actual !== p.value) return false;
          if (p.op === "$=" && !actual.endsWith(p.value)) return false;
          if (p.op === "^=" && !actual.startsWith(p.value)) return false;
          if (p.op === "*=" && !actual.includes(p.value)) return false;
          if (p.op === "~=" && !actual.split(/\s+/).includes(p.value)) return false;
          if (p.op === "|=" && !(actual === p.value || actual.startsWith(p.value + "-"))) return false;
        }
      } else if (p.type === "pseudo") {
        if (p.name === "root") {
          if (!el.ownerDocument || el !== el.ownerDocument.documentElement) return false;
        } else if (p.name === "host") {
          return false;
        } else if (p.name === "first-child") {
          if (!el.parentElement || el.parentElement.firstElementChild !== el) return false;
        } else if (p.name === "last-child") {
          if (!el.parentElement || el.parentElement.lastElementChild !== el) return false;
        } else if (p.name === "nth-of-type") {
          const wanted = Number(String(p.arg || "").trim());
          if (!Number.isInteger(wanted) || wanted < 1) return false;
          const parent = el.parentElement;
          if (!parent) return false;
          const same = parent.children.filter((c) => c._tag === el._tag);
          if (same.indexOf(el) + 1 !== wanted) return false;
        }
      }
    }
    return true;
  }

  function matchesComplex(el, tokens, idx) {
    const tok = tokens[idx];
    if (!matchesCompound(el, tok.parts)) return false;
    if (idx === 0) return true;
    const comb = tokens[idx - 1].op;
    if (comb === ">") {
      return el.parentElement ? matchesComplex(el.parentElement, tokens, idx - 2) : false;
    }
    if (comb === " ") {
      let p = el.parentElement;
      while (p) {
        if (matchesComplex(p, tokens, idx - 2)) return true;
        p = p.parentElement;
      }
      return false;
    }
    if (comb === "+") {
      return el.previousElementSibling ? matchesComplex(el.previousElementSibling, tokens, idx - 2) : false;
    }
    if (comb === "~") {
      let s = el.previousElementSibling;
      while (s) {
        if (matchesComplex(s, tokens, idx - 2)) return true;
        s = s.previousElementSibling;
      }
      return false;
    }
    return false;
  }

  function parseSelectorList(selector) {
    return splitSelectorList(String(selector)).map(parseComplexSelector);
  }

  function matchesParsedList(el, list) {
    for (const tokens of list) {
      if (matchesComplex(el, tokens, tokens.length - 1)) return true;
    }
    return false;
  }

  // ---- DOM Nodes ----
  const VOID_TAGS = new Set(["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"]);
  const INLINE_TAGS = new Set(["span", "a", "strong", "em", "b", "i", "u", "small", "label", "code", "mark", "time", "q", "cite", "img", "button", "input"]);

  function escapeHtml(s) {
    return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }
  function escapeAttr(s) {
    return String(s).replace(/&/g, "&amp;").replace(/"/g, "&quot;");
  }
  function decodeEntities(s) {
    return String(s)
      .replace(/&nbsp;/g, "\u00a0")
      .replace(/&lt;/g, "<")
      .replace(/&gt;/g, ">")
      .replace(/&quot;/g, '"')
      .replace(/&#39;/g, "'")
      .replace(/&amp;/g, "&");
  }

  class NodeShim {
    constructor(nodeType, ownerDocument) {
      this.nodeType = nodeType;
      this.ownerDocument = ownerDocument;
      this.parentNode = null;
      this.childNodes = [];
      makeEventTarget(this);
    }
    get parentElement() {
      return this.parentNode && this.parentNode.nodeType === 1 ? this.parentNode : null;
    }
    get isConnected() {
      let p = this;
      while (p) {
        if (p === this.ownerDocument) return true;
        p = p.parentNode;
      }
      return false;
    }
    get firstChild() { return this.childNodes[0] || null; }
    get lastChild() { return this.childNodes[this.childNodes.length - 1] || null; }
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
    get children() { return this.childNodes.filter((c) => c.nodeType === 1); }
    get firstElementChild() { return this.children[0] || null; }
    get lastElementChild() { const c = this.children; return c[c.length - 1] || null; }
    get nextElementSibling() {
      let s = this.nextSibling;
      while (s) { if (s.nodeType === 1) return s; s = s.nextSibling; }
      return null;
    }
    get previousElementSibling() {
      let s = this.previousSibling;
      while (s) { if (s.nodeType === 1) return s; s = s.previousSibling; }
      return null;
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
      return this.insertBefore(child, null);
    }
    insertBefore(child, ref) {
      if (child.parentNode) child.parentNode.removeChild(child);
      child.parentNode = this;
      if (ref) {
        const idx = this.childNodes.indexOf(ref);
        if (idx >= 0) this.childNodes.splice(idx, 0, child);
        else this.childNodes.push(child);
      } else {
        this.childNodes.push(child);
      }
      notifyMutations({ type: "childList", target: this, addedNodes: [child], removedNodes: [] });
      return child;
    }
    removeChild(child) {
      const idx = this.childNodes.indexOf(child);
      if (idx < 0) return child;
      this.childNodes.splice(idx, 1);
      child.parentNode = null;
      notifyMutations({ type: "childList", target: this, addedNodes: [], removedNodes: [child] });
      return child;
    }
    remove() {
      if (this.parentNode) this.parentNode.removeChild(this);
    }
    replaceChildren(...nodes) {
      const removed = this.childNodes.slice();
      for (const old of removed) old.parentNode = null;
      this.childNodes = [];
      const added = [];
      for (const n of nodes) {
        const child = typeof n === "string" ? this.ownerDocument.createTextNode(n) : n;
        if (child.parentNode) {
          const i = child.parentNode.childNodes.indexOf(child);
          if (i >= 0) child.parentNode.childNodes.splice(i, 1);
        }
        child.parentNode = this;
        this.childNodes.push(child);
        added.push(child);
      }
      if (removed.length > 0 || added.length > 0) {
        notifyMutations({ type: "childList", target: this, addedNodes: added, removedNodes: removed });
      }
    }
    normalize() {
      let i = 0;
      while (i < this.childNodes.length) {
        const c = this.childNodes[i];
        if (c.nodeType === 3) {
          if (c._data === "") {
            this.childNodes.splice(i, 1);
            c.parentNode = null;
            continue;
          }
          while (i + 1 < this.childNodes.length && this.childNodes[i + 1].nodeType === 3) {
            const next = this.childNodes[i + 1];
            c._data += next._data;
            this.childNodes.splice(i + 1, 1);
            next.parentNode = null;
          }
        } else if (c.nodeType === 1) {
          c.normalize();
        }
        i++;
      }
    }
  }

  class TextShim extends NodeShim {
    constructor(data, ownerDocument) {
      super(3, ownerDocument);
      this._data = String(data ?? "");
    }
    get nodeName() { return "#text"; }
    get data() { return this._data; }
    set data(val) {
      const next = String(val ?? "");
      if (next !== this._data) {
        const prev = this._data;
        this._data = next;
        notifyMutations({ type: "characterData", target: this, oldValue: prev, addedNodes: [], removedNodes: [] });
      }
    }
    get nodeValue() { return this._data; }
    set nodeValue(val) { this.data = val; }
    get textContent() { return this._data; }
    set textContent(val) { this.data = val; }
    cloneNode() { return new TextShim(this._data, this.ownerDocument); }
  }

  class CommentShim extends NodeShim {
    constructor(data, ownerDocument) {
      super(8, ownerDocument);
      this._data = String(data ?? "");
    }
    get nodeName() { return "#comment"; }
    get data() { return this._data; }
    set data(val) { this._data = String(val ?? ""); }
    get nodeValue() { return this._data; }
    get textContent() { return this._data; }
    cloneNode() { return new CommentShim(this._data, this.ownerDocument); }
  }

  class ElementShim extends NodeShim {
    constructor(tag, ownerDocument) {
      super(1, ownerDocument);
      this._tag = String(tag).toLowerCase();
      this.tagName = this._tag.toUpperCase();
      this.nodeName = this.tagName;
      this._attrs = new Map();
      this._styleMap = new Map();
      this._rect = null;
      this.shadowRoot = null;
      this.style = makeCssStyleDecl(this._styleMap, () => {
        const text = this.style.cssText;
        if (text) this._attrs.set("style", text);
        else this._attrs.delete("style");
      });
      this.classList = {
        add: (...names) => {
          const cur = (this.getAttribute("class") || "").split(/\s+/).filter(Boolean);
          for (const nm of names) if (nm && !cur.includes(nm)) cur.push(nm);
          this.setAttribute("class", cur.join(" "));
        },
        remove: (...names) => {
          const cur = (this.getAttribute("class") || "").split(/\s+/).filter((c) => c && !names.includes(c));
          if (cur.length === 0) this.removeAttribute("class");
          else this.setAttribute("class", cur.join(" "));
        },
        contains: (name) => (this.getAttribute("class") || "").split(/\s+/).includes(name),
      };
    }
    get id() { return this.getAttribute("id") || ""; }
    set id(v) { this.setAttribute("id", String(v)); }
    get className() { return this.getAttribute("class") || ""; }
    set className(v) { this.setAttribute("class", String(v)); }
    get src() { return this.getAttribute("src") || ""; }
    set src(v) { this.setAttribute("src", String(v)); }
    get href() { return this.getAttribute("href") || ""; }
    set href(v) { this.setAttribute("href", String(v)); }
    getAttribute(name) {
      const k = String(name).toLowerCase();
      return this._attrs.has(k) ? this._attrs.get(k) : null;
    }
    hasAttribute(name) { return this._attrs.has(String(name).toLowerCase()); }
    setAttribute(name, value) {
      const k = String(name).toLowerCase();
      const v = String(value);
      this._attrs.set(k, v);
      if (k === "style") {
        this._styleMap.clear();
        for (const [pk, pv] of parseDeclarations(v).entries()) this._styleMap.set(pk, pv);
      }
    }
    removeAttribute(name) {
      const k = String(name).toLowerCase();
      this._attrs.delete(k);
      if (k === "style") this._styleMap.clear();
    }
    get textContent() {
      let out = "";
      for (const c of this.childNodes) {
        if (c.nodeType === 3) out += c._data;
        else if (c.nodeType === 1) out += c.textContent;
      }
      return out;
    }
    set textContent(val) {
      const s = String(val ?? "");
      if (s === "") this.replaceChildren();
      else this.replaceChildren(this.ownerDocument.createTextNode(s));
    }
    get innerText() { return this.textContent; }
    set innerText(val) { this.textContent = val; }
    get innerHTML() {
      let out = "";
      for (const c of this.childNodes) {
        if (c.nodeType === 3) out += escapeHtml(c._data);
        else if (c.nodeType === 8) out += "<!--" + c._data + "-->";
        else if (c.nodeType === 1) out += c.outerHTML;
      }
      return out;
    }
    set innerHTML(html) {
      const nodes = parseHtmlFragment(String(html ?? ""), this.ownerDocument);
      this.replaceChildren(...nodes);
    }
    get outerHTML() {
      let attrs = "";
      for (const [k, v] of this._attrs.entries()) attrs += " " + k + '="' + escapeAttr(v) + '"';
      if (VOID_TAGS.has(this._tag)) return "<" + this._tag + attrs + ">";
      return "<" + this._tag + attrs + ">" + this.innerHTML + "</" + this._tag + ">";
    }
    cloneNode(deep) {
      const copy = new ElementShim(this._tag, this.ownerDocument);
      for (const [k, v] of this._attrs.entries()) copy.setAttribute(k, v);
      if (deep) {
        for (const c of this.childNodes) copy.appendChild(c.cloneNode(true));
      }
      return copy;
    }
    getBoundingClientRect() {
      const sx = global.scrollX || 0;
      const sy = global.scrollY || 0;
      const b = this._rect || { x: 0, y: 0, w: 0, h: 0 };
      const left = b.x - sx;
      const top = b.y - sy;
      return { left, top, right: left + b.w, bottom: top + b.h, width: b.w, height: b.h, x: left, y: top };
    }
    focus() {
      if (this.ownerDocument) this.ownerDocument.activeElement = this;
    }
    matches(selector) {
      return matchesParsedList(this, parseSelectorList(selector));
    }
    closest(selector) {
      const list = parseSelectorList(selector);
      let cur = this;
      while (cur && cur.nodeType === 1) {
        if (matchesParsedList(cur, list)) return cur;
        cur = cur.parentElement;
      }
      return null;
    }
    querySelectorAll(selector) {
      const list = parseSelectorList(selector);
      const out = [];
      const walk = (node) => {
        for (const c of node.childNodes) {
          if (c.nodeType === 1) {
            if (matchesParsedList(c, list)) out.push(c);
            walk(c);
          }
        }
      };
      walk(this);
      return out;
    }
    querySelector(selector) {
      return this.querySelectorAll(selector)[0] || null;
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
  }

  // ---- HTML Parser ----
  function parseHtmlFragment(html, doc) {
    const root = new ElementShim("fragment", doc);
    const stack = [root];
    let i = 0;
    const n = html.length;
    while (i < n) {
      const lt = html.indexOf("<", i);
      if (lt < 0) {
        const text = decodeEntities(html.slice(i));
        if (text) stack[stack.length - 1].childNodes.push(assignParent(new TextShim(text, doc), stack[stack.length - 1]));
        break;
      }
      if (lt > i) {
        const text = decodeEntities(html.slice(i, lt));
        if (text) stack[stack.length - 1].childNodes.push(assignParent(new TextShim(text, doc), stack[stack.length - 1]));
      }
      if (html.startsWith("<!--", lt)) {
        const end = html.indexOf("-->", lt + 4);
        const body = end < 0 ? html.slice(lt + 4) : html.slice(lt + 4, end);
        stack[stack.length - 1].childNodes.push(assignParent(new CommentShim(body, doc), stack[stack.length - 1]));
        i = end < 0 ? n : end + 3;
        continue;
      }
      if (/^<!doctype/i.test(html.slice(lt, lt + 9))) {
        const gt = html.indexOf(">", lt);
        i = gt < 0 ? n : gt + 1;
        continue;
      }
      if (html[lt + 1] === "/") {
        const gt = html.indexOf(">", lt);
        const closeTag = (gt < 0 ? html.slice(lt + 2) : html.slice(lt + 2, gt)).trim().toLowerCase();
        for (let s = stack.length - 1; s >= 1; s--) {
          if (stack[s]._tag === closeTag) { stack.length = s; break; }
        }
        i = gt < 0 ? n : gt + 1;
        continue;
      }
      const tagMatch = /^<([A-Za-z][A-Za-z0-9:-]*)/.exec(html.slice(lt));
      if (!tagMatch) {
        stack[stack.length - 1].childNodes.push(assignParent(new TextShim("<", doc), stack[stack.length - 1]));
        i = lt + 1;
        continue;
      }
      const tag = tagMatch[1].toLowerCase();
      const el = new ElementShim(tag, doc);
      let j = lt + tagMatch[0].length;
      let selfClose = false;
      while (j < n) {
        while (j < n && /\s/.test(html[j])) j++;
        if (j >= n) break;
        if (html[j] === ">") { j++; break; }
        if (html[j] === "/" && html[j + 1] === ">") { selfClose = true; j += 2; break; }
        const am = /^([A-Za-z0-9_:-]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/.exec(html.slice(j));
        if (!am) { j++; continue; }
        const val = am[2] !== undefined ? decodeEntities(am[2]) : am[3] !== undefined ? decodeEntities(am[3]) : am[4] !== undefined ? decodeEntities(am[4]) : "";
        el.setAttribute(am[1], val);
        j += am[0].length;
      }
      const parent = stack[stack.length - 1];
      parent.childNodes.push(assignParent(el, parent));
      i = j;
      if (tag === "style" || tag === "script") {
        if (!selfClose) {
          const closeRe = new RegExp("</" + tag + "\\s*>", "i");
          const m = closeRe.exec(html.slice(i));
          const body = m ? html.slice(i, i + m.index) : html.slice(i);
          if (body) el.childNodes.push(assignParent(new TextShim(body, doc), el));
          i = m ? i + m.index + m[0].length : n;
        }
      } else if (!selfClose && !VOID_TAGS.has(tag)) {
        stack.push(el);
      }
    }
    for (const c of root.childNodes) c.parentNode = null;
    return root.childNodes;
  }

  function assignParent(node, parent) {
    node.parentNode = parent;
    return node;
  }

  // ---- Document ----
  class DocumentShim extends NodeShim {
    constructor() {
      super(9, null);
      this.ownerDocument = this;
      this.readyState = "loading";
      this.activeElement = null;
      this.fonts = { ready: Promise.resolve() };
      this._extraSheets = [];
      this._extraRootComputed = new Map();
      this._listExtraRootComputed = true;
      this._pointedSelector = null;
      this._pointedElement = null;
      this._execCommand = null;
    }
    get documentElement() {
      return this.childNodes.find((c) => c.nodeType === 1 && c._tag === "html") || null;
    }
    get head() {
      const root = this.documentElement;
      return root ? root.children.find((c) => c._tag === "head") || null : null;
    }
    get body() {
      const root = this.documentElement;
      return root ? root.children.find((c) => c._tag === "body") || null : null;
    }
    get styleSheets() {
      const sheets = [];
      for (const st of this.getElementsByTagName("style")) {
        if (!st._parsedSheet || st._parsedText !== st.textContent) {
          st._parsedText = st.textContent;
          st._parsedSheet = parseStylesheet(st.textContent);
        }
        sheets.push(st._parsedSheet);
      }
      for (const s of this._extraSheets) sheets.push(s);
      return sheets;
    }
    createElement(tag) { return new ElementShim(tag, this); }
    createTextNode(data) { return new TextShim(data, this); }
    createTreeWalker(root, whatToShow) {
      const mask = whatToShow === undefined ? 0xffffffff : Number(whatToShow);
      const nodes = [];
      const walk = (n) => {
        for (const c of n.childNodes) {
          const bit = 1 << (c.nodeType - 1);
          if ((mask & bit) !== 0) nodes.push(c);
          walk(c);
        }
      };
      walk(root);
      let idx = -1;
      return {
        nextNode() {
          idx += 1;
          return idx < nodes.length ? nodes[idx] : null;
        },
      };
    }
    querySelectorAll(sel) {
      const list = parseSelectorList(sel);
      const out = [];
      const walk = (node) => {
        for (const c of node.childNodes) {
          if (c.nodeType === 1) {
            if (matchesParsedList(c, list)) out.push(c);
            walk(c);
          }
        }
      };
      walk(this);
      return out;
    }
    querySelector(sel) { return this.querySelectorAll(sel)[0] || null; }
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
    elementFromPoint(x, y) {
      if (this._pointedElement) return this._pointedElement;
      if (this._pointedSelector) return this.querySelector(this._pointedSelector);
      // Hit-test elements with boxes (deepest/last in tree order wins)
      let hit = null;
      const walk = (node) => {
        for (const c of node.childNodes) {
          if (c.nodeType === 1) {
            if (c._rect && !c.hasAttribute("data-aiden-bridge")) {
              const r = c.getBoundingClientRect();
              if (x >= r.left && x < r.right && y >= r.top && y < r.bottom) hit = c;
            }
            walk(c);
          }
        }
      };
      if (this.body) walk(this.body);
      return hit;
    }
    execCommand(cmd, showUi, value) {
      if (typeof this._execCommand === "function") return this._execCommand(cmd, showUi, value);
      return false;
    }
  }

  // ---- Computed Style ----
  const INHERITED_PROPS = new Set(["color", "font-family", "font-size", "font-weight", "line-height", "letter-spacing", "visibility"]);

  function expandShorthands(map) {
    const out = new Map(map);
    if (out.has("padding")) {
      const parts = out.get("padding").split(/\s+/).filter(Boolean);
      const [t, r, b, l] = parts.length === 1 ? [parts[0], parts[0], parts[0], parts[0]]
        : parts.length === 2 ? [parts[0], parts[1], parts[0], parts[1]]
        : parts.length === 3 ? [parts[0], parts[1], parts[2], parts[1]]
        : [parts[0] || "0px", parts[1] || "0px", parts[2] || "0px", parts[3] || "0px"];
      if (!out.has("padding-top")) out.set("padding-top", t);
      if (!out.has("padding-right")) out.set("padding-right", r);
      if (!out.has("padding-bottom")) out.set("padding-bottom", b);
      if (!out.has("padding-left")) out.set("padding-left", l);
    }
    if (out.has("border-radius")) {
      const parts = out.get("border-radius").split(/\s+/).filter(Boolean);
      const [tl, tr, br, bl] = parts.length === 1 ? [parts[0], parts[0], parts[0], parts[0]]
        : parts.length === 2 ? [parts[0], parts[1], parts[0], parts[1]]
        : parts.length === 3 ? [parts[0], parts[1], parts[2], parts[1]]
        : [parts[0] || "0px", parts[1] || "0px", parts[2] || "0px", parts[3] || "0px"];
      if (!out.has("border-top-left-radius")) out.set("border-top-left-radius", tl);
      if (!out.has("border-top-right-radius")) out.set("border-top-right-radius", tr);
      if (!out.has("border-bottom-right-radius")) out.set("border-bottom-right-radius", br);
      if (!out.has("border-bottom-left-radius")) out.set("border-bottom-left-radius", bl);
    }
    if (out.has("gap")) {
      const parts = out.get("gap").split(/\s+/).filter(Boolean);
      const row = parts[0] || "normal";
      const col = parts[1] || row;
      if (!out.has("row-gap")) out.set("row-gap", row);
      if (!out.has("column-gap")) out.set("column-gap", col);
    }
    return out;
  }

  function collectMatchingRules(doc, el, target) {
    const visited = new WeakSet();
    const visitRules = (rules) => {
      if (!rules) return;
      for (let i = 0; i < rules.length; i++) {
        const r = rules[i];
        if (!r || typeof r !== "object") continue;
        if (r instanceof CSSImportRule || r.type === 3) {
          visitSheet(r.styleSheet);
        } else if (r instanceof CSSStyleRule || r.type === 1) {
          let matched = false;
          try { matched = el.matches(r.selectorText); } catch {}
          if (matched && r.style && r.style._map) {
            for (const [k, v] of r.style._map.entries()) target.set(k, v);
          }
          if (r.cssRules) visitRules(r.cssRules);
        } else if (r.cssRules) {
          visitRules(r.cssRules);
        }
      }
    };
    const visitSheet = (sheet) => {
      if (!sheet || typeof sheet !== "object" || visited.has(sheet)) return;
      visited.add(sheet);
      let rules;
      try { rules = sheet.cssRules; } catch { return; }
      visitRules(rules);
    };
    for (const s of doc.styleSheets) visitSheet(s);
  }

  function computeRawStyle(el) {
    const doc = el.ownerDocument;
    const inherited = el.parentElement ? computeRawStyle(el.parentElement) : new Map();
    const own = new Map();
    for (const [k, v] of inherited.entries()) {
      if (k.startsWith("--") || INHERITED_PROPS.has(k)) own.set(k, v);
    }
    if (doc) collectMatchingRules(doc, el, own);
    for (const [k, v] of el._styleMap.entries()) own.set(k, v);
    if (doc && el === doc.documentElement) {
      for (const [k, v] of doc._extraRootComputed.entries()) own.set(k, v);
    }
    const expanded = expandShorthands(own);
    if (!expanded.has("display")) expanded.set("display", INLINE_TAGS.has(el._tag) ? "inline" : "block");
    if (!expanded.has("visibility")) expanded.set("visibility", "visible");
    if (!expanded.has("font-size")) expanded.set("font-size", "16px");
    if (!expanded.has("font-weight")) expanded.set("font-weight", "400");
    if (!expanded.has("line-height")) expanded.set("line-height", "normal");
    if (!expanded.has("letter-spacing")) expanded.set("letter-spacing", "normal");
    if (!expanded.has("padding-top")) expanded.set("padding-top", "0px");
    if (!expanded.has("padding-right")) expanded.set("padding-right", "0px");
    if (!expanded.has("padding-bottom")) expanded.set("padding-bottom", "0px");
    if (!expanded.has("padding-left")) expanded.set("padding-left", "0px");
    if (!expanded.has("row-gap")) expanded.set("row-gap", "normal");
    if (!expanded.has("column-gap")) expanded.set("column-gap", "normal");
    if (!expanded.has("border-top-left-radius")) expanded.set("border-top-left-radius", "0px");
    if (!expanded.has("border-top-right-radius")) expanded.set("border-top-right-radius", "0px");
    if (!expanded.has("border-bottom-right-radius")) expanded.set("border-bottom-right-radius", "0px");
    if (!expanded.has("border-bottom-left-radius")) expanded.set("border-bottom-left-radius", "0px");
    if (!expanded.has("color")) expanded.set("color", "rgb(0, 0, 0)");
    if (!expanded.has("background-color")) expanded.set("background-color", "rgba(0, 0, 0, 0)");
    return expanded;
  }

  global.getComputedStyle = function getComputedStyle(el) {
    const map = computeRawStyle(el);
    const doc = el.ownerDocument;
    const listedKeys = Array.from(map.keys()).filter((k) => {
      if (doc && el === doc.documentElement && !doc._listExtraRootComputed && doc._extraRootComputed.has(k)) {
        return false;
      }
      return true;
    });
    const base = {
      getPropertyValue(prop) {
        const k = String(prop).startsWith("--") ? String(prop) : String(prop).toLowerCase();
        return map.get(k) || "";
      },
    };
    return new Proxy(base, {
      get(t, prop) {
        if (prop === "length") return listedKeys.length;
        if (typeof prop === "string" && /^\d+$/.test(prop)) return listedKeys[Number(prop)];
        if (prop in t) return t[prop];
        if (typeof prop === "string") return map.get(camelToKebab(prop)) || "";
        return undefined;
      },
    });
  };

  // ---- Window / Location / History / Host ----
  global.window = global;
  global.self = global;
  global.scrollX = 0;
  global.scrollY = 0;
  global.innerWidth = 1280;
  global.innerHeight = 800;
  global.__aidenMessages = [];
  global.parent = {
    postMessage(msg, _origin) {
      global.__aidenMessages.push(JSON.parse(JSON.stringify(msg)));
    },
  };
  makeEventTarget(global);

  function setLocationFromUrl(urlStr) {
    const u = new URL(urlStr);
    global.location = {
      href: u.href,
      origin: u.origin,
      protocol: u.protocol,
      hostname: u.hostname,
      port: u.port,
      host: u.host,
      pathname: u.pathname,
      search: u.search,
      hash: u.hash,
    };
  }
  setLocationFromUrl("http://127.0.0.1:5173/");

  global.history = {
    pushState(_state, _title, url) {
      if (url !== undefined && url !== null) {
        const next = new URL(String(url), global.location.href);
        setLocationFromUrl(next.href);
      }
    },
    replaceState(_state, _title, url) {
      if (url !== undefined && url !== null) {
        const next = new URL(String(url), global.location.href);
        setLocationFromUrl(next.href);
      }
    },
  };

  global.__fetchHandler = null;
  global.fetch = function fetch(url, opts) {
    if (typeof global.__fetchHandler === "function") {
      return Promise.resolve().then(() => global.__fetchHandler(url, opts));
    }
    return Promise.reject(new Error("offline"));
  };
  global.__selection = null;
  global.getSelection = function getSelection() { return global.__selection; };

  global.__initPage = function __initPage(html, url) {
    setLocationFromUrl(url);
    const doc = new DocumentShim();
    const parsed = parseHtmlFragment(html, doc);
    let htmlEl = parsed.find((n) => n.nodeType === 1 && n._tag === "html");
    if (!htmlEl) {
      htmlEl = doc.createElement("html");
      const head = doc.createElement("head");
      const body = doc.createElement("body");
      for (const n of parsed) body.appendChild(n);
      htmlEl.appendChild(head);
      htmlEl.appendChild(body);
    }
    htmlEl.parentNode = doc;
    doc.childNodes = [htmlEl];
    global.document = doc;
    // Clear any initial parse mutations
    for (const obs of activeObservers) obs.takeRecords();
  };
})(globalThis);
"##;

/// Live QuickJS page running real shipped JavaScript over the DOM/CSSOM shim.
pub struct JsPage {
    _runtime: Runtime,
    ctx: Context,
    origin: String,
}

impl JsPage {
    /// Boot a fresh QuickJS runtime + DOM shim loaded with `html` at `url`.
    pub fn new(html: &str, url: &str) -> Self {
        let runtime = Runtime::new().expect("rquickjs runtime");
        let ctx = Context::full(&runtime).expect("rquickjs context");
        let origin = url::Url::parse(url).map(|u| u.origin().ascii_serialization()).unwrap_or_default();
        let page = Self { _runtime: runtime, ctx, origin };
        page.eval_void(DOM_SHIM_JS);
        let html_json = serde_json::to_string(html).expect("html json");
        let url_json = serde_json::to_string(url).expect("url json");
        page.eval_void(&format!("globalThis.__initPage({html_json}, {url_json});"));
        page
    }

    /// Drain all pending Promise microtasks in the QuickJS runtime.
    pub fn drain_jobs(&self) {
        self.ctx.with(|ctx| {
            let _ = ctx.drain_jobs();
        });
    }

    /// Execute JS statements and panic with JS error message/stack on uncaught exception.
    pub fn eval_void(&self, code: &str) {
        let res: Result<(), String> = self.ctx.with(|ctx| match ctx.eval::<(), _>(code) {
            Ok(()) => Ok(()),
            Err(e) => Err(format_exception(&ctx, e)),
        });
        self.drain_jobs();
        if let Err(msg) = res {
            panic!("JS eval_void failed: {msg}\n--- code ---\n{code}");
        }
    }

    /// Evaluate a JS expression/IIFE and return its JSON value.
    pub fn eval_json(&self, expr: &str) -> Value {
        let wrapped =
            format!("(() => {{ const __v = ({expr}); return __v === undefined ? \"null\" : JSON.stringify(__v); }})()");
        let res: Result<String, String> = self.ctx.with(|ctx| match ctx.eval::<String, _>(wrapped.as_str()) {
            Ok(s) => Ok(s),
            Err(e) => Err(format_exception(&ctx, e)),
        });
        self.drain_jobs();
        match res {
            Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| panic!("JSON parse failed: {e}\nraw: {s}")),
            Err(msg) => panic!("JS eval_json failed: {msg}\n--- expr ---\n{expr}"),
        }
    }

    /// Evaluate a JS expression returning a Promise (or plain value), drain microtasks, and return its resolved JSON value.
    pub fn eval_async_json(&self, expr: &str) -> Value {
        let wrapped = format!(
            "globalThis.__asyncOut = null; Promise.resolve().then(() => ({expr})).then(\
              (v) => {{ globalThis.__asyncOut = {{ ok: true, value: v === undefined ? null : v }}; }},\
              (e) => {{ globalThis.__asyncOut = {{ ok: false, error: String(e && e.stack ? e.stack : e) }}; }}\
            );"
        );
        self.eval_void(&wrapped);
        self.drain_jobs();
        let out = self.eval_json("globalThis.__asyncOut");
        if out.is_null() {
            panic!("JS async expression did not settle!\n--- expr ---\n{expr}");
        }
        if out.get("ok").and_then(Value::as_bool) != Some(true) {
            panic!(
                "JS async expression rejected: {}\n--- expr ---\n{expr}",
                out.get("error").and_then(Value::as_str).unwrap_or("unknown")
            );
        }
        out.get("value").cloned().unwrap_or(Value::Null)
    }

    /// Advance virtual timers by `ms`, firing due `setTimeout` callbacks and draining microtasks.
    pub fn advance_timers(&self, ms: i64) {
        self.eval_void(&format!("globalThis.__advanceTimers({ms});"));
        self.drain_jobs();
    }

    /// Flush queued `requestAnimationFrame` callbacks and drain microtasks.
    pub fn flush_raf(&self) {
        self.eval_void("globalThis.__flushRaf();");
        self.drain_jobs();
    }

    /// Install the real `APP_BRIDGE_SOURCE` with `nonce` and an optional JS importer expression.
    pub fn install_bridge(&self, nonce: &str, importer_js: Option<&str>) {
        let nonce_json = serde_json::to_string(nonce).expect("nonce json");
        let imp = importer_js.unwrap_or("undefined");
        let code = format!("void ({})({nonce_json}, {imp});", *APP_BRIDGE_SOURCE);
        self.eval_void(&code);
    }

    /// Return raw posted messages sent to `window.parent.postMessage`.
    pub fn raw_messages(&self) -> Vec<Value> {
        self.eval_json("window.__aidenMessages").as_array().cloned().unwrap_or_default()
    }

    /// Parse all posted messages through `parse_app_bridge_message`.
    pub fn sent_messages(&self) -> Vec<AppBridgeMessage> {
        self.raw_messages()
            .into_iter()
            .filter_map(|v| {
                let raw = serde_json::to_string(&v).ok()?;
                let aj: aiden_json::Value = aiden_json::parse(&raw).ok()?;
                parse_app_bridge_message(Some(&aj), &self.origin)
            })
            .collect()
    }

    /// Clear recorded parent messages.
    pub fn clear_messages(&self) {
        self.eval_void("window.__aidenMessages.length = 0;");
    }

    /// Dispatch a `MessageEvent` on `window` from `window.parent`.
    pub fn post_from_parent(&self, msg: Value) {
        let msg_json = serde_json::to_string(&msg).expect("msg json");
        self.eval_void(&format!(
            "window.dispatchEvent(new MessageEvent('message', {{ source: window.parent, data: {msg_json} }}));"
        ));
    }

    /// Dispatch a `MessageEvent` on `window` from an untrusted other window.
    pub fn post_from_other(&self, msg: Value) {
        let msg_json = serde_json::to_string(&msg).expect("msg json");
        self.eval_void(&format!(
            "window.dispatchEvent(new MessageEvent('message', {{ source: {{}}, data: {msg_json} }}));"
        ));
    }

    /// Set a bounding box `{ x, y, w, h }` (document coordinates) for the first element matching `selector`.
    pub fn set_box(&self, selector: &str, x: f64, y: f64, w: f64, h: f64) {
        let sel_json = serde_json::to_string(selector).expect("sel json");
        self.eval_void(&format!(
            "(() => {{ const el = document.querySelector({sel_json}); if (el) el._rect = {{ x: {x}, y: {y}, w: {w}, h: {h} }}; }})();"
        ));
    }

    /// Assign non-zero visible boxes to every non-structural element in the document.
    pub fn set_all_visible(&self) {
        self.eval_void(
            r##"(() => {
              let y = 0;
              const all = document.getElementsByTagName("*");
              for (const el of all) {
                if (el._tag !== "html" && el._tag !== "head" && el._tag !== "body" && el._tag !== "style" && el._tag !== "script") {
                  el._rect = { x: 0, y, w: 200, h: 24 };
                  y += 1;
                }
              }
            })();"##,
        );
    }

    /// Configure `document.elementFromPoint` to return the element matching `selector` (or `None`).
    pub fn point_at(&self, selector: Option<&str>) {
        match selector {
            Some(sel) => {
                let sel_json = serde_json::to_string(sel).expect("sel json");
                self.eval_void(&format!("document._pointedElement = null; document._pointedSelector = {sel_json};"));
            }
            None => {
                self.eval_void("document._pointedElement = null; document._pointedSelector = null;");
            }
        }
    }
}

fn format_exception(ctx: &rquickjs::Ctx<'_>, err: rquickjs::Error) -> String {
    let caught = ctx.catch();
    if let Some(ex) = caught.as_exception() {
        let msg = ex.message().unwrap_or_default();
        let stack = ex.stack().unwrap_or_default();
        if stack.is_empty() { msg } else { format!("{msg}\n{stack}") }
    } else if let Some(s) = caught.as_string().and_then(|s| s.to_string().ok()) {
        s
    } else {
        err.to_string()
    }
}

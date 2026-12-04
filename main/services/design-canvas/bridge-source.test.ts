// The bridge script, run in a happy-dom page with a stand-in parent: what it
// tells the canvas, and that it answers only its parent. happy-dom has no
// layout, so `elementFromPoint` is stubbed to return a chosen element.

import assert from "node:assert/strict";
import test from "node:test";
import { Window } from "happy-dom";
import {
  parseDesignBridgeMessage,
  type DesignBridgeMessage,
} from "../../../renderer/shared/design-canvas/bridge-messages.js";
import { DESIGN_BRIDGE_SOURCE } from "./bridge-source.js";

type Page = {
  window: Window;
  sent: DesignBridgeMessage[];
  send(data: unknown, source?: unknown): void;
  pointAt(selector: string | null): void;
};

function page(html: string, url = "aiden-design://grant/design/page.html"): Page {
  const window = new Window({ url });
  window.document.write(html);
  const sent: DesignBridgeMessage[] = [];
  const parent = {
    postMessage(data: unknown) {
      const message = parseDesignBridgeMessage(JSON.parse(JSON.stringify(data)));
      assert.ok(message, `the canvas can read ${JSON.stringify(data)}`);
      sent.push(message);
    },
  };
  Object.defineProperty(window, "parent", { value: parent, configurable: true });
  let pointed: unknown = null;
  window.document.elementFromPoint = () => pointed as never;
  new Function("window", DESIGN_BRIDGE_SOURCE)(window);
  return {
    window,
    sent,
    send(data, source = parent) {
      const event = new window.MessageEvent("message", { data });
      Object.defineProperty(event, "source", { value: source });
      window.dispatchEvent(event);
    },
    pointAt(selector) {
      pointed = selector ? window.document.querySelector(selector) : null;
    },
  };
}

const last = <T>(items: readonly T[]): T | undefined => items[items.length - 1];

const HERO = `<!doctype html><html><head><title>Hero</title></head><body>
  <main>
    <section data-aiden-src="design/hero.html:3"><h1>Ship   faster</h1><p>One</p><p>Two <b>bold</b></p></section>
    <section id="pricing" data-aiden-comment="c-old c-9"><h2>Pricing</h2><button aria-label="Buy now"></button></section>
  </main>
</body></html>`;

test("a pick describes the element under the point: selector, text, tag, nearest stamp and comment id", () => {
  const view = page(HERO);
  view.pointAt("section p:nth-of-type(2)");
  view.send({ type: "aiden-design:pick-at", requestId: "r1", x: 10, y: 20 });
  const picked = view.sent.find((message) => message.type === "picked");
  assert.ok(picked && picked.type === "picked");
  assert.equal(picked.requestId, "r1");
  assert.deepEqual(picked.point, [10, 20]);
  assert.equal(picked.element?.tag, "p");
  assert.equal(picked.element?.text, "Two bold");
  assert.equal(picked.element?.sourcePath, "design/hero.html:3");
  assert.equal(picked.element?.commentId, undefined);
  assert.equal(
    view.window.document.querySelectorAll(picked.element!.selector).length,
    1,
    "the selector names one element",
  );
  assert.equal(
    view.window.document.querySelector(picked.element!.selector)?.textContent,
    "Two bold",
  );

  view.pointAt("#pricing button");
  view.send({ type: "aiden-design:pick-at", requestId: "r2", x: 1, y: 1 });
  const button = last(view.sent);
  assert.ok(button?.type === "picked");
  assert.equal(button.element?.selector, "#pricing > button");
  assert.equal(button.element?.text, "Buy now", "an element without text is named by its label");
  assert.equal(button.element?.commentId, "c-old");
  assert.equal(button.element?.html, '<button aria-label="Buy now"></button>');

  view.send({ type: "aiden-design:pick-at", requestId: "r3", x: 1, y: 1, wide: true });
  const wide = last(view.sent);
  assert.ok(wide?.type === "picked");
  assert.equal(wide.element?.selector, "#pricing", "Alt picks the parent");
  assert.equal(
    wide.element?.html,
    '<section id="pricing"><h2>Pricing</h2><button aria-label="Buy now"></button></section>',
    "the picked element's markup, without Aiden's own stamps",
  );

  const long = page(
    `<!doctype html><html><body><ul>${"<li>  An item   with words </li>".repeat(200)}</ul></body></html>`,
  );
  long.pointAt("ul");
  long.send({ type: "aiden-design:pick-at", requestId: "r5", x: 1, y: 1 });
  const list = last(long.sent);
  assert.ok(list?.type === "picked");
  assert.ok(
    list.element?.html?.startsWith("<ul><li> An item with words </li>"),
    "whitespace is collapsed",
  );
  assert.equal(list.element?.html?.length, 1500, "a big element's markup is cut short");

  const emoji = page(
    `<!doctype html><html><body><ul><li>${"😀".repeat(1000)}</li></ul></body></html>`,
  );
  emoji.pointAt("ul");
  emoji.send({ type: "aiden-design:pick-at", requestId: "r6", x: 1, y: 1 });
  const faces = last(emoji.sent);
  assert.ok(faces?.type === "picked");
  assert.ok(faces.element?.html?.endsWith("😀…"), "the cut falls before a pair, not inside it");
  assert.doesNotMatch(
    faces.element?.html ?? "",
    /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/u,
  );

  view.pointAt(null);
  view.send({ type: "aiden-design:pick-at", requestId: "r4", x: 1, y: 1 });
  const nothing = last(view.sent);
  assert.ok(nothing?.type === "picked");
  assert.equal(nothing.element, null);
});

test("locate finds an element by its comment id first, else lists candidates with the selector match marked", () => {
  const view = page(HERO);
  view.send({
    type: "aiden-design:locate",
    requestId: "l1",
    items: [
      { commentId: "c-9", selector: "nope", text: "", tag: "div" },
      {
        commentId: "c-new",
        selector: "main > section:nth-of-type(1) > h1",
        text: "Ship faster",
        tag: "h1",
      },
      { commentId: "c-bad", selector: "::not a selector((", text: "Pricing", tag: "h3" },
    ],
  });
  const anchors = view.sent.find((message) => message.type === "anchors");
  assert.ok(anchors && anchors.type === "anchors");
  assert.equal(anchors.requestId, "l1");
  assert.equal(anchors.results["c-9"]?.byId?.selector, "#pricing");
  const heading = anchors.results["c-new"]!;
  assert.equal(heading.byId, undefined);
  assert.deepEqual(
    heading.candidates.map((candidate) => [candidate.tag, candidate.selectorMatch]),
    [["h1", true]],
  );
  assert.equal(
    heading.candidates[0]!.html,
    "<h1>Ship faster</h1>",
    "the selector's match carries its markup",
  );
  assert.equal(anchors.results["c-9"]?.byId?.html?.startsWith('<section id="pricing">'), true);
  const bad = anchors.results["c-bad"]!;
  assert.ok(
    bad.candidates.some(
      (candidate) =>
        candidate.tag === "h2" && candidate.text === "Pricing" && !candidate.selectorMatch,
    ),
    "an element with the same text is a candidate",
  );
  assert.ok(bad.candidates.every((candidate) => candidate.text === "Pricing"));
  assert.ok(
    bad.candidates.every((candidate) => candidate.html === undefined),
    "fuzzy candidates carry no markup",
  );
});

test("the hover outline and highlight are drawn inside the page and never picked", () => {
  const view = page(HERO);
  const boxes = () => view.window.document.querySelectorAll("[data-aiden-bridge]").length;
  view.pointAt("h1");
  view.send({ type: "aiden-design:hover-at", x: 5, y: 5 });
  assert.equal(boxes(), 1);
  view.send({ type: "aiden-design:highlight", commentId: "c-9" });
  assert.equal(boxes(), 2);
  view.pointAt("[data-aiden-bridge]");
  view.send({ type: "aiden-design:pick-at", requestId: "r", x: 5, y: 5 });
  const picked = last(view.sent);
  assert.ok(picked?.type === "picked");
  assert.equal(picked.element, null, "the outline itself is not an element of the design");
  view.send({ type: "aiden-design:highlight", clear: true });
  assert.equal(boxes(), 0, "picking cleared the hover and clearing removed the highlight");
});

test("the bridge answers only its parent", () => {
  const view = page(HERO);
  view.pointAt("h1");
  const before = view.sent.length;
  view.send({ type: "aiden-design:pick-at", requestId: "x", x: 1, y: 1 }, {});
  view.send({ type: "aiden-design:locate", requestId: "y", items: [] }, null);
  assert.equal(view.sent.length, before);
});

test("the canvas refuses malformed bridge messages", () => {
  assert.equal(parseDesignBridgeMessage({ type: "aiden-design:ready", docHeight: -1 }), null);
  assert.equal(parseDesignBridgeMessage({ type: "ready", docHeight: 10 }), null);
  assert.equal(
    parseDesignBridgeMessage({
      type: "aiden-design:picked",
      requestId: "r",
      point: [1, 2],
      element: { selector: "a", text: "", tag: "<script>", rect: { x: 0, y: 0, w: 1, h: 1 } },
    }),
    null,
  );
  const picked = parseDesignBridgeMessage({
    type: "aiden-design:picked",
    requestId: "r",
    point: [1, 2],
    element: {
      selector: "a",
      text: "x".repeat(500),
      tag: "a",
      rect: { x: 0, y: 0, w: 1, h: 1 },
      sourcePath: "/etc/passwd:1",
    },
  });
  assert.ok(picked?.type === "picked");
  assert.equal(picked.element?.text.length, 200);
  assert.equal(picked.element?.sourcePath, undefined);
});

const THEMED = `<!doctype html><html data-theme="light" data-density="cozy" style="--accent: #111111"><head></head><body><p>Hi</p></body></html>`;

test("set-tweaks puts dark mode and the values on the root, and anything left out goes back to what the page had", () => {
  const view = page(THEMED);
  const root = view.window.document.documentElement;
  view.send({
    type: "aiden-design:set-tweaks",
    dark: true,
    vars: { "--accent": "#ff0055", "--radius": "12px" },
    attrs: { "data-density": "compact", "data-promo": "false" },
  });
  assert.equal(root.getAttribute("data-theme"), "dark");
  assert.equal(root.style.colorScheme, "dark");
  assert.equal(root.style.getPropertyValue("--accent"), "#ff0055");
  assert.equal(root.style.getPropertyValue("--radius"), "12px");
  assert.equal(root.getAttribute("data-density"), "compact");
  assert.equal(root.getAttribute("data-promo"), "false");

  view.send({
    type: "aiden-design:set-tweaks",
    dark: false,
    vars: { "--radius": "4px" },
    attrs: {},
  });
  assert.equal(root.getAttribute("data-theme"), "light", "the page's own theme comes back");
  assert.equal(root.style.getPropertyValue("--accent"), "#111111");
  assert.equal(root.style.getPropertyValue("--radius"), "4px");
  assert.equal(root.getAttribute("data-density"), "cozy");
  assert.equal(root.hasAttribute("data-promo"), false);

  view.send({ type: "aiden-design:set-tweaks", dark: true, vars: {}, attrs: {} });
  view.send({ type: "aiden-design:set-tweaks", dark: false, vars: {}, attrs: {} });
  assert.equal(
    root.getAttribute("data-theme"),
    "light",
    "a second round trip still restores the page's theme",
  );
  assert.equal(root.style.getPropertyValue("--radius"), "");
});

test("set-tweaks takes only safe names and values, and only from the canvas", () => {
  const view = page(THEMED);
  const root = view.window.document.documentElement;
  view.send({
    type: "aiden-design:set-tweaks",
    dark: false,
    vars: { "--ok": "1", color: "red", "--bad": "red; background: url(x)", "--open": "a /* b" },
    attrs: { onclick: "alert(1)", "data-x": "<b>", "data-y": "yes" },
  });
  assert.equal(root.style.getPropertyValue("--ok"), "1");
  assert.equal(root.style.getPropertyValue("--bad"), "");
  assert.equal(root.style.getPropertyValue("--open"), "", "a value can't open a CSS comment");
  assert.equal(root.hasAttribute("onclick"), false);
  assert.equal(root.hasAttribute("data-x"), false);
  assert.equal(root.getAttribute("data-y"), "yes");

  view.send(
    { type: "aiden-design:set-tweaks", dark: true, vars: {}, attrs: {} },
    { postMessage() {} },
  );
  assert.equal(root.getAttribute("data-theme"), "light", "another window cannot change the page");
});

test("the page's address carries the same state, applied before the page draws", () => {
  const state = encodeURIComponent(
    JSON.stringify({ vars: { "--accent": "#00aa00" }, attrs: { "data-density": "compact" } }),
  );
  const view = page(
    THEMED,
    `aiden-design://grant/design/page.html?v=2&aiden-dark=1&aiden-tweaks=${state}`,
  );
  const root = view.window.document.documentElement;
  assert.equal(root.getAttribute("data-theme"), "dark");
  assert.equal(root.style.getPropertyValue("--accent"), "#00aa00");
  assert.equal(root.getAttribute("data-density"), "compact");
  view.send({ type: "aiden-design:set-tweaks", dark: false, vars: {}, attrs: {} });
  assert.equal(root.getAttribute("data-theme"), "light");
  assert.equal(root.style.getPropertyValue("--accent"), "#111111");
});

test("a page drawn on its own, as an export or an inspect draws it, still takes its look from its address", () => {
  const state = encodeURIComponent(JSON.stringify({ vars: { "--accent": "#00aa00" }, attrs: {} }));
  const window = new Window({
    url: `aiden-design://grant/design/page.html?aiden-dark=1&aiden-tweaks=${state}`,
  });
  window.document.write(THEMED);
  // A top-level page is its own parent.
  Object.defineProperty(window, "parent", { value: window, configurable: true });
  const posted: unknown[] = [];
  window.postMessage = ((data: unknown) => posted.push(data)) as never;
  new Function("window", DESIGN_BRIDGE_SOURCE)(window);
  const root = window.document.documentElement;
  assert.equal(root.getAttribute("data-theme"), "dark");
  assert.equal(root.style.getPropertyValue("--accent"), "#00aa00");
  assert.deepEqual(posted, [], "it sends nothing when no canvas holds it");
});

const WORDS = `<!doctype html><html><head></head><body>
  <h1 data-aiden-text="headline">Make <em>room</em> to play</h1>
  <button data-aiden-text="cta">Save</button><p data-aiden-text="cta">Save</p>
</body></html>`;

test("a text tweak fills its marked elements and their own words come back when it goes", () => {
  const view = page(WORDS);
  const doc = view.window.document;
  view.send({
    type: "aiden-design:set-tweaks",
    dark: false,
    vars: {},
    attrs: { "data-cta": "Book a call", "data-headline": "Hi" },
  });
  assert.equal(doc.querySelector("h1")?.textContent, "Hi");
  assert.deepEqual(
    [...doc.querySelectorAll("[data-aiden-text=cta]")].map((element) => element.textContent),
    ["Book a call", "Book a call"],
  );
  assert.equal(
    doc.documentElement.getAttribute("data-cta"),
    "Book a call",
    "the root carries the value too, for CSS",
  );
  view.send({
    type: "aiden-design:set-tweaks",
    dark: false,
    vars: {},
    attrs: { "data-headline": "Hi" },
  });
  assert.equal(doc.querySelector("button")?.textContent, "Save");
  view.send({ type: "aiden-design:set-tweaks", dark: false, vars: {}, attrs: {} });
  assert.equal(
    doc.querySelector("h1")?.innerHTML,
    "Make <em>room</em> to play",
    "its own markup comes back too",
  );
  view.send({
    type: "aiden-design:set-tweaks",
    dark: false,
    vars: {},
    attrs: { "data-headline": "<b>x</b>" },
  });
  assert.equal(
    doc.querySelector("h1")?.textContent,
    "Make room to play",
    "an unsafe value never reaches the page",
  );
});

test("words in the address fill elements once the page has them", () => {
  const state = encodeURIComponent(
    JSON.stringify({ vars: {}, attrs: { "data-headline": "From the link" } }),
  );
  const view = page(WORDS, `aiden-design://grant/design/page.html?aiden-tweaks=${state}`);
  view.window.document.dispatchEvent(new view.window.Event("DOMContentLoaded"));
  assert.equal(view.window.document.querySelector("h1")?.textContent, "From the link");
});

test("an action control reaches the page as an event, only with a plain id and only from the canvas", () => {
  const view = page(WORDS);
  const heard: unknown[] = [];
  view.window.addEventListener("aiden-tweak-action", (event) =>
    heard.push((event as unknown as { detail: unknown }).detail),
  );
  view.send({ type: "aiden-design:tweak-action", id: "replay" });
  view.send({ type: "aiden-design:tweak-action", id: "re play" });
  view.send({ type: "aiden-design:tweak-action", id: "replay" }, { postMessage() {} });
  assert.deepEqual(heard, [{ id: "replay" }]);
});

const EDITABLE_PAGE = `<!doctype html><html><head></head><body>
  <main data-aiden-src="design/page.html:1">
    <h1>Ship   faster</h1>
    <p>Two <b>bold</b> words</p>
  </main>
</body></html>`;

function dblclick(view: Page, selector: string): void {
  const target = view.window.document.querySelector(selector)!;
  target.dispatchEvent(new view.window.MouseEvent("dblclick", { bubbles: true, cancelable: true }));
}

function key(view: Page, name: string): void {
  view.window.document.dispatchEvent(
    new view.window.KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }),
  );
}

test("a double-click edits an element's words only while the canvas allows it, and Enter reports each changed text", () => {
  const view = page(EDITABLE_PAGE);
  const heading = view.window.document.querySelector("h1")!;
  dblclick(view, "h1");
  assert.equal(
    heading.hasAttribute("contenteditable"),
    false,
    "outside the page, a double-click edits nothing",
  );

  view.send({ type: "aiden-design:edit-enable", on: true });
  dblclick(view, "h1");
  assert.equal(heading.getAttribute("contenteditable"), "true");
  const started = last(view.sent);
  assert.ok(started?.type === "edit-start");
  assert.equal(started.element.tag, "h1");
  assert.equal(started.element.sourcePath, "design/page.html:1");

  (heading.firstChild as unknown as { data: string }).data = "Ship sooner";
  // Chromium leaves an empty style attribute behind after select-all and typing.
  heading.setAttribute("style", "");
  key(view, "Enter");
  assert.equal(heading.hasAttribute("contenteditable"), false);
  const ended = last(view.sent);
  assert.ok(ended?.type === "edit-end");
  assert.equal(ended.cancelled, false);
  assert.equal(ended.plain, true);
  assert.deepEqual(
    ended.changes,
    [{ before: "Ship   faster", after: "Ship sooner" }],
    "a typed no-break space is a space",
  );
  assert.equal(heading.hasAttribute("style"), false, "an empty style is no style");
});

test("a bold word is edited with its paragraph, Esc puts the words back, and a new tag is not a plain change", () => {
  const view = page(EDITABLE_PAGE);
  view.send({ type: "aiden-design:edit-enable", on: true });
  const paragraph = view.window.document.querySelector("p")!;
  dblclick(view, "p b");
  assert.equal(paragraph.getAttribute("contenteditable"), "true");
  paragraph.querySelector("b")!.textContent = "loud";
  key(view, "Escape");
  assert.equal(paragraph.innerHTML, "Two <b>bold</b> words");
  const cancelled = last(view.sent);
  assert.ok(cancelled?.type === "edit-end" && cancelled.cancelled);

  dblclick(view, "h1");
  view.send({ type: "aiden-design:edit-command", command: "block", value: "h2" });
  view.send({ type: "aiden-design:edit-finish", cancel: false });
  const ended = last(view.sent);
  assert.ok(ended?.type === "edit-end");
  assert.equal(ended.plain, false);
  assert.equal(ended.changes.length, 0);
  assert.match(ended.beforeHtml, /^<h1>/u);
  assert.match(ended.afterHtml, /^<h2>Ship {3}faster<\/h2>$/u);
  assert.equal(view.window.document.querySelector("h2")?.hasAttribute("contenteditable"), false);
});

test("leaving the page keeps an edit in progress", () => {
  const view = page(EDITABLE_PAGE);
  view.send({ type: "aiden-design:edit-enable", on: true });
  dblclick(view, "h1");
  view.window.document.querySelector("h1")!.textContent = "Ship today";
  view.send({ type: "aiden-design:edit-enable", on: false });
  const ended = last(view.sent);
  assert.ok(ended?.type === "edit-end");
  assert.deepEqual(ended.changes, [{ before: "Ship   faster", after: "Ship today" }]);
  dblclick(view, "h1");
  assert.equal(view.window.document.querySelector("h1")!.hasAttribute("contenteditable"), false);
});

// Phase 4a (S119, S128): the same inspect core on design pages, with the
// page's data-aiden-src stamp as the source, and one scroll right after ready.
test("the v1 bridge answers inspect-at on a design page, with its data-aiden-src stamp as the source", () => {
  const view = page(HERO);
  view.pointAt("section h1");
  view.send({ type: "aiden-design:inspect-at", requestId: "i1", x: 1, y: 1 });
  const reply = view.sent.find((message) => message.type === "inspected");
  assert.ok(reply && reply.type === "inspected" && reply.element);
  assert.equal(reply.element.tag, "h1");
  assert.equal(reply.element.text, "Ship faster");
  assert.deepEqual(reply.element.source, { owners: [], path: "design/hero.html", line: 3 });
  view.send({ type: "aiden-design:inspect-step", requestId: "i2", step: "next" });
  const next = last(view.sent.filter((message) => message.type === "inspected"));
  assert.ok(next && next.type === "inspected");
  assert.equal(next.element?.tag, "p");
  view.pointAt("section:nth-of-type(2)");
  view.send({ type: "aiden-design:measure-at", requestId: "m1", x: 1, y: 1 });
  const measured = view.sent.find((message) => message.type === "measured");
  assert.ok(measured && measured.type === "measured" && measured.target);
  assert.equal(measured.contains, false);
  view.send({ type: "aiden-design:inspect-at", requestId: "i3", x: 1, y: 1 }, { postMessage() {} });
  assert.equal(
    view.sent.filter((message) => message.type === "inspected").length,
    2,
    "only the parent is answered",
  );
});

test("4c: the v1 bridge names a measure's target and an element's parent", () => {
  const view = page(HERO);
  view.pointAt("section h1");
  view.send({ type: "aiden-design:inspect-at", requestId: "i1", x: 1, y: 1 });
  const inspected = view.sent.find((message) => message.type === "inspected");
  assert.ok(inspected && inspected.type === "inspected" && inspected.element);
  assert.equal(inspected.element.parent?.tag, "section");
  assert.ok(inspected.element.parentRect);
  view.pointAt("section:nth-of-type(2)");
  view.send({ type: "aiden-design:measure-at", requestId: "m1", x: 1, y: 1 });
  const measured = view.sent.find((message) => message.type === "measured");
  assert.ok(measured && measured.type === "measured");
  assert.deepEqual(measured.element, { selector: "#pricing", tag: "section", text: "Pricing" });
});

test("the v1 bridge posts scroll once right after ready", () => {
  const view = page(HERO);
  view.window.dispatchEvent(new view.window.Event("load"));
  const types = view.sent.map((message) => message.type);
  const ready = types.indexOf("ready");
  assert.ok(ready >= 0, "ready was posted");
  assert.equal(types[ready + 1], "scroll");
  assert.equal(types.filter((type) => type === "scroll").length, 1);
});

test("a file frame's inspected heading has no editable field (4b, S189)", () => {
  const view = page(HERO);
  view.pointAt("section h1");
  view.send({ type: "aiden-design:inspect-at", requestId: "i1", x: 1, y: 1 });
  const reply = view.sent.find((message) => message.type === "inspected");
  assert.ok(reply && reply.type === "inspected" && reply.element);
  assert.equal(reply.element.tag, "h1");
  assert.equal("editable" in reply.element, false);
});

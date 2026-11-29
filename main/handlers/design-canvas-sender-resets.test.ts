import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test from "node:test";

import { createSenderResets } from "./design-canvas-sender-resets.js";

const RESET_EVENTS = ["did-navigate", "render-process-gone", "destroyed"] as const;

test("callbacks under two keys for one sender both run on did-navigate, render-process-gone and destroyed", () => {
  for (const event of RESET_EVENTS) {
    const resets = createSenderResets();
    const sender = new EventEmitter();
    const ran: string[] = [];
    resets(sender, "views", () => ran.push("views"));
    resets(sender, "stylesWatch", () => ran.push("stylesWatch"));
    sender.emit(event);
    assert.deepEqual(ran.sort(), ["stylesWatch", "views"], event);
  }
});

test("a reload runs the callbacks again on the next reload, while destroyed runs them once", () => {
  const resets = createSenderResets();
  const sender = new EventEmitter();
  let runs = 0;
  resets(sender, "views", () => (runs += 1));
  sender.emit("did-navigate");
  sender.emit("did-navigate");
  assert.equal(runs, 2);
  sender.emit("destroyed");
  sender.emit("destroyed");
  assert.equal(runs, 3);
});

test("registering one key 100 times runs only the last callback, once, per reset", () => {
  const resets = createSenderResets();
  const sender = new EventEmitter();
  const ran: number[] = [];
  for (let index = 0; index < 100; index += 1) resets(sender, "views", () => ran.push(index));
  sender.emit("did-navigate");
  assert.deepEqual(ran, [99]);
});

test("listeners are attached once per sender however many keys register", () => {
  const resets = createSenderResets();
  const sender = new EventEmitter();
  for (let index = 0; index < 50; index += 1) {
    resets(sender, "views", () => undefined);
    resets(sender, `key-${index % 3}`, () => undefined);
  }
  for (const event of RESET_EVENTS) assert.equal(sender.listenerCount(event), 1, event);
});

test("another sender's reset runs only its own callbacks", () => {
  const resets = createSenderResets();
  const first = new EventEmitter();
  const second = new EventEmitter();
  const ran: string[] = [];
  resets(first, "views", () => ran.push("first views"));
  resets(second, "views", () => ran.push("second views"));
  resets(second, "stylesWatch", () => ran.push("second styles"));
  second.emit("render-process-gone");
  assert.deepEqual(ran, ["second views", "second styles"]);
});

test("a callback that throws still lets the other keys run, and the error is not swallowed", () => {
  const resets = createSenderResets();
  const sender = new EventEmitter();
  const ran: string[] = [];
  resets(sender, "views", () => {
    throw new Error("unmount failed");
  });
  resets(sender, "stylesWatch", () => ran.push("stylesWatch"));
  assert.throws(() => sender.emit("did-navigate"), /unmount failed/u);
  assert.deepEqual(ran, ["stylesWatch"]);
});

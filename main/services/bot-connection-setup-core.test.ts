import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import test from "node:test";
import {
  connectionSetupTarget,
  createConnectionSetupFocusTracker,
  createFocusHistory,
  type ConnectionSetupWindow,
} from "./bot-connection-setup-core.js";

function windowsOf(specs: Array<{ id: number; focused?: boolean; destroyed?: boolean }>) {
  const sent: Array<{ id: number; channel: string; payload: unknown }> = [];
  const windows: ConnectionSetupWindow[] = specs.map((spec) => ({
    id: spec.id,
    isDestroyed: () => spec.destroyed === true,
    isFocused: () => spec.focused === true,
    send: (channel, payload) => sent.push({ id: spec.id, channel, payload }),
  }));
  return { windows, sent };
}

test("setup opens in the focused window only", () => {
  const { windows, sent } = windowsOf([{ id: 1 }, { id: 2, focused: true }, { id: 3 }]);
  const history = createFocusHistory();
  history.focused(3);
  connectionSetupTarget({ all: () => windows, focusHistory: history.list })?.send(
    "bots:connections:setup",
    {
      pluginId: "x",
    },
  );
  assert.deepEqual(sent, [
    { id: 2, channel: "bots:connections:setup", payload: { pluginId: "x" } },
  ]);
});

test("with nothing focused, the most recently focused open window gets setup", () => {
  const { windows } = windowsOf([{ id: 1 }, { id: 2 }, { id: 3, destroyed: true }]);
  const history = createFocusHistory();
  history.focused(2);
  history.focused(1);
  history.focused(2);
  history.focused(3);
  assert.equal(connectionSetupTarget({ all: () => windows, focusHistory: history.list })?.id, 2);
  history.closed(2);
  assert.equal(connectionSetupTarget({ all: () => windows, focusHistory: history.list })?.id, 1);
});

test("with no focus history the newest open window is used, and no window means none", () => {
  const { windows } = windowsOf([{ id: 4 }, { id: 7 }, { id: 9, destroyed: true }]);
  assert.equal(connectionSetupTarget({ all: () => windows, focusHistory: () => [] })?.id, 7);
  assert.equal(connectionSetupTarget({ all: () => [], focusHistory: () => [1] }), null);
});

test("focus tracker attaches browser-window-focus listener and removes it on disposer or dispose()", () => {
  const appEvents = new EventEmitter();
  const history = createFocusHistory();
  const tracker = createConnectionSetupFocusTracker(appEvents, history);

  const dispose = tracker.track();
  assert.equal(tracker.isTracking(), true);
  assert.equal(appEvents.listenerCount("browser-window-focus"), 1);

  // Calling track() again is idempotent and does not attach duplicate listeners.
  tracker.track();
  assert.equal(appEvents.listenerCount("browser-window-focus"), 1);

  const win = Object.assign(new EventEmitter(), { id: 42 });
  appEvents.emit("browser-window-focus", {}, win);
  assert.deepEqual(history.list(), [42]);

  dispose();
  assert.equal(tracker.isTracking(), false);
  assert.equal(appEvents.listenerCount("browser-window-focus"), 0);

  // Disposing again is a safe no-op.
  dispose();
  tracker.dispose();
  assert.equal(appEvents.listenerCount("browser-window-focus"), 0);
});

test("focus tracker refuses to attach browser-window-focus listener once shutdown is committed", () => {
  const appEvents = new EventEmitter();
  const history = createFocusHistory();
  const tracker = createConnectionSetupFocusTracker(appEvents, history, () => true);

  const dispose = tracker.track();
  assert.equal(tracker.isTracking(), false);
  assert.equal(appEvents.listenerCount("browser-window-focus"), 0);
  dispose();
});

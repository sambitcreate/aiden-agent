import assert from "node:assert/strict";
import test from "node:test";
import {
  createLinuxBackgroundTrayController,
  LINUX_BACKGROUND_TRAY_TOOLTIP,
  shouldShowLinuxBackgroundTray,
  type BackgroundTrayHandle,
  type BackgroundTrayMenuItem,
} from "./linux-background-tray.js";

function createFakeTray() {
  let destroyed = false;
  let tooltip = "";
  let menu: BackgroundTrayMenuItem[] = [];
  const clickListeners: Array<() => void> = [];

  const handle: BackgroundTrayHandle = {
    setToolTip(value) {
      tooltip = value;
    },
    setContextMenu(nextMenu) {
      menu = nextMenu as BackgroundTrayMenuItem[];
    },
    on(_event, listener) {
      clickListeners.push(listener);
    },
    isDestroyed() {
      return destroyed;
    },
    destroy() {
      destroyed = true;
    },
  };

  return {
    handle,
    get tooltip() {
      return tooltip;
    },
    get menu() {
      return menu;
    },
    click() {
      for (const listener of clickListeners) listener();
    },
  };
}

test("non-Linux platforms never create a background keep-alive tray", () => {
  let created = 0;
  const controller = createLinuxBackgroundTrayController({
    platform: "darwin",
    createTray: () => {
      created += 1;
      return createFakeTray().handle;
    },
    buildMenu: (template) => template,
    onOpen: () => {},
    onQuit: () => {},
  });

  assert.equal(controller.show(), false);
  assert.equal(controller.active, false);
  assert.equal(created, 0);
});

test("Linux background tray shows once, wires Open Aiden and Quit actions, and destroys on hide/dispose", () => {
  const trays: Array<ReturnType<typeof createFakeTray>> = [];
  let opened = 0;
  let quit = 0;

  const controller = createLinuxBackgroundTrayController({
    platform: "linux",
    createTray: () => {
      const next = createFakeTray();
      trays.push(next);
      return next.handle;
    },
    buildMenu: (template) => template,
    onOpen: () => {
      opened += 1;
    },
    onQuit: () => {
      quit += 1;
    },
  });

  assert.equal(controller.show(), true);
  assert.equal(controller.show(), true, "repeated show calls are idempotent");
  assert.equal(trays.length, 1);
  assert.equal(controller.active, true);
  assert.equal(trays[0]!.tooltip, LINUX_BACKGROUND_TRAY_TOOLTIP);
  assert.deepEqual(
    trays[0]!.menu.map((item) => item.label ?? item.type),
    ["Open Aiden", "separator", "Quit Aiden"],
  );

  // Clicking the icon or Open Aiden menu item invokes onOpen.
  trays[0]!.click();
  trays[0]!.menu[0]!.click?.();
  assert.equal(opened, 2);

  // Clicking Quit Aiden invokes onQuit.
  trays[0]!.menu[2]!.click?.();
  assert.equal(quit, 1);

  // Hiding destroys the tray; showing again creates a fresh one.
  controller.hide();
  assert.equal(controller.active, false);
  assert.equal(trays[0]!.handle.isDestroyed(), true);

  assert.equal(controller.show(), true);
  assert.equal(trays.length, 2);
  controller.dispose();
  assert.equal(controller.active, false);
  assert.equal(trays[1]!.handle.isDestroyed(), true);
});

test("Linux background tray degrades safely when tray creation throws in headless environments", () => {
  const errors: unknown[] = [];
  const controller = createLinuxBackgroundTrayController({
    platform: "linux",
    createTray: () => {
      throw new Error("StatusNotifierWatcher unavailable");
    },
    buildMenu: (template) => template,
    onOpen: () => {},
    onQuit: () => {},
    onError: (error) => errors.push(error),
  });

  assert.equal(controller.show(), false);
  assert.equal(controller.active, false);
  assert.equal(errors.length, 1);
});

test("shouldShowLinuxBackgroundTray handles auxiliary windows and blocks mid-shutdown shows", () => {
  const aux = { auxiliary: true };
  const main = { auxiliary: false };

  // Main window closed on Linux with Remote active and hidden auxiliary windows remaining.
  assert.equal(
    shouldShowLinuxBackgroundTray({
      platform: "linux",
      backgroundServiceRunning: true,
      shuttingDown: false,
      remainingWindows: [aux, aux],
    }),
    true,
  );
  // All windows closed on Linux with Remote active.
  assert.equal(
    shouldShowLinuxBackgroundTray({
      platform: "linux",
      backgroundServiceRunning: true,
      shuttingDown: false,
      remainingWindows: [],
    }),
    true,
  );
  // Never show during explicit quit/cleanup.
  assert.equal(
    shouldShowLinuxBackgroundTray({
      platform: "linux",
      backgroundServiceRunning: true,
      shuttingDown: true,
      remainingWindows: [],
    }),
    false,
  );
  assert.equal(
    shouldShowLinuxBackgroundTray({
      platform: "linux",
      backgroundServiceRunning: true,
      shuttingDown: true,
      remainingWindows: [aux],
    }),
    false,
  );
  // Never show while a non-auxiliary window is still open, on non-Linux, or without Remote.
  assert.equal(
    shouldShowLinuxBackgroundTray({
      platform: "linux",
      backgroundServiceRunning: true,
      shuttingDown: false,
      remainingWindows: [aux, main],
    }),
    false,
  );
  assert.equal(
    shouldShowLinuxBackgroundTray({
      platform: "darwin",
      backgroundServiceRunning: true,
      shuttingDown: false,
      remainingWindows: [],
    }),
    false,
  );
  assert.equal(
    shouldShowLinuxBackgroundTray({
      platform: "linux",
      backgroundServiceRunning: false,
      shuttingDown: false,
      remainingWindows: [],
    }),
    false,
  );
});

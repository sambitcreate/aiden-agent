import assert from "node:assert/strict";
import test from "node:test";
import {
  QUICK_CHAT_COMPACT_STAGE_SIZES,
  QUICK_CHAT_STAGE_SIZES,
  QUICK_CHAT_WINDOW_TITLE,
  applyQuickChatWaylandSize,
  clampBoundsToWorkArea,
  computeQuickChatInitialBounds,
  computeQuickChatTransitionBounds,
  createPendingLastWorkspaceTracker,
  isWaylandQuickChat,
  quickChatStageSize,
  quickChatWindowOptions,
  resolveNextQuickChatMode,
  resolveQuickChatModeOnHide,
  shouldHideQuickChatOnBlur,
  shouldUseCompactQuickChatStage,
} from "./quick-chat-window-core.js";
import { isTrustedAuxSender } from "./aux-window-security.js";
import { canPositionFloatingWindow } from "./pill-window-platform.js";
import { setAuxiliaryBackgroundThrottling } from "./auxiliary-windows.js";
import {
  QUICK_CHAT_COMPACT_STAGE_ARGUMENT,
  isQuickChatCompactStageFromArgv,
  parseQuickChatExpandRequest,
  parseQuickChatWindowMode,
} from "../../renderer/shared/quick-chat.js";

test("computeQuickChatInitialBounds centers starter on primary and offset secondary displays", () => {
  const primary = { x: 0, y: 25, width: 1728, height: 1092 };
  const starter = computeQuickChatInitialBounds(primary, "starter");
  assert.equal(starter.width, QUICK_CHAT_STAGE_SIZES.starter.width);
  assert.equal(starter.height, QUICK_CHAT_STAGE_SIZES.starter.height);
  assert.equal(starter.x, Math.round((1728 - QUICK_CHAT_STAGE_SIZES.starter.width) / 2));
  assert.ok(starter.y >= primary.y);
  assert.ok(starter.y + starter.height <= primary.y + primary.height);

  // Offset secondary display to the left of main monitor.
  const secondary = { x: -1920, y: 0, width: 1920, height: 1080 };
  const onSecondary = computeQuickChatInitialBounds(secondary, "starter");
  assert.equal(onSecondary.x, -1920 + (1920 - QUICK_CHAT_STAGE_SIZES.starter.width) / 2);
  assert.ok(onSecondary.x >= secondary.x);
  assert.ok(onSecondary.x + onSecondary.width <= secondary.x + secondary.width);
});

test("computeQuickChatTransitionBounds anchors bottom edge and horizontal center when expanding upward", () => {
  const workArea = { x: 0, y: 25, width: 1728, height: 1092 };
  const starter = computeQuickChatInitialBounds(workArea, "starter");
  const starterCenter = starter.x + starter.width / 2;
  const starterBottom = starter.y + starter.height;

  const popover = computeQuickChatTransitionBounds(starter, workArea, "starter-popover");
  assert.equal(popover.width, QUICK_CHAT_STAGE_SIZES["starter-popover"].width);
  assert.equal(popover.height, QUICK_CHAT_STAGE_SIZES["starter-popover"].height);
  assert.equal(popover.x + popover.width / 2, starterCenter);
  assert.equal(popover.y + popover.height, starterBottom);

  const modal = computeQuickChatTransitionBounds(starter, workArea, "modal");
  assert.equal(modal.width, QUICK_CHAT_STAGE_SIZES.modal.width);
  assert.equal(modal.height, QUICK_CHAT_STAGE_SIZES.modal.height);
  assert.equal(modal.x + modal.width / 2, starterCenter);
  assert.equal(modal.y + modal.height, starterBottom);

  // 13" MacBook Air work area: expanding to starter-popover and closing back must not drift downward.
  const laptopWorkArea = { x: 0, y: 25, width: 1440, height: 800 };
  const laptopStarter = computeQuickChatInitialBounds(laptopWorkArea, "starter");
  const laptopPopover = computeQuickChatTransitionBounds(
    laptopStarter,
    laptopWorkArea,
    "starter-popover",
  );
  assert.equal(laptopPopover.y + laptopPopover.height, laptopStarter.y + laptopStarter.height);
  const laptopClosed = computeQuickChatTransitionBounds(laptopPopover, laptopWorkArea, "starter");
  assert.deepEqual(laptopClosed, laptopStarter);
});

test("clampBoundsToWorkArea shrinks and clamps gracefully on small displays", () => {
  const smallWorkArea = { x: 0, y: 0, width: 480, height: 500 };
  const clamped = clampBoundsToWorkArea(
    { x: -100, y: -50, width: 560, height: 640 },
    smallWorkArea,
  );
  assert.deepEqual(clamped, { x: 0, y: 0, width: 480, height: 500 });
});

test("shouldHideQuickChatOnBlur hides State 1, respects suppression, and honors State 2 keepOpenOnBlur", () => {
  // Suppressed blur never hides.
  assert.equal(
    shouldHideQuickChatOnBlur({
      mode: "starter",
      keepOpenOnBlur: true,
      now: 1000,
      suppressBlurUntil: 1500,
    }),
    false,
  );
  // State 1 hides on blur once suppression expires.
  assert.equal(
    shouldHideQuickChatOnBlur({
      mode: "starter",
      keepOpenOnBlur: true,
      now: 1500,
      suppressBlurUntil: 1500,
    }),
    true,
  );
  assert.equal(
    shouldHideQuickChatOnBlur({
      mode: "starter-popover",
      keepOpenOnBlur: true,
      now: 2000,
      suppressBlurUntil: 1500,
    }),
    true,
  );
  // State 2 stays pinned when keepOpenOnBlur is true, hides when false.
  assert.equal(
    shouldHideQuickChatOnBlur({
      mode: "modal",
      keepOpenOnBlur: true,
      now: 2000,
      suppressBlurUntil: 1500,
    }),
    false,
  );
  assert.equal(
    shouldHideQuickChatOnBlur({
      mode: "modal",
      keepOpenOnBlur: false,
      now: 2000,
      suppressBlurUntil: 1500,
    }),
    true,
  );
});

test("isTrustedAuxSender enforces webContentsId, main frame, and exact URL", () => {
  const url = "file:///app/build/renderer/quick-chat.html";
  assert.equal(
    isTrustedAuxSender(7, url, { webContentsId: 7, frameUrl: url, isMainFrame: true }),
    true,
  );
  assert.equal(
    isTrustedAuxSender(null, url, { webContentsId: 7, frameUrl: url, isMainFrame: true }),
    false,
  );
  assert.equal(
    isTrustedAuxSender(7, url, { webContentsId: 8, frameUrl: url, isMainFrame: true }),
    false,
  );
  assert.equal(
    isTrustedAuxSender(7, url, { webContentsId: 7, frameUrl: url, isMainFrame: false }),
    false,
  );
  assert.equal(
    isTrustedAuxSender(7, url, {
      webContentsId: 7,
      frameUrl: "file:///app/build/renderer/main-window.html",
      isMainFrame: true,
    }),
    false,
  );
});

test("canPositionFloatingWindow skips setBounds positioning on Linux Wayland only", () => {
  assert.equal(canPositionFloatingWindow("darwin", undefined), true);
  assert.equal(canPositionFloatingWindow("linux", "x11"), true);
  assert.equal(canPositionFloatingWindow("linux", "wayland"), false);
  assert.equal(canPositionFloatingWindow("linux", "WAYLAND"), false);
});

test("quick-chat shared parsers validate modes and expand requests strictly", () => {
  assert.equal(parseQuickChatWindowMode("starter"), "starter");
  assert.equal(parseQuickChatWindowMode("starter-popover"), "starter-popover");
  assert.equal(parseQuickChatWindowMode("modal"), "modal");
  assert.throws(() => parseQuickChatWindowMode("fullscreen"));

  const draft = parseQuickChatExpandRequest({
    kind: "draft",
    workspaceId: "ws-1",
    text: "hello",
    attachments: [{ id: "att-1" }],
    providerId: "anthropic",
    model: "claude-sonnet-4-6",
  });
  assert.equal(draft.kind, "draft");
  assert.equal(draft.workspaceId, "ws-1");
  assert.equal(draft.attachments.length, 1);

  const chat = parseQuickChatExpandRequest({
    kind: "chat",
    chatId: "chat-9",
    draftText: "follow-up",
    queuedMessages: [{ content: "queued" }],
  });
  assert.equal(chat.kind, "chat");
  assert.equal(chat.chatId, "chat-9");
  assert.equal(chat.queuedMessages?.length, 1);

  assert.throws(() => parseQuickChatExpandRequest({ kind: "draft", workspaceId: "", text: "x" }));
  assert.throws(() => parseQuickChatExpandRequest({ kind: "chat", chatId: "bad\0id" }));
  assert.throws(() => parseQuickChatExpandRequest({ kind: "other" }));
});

test("createPendingLastWorkspaceTracker surfaces in-flight workspace writes to concurrent settings reads", () => {
  const tracker = createPendingLastWorkspaceTracker();
  const persisted = { lastWorkspaceId: "ws-old" };
  assert.equal(tracker.overlay(persisted).lastWorkspaceId, "ws-old");

  // Main window switches to ws-new while durable disk write is still in flight.
  const firstToken = tracker.beginWrite("ws-new");
  assert.equal(tracker.overlay(persisted).lastWorkspaceId, "ws-new");

  // Rapid second switch before first write finishes: settling first must NOT drop second.
  const secondToken = tracker.beginWrite("ws-latest");
  tracker.settleWrite(firstToken);
  assert.equal(tracker.overlay(persisted).lastWorkspaceId, "ws-latest");

  // Settling latest falls back to whatever is now persisted on disk.
  tracker.settleWrite(secondToken);
  assert.equal(tracker.overlay({ lastWorkspaceId: "ws-latest" }).lastWorkspaceId, "ws-latest");
});

test("external hide resets starter-popover back to compact starter while preserving modal mode", () => {
  const workArea = { x: 0, y: 25, width: 1728, height: 1092 };

  // Hiding while a starter picker is open drops starter-popover back to starter
  // so reopening uses the compact 240px starter stage rather than the 600px popover stage.
  const modeAfterPopoverHide = resolveQuickChatModeOnHide("starter-popover");
  assert.equal(modeAfterPopoverHide, "starter");
  const reopenedStarter = computeQuickChatInitialBounds(workArea, modeAfterPopoverHide);
  assert.equal(reopenedStarter.height, QUICK_CHAT_STAGE_SIZES.starter.height);

  assert.equal(resolveQuickChatModeOnHide("starter"), "starter");

  // Hiding an active State 2 mini-modal preserves modal mode and bounds on reopen.
  const modeAfterModalHide = resolveQuickChatModeOnHide("modal");
  assert.equal(modeAfterModalHide, "modal");
  const reopenedModal = computeQuickChatInitialBounds(workArea, modeAfterModalHide);
  assert.equal(reopenedModal.height, QUICK_CHAT_STAGE_SIZES.modal.height);

  // A late in-flight starter-popover IPC arriving after the window is hidden must not stick.
  assert.deepEqual(
    resolveNextQuickChatMode({
      currentMode: "starter",
      requestedMode: "starter-popover",
      isVisible: false,
    }),
    { mode: "starter", applyResize: false },
  );
  assert.deepEqual(
    resolveNextQuickChatMode({
      currentMode: "modal",
      requestedMode: "starter-popover",
      isVisible: false,
    }),
    { mode: "modal", applyResize: false },
  );
  // Visible starter-popover requests and hidden modal/starter resets still apply.
  assert.deepEqual(
    resolveNextQuickChatMode({
      currentMode: "starter",
      requestedMode: "starter-popover",
      isVisible: true,
    }),
    { mode: "starter-popover", applyResize: true },
  );
  assert.deepEqual(
    resolveNextQuickChatMode({
      currentMode: "starter",
      requestedMode: "modal",
      isVisible: false,
    }),
    { mode: "modal", applyResize: true },
  );
  assert.deepEqual(
    resolveNextQuickChatMode({
      currentMode: "modal",
      requestedMode: "starter",
      isVisible: false,
    }),
    { mode: "starter", applyResize: true },
  );
});

test("setAuxiliaryBackgroundThrottling toggles throttling only on live windows and webContents", () => {
  const writes: boolean[] = [];
  let winDestroyed = false;
  let wcDestroyed = false;
  const win = {
    isDestroyed: () => winDestroyed,
    webContents: {
      isDestroyed: () => wcDestroyed,
      setBackgroundThrottling: (allowed: boolean) => {
        writes.push(allowed);
      },
    },
  };

  assert.equal(setAuxiliaryBackgroundThrottling(null, true), false);
  assert.equal(setAuxiliaryBackgroundThrottling(win, false), true);
  assert.equal(setAuxiliaryBackgroundThrottling(win, true), true);
  wcDestroyed = true;
  assert.equal(setAuxiliaryBackgroundThrottling(win, false), false);
  wcDestroyed = false;
  winDestroyed = true;
  assert.equal(setAuxiliaryBackgroundThrottling(win, false), false);
  assert.deepEqual(writes, [false, true]);
});

test("quickChatWindowOptions sets stable title, Wayland min/max bounds, and compact stage on Wayland tiling WMs", () => {
  const mac = quickChatWindowOptions({ preload: "/tmp/preload.cjs", platform: "darwin", env: {} });
  assert.equal(mac.title, QUICK_CHAT_WINDOW_TITLE);
  assert.equal(mac.type, "panel");
  assert.equal(mac.resizable, false);
  assert.equal(mac.width, QUICK_CHAT_STAGE_SIZES.starter.width);
  assert.equal(mac.height, QUICK_CHAT_STAGE_SIZES.starter.height);
  assert.equal(
    isQuickChatCompactStageFromArgv(mac.webPreferences?.additionalArguments ?? []),
    false,
  );

  const gnomeWayland = quickChatWindowOptions({
    preload: "/tmp/preload.cjs",
    platform: "linux",
    env: { XDG_SESSION_TYPE: "wayland", XDG_CURRENT_DESKTOP: "ubuntu:GNOME" },
  });
  assert.equal(gnomeWayland.title, "Aiden Quick Chat");
  assert.equal(gnomeWayland.resizable, true);
  assert.equal(gnomeWayland.width, 624);
  assert.equal(gnomeWayland.height, 240);
  assert.equal(gnomeWayland.minWidth, 624);
  assert.equal(gnomeWayland.maxWidth, 624);
  assert.equal(gnomeWayland.minHeight, 240);
  assert.equal(gnomeWayland.maxHeight, 240);
  assert.equal(
    isQuickChatCompactStageFromArgv(gnomeWayland.webPreferences?.additionalArguments ?? []),
    false,
  );

  const hyprland = quickChatWindowOptions({
    preload: "/tmp/preload.cjs",
    platform: "linux",
    env: { WAYLAND_DISPLAY: "wayland-1", HYPRLAND_INSTANCE_SIGNATURE: "sig" },
  });
  assert.equal(hyprland.title, "Aiden Quick Chat");
  assert.equal(hyprland.resizable, true);
  assert.equal(hyprland.width, QUICK_CHAT_COMPACT_STAGE_SIZES.starter.width);
  assert.equal(hyprland.height, QUICK_CHAT_COMPACT_STAGE_SIZES.starter.height);
  assert.equal(hyprland.minWidth, 512);
  assert.equal(hyprland.maxHeight, 132);
  assert.equal(
    isQuickChatCompactStageFromArgv(hyprland.webPreferences?.additionalArguments ?? []),
    true,
  );
  assert.deepEqual(hyprland.webPreferences?.additionalArguments, [
    QUICK_CHAT_COMPACT_STAGE_ARGUMENT,
  ]);

  // Forced X11 inside a Hyprland session (via env or CLI flags) stays on the non-Wayland path.
  assert.equal(
    isWaylandQuickChat("linux", {
      XDG_SESSION_TYPE: "wayland",
      HYPRLAND_INSTANCE_SIGNATURE: "sig",
      ELECTRON_OZONE_PLATFORM_HINT: "x11",
    }),
    false,
  );
  // Empty OZONE_PLATFORM must not shadow ELECTRON_OZONE_PLATFORM_HINT=x11.
  assert.equal(
    isWaylandQuickChat("linux", {
      XDG_SESSION_TYPE: "wayland",
      HYPRLAND_INSTANCE_SIGNATURE: "sig",
      OZONE_PLATFORM: "",
      ELECTRON_OZONE_PLATFORM_HINT: "x11",
    }),
    false,
  );
  // CLI --ozone-platform=x11 and --ozone-platform-hint=x11 override Wayland env.
  const xwaylandOnHyprland = quickChatWindowOptions({
    preload: "/tmp/preload.cjs",
    platform: "linux",
    env: { XDG_SESSION_TYPE: "wayland", HYPRLAND_INSTANCE_SIGNATURE: "sig" },
    argv: ["aiden-agent", "--ozone-platform=x11"],
  });
  assert.equal(xwaylandOnHyprland.resizable, false);
  assert.equal(xwaylandOnHyprland.width, QUICK_CHAT_STAGE_SIZES.starter.width);
  assert.equal(
    isQuickChatCompactStageFromArgv(xwaylandOnHyprland.webPreferences?.additionalArguments ?? []),
    false,
  );
  assert.equal(
    isWaylandQuickChat("linux", { XDG_SESSION_TYPE: "wayland", WAYLAND_DISPLAY: "wayland-1" }, [
      "aiden-agent",
      "--ozone-platform-hint",
      "x11",
    ]),
    false,
  );
  // Flags after `--` are ignored.
  assert.equal(
    isWaylandQuickChat("linux", { XDG_SESSION_TYPE: "wayland", WAYLAND_DISPLAY: "wayland-1" }, [
      "aiden-agent",
      "--",
      "--ozone-platform=x11",
    ]),
    true,
  );
  // Explicit Wayland override wins even on an X11 session env.
  assert.equal(
    isWaylandQuickChat("linux", { XDG_SESSION_TYPE: "x11", OZONE_PLATFORM: "wayland" }),
    true,
  );
  assert.equal(
    isWaylandQuickChat("linux", {
      XDG_SESSION_TYPE: "x11",
      OZONE_PLATFORM: "",
      ELECTRON_OZONE_PLATFORM_HINT: "wayland",
    }),
    true,
  );
  assert.equal(
    isWaylandQuickChat("linux", { XDG_SESSION_TYPE: "x11" }, [
      "aiden-agent",
      "--ozone-platform=wayland",
    ]),
    true,
  );
  assert.equal(
    shouldUseCompactQuickChatStage("linux", {
      XDG_SESSION_TYPE: "x11",
      XDG_CURRENT_DESKTOP: "i3",
    }),
    false,
  );
});

test("applyQuickChatWaylandSize unlocks min/max bounds around setSize so stage transitions never clamp", () => {
  const ops: string[] = [];
  let min = { w: 624, h: 240 };
  let max = { w: 624, h: 240 };
  let size = { w: 624, h: 240 };
  const fakeWindow = {
    setMinimumSize(w: number, h: number) {
      ops.push(`min:${w}x${h}`);
      min = { w, h };
    },
    setMaximumSize(w: number, h: number) {
      ops.push(`max:${w}x${h}`);
      max = { w, h };
    },
    setSize(w: number, h: number) {
      // Simulate Wayland compositor clamping to current min/max when non-zero.
      const clampedW = max.w > 0 ? Math.min(Math.max(w, min.w), max.w) : Math.max(w, min.w);
      const clampedH = max.h > 0 ? Math.min(Math.max(h, min.h), max.h) : Math.max(h, min.h);
      ops.push(`size:${clampedW}x${clampedH}`);
      size = { w: clampedW, h: clampedH };
    },
  };

  for (const mode of ["starter-popover", "modal", "starter"] as const) {
    const target = quickChatStageSize(mode, false);
    applyQuickChatWaylandSize(fakeWindow, target);
    assert.deepEqual(size, { w: target.width, h: target.height });
    assert.deepEqual(min, { w: target.width, h: target.height });
    assert.deepEqual(max, { w: target.width, h: target.height });
  }
  assert.deepEqual(ops.slice(0, 5), [
    "min:1x1",
    "max:0x0",
    "size:624x600",
    "min:624x600",
    "max:624x600",
  ]);
});

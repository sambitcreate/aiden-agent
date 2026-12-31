import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { DeviceHostStatus, DeviceServiceState, DeviceSummary } from "../shared/devices.js";
import { DeviceViewer, deviceStatusLabel } from "./device-viewer.js";
import { DeviceFloatingPlaceholder } from "./device-floating-placeholder.js";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { DevicesPanel, DevicesPanelView } = await import("./devices-panel.js");
import type { DevicesPanelViewProps } from "./devices-panel.js";

const IPHONE: DeviceSummary = {
  hostId: "local",
  id: "UDID-1",
  name: "iPhone 17 Pro",
  platform: "ios",
  version: "iOS 27.0",
  booted: true,
  kind: "iphone",
};
const IPAD: DeviceSummary = {
  ...IPHONE,
  id: "UDID-2",
  name: "iPad Air",
  booted: false,
  kind: "ipad",
};

function state(
  hostStatus: DeviceHostStatus,
  extra: Partial<DeviceServiceState> = {},
): DeviceServiceState {
  return {
    hostStatus,
    hostStatuses: { local: { status: hostStatus } },
    hosts: [{ id: "local", kind: "local", name: "This Mac", status: hostStatus }],
    consent: { streaming: hostStatus !== "needs-consent", agentAccess: false, peerSharing: false },
    devices: [],
    sessions: [],
    toolVersions: { hub: "0.12.0", agent: "0.21.12" },
    ...extra,
  };
}

const noop = () => undefined;
function view(props: Partial<DevicesPanelViewProps>) {
  return renderToStaticMarkup(
    <DevicesPanelView
      state={null}
      chatId="chat-1"
      compact={false}
      pending={null}
      error={null}
      onSetup={noop}
      onStart={noop}
      onRefresh={noop}
      onRefreshPeers={noop}
      onOpen={noop}
      onAgentAccess={noop}
      onPeerSharing={noop}
      {...props}
    />,
  );
}

test("the stateful panel renders a checking state before any IPC answers", () => {
  const html = renderToStaticMarkup(
    <DevicesPanel workspaceId="w1" chatId="chat-1" active compact={false} />,
  );
  assert.match(html, /Checking simulator setup/u);
  assert.match(html, /aria-labelledby="devices-empty-title"/u);
});

test("a failed first state read stops the checking spinner and offers Try again", () => {
  const html = view({ state: null, error: "Device service is not running.", onRetryLoad: noop });
  assert.doesNotMatch(html, /Checking simulator setup/u);
  assert.match(html, /Couldn’t check simulator setup/u);
  assert.match(html, /role="alert"[^>]*>Device service is not running\./u);
  assert.match(html, />Try again<\/button>/u);
});

test("consent explains npm and the node-datachannel prebuilt download before setup", () => {
  const html = view({ state: state("needs-consent") });
  assert.match(html, /iOS Simulator/u);
  assert.match(html, /Xcode/u);
  assert.match(html, /from npm/u);
  assert.match(html, /node-datachannel download its prebuilt native binary/u);
  assert.match(html, /Set up simulator streaming/u);
  assert.match(html, /id="devices-empty-title"/u);
  assert.doesNotMatch(html, /border-(red|green|blue|accent)/u);
  assert.match(view({ state: state("disabled") }), /disabled=""[^>]*>Set up simulator streaming/u);
});

test("compact panels keep explanations for assistive technology", () => {
  const html = view({ state: state("needs-consent"), compact: true });
  assert.match(
    html,
    /class="sr-only"[^>]*>Watch and control iOS Simulators from Xcode and Android Emulators/u,
  );
});

test("installing, starting, stopped, unavailable, and error each render their own state", () => {
  const installing = view({
    state: state("installing", {
      hostStatuses: { local: { status: "installing", detail: "expo-device-hub@0.12.0" } },
    }),
  });
  assert.match(installing, /Installing simulator helpers/u);
  assert.match(installing, /role="status"[^>]*>expo-device-hub@0\.12\.0/u);
  assert.match(view({ state: state("starting") }), /Starting simulator helpers/u);
  assert.match(view({ state: state("stopped") }), />Start<\/button>/u);
  const unavailable = view({
    state: state("unavailable", { unavailableReason: "Install Xcode first." }),
  });
  assert.match(unavailable, /Simulators unavailable/u);
  assert.match(unavailable, /Install Xcode first\./u);
  assert.match(unavailable, /Try again/u);
  const failed = view({ state: state("error"), error: "The device hub exited." });
  assert.match(failed, /role="alert"[^>]*>The device hub exited\./u);
});

test("the ready list offers Open or Boot & open, and needs an active chat", () => {
  const html = view({ state: state("ready", { devices: [IPHONE, IPAD] }) });
  assert.match(html, /iPhone 17 Pro/u);
  assert.match(html, /iOS 27\.0 · Booted/u);
  assert.match(html, /aria-label="Open iPhone 17 Pro"/u);
  assert.match(html, /aria-label="Boot and open iPad Air"[^>]*>Boot &amp; open/u);
  assert.match(html, /aria-label="Refresh simulators"/u);

  const noChat = view({ state: state("ready", { devices: [IPHONE] }), chatId: undefined });
  assert.match(noChat, /Open a chat to attach a simulator/u);
  assert.match(noChat, /disabled=""[^>]*aria-label="Open iPhone 17 Pro"/u);
  assert.match(view({ state: state("ready") }), /No iOS simulators found/u);
});

test("agent access is an explicit, labelled switch that discloses the npm install", () => {
  const off = view({ state: state("ready", { devices: [IPHONE] }) });
  assert.match(off, /id="devices-agent-access-label"[^>]*>Let Aiden use simulators/u);
  assert.match(off, /role="switch" aria-checked="false"/u);
  assert.match(off, /aria-labelledby="devices-agent-access-label"/u);
  assert.match(off, /installs agent-device from npm/u);
  const on = view({
    state: state("ready", {
      devices: [IPHONE],
      consent: { streaming: true, agentAccess: true, peerSharing: false },
    }),
    pending: "agent",
  });
  assert.match(on, /role="switch" aria-checked="true"/u);
  assert.match(
    on,
    /disabled=""[^>]*aria-labelledby="devices-agent-access-label"|aria-labelledby="devices-agent-access-label"[^>]*disabled=""/u,
  );
  assert.match(
    view({ state: state("ready"), compact: true }),
    /class="[^"]*\bsr-only"[^>]*>In chats, Aiden can open/u,
  );
});

const PEER_PHONE: DeviceSummary = { ...IPHONE, hostId: "peer:studio", name: "iPhone 17" };

test("a lone Mac keeps the flat list while paired Macs group devices by host", () => {
  const flat = view({ state: state("ready", { devices: [IPHONE] }) });
  assert.doesNotMatch(flat, /devices-host-group/u);
  const grouped = view({
    state: state("ready", {
      devices: [IPHONE, PEER_PHONE],
      hosts: [
        { id: "local", kind: "local", name: "This Mac", status: "ready" },
        { id: "peer:studio", kind: "peer", name: "Studio", status: "ready" },
        {
          id: "peer:laptop",
          kind: "peer",
          name: "Laptop",
          status: "unavailable",
          detail: "Could not reach Laptop.",
        },
      ],
    }),
  });
  assert.equal(grouped.match(/class="devices-host-group"/gu)?.length, 3);
  assert.ok(
    grouped.indexOf(">This Mac<") < grouped.indexOf(">Studio<"),
    "this Mac is listed first",
  );
  assert.match(grouped, /aria-labelledby="devices-host-peer-studio"/u);
  assert.match(grouped, /Open iPhone 17/u);
  assert.match(grouped, /Could not reach Laptop\./u);
  assert.equal(grouped.match(/Try again/gu)?.length, 1, "only the unreachable Mac offers a retry");
  assert.doesNotMatch(grouped, /border-(red|green|blue|accent)/u);
});

test("sharing with paired Macs is a labelled switch shown only while this Mac is ready", () => {
  const html = view({
    state: state("ready", { consent: { streaming: true, agentAccess: false, peerSharing: true } }),
  });
  assert.match(html, /id="devices-peer-sharing-label"[^>]*>Share with paired Macs/u);
  assert.match(
    html,
    /role="switch"[^>]*aria-checked="true"[^>]*aria-labelledby="devices-peer-sharing-label"/u,
  );
  assert.match(html, /Turning this off disconnects them/u);
  assert.doesNotMatch(view({ state: state("stopped") }), /Share with paired Macs/u);
});

test("a ready paired Mac keeps the list usable when this Mac's helpers are unavailable", () => {
  const hosts = [
    {
      id: "local",
      kind: "local" as const,
      name: "This Mac",
      status: "unavailable" as const,
      detail: "Xcode is not installed.",
    },
    { id: "peer:studio", kind: "peer" as const, name: "Studio", status: "ready" as const },
  ];
  const html = view({ state: state("unavailable", { devices: [PEER_PHONE], hosts }) });
  assert.match(html, /Open iPhone 17/u);
  assert.match(html, /Xcode is not installed\./u);
  assert.doesNotMatch(html, /Share with paired Macs/u);
  // Without streaming consent nothing from a peer is shown.
  const off = view({
    state: state("unavailable", {
      devices: [PEER_PHONE],
      hosts,
      consent: { streaming: false, agentAccess: false, peerSharing: false },
    }),
  });
  assert.doesNotMatch(off, /Open iPhone 17/u);
});

test("an open session for this chat renders the viewer, other chats see the list", () => {
  const ready = state("ready", {
    devices: [IPHONE],
    sessions: [{ chatId: "chat-1", hostId: "local", deviceId: "UDID-1", openedBy: "user" }],
  });
  const viewer = () => <div>viewer-shell</div>;
  assert.match(view({ state: ready, viewer }), /viewer-shell/u);
  assert.doesNotMatch(view({ state: ready, viewer, chatId: "chat-2" }), /viewer-shell/u);
});

test("each device tab shows its own session, and no selection shows the picker", () => {
  const ready = state("ready", {
    devices: [IPHONE, IPAD],
    sessions: [
      { chatId: "chat-1", hostId: "local", deviceId: "UDID-1", openedBy: "user" },
      { chatId: "chat-1", hostId: "local", deviceId: "UDID-2", openedBy: "agent" },
    ],
  });
  const viewer = (_session: unknown, device: DeviceSummary) => <div>viewer:{device.name}</div>;
  assert.match(
    view({ state: ready, viewer, selected: { hostId: "local", deviceId: "UDID-2" } }),
    /viewer:iPad Air/u,
  );
  assert.match(
    view({ state: ready, viewer, selected: { hostId: "local", deviceId: "UDID-1" } }),
    /viewer:iPhone 17 Pro/u,
  );
  const picker = view({ state: ready, viewer, selected: null });
  assert.doesNotMatch(picker, /viewer:/u);
  assert.match(picker, /Boot and open iPad Air/u);
  // A tab whose session already ended falls back to the picker rather than another device.
  assert.doesNotMatch(
    view({ state: ready, viewer, selected: { hostId: "local", deviceId: "GONE" } }),
    /viewer:/u,
  );
});

test("a floating device's tab offers Dock instead of a second stream", () => {
  const html = renderToStaticMarkup(
    <DeviceFloatingPlaceholder name="iPhone 17 Pro" onDock={noop} />,
  );
  assert.match(html, /iPhone 17 Pro is floating over the chat/u);
  assert.match(html, /<button[^>]*>Dock in this tab<\/button>/u);
  assert.doesNotMatch(html, /<canvas|role="application"/u);
});

test("the viewer rail offers Float over chat only where the device can float", () => {
  const session = {
    chatId: "chat-1",
    hostId: "local",
    deviceId: "UDID-1",
    openedBy: "user" as const,
  };
  const render = (onFloat?: () => void) =>
    renderToStaticMarkup(
      <DeviceViewer
        chatId="chat-1"
        session={session}
        device={IPHONE}
        active={false}
        compact={false}
        onClose={noop}
        onFloat={onFloat}
      />,
    );
  assert.match(render(noop), /aria-label="Float over chat"/u);
  assert.doesNotMatch(render(), /Float over chat/u);
});

test("the viewer shell labels every control and exposes a focusable screen", () => {
  const html = renderToStaticMarkup(
    <DeviceViewer
      chatId="chat-1"
      session={{ chatId: "chat-1", hostId: "local", deviceId: "UDID-1", openedBy: "user" }}
      device={IPHONE}
      active={false}
      compact={false}
      onClose={noop}
    />,
  );
  for (const name of [
    "Home",
    "Lock",
    "Rotate",
    "Switch to dark appearance",
    "Text size",
    "Screenshot to chat",
    "Device tools",
    "Shut down simulator",
    "Close simulator",
  ]) {
    assert.match(html, new RegExp(`aria-label="${name}"`, "u"), name);
  }
  assert.match(html, /role="toolbar" aria-label="Simulator controls"/u);
  assert.match(html, /tabindex="0" role="application"/u);
  assert.match(html, /role="status" aria-live="polite"/u);
  assert.match(html, /aspect-ratio:0\.46/u);
});

test("an active viewer shows the flat screen until a frame proves the stream can be framed in 3D", () => {
  const html = renderToStaticMarkup(
    <DeviceViewer
      chatId="chat-1"
      session={{ chatId: "chat-1", hostId: "local", deviceId: "UDID-1", openedBy: "user" }}
      device={IPHONE}
      active
      compact={false}
      onClose={noop}
    />,
  );
  assert.match(html, /data-frame="flat"/u);
  assert.doesNotMatch(html, /device-viewer-3d/u);
});

test("viewer status labels", () => {
  assert.equal(deviceStatusLabel("idle", false), "Connecting…");
  assert.equal(deviceStatusLabel("streaming", true), "Live");
  assert.equal(deviceStatusLabel("streaming", false), "Live, input reconnecting…");
  assert.equal(deviceStatusLabel("error", false), "Disconnected");
});

// Simulator discovery and capability loss are exercised in
// tests/e2e/environment-devices-tab.spec.ts against the rendered launcher/panel.

const PIXEL: DeviceSummary = {
  hostId: "local",
  id: "emulator-5554",
  name: "Pixel 9",
  platform: "android",
  version: "Android 15.0",
  booted: true,
  kind: "other",
};
const FOLD_AVD: DeviceSummary = {
  ...PIXEL,
  id: "Pixel_Fold_API_35",
  name: "Pixel Fold",
  booted: false,
};

test("this Mac lists iOS Simulators and Android Emulators in their own sections", () => {
  const html = view({
    state: state("ready", {
      devices: [IPHONE, PIXEL, FOLD_AVD],
      hosts: [
        {
          id: "local",
          kind: "local",
          name: "This Mac",
          status: "ready",
          platforms: [
            { platform: "ios", available: true },
            { platform: "android", available: true },
          ],
        },
      ],
    }),
  });
  assert.match(html, /aria-labelledby="devices-local-ios"/u);
  assert.match(html, /id="devices-local-android"[^>]*>Android Emulators</u);
  assert.ok(
    html.indexOf(">iOS Simulators<") < html.indexOf(">Android Emulators<"),
    "iOS is listed first",
  );
  assert.match(html, /Android 15\.0 · Booted/u);
  assert.match(html, /aria-label="Open Pixel 9"/u);
  assert.match(html, /aria-label="Boot and open Pixel Fold"/u);
  // The Android section holds only Android devices.
  const android = html.slice(html.indexOf(">Android Emulators<"));
  assert.doesNotMatch(android, /iPhone 17 Pro/u);
});

test("a platform this Mac cannot run says why instead of listing nothing", () => {
  const reason =
    "Android SDK not found. Install it with Android Studio, or set ANDROID_HOME to your SDK folder.";
  const html = view({
    state: state("ready", {
      devices: [IPHONE],
      hosts: [
        {
          id: "local",
          kind: "local",
          name: "This Mac",
          status: "ready",
          platforms: [
            { platform: "ios", available: true },
            { platform: "android", available: false, reason },
          ],
        },
      ],
    }),
  });
  assert.match(html, />Android Emulators</u);
  assert.match(
    html,
    /Android SDK not found\. Install it with Android Studio, or set ANDROID_HOME/u,
  );
  assert.match(html, /aria-label="Open iPhone 17 Pro"/u);
  const empty = view({
    state: state("ready", {
      hosts: [
        {
          id: "local",
          kind: "local",
          name: "This Mac",
          status: "ready",
          platforms: [
            { platform: "ios", available: false, reason: "Xcode was not found." },
            { platform: "android", available: true },
          ],
        },
      ],
    }),
  });
  assert.match(empty, /Xcode was not found\./u);
  assert.match(empty, /No Android emulators found\. Create one in Android Studio/u);
  assert.doesNotMatch(empty, /border-(red|green|blue|accent)/u);
});

test("a paired Mac's Android emulators get their own section under that Mac", () => {
  const html = view({
    state: state("ready", {
      devices: [IPHONE, { ...PIXEL, hostId: "peer:studio" }],
      hosts: [
        { id: "local", kind: "local", name: "This Mac", status: "ready" },
        { id: "peer:studio", kind: "peer", name: "Studio", status: "ready" },
      ],
    }),
  });
  assert.match(html, /aria-labelledby="devices-peer-studio-android"/u);
  assert.doesNotMatch(html, /devices-peer-studio-ios/u);
});

test("an Android viewer swaps the iOS rail for Back, Home, Recents, and Power", () => {
  const html = renderToStaticMarkup(
    <DeviceViewer
      chatId="chat-1"
      session={{ chatId: "chat-1", hostId: "local", deviceId: "emulator-5554", openedBy: "user" }}
      device={PIXEL}
      active={false}
      compact={false}
      onClose={noop}
    />,
  );
  for (const name of [
    "Back",
    "Home",
    "Recents",
    "Power",
    "Rotate",
    "Shut down emulator",
    "Close emulator",
  ]) {
    assert.match(html, new RegExp(`aria-label="${name}"`, "u"), name);
  }
  assert.doesNotMatch(html, /aria-label="Lock"/u);
  assert.match(html, /role="toolbar" aria-label="Emulator controls"/u);
  assert.match(html, /aria-roledescription="emulator screen"/u);
  assert.match(html, /aspect-ratio:0\.45/u);
  // Fold controls appear only once the emulator reports a hinge.
  assert.doesNotMatch(html, /Fold device/u);
});

import { invoke, onNotification } from "./ipc-bridge";
import {
  parseDeviceHostCheck,
  type DeviceHostCheck,
  type SshDeviceHostConfig,
} from "../shared/device-ssh-hosts";
import {
  parseDeviceServiceState,
  parseDeviceSettings,
  parseDeviceStreamGrant,
  parseDeviceToolchainState,
  type DeviceActionInput,
  type DeviceConsentKind,
  type DeviceServiceState,
  type DeviceSession,
  type DeviceSettings,
  type DeviceStreamGrant,
  type DeviceToolchainState,
} from "../shared/devices";
import {
  parseDeviceRecordingInfo,
  parseDeviceRecordingList,
  parseDeviceSaveResult,
  type DeviceFeatureTarget,
  type DeviceRecordingInfo,
  type DeviceSaveResult,
} from "../shared/device-features";

async function invokeDeviceToolchain(channel: string): Promise<DeviceToolchainState> {
  const toolchain = parseDeviceToolchainState(await invoke<unknown>(channel));
  if (!toolchain) throw new Error("The simulator tool versions were invalid.");
  return toolchain;
}

async function invokeDeviceState(channel: string, ...args: unknown[]): Promise<DeviceServiceState> {
  const state = parseDeviceServiceState(await invoke<unknown>(channel, ...args));
  if (!state) throw new Error("The simulator state response was invalid.");
  return state;
}

async function invokeDeviceSettings(channel: string, ...args: unknown[]): Promise<DeviceSettings> {
  const settings = parseDeviceSettings(await invoke<unknown>(channel, ...args));
  if (!settings) throw new Error("The simulator settings response was invalid.");
  return settings;
}

async function invokeDeviceSave(channel: string, input: unknown): Promise<DeviceSaveResult> {
  const result = parseDeviceSaveResult(await invoke<unknown>(channel, input));
  if (!result) throw new Error("The save response was invalid.");
  return result;
}

export const devicesApi = {
  getState: () => invokeDeviceState("devices:get-state"),
  setConsent: (kind: DeviceConsentKind, granted: boolean) =>
    invokeDeviceState("devices:consent", kind, granted),
  /** Refreshes this Mac and paired Macs; `"local"` never contacts paired Macs. */
  refresh: (scope?: "local") =>
    scope ? invokeDeviceState("devices:refresh", scope) : invokeDeviceState("devices:refresh"),
  /** Contacts paired Macs only when the user asks. */
  refreshPeers: () => invokeDeviceState("devices:refresh-peers"),
  open: (input: { chatId: string; deviceId: string; hostId?: string }) =>
    invoke<DeviceSession>("devices:open", input),
  close: (input: { chatId: string; hostId: string; deviceId: string; shutdown?: boolean }) =>
    invoke<void>("devices:close", input),
  action: (input: DeviceActionInput) => invokeDeviceSettings("devices:action", input),
  settings: (input: { hostId: string; deviceId: string }) =>
    invokeDeviceSettings("devices:settings", input),
  screenshot: async (input: { hostId: string; deviceId: string }): Promise<Uint8Array> => {
    const png = await invoke<unknown>("devices:screenshot", input);
    if (!(png instanceof Uint8Array) || png.byteLength === 0) {
      throw new Error("The simulator screenshot was invalid.");
    }
    return png;
  },
  streamGrant: async (): Promise<DeviceStreamGrant> => {
    const grant = parseDeviceStreamGrant(await invoke<unknown>("devices:stream-grant"));
    if (!grant) throw new Error("The simulator stream grant was invalid.");
    return grant;
  },
  /** Installed helper versions, read from disk only. */
  toolchain: () => invokeDeviceToolchain("devices:toolchain"),
  pruneTools: () => invokeDeviceToolchain("devices:prune-tools"),
  /** Turns every simulator permission off and deletes the installed helpers. */
  removeTools: () => invokeDeviceState("devices:remove-tools"),
  /** An explicit Start, Connect, or Retry for one host; approved outdated helpers update here. */
  startHost: (hostId: string) => invokeDeviceState("devices:start-host", hostId),
  /** Installs or updates one pinned helper on a host after the user confirmed it. */
  updateTool: (input: { hostId: string; tool: "hub" | "agent" }) =>
    invokeDeviceState("devices:update-tool", input),
  /** Reads helper versions; contacts SSH hosts but never installs or starts anything. */
  inspectTools: () => invokeDeviceState("devices:inspect-tools"),
  saveSshHost: (config: SshDeviceHostConfig) => invokeDeviceState("devices:ssh-save", config),
  removeSshHost: (hostId: string) => invokeDeviceState("devices:ssh-remove", hostId),
  /** **Test connection**: contacts the host once; never installs or starts anything there. */
  testSshHost: async (config: SshDeviceHostConfig): Promise<DeviceHostCheck> => {
    const check = parseDeviceHostCheck(await invoke<unknown>("devices:ssh-test", config));
    if (!check) throw new Error("The connection check response was invalid.");
    return check;
  },
  onState: (handler: (state: DeviceServiceState) => void) =>
    onNotification<unknown>("devices:state", (payload) => {
      const state = parseDeviceServiceState(payload);
      if (state) handler(state);
    }),
  /** The native trackpad gesture ended (Electron's `gestureScrollEnd`), so a 3D orbit can settle. */
  onTrackpadScrollEnd: (handler: () => void) =>
    onNotification<unknown>("devices:trackpad-scroll-end", () => handler()),
  /** An agent opened a device for this chat; it floats over the chat or its tab comes forward. */
  onReveal: (handler: (chatId: string, target?: { hostId: string; deviceId: string }) => void) =>
    onNotification<unknown>("devices:reveal", (payload) => {
      const value = (payload ?? {}) as { chatId?: unknown; hostId?: unknown; deviceId?: unknown };
      if (typeof value.chatId !== "string" || !value.chatId) return;
      const target =
        typeof value.hostId === "string" &&
        value.hostId &&
        typeof value.deviceId === "string" &&
        value.deviceId
          ? { hostId: value.hostId, deviceId: value.deviceId }
          : undefined;
      handler(value.chatId, target);
    }),
  /** Shuts the device down if it is booted, then erases it. `deviceId` is its id now (an emulator goes back to its AVD name). */
  erase: (target: DeviceFeatureTarget) =>
    invoke<{ wasBooted: boolean; deviceId: string }>("devices:erase", target),
  /** Host clipboard text to the device: the simulator pasteboard (send Cmd+V afterwards), or typed into the emulator. */
  pasteClipboard: (target: DeviceFeatureTarget) =>
    invoke<{ bytes: number }>("devices:clipboard-paste", target),
  /** The simulator's pasteboard text onto the host clipboard. */
  copyClipboard: (target: DeviceFeatureTarget) =>
    invoke<{ bytes: number }>("devices:clipboard-copy", target),
  recordings: async (): Promise<DeviceRecordingInfo[]> => {
    const list = parseDeviceRecordingList(await invoke<unknown>("devices:recordings-list"));
    if (!list) throw new Error("The simulator recordings response was invalid.");
    return list;
  },
  startRecording: async (
    input: DeviceFeatureTarget & { chatId: string },
  ): Promise<DeviceRecordingInfo> => {
    const info = parseDeviceRecordingInfo(await invoke<unknown>("devices:recording-start", input));
    if (!info) throw new Error("The simulator recording response was invalid.");
    return info;
  },
  stopRecording: async (id: string): Promise<DeviceRecordingInfo> => {
    const info = parseDeviceRecordingInfo(await invoke<unknown>("devices:recording-stop", { id }));
    if (!info) throw new Error("The simulator recording response was invalid.");
    return info;
  },
  /** Shows the save dialog; a cancelled dialog deletes the recording. */
  saveRecording: (id: string) => invokeDeviceSave("devices:recording-save", { id }),
  discardRecording: (id: string) => invoke<void>("devices:recording-discard", { id }),
  saveScreenshot: (input: { hostId: string; deviceId: string }) =>
    invokeDeviceSave("devices:screenshot-save", input),
  /** Saves the 3D view's framed-device PNG through the same save dialog. */
  saveFramedScreenshot: (input: { hostId: string; deviceId: string; png: Uint8Array }) =>
    invokeDeviceSave("devices:framed-screenshot-save", input),
  /** Reveals a file this launch saved from the Simulator tab. */
  revealSaved: (path: string) => invoke<void>("devices:reveal-saved", { path }),
  onRecordings: (handler: (recordings: DeviceRecordingInfo[]) => void) =>
    onNotification<unknown>("devices:recordings", (payload) => {
      const list = parseDeviceRecordingList(payload);
      if (list) handler(list);
    }),
};

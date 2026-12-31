// Push fan-out service shared by Electron Desktop and `aiden serve`.
//
// Responsibilities:
// - Deduplicate events (last 1000 keys in memory).
// - Filter registered devices by `push:alerts`, required grants, and user preferences.
// - Seal each preview with that device's own 32-byte key and pairing tag.
// - Forget gone tokens (`410`) via `registry.clearDevicePush`.
// - Track in-memory Live Activity tokens per `runId`, push Live Activity updates,
//   and suppress duplicate completion/failure alerts for devices already holding
//   an active Live Activity token for that run.

import type { HostRunPendingPrompt, HostRunSummary } from "../host-run-registry.js";
import type { PushSender } from "./push-client.js";
import {
  encodeSafeDeepLinkId,
  eventsForRunChange,
  liveActivityPushFor,
  type AidenRemotePushPreferences,
  type PushEvent,
} from "./push-events.js";
import type { RelaySendRequest } from "./push-relay-contract.js";
import { pushPairingTag, sealPushPreview } from "./push-seal.js";

const MAX_DEDUPE_KEYS = 1_000;
const MAX_LIVE_ACTIVITIES_PER_DEVICE = 16;

export interface RegisteredPushDevice {
  deviceId: string;
  capabilities: readonly string[];
  push: {
    platform: "ios" | "android";
    token: string;
    apnsEnvironment?: "production" | "development";
    previewKey: string;
    preferences: AidenRemotePushPreferences;
    updatedAt: string;
  };
}

export interface PushRegistry {
  listPushDevices(): Promise<RegisteredPushDevice[]> | RegisteredPushDevice[];
  /** Clear push registration for `deviceId`; when `expectedToken` is given, clear only if the stored token still matches. */
  clearDevicePush(deviceId: string, expectedToken?: string): Promise<boolean | void>;
}

export interface PushService {
  isConfigured(): boolean;
  notify(event: PushEvent): Promise<void>;
  sendTest(deviceId: string, instanceId: string): Promise<boolean>;
  noteRunChange(
    summary: HostRunSummary,
    removed: boolean,
    lookup: {
      instanceId: string;
      /**
       * Optional isolation gate (backed by `hostFeedChat()` in production) that
       * filters out Bot chats and chats in hidden/non-Remote workspaces.
       */
      chatAllowed?(chatId: string): Promise<boolean> | boolean;
      chatTitle(chatId: string): Promise<string> | string;
      prompt(id: string): HostRunPendingPrompt | undefined;
    },
  ): Promise<void>;
  registerLiveActivity(deviceId: string, runId: string, token: string): void;
  removeLiveActivity(deviceId: string, runId: string): void;
  revokeDevice(deviceId: string): void;
  dispose(): void;
}

export function createPushService(deps: {
  registry: PushRegistry;
  sender: PushSender;
  now?: () => number;
  onLog?: (phase: string) => void;
}): PushService {
  const now = deps.now ?? Date.now;
  const dedupeKeys = new Set<string>();
  const lastRunSummaries = new Map<string, HostRunSummary>();
  const runChangeTails = new Map<string, Promise<void>>();
  // runId -> Map<deviceId, token>
  const liveActivities = new Map<string, Map<string, string>>();
  let disposed = false;

  function claimDedupeKey(key: string): boolean {
    if (dedupeKeys.has(key)) return false;
    dedupeKeys.add(key);
    while (dedupeKeys.size > MAX_DEDUPE_KEYS) {
      const oldest = dedupeKeys.values().next().value;
      if (oldest === undefined) break;
      dedupeKeys.delete(oldest);
    }
    return true;
  }

  function deviceEligible(device: RegisteredPushDevice, event: PushEvent): boolean {
    if (!device.capabilities.includes("push:alerts")) return false;
    for (const grant of event.requiredGrants) {
      if (!device.capabilities.includes(grant)) return false;
    }
    return device.push.preferences[event.preference] === true;
  }

  function liveActivityDeviceEligible(device: RegisteredPushDevice): boolean {
    return (
      device.push.platform === "ios" &&
      device.capabilities.includes("push:alerts") &&
      device.capabilities.includes("chat:read") &&
      device.capabilities.includes("runs:observe")
    );
  }

  function decodePreviewKey(base64Key: string): Buffer | null {
    try {
      const buf = Buffer.from(base64Key, "base64");
      return buf.byteLength === 32 ? buf : null;
    } catch {
      return null;
    }
  }

  async function sendAlertToDevice(
    device: RegisteredPushDevice,
    kind: Exclude<RelaySendRequest["kind"], "live_activity">,
    thread: string,
    preview: PushEvent["preview"],
    options: { category?: string; timeSensitive: boolean },
  ): Promise<"sent" | "gone" | "dropped"> {
    const key = decodePreviewKey(device.push.previewKey);
    if (!key) return "dropped";
    let pairing: string;
    let sealed: string;
    try {
      pairing = pushPairingTag(key);
      sealed = sealPushPreview(key, kind, preview);
    } catch {
      return "dropped";
    }
    const request: RelaySendRequest =
      device.push.platform === "ios"
        ? {
            platform: "ios",
            environment: device.push.apnsEnvironment ?? "production",
            token: device.push.token,
            kind,
            thread,
            pairing,
            sealed,
            ...(options.category ? { category: options.category } : {}),
            ...(options.timeSensitive ? { timeSensitive: true } : {}),
          }
        : {
            platform: "android",
            token: device.push.token,
            kind,
            thread,
            pairing,
            sealed,
            highPriority: options.timeSensitive,
          };
    const outcome = await deps.sender.send(request).catch(() => "dropped" as const);
    if (outcome === "gone") {
      const cleared = await deps.registry
        .clearDevicePush(device.deviceId, device.push.token)
        .catch(() => false);
      if (cleared !== false) {
        revokeDevice(device.deviceId);
      }
    }
    return outcome;
  }

  function revokeDevice(deviceId: string): void {
    for (const [runId, entries] of liveActivities) {
      entries.delete(deviceId);
      if (entries.size === 0) liveActivities.delete(runId);
    }
  }

  async function notify(event: PushEvent, skipDeviceIds?: ReadonlySet<string>): Promise<void> {
    if (disposed) return;
    if (!claimDedupeKey(event.dedupeKey)) return;
    let devices: RegisteredPushDevice[];
    try {
      devices = await deps.registry.listPushDevices();
    } catch {
      deps.onLog?.("push_list_devices_failed");
      return;
    }
    await Promise.all(
      devices.map(async (device) => {
        if (disposed) return;
        if (skipDeviceIds?.has(device.deviceId)) return;
        if (!deviceEligible(device, event)) return;
        const preview = device.push.preferences.showMessageText
          ? event.preview
          : event.redactedPreview;
        await sendAlertToDevice(device, event.kind, event.thread, preview, {
          category: event.category,
          timeSensitive: event.timeSensitive,
        });
      }),
    );
  }

  return {
    isConfigured: () => deps.sender.isConfigured?.() ?? true,
    notify: (event) => notify(event),

    async sendTest(deviceId: string, instanceId: string): Promise<boolean> {
      if (disposed) return false;
      const devices = await deps.registry.listPushDevices();
      const target = devices.find((device) => device.deviceId === deviceId);
      if (!target || !target.capabilities.includes("push:alerts")) return false;
      const outcome = await sendAlertToDevice(
        target,
        "test",
        "test",
        {
          title: "Aiden",
          body: "Test notification",
          deepLink: `aiden-otg://new-chat?instance=${encodeSafeDeepLinkId(instanceId)}`,
        },
        { timeSensitive: true },
      );
      return outcome === "sent";
    },

    noteRunChange(summary, removed, lookup): Promise<void> {
      if (disposed) return Promise.resolve();
      const snapshot: HostRunSummary = {
        ...summary,
        pendingApprovalIds: [...summary.pendingApprovalIds],
        pendingQuestionIds: [...summary.pendingQuestionIds],
      };
      const promptSnapshots = new Map<string, HostRunPendingPrompt | undefined>();
      if (!removed) {
        for (const id of [...snapshot.pendingApprovalIds, ...snapshot.pendingQuestionIds]) {
          promptSnapshots.set(id, lookup.prompt(id));
        }
      }
      const runId = snapshot.runId;
      const previousTail = runChangeTails.get(runId) ?? Promise.resolve();
      const nextTail = previousTail
        .catch(() => undefined)
        .then(async () => {
          if (disposed) return;
          if (removed) {
            lastRunSummaries.delete(runId);
            liveActivities.delete(runId);
            return;
          }
          const previous = lastRunSummaries.get(runId);
          if (previous && snapshot.lastSequence <= previous.lastSequence) {
            return;
          }
          lastRunSummaries.set(runId, snapshot);

          const liveUpdate = liveActivityPushFor(snapshot, previous, now());
          const liveTokens = liveUpdate ? liveActivities.get(runId) : undefined;
          const hasLiveActivityTargets = Boolean(liveTokens && liveTokens.size > 0);
          const baseEvents = eventsForRunChange(snapshot, previous, {
            instanceId: lookup.instanceId,
            chatTitle: () => "Aiden",
            prompt: (id) => promptSnapshots.get(id),
          });
          if (!hasLiveActivityTargets && baseEvents.length === 0) return;

          // Check registered push devices before querying chatAllowed/chatTitle so
          // hosts with zero eligible push devices never scan chat metadata.
          let devices: RegisteredPushDevice[];
          try {
            devices = await deps.registry.listPushDevices();
          } catch {
            deps.onLog?.("push_list_devices_failed");
            if (liveUpdate?.event === "end") liveActivities.delete(runId);
            return;
          }
          if (disposed) return;
          if (devices.length === 0) {
            if (liveUpdate?.event === "end") liveActivities.delete(runId);
            return;
          }

          const devicesById = new Map(devices.map((device) => [device.deviceId, device]));
          const hasEligibleLiveDevice =
            hasLiveActivityTargets &&
            [...liveTokens!.keys()].some((deviceId) => {
              const device = devicesById.get(deviceId);
              return device !== undefined && liveActivityDeviceEligible(device);
            });
          const hasEligibleAlertDevice = baseEvents.some(
            (event) =>
              !dedupeKeys.has(event.dedupeKey) &&
              devices.some((device) => deviceEligible(device, event)),
          );
          if (!hasEligibleLiveDevice && !hasEligibleAlertDevice) {
            if (liveUpdate?.event === "end") liveActivities.delete(runId);
            return;
          }

          if (lookup.chatAllowed) {
            const allowed = await Promise.resolve(lookup.chatAllowed(snapshot.chatId)).catch(
              () => false,
            );
            if (!allowed || disposed) {
              if (liveUpdate?.event === "end") liveActivities.delete(runId);
              return;
            }
          }

          const suppressedTerminalDevices = new Set<string>();

          if (liveUpdate) {
            const tokens = liveActivities.get(runId);
            if (tokens && tokens.size > 0) {
              const currentDevices = lookup.chatAllowed
                ? await Promise.resolve(deps.registry.listPushDevices()).catch(() => [])
                : devices;
              const byId = new Map(currentDevices.map((device) => [device.deviceId, device]));
              await Promise.all(
                [...tokens.entries()].map(async ([deviceId, token]) => {
                  const device = byId.get(deviceId);
                  if (!device || !liveActivityDeviceEligible(device)) {
                    return;
                  }
                  const alertAllowed =
                    liveUpdate.alertKind === "completed"
                      ? device.push.preferences.responseReady === true
                      : liveUpdate.alertKind === "failed"
                        ? device.push.preferences.runFailed === true
                        : false;
                  const outcome = await deps.sender
                    .send({
                      platform: "ios",
                      environment: device.push.apnsEnvironment ?? "production",
                      token,
                      kind: "live_activity",
                      event: liveUpdate.event,
                      contentState: liveUpdate.contentState,
                      ...(liveUpdate.staleDate !== undefined
                        ? { staleDate: liveUpdate.staleDate }
                        : {}),
                      ...(liveUpdate.dismissalDate !== undefined
                        ? { dismissalDate: liveUpdate.dismissalDate }
                        : {}),
                      ...(liveUpdate.alertKind !== undefined && alertAllowed
                        ? { alertKind: liveUpdate.alertKind }
                        : {}),
                      priority: liveUpdate.priority,
                    })
                    .catch(() => "dropped" as const);
                  if (outcome === "sent" && liveUpdate.event === "end") {
                    suppressedTerminalDevices.add(deviceId);
                  } else if (outcome === "gone" && tokens.get(deviceId) === token) {
                    tokens.delete(deviceId);
                  }
                }),
              );
              if (liveUpdate.event === "end") {
                liveActivities.delete(runId);
              }
            }
          }

          if (baseEvents.length === 0) return;
          const resolvedTitle =
            (await Promise.resolve(lookup.chatTitle(snapshot.chatId)).catch(() => "Aiden")) ||
            "Aiden";
          const events = eventsForRunChange(snapshot, previous, {
            instanceId: lookup.instanceId,
            chatTitle: () => resolvedTitle,
            prompt: (id) => promptSnapshots.get(id),
          });
          for (const event of events) {
            const skip =
              event.kind === "completed" || event.kind === "failed"
                ? suppressedTerminalDevices
                : undefined;
            await notify(event, skip);
          }
        })
        .finally(() => {
          if (runChangeTails.get(runId) === nextTail) {
            runChangeTails.delete(runId);
          }
        });
      runChangeTails.set(runId, nextTail);
      return nextTail;
    },

    registerLiveActivity(deviceId: string, runId: string, token: string): void {
      if (disposed) return;
      // Enforce a per-device cap by evicting the oldest run token if needed.
      const deviceRuns: string[] = [];
      for (const [existingRunId, entries] of liveActivities) {
        if (entries.has(deviceId)) deviceRuns.push(existingRunId);
      }
      while (
        deviceRuns.length >= MAX_LIVE_ACTIVITIES_PER_DEVICE &&
        !liveActivities.get(runId)?.has(deviceId)
      ) {
        const oldest = deviceRuns.shift();
        if (!oldest) break;
        const map = liveActivities.get(oldest);
        map?.delete(deviceId);
        if (map && map.size === 0) liveActivities.delete(oldest);
      }
      let entries = liveActivities.get(runId);
      if (!entries) {
        entries = new Map();
        liveActivities.set(runId, entries);
      }
      entries.set(deviceId, token);
    },

    removeLiveActivity(deviceId: string, runId: string): void {
      const entries = liveActivities.get(runId);
      if (!entries) return;
      entries.delete(deviceId);
      if (entries.size === 0) liveActivities.delete(runId);
    },

    revokeDevice,

    dispose(): void {
      disposed = true;
      dedupeKeys.clear();
      lastRunSummaries.clear();
      liveActivities.clear();
    },
  };
}

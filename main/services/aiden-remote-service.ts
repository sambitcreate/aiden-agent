import { remoteAppControls } from "./aiden-remote-app-controls.js";
import type { AidenRemoteProviderService } from "./aiden-remote-providers.js";
import { AidenRemoteTtsService } from "./aiden-remote-tts.js";
import { spawn, type ChildProcess } from "node:child_process";
import type Bonjour from "bonjour-service";
import { createHash, X509Certificate } from "node:crypto";
import { createServer as createHttpServer, type Server as HttpServer } from "node:http";
import { createServer as createHttpsServer, type Server as HttpsServer } from "node:https";
import { createServer as createNetServer, type Server as NetServer, type Socket } from "node:net";
import os from "node:os";
import { peerLanInterfaceAddresses } from "./peer-routes.js";
import { registerListeningPort } from "./loopback-ports.js";
import { SHUTDOWN_BUDGET_MS } from "../shutdown-budgets.js";
import {
  drainAndCloseHttpServer,
  exemptLongUploadsFromRequestTimeout,
  guardHttpResponseWriteErrors,
  keepIdleConnections,
  type DrainAndCloseHttpServerOptions,
} from "./http-server-guards.js";
import type { Duplex } from "node:stream";
import {
  AIDEN_REMOTE_BASE_PATH,
  type AidenRemoteProgressCapability,
} from "./aiden-remote-protocol.js";
import {
  AidenRemotePairingService,
  type AidenRemoteDesktopPairing,
  type AidenRemotePairingBootstrap,
  type AidenRemotePairingWindowStatus,
} from "./aiden-remote-pairing.js";
import {
  AidenRemotePairingRequestService,
  type AidenPairingRequestDecisionResult,
  type AidenPairingRequestPrompt,
  type AidenPairingRequestTransport,
  type AidenPairingRequestTransportIdentity,
  type AidenPairingRequestTrust,
} from "./aiden-remote-pairing-requests.js";
import {
  createAidenRemotePushCoordination,
  createAidenRemoteRequestHandler,
  createAidenRemoteUpgradeHandler,
  progressCapabilitySupported,
  type AidenRemoteRouterDependencies,
} from "./aiden-remote-router.js";
import {
  isAidenRemoteLivePairedDevice,
  type AidenRemoteConnectionMode,
  type AidenRemoteStateDocument,
  type AidenRemoteStateRegistry,
} from "./aiden-remote-state.js";
import type { AidenRemoteTlsIdentity } from "./aiden-remote-tls-identity.js";
import {
  fetchTlsServerSpkiSha256,
  classifyAidenRemoteTlsEndpointFailure,
} from "./aiden-remote-tls-identity.js";
import type {
  AidenRemoteTailscaleController,
  AidenTailscaleConnectionStatus,
  AidenTailscaleRouteState,
  AidenTailscaleTakeoverReview,
} from "./aiden-remote-tailscale.js";
import {
  aidenTailscaleCanonicalLoopbackTargets,
  planAidenTailscaleConnect,
} from "./aiden-remote-tailscale-route.js";
import type { AidenRemoteWorkspaceBrowserService } from "./aiden-remote-workspace-browser.js";
import type { AidenRemoteWorkspaceService } from "./aiden-remote-workspaces.js";
import type { AidenRemoteChatService } from "./aiden-remote-chats.js";
import type { AidenRemoteModelService } from "./aiden-remote-models.js";
import type { AidenRemoteStreamService } from "./aiden-remote-streams.js";
import type { AidenRemoteFileService } from "./aiden-remote-files.js";
import type { AidenRemoteBotFileService } from "./aiden-remote-bot-files.js";
import type { AidenRemoteGitService } from "./aiden-remote-git.js";
import type { AidenRemoteMemorySettingsService } from "./aiden-remote-memory-settings.js";
import type { AidenRemoteBotService } from "./aiden-remote-bots.js";
import type { AidenRemoteSpeechService } from "./aiden-remote-speech.js";
import type { UsageDateRange, UsageSummary } from "./types.js";
import {
  AIDEN_REMOTE_PRODUCTION_LAN_PORT,
  aidenRemotePortCandidatesForRange,
} from "./aiden-remote-ports.js";

const MAX_CONNECTIONS = 64;
const REQUEST_TIMEOUT_MS = 30_000;
/**
 * Bounded drain window for in-flight HTTP responses during listener teardown.
 * Kept strictly below `SHUTDOWN_BUDGET_MS.remoteAccess` (5 s) so Remote
 * teardown finishes cleanly before the outer app shutdown budget expires.
 */
const DEFAULT_SERVER_DRAIN_GRACE_MS = Math.min(
  3_500,
  Math.max(250, SHUTDOWN_BUDGET_MS.remoteAccess - 1_500),
);
/** First keepalive probe after this much silence; the kernel then probes and drops a dead peer. */
const SOCKET_KEEPALIVE_MS = 30_000;
/** The certificate renews 7 days before expiry, so a daily check has days of slack. */
const TLS_REFRESH_INTERVAL_MS = 24 * 60 * 60 * 1_000;
/**
 * How long a probed Tailscale Serve certificate pin is reused for incoming
 * connection requests, so unauthenticated requests cannot drive one TLS probe
 * each. Manual pairing always probes afresh.
 */
const TAILSCALE_PIN_CACHE_MS = 60_000;

export class AidenRemotePortInUseError extends Error {
  readonly code = "remote_port_in_use" as const;

  constructor(readonly lanPort: number) {
    super(
      `Aiden Remote cannot use private port ${lanPort}. Stop the other Aiden profile using it, then try again.`,
    );
    this.name = "AidenRemotePortInUseError";
  }
}

class AidenRemoteRelocationPreflightError extends Error {
  constructor() {
    super(
      "Aiden couldn't verify existing Tailscale routes before moving this endpoint. Try again when Tailscale is available.",
    );
    this.name = "AidenRemoteRelocationPreflightError";
  }
}

export function aidenRemotePortCandidates(preferredPort: number): number[] {
  return aidenRemotePortCandidatesForRange(preferredPort, AIDEN_REMOTE_PRODUCTION_LAN_PORT);
}

export interface AidenRemoteBonjourPublisher {
  start(
    input: { instanceId: string; displayName: string; port: number; hostname?: string },
    onUnexpectedFailure: (error: Error) => void,
  ): Promise<void>;
  stop(): void;
}

export interface AidenRemoteServiceLogEntry {
  level: "info" | "warn" | "error";
  event: string;
  details?: Record<string, string | number | boolean | undefined>;
}

export function aidenRemoteBonjourServiceName(displayName: string, instanceId: string): string {
  const publicSuffix = createHash("sha256").update(instanceId, "utf8").digest("hex").slice(0, 6);
  const suffix = ` [${publicSuffix}]`;
  let label = displayName;
  while (Buffer.byteLength(`${label}${suffix}`, "utf8") > 63) {
    label = [...label].slice(0, -1).join("");
  }
  return `${label || "Aiden"}${suffix}`;
}

export interface AidenRemoteServiceOptions {
  state: AidenRemoteStateRegistry;
  appVersion: string;
  botCapabilitiesSupported?: () => boolean;
  hostname?: string;
  loadTlsIdentity(): Promise<AidenRemoteTlsIdentity>;
  /**
   * How often a running LAN listener reloads its TLS identity so a renewed
   * certificate is served without restarting Remote. Defaults to daily.
   */
  tlsRefreshIntervalMs?: number;
  /**
   * Maximum grace window to drain in-flight HTTP responses when stopping
   * listeners. Clamped strictly below `SHUTDOWN_BUDGET_MS.remoteAccess`.
   */
  shutdownDrainGraceMs?: number;
  resolveTlsEndpointPin?: (hostname: string, port?: number) => Promise<string>;
  tailscale: Pick<AidenRemoteTailscaleController, "status" | "connect" | "disconnect"> &
    Partial<
      Pick<
        AidenRemoteTailscaleController,
        "inspectRoute" | "assessRoute" | "reviewTakeover" | "takeOver" | "reconcilePendingOutcome"
      >
    >;
  bonjour: AidenRemoteBonjourPublisher;
  notifyPairingChanged?: () => void;
  /**
   * Persisted "Accept connection requests" setting. When absent the host
   * serves no `/pairing/requests` routes at all.
   */
  pairingRequestSettings?: {
    load(): Promise<boolean>;
    save(accept: boolean): Promise<void>;
    revokeDevice(deviceId: string): Promise<boolean>;
  };
  /** Called whenever the set of incoming connection requests may have changed. */
  notifyPairingRequestsChanged?: () => void;
  /** Simulator sharing relay (Simulator devices Phase 5); absent when the feature is off. */
  simulators?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["simulators"];
  /** Host platform for the opt-in `/health?detail=host` descriptor. */
  hostPlatform?: import("./aiden-remote-protocol.js").AidenRemoteHostPlatform;
  /** Revision 71: `GET /server`'s `host.kind`; `server` for the headless `aiden serve`. */
  hostKind?: import("./aiden-remote-protocol.js").AidenRemoteServerHostKind;
  /** Bot event routines' links (`POST /hooks/bot-routines/{token}`). */
  botRoutineWebhook?: AidenRemoteRouterDependencies["botRoutineWebhook"];
  /** Chat tasks' links (`POST /hooks/tasks/{token}`). */
  taskTriggerWebhook?: AidenRemoteRouterDependencies["taskTriggerWebhook"];
  workspaceApi?: (instanceId: string) =>
    | {
        workspaces: Pick<
          AidenRemoteWorkspaceService,
          "list" | "get" | "create" | "update" | "remove"
        >;
        workspaceBrowser: Pick<
          AidenRemoteWorkspaceBrowserService,
          "listRoots" | "listChildren" | "createSelection"
        >;
        chats?: Pick<
          AidenRemoteChatService,
          | "list"
          | "listSummaries"
          | "classify"
          | "authorizeRetainedBotChat"
          | "runMutation"
          | "get"
          | "create"
          | "rename"
          | "move"
          | "remove"
          | "startTurn"
        > &
          Partial<Pick<AidenRemoteChatService, "messagesWindow">>;
        hostFeed?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["hostFeed"];
        inboxHints?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["inboxHints"];
        push?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["push"];
        hostRuns?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["hostRuns"];
        chatProgress?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["chatProgress"];
        models?: Pick<AidenRemoteModelService, "list">;
        streams?: Pick<
          AidenRemoteStreamService,
          | "streamChatId"
          | "status"
          | "pendingApproval"
          | "approvalRequiredCapability"
          | "cancel"
          | "respondApproval"
          | "openEvents"
        >;
        files?: Pick<AidenRemoteFileService, "list" | "read" | "write">;
        botFiles?: Pick<AidenRemoteBotFileService, "list" | "read" | "write">;
        git?: Pick<
          AidenRemoteGitService,
          | "review"
          | "diff"
          | "branches"
          | "checkout"
          | "createBranch"
          | "commit"
          | "pushCapability"
          | "push"
          | "compare"
          | "comparisonDiff"
          | "worktrees"
          | "createWorktree"
          | "deleteManagedWorktree"
        >;
        schedules?: AidenRemoteRouterDependencies["schedules"];
        appControls?: typeof remoteAppControls;
        providers?: Pick<AidenRemoteProviderService, "create">;
        memorySettings?: Pick<AidenRemoteMemorySettingsService, "get" | "update">;
        spending?: AidenRemoteRouterDependencies["spending"];
        backgroundJobs?: AidenRemoteRouterDependencies["backgroundJobs"];
        usage?: { summary(range: UsageDateRange): Promise<UsageSummary> };
        readAloud?: AidenRemoteTtsService;
        liveVoice?: AidenRemoteRouterDependencies["liveVoice"];
        speech?: Pick<
          AidenRemoteSpeechService,
          "status" | "select" | "startDownload" | "cancelDownload" | "deleteModel" | "transcribe"
        >;
        botSessions?: AidenRemoteRouterDependencies["botSessions"];
        botWatches?: AidenRemoteRouterDependencies["botWatches"];
        botRecency?: AidenRemoteRouterDependencies["botRecency"];
        workspaceArtifacts?: AidenRemoteRouterDependencies["workspaceArtifacts"];
        botOpenWork?: AidenRemoteRouterDependencies["botOpenWork"];
        botRoutineModels?: AidenRemoteRouterDependencies["botRoutineModels"];
        botPeers?: AidenRemoteRouterDependencies["botPeers"];
        approvalSettings?: AidenRemoteRouterDependencies["approvalSettings"];
        bots?: Pick<
          AidenRemoteBotService,
          | "list"
          | "get"
          | "create"
          | "updateIdentity"
          | "capabilityCatalog"
          | "updateAccess"
          | "createChat"
        > &
          Partial<
            Pick<
              AidenRemoteBotService,
              | "listConversations"
              | "putAvatar"
              | "deleteAvatar"
              | "avatarContent"
              | "delete"
              | "supportsChatActivity"
              | "supportsBotMessaging"
              | "updateMessaging"
            >
          >;
        settle?: () => Promise<void>;
      }
    | Promise<{
        workspaces: Pick<
          AidenRemoteWorkspaceService,
          "list" | "get" | "create" | "update" | "remove"
        >;
        workspaceBrowser: Pick<
          AidenRemoteWorkspaceBrowserService,
          "listRoots" | "listChildren" | "createSelection"
        >;
        chats?: Pick<
          AidenRemoteChatService,
          | "list"
          | "listSummaries"
          | "classify"
          | "authorizeRetainedBotChat"
          | "runMutation"
          | "get"
          | "create"
          | "rename"
          | "move"
          | "remove"
          | "startTurn"
        > &
          Partial<Pick<AidenRemoteChatService, "messagesWindow">>;
        hostFeed?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["hostFeed"];
        inboxHints?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["inboxHints"];
        push?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["push"];
        hostRuns?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["hostRuns"];
        chatProgress?: import("./aiden-remote-router.js").AidenRemoteRouterDependencies["chatProgress"];
        models?: Pick<AidenRemoteModelService, "list">;
        streams?: Pick<
          AidenRemoteStreamService,
          | "streamChatId"
          | "status"
          | "pendingApproval"
          | "approvalRequiredCapability"
          | "cancel"
          | "respondApproval"
          | "openEvents"
        >;
        files?: Pick<AidenRemoteFileService, "list" | "read" | "write">;
        botFiles?: Pick<AidenRemoteBotFileService, "list" | "read" | "write">;
        git?: Pick<
          AidenRemoteGitService,
          | "review"
          | "diff"
          | "branches"
          | "checkout"
          | "createBranch"
          | "commit"
          | "pushCapability"
          | "push"
          | "compare"
          | "comparisonDiff"
          | "worktrees"
          | "createWorktree"
          | "deleteManagedWorktree"
        >;
        schedules?: AidenRemoteRouterDependencies["schedules"];
        appControls?: typeof remoteAppControls;
        providers?: Pick<AidenRemoteProviderService, "create">;
        memorySettings?: Pick<AidenRemoteMemorySettingsService, "get" | "update">;
        spending?: AidenRemoteRouterDependencies["spending"];
        backgroundJobs?: AidenRemoteRouterDependencies["backgroundJobs"];
        usage?: { summary(range: UsageDateRange): Promise<UsageSummary> };
        readAloud?: AidenRemoteTtsService;
        liveVoice?: AidenRemoteRouterDependencies["liveVoice"];
        speech?: Pick<
          AidenRemoteSpeechService,
          "status" | "select" | "startDownload" | "cancelDownload" | "deleteModel" | "transcribe"
        >;
        botSessions?: AidenRemoteRouterDependencies["botSessions"];
        botWatches?: AidenRemoteRouterDependencies["botWatches"];
        botRecency?: AidenRemoteRouterDependencies["botRecency"];
        workspaceArtifacts?: AidenRemoteRouterDependencies["workspaceArtifacts"];
        botOpenWork?: AidenRemoteRouterDependencies["botOpenWork"];
        botRoutineModels?: AidenRemoteRouterDependencies["botRoutineModels"];
        botPeers?: AidenRemoteRouterDependencies["botPeers"];
        approvalSettings?: AidenRemoteRouterDependencies["approvalSettings"];
        bots?: Pick<
          AidenRemoteBotService,
          | "list"
          | "get"
          | "create"
          | "updateIdentity"
          | "capabilityCatalog"
          | "updateAccess"
          | "createChat"
        > &
          Partial<
            Pick<
              AidenRemoteBotService,
              | "listConversations"
              | "putAvatar"
              | "deleteAvatar"
              | "avatarContent"
              | "delete"
              | "supportsChatActivity"
              | "supportsBotMessaging"
              | "updateMessaging"
            >
          >;
        settle?: () => Promise<void>;
      }>;
  now?: () => number;
  portCandidates?: (preferredPort: number) => readonly number[];
  afterListenerBound?: (input: { transport: "lan" | "tailscale"; port: number }) => Promise<void>;
  log?: (entry: AidenRemoteServiceLogEntry) => void;
}

export interface AidenRemoteServiceStatus {
  enabled: boolean;
  running: boolean;
  connectionMode: AidenRemoteConnectionMode;
  lanPort: number;
  lanEndpoint?: string;
  tailscaleEndpoint?: string;
  tailscaleRoutePreview?: string;
  tailscaleConnected: boolean;
  tailscaleInstalled: boolean;
  tailscaleRouteState: AidenTailscaleRouteState;
  tailscaleErrorCode?: AidenTailscaleConnectionStatus["errorCode"] | "permission_denied";
  pairedDeviceCount: number;
  approvedRootCount: number;
  /** Present only on hosts that can serve desktop connection requests. */
  acceptPairingRequests?: boolean;
  errorCode?: "remote_port_in_use";
  error?: string;
}

function normalizedHostname(raw: string): string {
  const value = raw.trim().replace(/\.$/u, "").toLowerCase();
  if (!/^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$/u.test(value)) return "localhost";
  return value;
}

function localDnsName(hostname: string): string {
  return hostname.includes(".") ? hostname : `${hostname}.local`;
}

function tailscaleLoopbackPort(lanPort: number): number {
  return lanPort === 65_535 ? 49_221 : lanPort + 1;
}

function isAddressInUse(error: unknown): boolean {
  return (error as NodeJS.ErrnoException | undefined)?.code === "EADDRINUSE";
}

function configureServer(server: HttpServer | HttpsServer): void {
  server.maxConnections = MAX_CONNECTIONS;
  server.headersTimeout = REQUEST_TIMEOUT_MS;
  server.requestTimeout = REQUEST_TIMEOUT_MS;
  guardHttpResponseWriteErrors(server);
  keepIdleConnections(server);
  exemptLongUploadsFromRequestTimeout(server);
  // Event streams and sockets stay open for hours. A phone that sleeps or
  // changes networks never sends a FIN; TCP keepalive lets the kernel notice
  // a silent peer and release its connection slot.
  server.on("connection", (socket: Socket) => {
    if (!socket.destroyed) socket.setKeepAlive(true, SOCKET_KEEPALIVE_MS);
  });
}

// Aiden's own ports (design mode v2 D5): each listener's port is registered
// while it listens, LAN listeners included.
const listeningPortRemovals = new WeakMap<NetServer, () => void>();

async function listen(server: NetServer, port: number, host: string): Promise<void> {
  await new Promise<void>((resolve, reject) => {
    const onError = (error: Error) => {
      server.off("listening", onListening);
      reject(error);
    };
    const onListening = () => {
      server.off("error", onError);
      listeningPortRemovals.set(server, registerListeningPort(server));
      resolve();
    };
    server.once("error", onError);
    server.once("listening", onListening);
    server.listen(port, host);
  });
}

async function closeServer(
  server: NetServer | null,
  options?: DrainAndCloseHttpServerOptions,
): Promise<void> {
  if (!server) return;
  listeningPortRemovals.get(server)?.();
  listeningPortRemovals.delete(server);
  if ("closeIdleConnections" in server) {
    await drainAndCloseHttpServer(server as HttpServer | HttpsServer, options);
    return;
  }
  await new Promise<void>((resolve) => {
    server.close(() => resolve());
  });
}

async function ipv4LoopbackPortIsAvailable(port: number): Promise<boolean> {
  const probe = createNetServer();
  try {
    await listen(probe, port, "127.0.0.1");
    return true;
  } catch (error) {
    if (isAddressInUse(error)) return false;
    throw error;
  } finally {
    await closeServer(probe);
  }
}

export class DnsSdAidenRemoteBonjourPublisher implements AidenRemoteBonjourPublisher {
  private child: ChildProcess | null = null;

  constructor(
    private readonly log: (entry: AidenRemoteServiceLogEntry) => void = () => undefined,
  ) {}

  async start(
    input: { instanceId: string; displayName: string; port: number; hostname?: string },
    onUnexpectedFailure: (error: Error) => void,
  ): Promise<void> {
    this.stop();
    const serviceName = aidenRemoteBonjourServiceName(input.displayName, input.instanceId);
    const child = spawn(
      "/usr/bin/dns-sd",
      [
        "-R",
        serviceName,
        "_aiden-agent._tcp",
        "local.",
        String(input.port),
        "v=1",
        `instance=${input.instanceId}`,
        ...(input.hostname ? [`hostname=${input.hostname}`] : []),
      ],
      { stdio: "ignore", windowsHide: true },
    );
    this.child = child;
    await new Promise<void>((resolve, reject) => {
      let ready = false;
      let failed = false;
      let readinessTimer: NodeJS.Timeout | undefined;
      const fail = (error: Error) => {
        if (failed) return;
        const isCurrent = this.child === child;
        if (ready && !isCurrent) return;
        failed = true;
        if (readinessTimer) clearTimeout(readinessTimer);
        if (isCurrent) this.child = null;
        this.log({ level: "warn", event: "bonjour_failed", details: { message: error.message } });
        if (!ready) reject(error);
        else if (isCurrent) onUnexpectedFailure(error);
      };
      child.once("error", fail);
      child.once("exit", (code, signal) => {
        fail(new Error(`Local discovery exited (${code ?? signal ?? "unknown"}).`));
      });
      child.once("spawn", () => {
        // dns-sd has no registration acknowledgement. Remaining alive through
        // a bounded launch window catches missing binaries and immediate
        // registration failures before listeners are declared ready.
        readinessTimer = setTimeout(() => {
          ready = true;
          resolve();
        }, 150);
      });
    });
  }

  stop(): void {
    const child = this.child;
    this.child = null;
    if (child && child.exitCode === null && !child.killed) child.kill("SIGTERM");
  }
}

export class NodeAidenRemoteBonjourPublisher implements AidenRemoteBonjourPublisher {
  private bonjour: Bonjour | null = null;
  private generation = 0;

  constructor(
    private readonly log: (entry: AidenRemoteServiceLogEntry) => void = () => undefined,
  ) {}

  async start(
    input: { instanceId: string; displayName: string; port: number; hostname?: string },
    onUnexpectedFailure: (error: Error) => void,
  ): Promise<void> {
    this.stop();
    const generation = ++this.generation;
    // bonjour-service is only needed once Remote publishes on Linux, so it
    // loads here rather than on the main-process startup path.
    const { default: BonjourService } = await import("bonjour-service");
    if (this.generation !== generation) {
      throw new Error("Local discovery was stopped before it became ready.");
    }
    let ready = false;
    let failed = false;
    let rejectStartup: (error: Error) => void = () => undefined;
    const startupFailure = new Promise<never>((_resolve, reject) => {
      rejectStartup = reject;
    });
    const fail = (value: unknown) => {
      if (failed || this.generation !== generation) return;
      failed = true;
      const error = value instanceof Error ? value : new Error(String(value));
      this.log({
        level: "warn",
        event: "bonjour_failed",
        details: { message: error.message },
      });
      if (!ready) rejectStartup(error);
      else onUnexpectedFailure(error);
    };
    const bonjour = new BonjourService(undefined, fail);
    this.bonjour = bonjour;
    const service = bonjour.publish({
      name: aidenRemoteBonjourServiceName(input.displayName, input.instanceId),
      type: "aiden-agent",
      protocol: "tcp",
      port: input.port,
      txt: {
        v: "1",
        instance: input.instanceId,
        ...(input.hostname ? { hostname: input.hostname } : {}),
      },
    });
    const readySignal = new Promise<void>((resolve, reject) => {
      const timer = setTimeout(
        () => reject(new Error("Local discovery did not become ready in time.")),
        3_000,
      );
      timer.unref();
      service.once("up", () => {
        clearTimeout(timer);
        if (this.generation !== generation) {
          reject(new Error("Local discovery was stopped before it became ready."));
          return;
        }
        ready = true;
        resolve();
      });
    });
    await Promise.race([readySignal, startupFailure]).catch((error: unknown) => {
      this.stop();
      throw error;
    });
  }

  stop(): void {
    this.generation += 1;
    const bonjour = this.bonjour;
    this.bonjour = null;
    bonjour?.destroy();
  }
}

export function aidenRemoteBonjourBackend(
  platform: NodeJS.Platform = process.platform,
): "dns-sd" | "node" {
  return platform === "darwin" ? "dns-sd" : "node";
}

export function createAidenRemoteBonjourPublisher(
  log: (entry: AidenRemoteServiceLogEntry) => void = () => undefined,
  platform: NodeJS.Platform = process.platform,
): AidenRemoteBonjourPublisher {
  return aidenRemoteBonjourBackend(platform) === "dns-sd"
    ? new DnsSdAidenRemoteBonjourPublisher(log)
    : new NodeAidenRemoteBonjourPublisher(log);
}

/**
 * Shares one workspace API build per Remote instance across restarts of the
 * listeners. A rejected build is forgotten, so the next start retries it
 * instead of replaying a transient or since-repaired failure.
 */
export function memoizeAidenRemoteWorkspaceApi<Api>(): (
  instanceId: string,
  build: () => Promise<Api>,
) => Promise<Api> {
  let current: { instanceId: string; api: Promise<Api> } | undefined;
  return (instanceId, build) => {
    if (!current || current.instanceId !== instanceId) {
      const entry = { instanceId, api: build() };
      current = entry;
      entry.api.catch(() => {
        if (current === entry) current = undefined;
      });
    }
    return current.api;
  };
}

export class AidenRemoteService {
  private lanServer: HttpsServer | null = null;
  private tailscaleServer: HttpServer | null = null;
  private readonly lanConnections = new Set<Duplex>();
  private readonly tailscaleConnections = new Set<Duplex>();
  private pairing: AidenRemotePairingService | null = null;
  private pairingRequests: AidenRemotePairingRequestService | null = null;
  private acceptPairingRequests: boolean | undefined;
  private tailscalePinCache: { dnsName: string; pin: string; expiresAt: number } | null = null;
  private tlsIdentity: AidenRemoteTlsIdentity | null = null;
  private activeState: AidenRemoteStateDocument | null = null;
  private lastError: string | undefined;
  private lastErrorCode: "remote_port_in_use" | undefined;
  private tailscalePermissionDenied = false;
  private setupInFlight = false;
  private operationTail: Promise<void> = Promise.resolve();
  private settleRemoteApi: (() => Promise<void>) | undefined;
  private tlsRefreshTimer: ReturnType<typeof setInterval> | null = null;
  private tlsRefresh: Promise<void> | null = null;
  private readonly now: () => number;
  private readonly hostname: string;

  constructor(private readonly options: AidenRemoteServiceOptions) {
    this.now = options.now ?? Date.now;
    this.hostname = normalizedHostname(options.hostname ?? os.hostname());
  }

  private serialized<T>(operation: () => Promise<T>): Promise<T> {
    const result = this.operationTail.then(operation, operation);
    this.operationTail = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  }

  async initialize(): Promise<void> {
    await this.serialized(async () => {
      const state = await this.options.state.initialize();
      if (state.enabled) await this.startConfigured(state);
    });
  }

  private async startConfigured(
    state: AidenRemoteStateDocument,
    options: { allowEndpointRelocation?: boolean } = {},
  ): Promise<void> {
    await this.stopListeners();
    this.lastError = undefined;
    this.lastErrorCode = undefined;
    try {
      const tlsIdentity = await this.options.loadTlsIdentity();
      const workspaceApi = await this.options.workspaceApi?.(state.instanceId);
      this.settleRemoteApi = workspaceApi?.settle;
      let pairingRequests: AidenRemotePairingRequestService | null = null;
      // Pairing grants only the progress capabilities `/server` offers, judged
      // from the same router dependencies (built below, read at exchange time).
      const progressSupported = (capability: AidenRemoteProgressCapability) =>
        progressCapabilitySupported(routerDependencies, capability);
      const pairing = new AidenRemotePairingService(
        state.instanceId,
        this.options.state,
        undefined,
        () => {
          pairingRequests?.cancelOpen();
          this.options.notifyPairingChanged?.();
        },
        () => this.activeState?.displayName ?? state.displayName,
        this.options.botCapabilitiesSupported,
        // Desktop pairing earns host-wide run authority only where it is served.
        () => Boolean(workspaceApi?.hostFeed && workspaceApi.hostRuns && workspaceApi.chats),
        progressSupported,
      );
      pairingRequests = this.options.pairingRequestSettings
        ? new AidenRemotePairingRequestService({
            instanceId: state.instanceId,
            devices: {
              issueDevice: (...args) => this.options.state.issueDevice(...args),
              revokeDevice: (deviceId) =>
                this.options.pairingRequestSettings!.revokeDevice(deviceId),
            },
            accepting: () => this.acceptPairingRequests === true,
            admission: () => pairing.admissionWindow(),
            resolveTransport: (transport) =>
              this.resolvePairingRequestTransport(transport, tlsIdentity),
            displayName: () => this.activeState?.displayName ?? state.displayName,
            botCapabilitiesSupported: this.options.botCapabilitiesSupported ?? (() => true),
            hostCapabilitiesSupported: () =>
              Boolean(workspaceApi?.hostFeed && workspaceApi.hostRuns && workspaceApi.chats),
            progressCapabilitySupported: progressSupported,
            onChanged: () => this.options.notifyPairingRequestsChanged?.(),
            now: this.now,
          })
        : null;
      if (pairingRequests) await this.loadPairingRequestSetting();
      let routeKey: string | undefined;
      let tailnetRouteCache:
        | { key: string; expires: number; route?: import("./peer-transport.js").PeerTrust }
        | undefined;
      let tailnetRouteRefresh: Promise<void> | undefined;
      const routerDependencies: AidenRemoteRouterDependencies = {
        instanceId: state.instanceId,
        displayName: () => this.activeState?.displayName ?? state.displayName,
        appVersion: this.options.appVersion,
        devices: this.options.state,
        pairing,
        ...(pairingRequests ? { pairingRequests } : {}),
        ...(workspaceApi ?? {}),
        ...(this.options.simulators ? { simulators: this.options.simulators } : {}),
        ...(this.options.hostPlatform ? { platform: this.options.hostPlatform } : {}),
        ...(this.options.hostKind ? { hostKind: this.options.hostKind } : {}),
        ...(this.options.botRoutineWebhook
          ? { botRoutineWebhook: this.options.botRoutineWebhook }
          : {}),
        ...(this.options.taskTriggerWebhook
          ? { taskTriggerWebhook: this.options.taskTriggerWebhook }
          : {}),
        connectionMode: () => this.activeState?.connectionMode ?? state.connectionMode,
        peerRoutes: async () => {
          const current = await this.options.state.snapshot();
          const routes: Array<import("./peer-transport.js").PeerTrust & { addresses?: string[] }> =
            [];
          if (!current.enabled) return routes;
          const key = JSON.stringify([
            current.connectionMode,
            current.tailscaleOwnership,
            current.tailscalePendingOutcome,
            Boolean(this.lanServer),
            Boolean(this.tailscaleServer),
          ]);
          routeKey = key;
          // LAN identity is already local. Optional alternate-route discovery must
          // never hold up an identity read or a healthy peer's wake probe.
          try {
            const endpoint = await this.transportEndpoint("lan", current, tlsIdentity);
            if (new URL(endpoint.endpoint).hostname.endsWith(".local")) {
              const trust = this.transportTrust("lan", tlsIdentity);
              routes.push({
                ...endpoint,
                ...(trust.mode === "private-ca"
                  ? { caCertificateDerBase64: trust.caCertificateDerBase64 }
                  : {}),
                addresses: peerLanInterfaceAddresses(os.networkInterfaces()),
              });
            }
          } catch {
            /* Local access may be disabled on a Tailscale-only host. */
          }
          const cached = tailnetRouteCache?.key === key ? tailnetRouteCache : undefined;
          // Keep the last validated observation available to delayed clients
          // while refreshing. Peers independently verify identity before use.
          if (cached?.route) routes.push(cached.route);
          if (
            (!cached || cached.expires <= this.now()) &&
            !tailnetRouteRefresh &&
            current.tailscaleOwnership &&
            !current.tailscalePendingOutcome &&
            this.tailscaleServer &&
            (current.connectionMode === "tailscale" || current.connectionMode === "both")
          ) {
            // One on-demand refresh uses the existing bounded ownership/pin
            // checks. Cold and failed alternates are omitted meanwhile.
            tailnetRouteRefresh = (async () => {
              let route: import("./peer-transport.js").PeerTrust | undefined;
              try {
                const endpoint = await this.transportEndpoint("tailscale", current, tlsIdentity, {
                  cachedTailscalePin: true,
                });
                if (new URL(endpoint.endpoint).hostname.endsWith(".ts.net")) route = endpoint;
              } catch {
                /* Retry only after the negative cache expires. */
              }
              if (
                routeKey === key &&
                this.tlsIdentity === tlsIdentity &&
                this.activeState?.instanceId === current.instanceId
              ) {
                tailnetRouteCache = {
                  key,
                  expires: this.now() + 30_000,
                  ...(route ? { route } : {}),
                };
              }
            })().finally(() => {
              tailnetRouteRefresh = undefined;
            });
          }
          return routes;
        },
        now: this.now,
        log: (entry) => {
          this.options.log?.({
            level: entry.status >= 500 ? "error" : entry.status >= 400 ? "warn" : "info",
            event: "request",
            details: {
              requestId: entry.requestId,
              route: entry.route,
              method: entry.method,
              routePath: entry.routePath,
              status: entry.status,
              latencyMs: entry.latencyMs,
              deviceIdSuffix: entry.deviceIdSuffix,
              errorCode: entry.errorCode,
            },
          });
        },
      };

      const mayMoveFreshProfile =
        !state.lanPortCommitted &&
        !state.devices.some(isAidenRemoteLivePairedDevice) &&
        state.tailscaleOwnership === undefined;
      const maySelectAlternatePort =
        mayMoveFreshProfile || options.allowEndpointRelocation === true;
      const externallyReservedPorts = new Set<number>();
      try {
        const tailscaleStatus = await this.options.tailscale.status();
        for (const configured of tailscaleStatus.serveStatus
          ? aidenTailscaleCanonicalLoopbackTargets(tailscaleStatus.serveStatus)
          : []) {
          if (state.tailscaleOwnership?.target !== configured.target) {
            externallyReservedPorts.add(configured.port);
          }
        }
      } catch {
        if (options.allowEndpointRelocation) {
          throw new AidenRemoteRelocationPreflightError();
        }
        // A missing/unavailable local Tailscale CLI must not prevent LAN-only
        // startup. Exact route conflicts are still handled before mutation.
      }
      const candidates = maySelectAlternatePort
        ? [
            ...(this.options.portCandidates?.(state.lanPort) ??
              aidenRemotePortCandidates(state.lanPort)),
          ]
        : [state.lanPort];
      let selectedPort: number | undefined;
      let selectedLanServer: HttpsServer | null = null;
      let selectedTailscaleServer: HttpServer | null = null;
      for (const candidate of candidates) {
        const validFreshPair =
          Number.isInteger(candidate) &&
          candidate >= 1 &&
          candidate < 65_535 &&
          candidate % 2 === 0;
        const validCommittedLegacy =
          !maySelectAlternatePort &&
          Number.isInteger(candidate) &&
          candidate >= 1 &&
          candidate <= 65_535;
        if (!validFreshPair && !validCommittedLegacy) continue;
        if (
          externallyReservedPorts.has(candidate) ||
          externallyReservedPorts.has(tailscaleLoopbackPort(candidate))
        )
          continue;
        // On macOS an IPv4 loopback listener can coexist with an IPv6
        // wildcard listener on the same numeric port. Without this probe,
        // Aiden can report its HTTPS listener as ready while 127.0.0.1 still
        // reaches the unrelated plaintext service. Reserve both address
        // families as one endpoint pair before committing the port.
        if (!(await ipv4LoopbackPortIsAvailable(candidate))) {
          if (maySelectAlternatePort) continue;
          throw new AidenRemotePortInUseError(state.lanPort);
        }
        let lanServer: HttpsServer | null = null;
        let tailscaleServer: HttpServer | null = null;
        try {
          const sharedRouterDependencies: AidenRemoteRouterDependencies = {
            ...routerDependencies,
            pushCoordination: createAidenRemotePushCoordination(),
          };
          const lanHandler = createAidenRemoteRequestHandler(sharedRouterDependencies);
          lanServer = createHttpsServer(
            { key: tlsIdentity.privateKey, cert: tlsIdentity.certificateChain },
            (request, response) => {
              const mode = this.activeState?.connectionMode ?? state.connectionMode;
              if (mode === "tailscale") {
                response.writeHead(404).end();
                return;
              }
              lanHandler(request, response);
            },
          );
          const lanUpgrade = createAidenRemoteUpgradeHandler(routerDependencies);
          lanServer.on("upgrade", (request, socket, head) => {
            const mode = this.activeState?.connectionMode ?? state.connectionMode;
            if (mode === "tailscale") {
              socket.destroy();
              return;
            }
            lanUpgrade(request, socket, head);
          });
          lanServer.prependListener("connection", (socket) => {
            const mode = this.activeState?.connectionMode ?? state.connectionMode;
            if (mode === "tailscale") {
              socket.destroy();
              return;
            }
            this.lanConnections.add(socket);
            socket.once("close", () => this.lanConnections.delete(socket));
          });
          configureServer(lanServer);
          // macOS Bonjour commonly resolves both A and AAAA records. The IPv6
          // wildcard is dual-stack by default, so one listener serves both.
          // Hosts without IPv6 fall back to the IPv4 wildcard: a kernel built
          // without it cannot open the socket (EAFNOSUPPORT), and one with it
          // turned off by sysctl cannot bind "::" (EADDRNOTAVAIL).
          try {
            await listen(lanServer, candidate, "::");
          } catch (error) {
            const code = (error as NodeJS.ErrnoException | undefined)?.code;
            if (code !== "EAFNOSUPPORT" && code !== "EADDRNOTAVAIL") throw error;
            await listen(lanServer, candidate, "0.0.0.0");
          }
          await this.options.afterListenerBound?.({ transport: "lan", port: candidate });

          const tailscaleHandler = createAidenRemoteRequestHandler({
            ...sharedRouterDependencies,
            acceptStrippedBasePath: true,
          });
          tailscaleServer = createHttpServer((request, response) => {
            const mode = this.activeState?.connectionMode ?? state.connectionMode;
            if (mode === "lan") {
              response.writeHead(404).end();
              return;
            }
            tailscaleHandler(request, response);
          });
          const tailscaleUpgrade = createAidenRemoteUpgradeHandler({
            ...routerDependencies,
            acceptStrippedBasePath: true,
          });
          tailscaleServer.on("upgrade", (request, socket, head) => {
            const mode = this.activeState?.connectionMode ?? state.connectionMode;
            if (mode === "lan") {
              socket.destroy();
              return;
            }
            tailscaleUpgrade(request, socket, head);
          });
          tailscaleServer.prependListener("connection", (socket) => {
            const mode = this.activeState?.connectionMode ?? state.connectionMode;
            if (mode === "lan") {
              socket.destroy();
              return;
            }
            this.tailscaleConnections.add(socket);
            socket.once("close", () => this.tailscaleConnections.delete(socket));
          });
          configureServer(tailscaleServer);
          await listen(tailscaleServer, tailscaleLoopbackPort(candidate), "127.0.0.1");
          await this.options.afterListenerBound?.({
            transport: "tailscale",
            port: tailscaleLoopbackPort(candidate),
          });
          selectedPort = candidate;
          selectedLanServer = lanServer;
          selectedTailscaleServer = tailscaleServer;
          break;
        } catch (error) {
          this.destroyConnections(this.lanConnections);
          this.destroyConnections(this.tailscaleConnections);
          await Promise.all([
            closeServer(lanServer, { graceMs: 0 }),
            closeServer(tailscaleServer, { graceMs: 0 }),
          ]);
          if (isAddressInUse(error) && maySelectAlternatePort) continue;
          if (isAddressInUse(error)) throw new AidenRemotePortInUseError(state.lanPort);
          throw error;
        }
      }
      if (selectedPort === undefined) {
        throw new AidenRemotePortInUseError(state.lanPort);
      }
      if (!state.lanPortCommitted || state.lanPort !== selectedPort) {
        try {
          await this.options.state.commitLanPort(selectedPort);
        } catch (error) {
          this.destroyConnections(this.lanConnections);
          this.destroyConnections(this.tailscaleConnections);
          await Promise.all([
            closeServer(selectedLanServer, { graceMs: 0 }),
            closeServer(selectedTailscaleServer, { graceMs: 0 }),
          ]);
          throw error;
        }
      }
      const committedState = {
        ...state,
        lanPort: selectedPort,
        lanPortCommitted: true,
      };
      this.lanServer = selectedLanServer;
      this.tailscaleServer = selectedTailscaleServer;
      this.tlsIdentity = tlsIdentity;
      this.scheduleTlsRefresh();
      this.pairing = pairing;
      this.pairingRequests = pairingRequests;
      this.activeState = structuredClone(committedState);
      if (state.connectionMode === "lan" || state.connectionMode === "both") {
        await this.publishBonjour({
          instanceId: committedState.instanceId,
          displayName: committedState.displayName,
          port: committedState.lanPort,
        });
      }
      this.options.log?.({
        level: "info",
        event: "started",
        details: { mode: committedState.connectionMode, lanPort: committedState.lanPort },
      });
    } catch (error) {
      if (
        error instanceof AidenRemotePortInUseError ||
        error instanceof AidenRemoteRelocationPreflightError
      ) {
        this.lastErrorCode = "remote_port_in_use";
        this.lastError = error.message;
      } else if (!this.lastError) {
        this.lastError = error instanceof Error ? error.message : "Aiden Remote failed to start.";
      }
      await this.stopListeners();
      throw error;
    }
  }

  private async publishBonjour(input: {
    instanceId: string;
    displayName: string;
    port: number;
    hostname?: string;
  }): Promise<void> {
    try {
      const hostname = localDnsName(this.hostname);
      const hint =
        hostname.length <= 253 &&
        /^[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?\.local$/u.test(hostname)
          ? { hostname }
          : {};
      await this.options.bonjour.start({ ...input, ...hint }, (error) => {
        void this.serialized(async () => {
          if (
            this.activeState?.instanceId !== input.instanceId ||
            this.activeState.lanPort !== input.port ||
            !this.lanServer
          ) {
            return;
          }
          this.lastError =
            "Local network discovery stopped unexpectedly. Restart Remote Access to try again.";
          this.options.log?.({
            level: "warn",
            event: "bonjour_stopped",
            details: { message: error.message },
          });
          await this.stopListeners();
        });
      });
    } catch (error) {
      this.lastError =
        "Local network discovery could not start. Restart Remote Access to try again.";
      throw error;
    }
  }

  private scheduleTlsRefresh(): void {
    if (this.tlsRefreshTimer) clearInterval(this.tlsRefreshTimer);
    const interval = this.options.tlsRefreshIntervalMs ?? TLS_REFRESH_INTERVAL_MS;
    this.tlsRefreshTimer = setInterval(() => {
      if (this.tlsRefresh) return;
      const refresh = this.refreshTlsIdentity()
        .catch((error: unknown) => {
          this.options.log?.({
            level: "warn",
            event: "tls_refresh_failed",
            details: { message: error instanceof Error ? error.message : String(error) },
          });
        })
        .finally(() => {
          if (this.tlsRefresh === refresh) this.tlsRefresh = null;
        });
      this.tlsRefresh = refresh;
    }, interval);
    this.tlsRefreshTimer.unref?.();
  }

  /**
   * Serves a renewed certificate on the running LAN listener. Renewal keeps
   * the server key, so paired devices' SPKI pins stay valid; a changed key is
   * left for the next restart, where the pairing endpoint is republished too.
   */
  private async refreshTlsIdentity(): Promise<void> {
    const server = this.lanServer;
    const current = this.tlsIdentity;
    if (!server || !current) return;
    // Renewal may run openssl. It writes through unique temporary files and an
    // atomic rename, so it runs outside the lifecycle queue and a start or
    // pairing change never waits on it; only the swap is serialized.
    const next = await this.options.loadTlsIdentity();
    await this.serialized(async () => {
      if (this.lanServer !== server || this.tlsIdentity !== current) return;
      if (next.certificateChain === current.certificateChain) return;
      if (next.serverSpkiSha256 !== current.serverSpkiSha256) {
        this.options.log?.({ level: "warn", event: "tls_key_changed_restart_required" });
        return;
      }
      server.setSecureContext({ key: next.privateKey, cert: next.certificateChain });
      this.tlsIdentity = next;
      this.options.log?.({
        level: "info",
        event: "tls_certificate_reloaded",
        details: { validUntil: next.validUntil },
      });
    });
  }

  private async stopListeners(): Promise<void> {
    if (this.tlsRefreshTimer) {
      clearInterval(this.tlsRefreshTimer);
      this.tlsRefreshTimer = null;
    }
    this.pairing?.close();
    this.pairing = null;
    const pairingRequests = this.pairingRequests;
    this.pairingRequests = null;
    this.tailscalePinCache = null;
    this.options.bonjour.stop();
    const lan = this.lanServer;
    const tailscale = this.tailscaleServer;
    this.lanServer = null;
    this.tailscaleServer = null;
    this.activeState = null;
    const settleRemoteApi = this.settleRemoteApi;
    this.settleRemoteApi = undefined;
    const drainGraceMs = Math.min(
      SHUTDOWN_BUDGET_MS.remoteAccess - 1,
      Math.max(0, this.options.shutdownDrainGraceMs ?? DEFAULT_SERVER_DRAIN_GRACE_MS),
    );
    await Promise.all([
      settleRemoteApi?.() ?? Promise.resolve(),
      closeServer(lan, {
        graceMs: drainGraceMs,
        onForceClose: () => this.destroyConnections(this.lanConnections),
      }),
      closeServer(tailscale, {
        graceMs: drainGraceMs,
        onForceClose: () => this.destroyConnections(this.tailscaleConnections),
      }),
      // Undelivered approvals are revoked: nobody can collect them any more.
      pairingRequests?.close() ?? Promise.resolve(),
    ]);
    if (pairingRequests) this.options.notifyPairingRequestsChanged?.();
  }

  async stopAndSettle(): Promise<void> {
    await this.serialized(() => this.stopListeners());
    // A renewal already running finishes its files; its swap then sees the
    // stopped listener and does nothing. Awaited outside the queue, since the
    // swap itself waits for the queue.
    await this.tlsRefresh;
  }

  /**
   * Fire-and-forget form of `stopAndSettle`: the same serialized teardown, so
   * listeners are released and the API settles even when nobody awaits it.
   */
  stop(): void {
    void this.stopAndSettle().catch(() => undefined);
  }

  keepsApplicationAlive(): boolean {
    return this.lanServer !== null || this.tailscaleServer !== null;
  }

  async setEnabled(enabled: boolean): Promise<void> {
    return this.serialized(() => this.setEnabledInternal(enabled));
  }

  private async setEnabledInternal(enabled: boolean): Promise<void> {
    const current = await this.options.state.snapshot();
    if (enabled) {
      if (!current.enabled || !this.activeState) {
        await this.startConfigured({ ...current, enabled: true });
        try {
          await this.options.state.setEnabled(true);
        } catch (error) {
          await this.stopListeners();
          throw error;
        }
      }
      return;
    }
    let disconnectError: unknown;
    if (current.tailscaleOwnership) {
      try {
        await this.disconnectTailscaleInternal(current);
      } catch (error) {
        disconnectError = error;
      }
    }
    await this.stopListeners();
    await this.options.state.setEnabled(false);
    this.lastError = undefined;
    this.lastErrorCode = undefined;
    this.tailscalePermissionDenied = false;
    if (disconnectError) throw disconnectError;
  }

  /**
   * Explicit recovery for a saved endpoint occupied by another local Aiden
   * profile. Ordinary startup remains stable and fail-closed; only a direct
   * user action may select and persist another available port pair.
   */
  async moveToAvailablePort(): Promise<void> {
    await this.serialized(async () => {
      const current = await this.options.state.snapshot();
      if (current.tailscalePendingOutcome) {
        throw new Error("Verify the pending Tailscale route update before moving this endpoint.");
      }
      if (current.tailscaleOwnership) {
        throw new Error(
          "Disconnect this profile's Tailscale Serve route before moving its endpoint.",
        );
      }
      if (this.lastErrorCode !== "remote_port_in_use") {
        throw new Error("Aiden Remote does not currently need a different port.");
      }
      await this.startConfigured({ ...current, enabled: true }, { allowEndpointRelocation: true });
      if (!current.enabled) {
        try {
          await this.options.state.setEnabled(true);
        } catch (error) {
          await this.stopListeners();
          throw error;
        }
      }
    });
  }

  async setConnectionMode(connectionMode: AidenRemoteConnectionMode): Promise<void> {
    return this.serialized(() => this.setConnectionModeInternal(connectionMode));
  }

  private async setConnectionModeInternal(
    connectionMode: AidenRemoteConnectionMode,
  ): Promise<void> {
    const current = await this.options.state.snapshot();
    if (current.tailscaleOwnership && connectionMode === "lan") {
      await this.disconnectTailscaleInternal(current);
    }
    await this.options.state.setConnectionMode(connectionMode);
    if (connectionMode === "lan") this.tailscalePermissionDenied = false;
    if (current.enabled) {
      if (!this.activeState || !this.lanServer || !this.tailscaleServer) {
        await this.startConfigured({ ...current, connectionMode });
        return;
      }
      const previouslyAdvertised =
        current.connectionMode === "lan" || current.connectionMode === "both";
      const shouldAdvertise = connectionMode === "lan" || connectionMode === "both";
      this.activeState.connectionMode = connectionMode;
      if (connectionMode === "tailscale") this.destroyConnections(this.lanConnections);
      if (connectionMode === "lan") this.destroyConnections(this.tailscaleConnections);
      if (previouslyAdvertised && !shouldAdvertise) {
        this.options.bonjour.stop();
      } else if (!previouslyAdvertised && shouldAdvertise) {
        try {
          await this.publishBonjour({
            instanceId: this.activeState.instanceId,
            displayName: this.activeState.displayName,
            port: this.activeState.lanPort,
          });
        } catch (error) {
          await this.stopListeners();
          throw error;
        }
      }
    }
  }

  private destroyConnections(connections: Set<Duplex>): void {
    for (const socket of connections) socket.destroy();
    connections.clear();
  }

  async setDisplayName(displayName: string): Promise<void> {
    await this.serialized(async () => {
      await this.options.state.setDisplayName(displayName);
      const state = await this.options.state.snapshot();
      if (this.activeState) this.activeState.displayName = state.displayName;
      if (this.lanServer && (state.connectionMode === "lan" || state.connectionMode === "both")) {
        try {
          await this.publishBonjour({
            instanceId: state.instanceId,
            displayName: state.displayName,
            port: state.lanPort,
          });
        } catch (error) {
          await this.stopListeners();
          throw error;
        }
      }
    });
  }

  private loopbackTarget(state: AidenRemoteStateDocument): string {
    return `http://127.0.0.1:${tailscaleLoopbackPort(state.lanPort)}${AIDEN_REMOTE_BASE_PATH}`;
  }

  async connectTailscale(): Promise<void> {
    return this.serialized(async () => {
      try {
        await this.connectTailscaleInternal();
      } catch (error) {
        if (error instanceof Error && error.message === "tailscale_permission_denied") return;
        throw error;
      }
    });
  }

  private async connectTailscaleInternal(): Promise<void> {
    const state = await this.options.state.snapshot();
    if (state.tailscalePendingOutcome) throw new Error("tailscale_reconciliation_required");
    if (
      !state.enabled ||
      (state.connectionMode !== "tailscale" && state.connectionMode !== "both")
    ) {
      throw new Error("Enable Aiden Remote with Tailscale access before connecting Serve.");
    }
    if (!this.tailscaleServer) throw new Error("Aiden Remote loopback service is not running.");
    const target = this.loopbackTarget(state);
    let ownership = state.tailscaleOwnership;
    if (ownership && ownership.target !== target) {
      // Pre-acceptance builds persisted an origin-only target that cannot
      // route the canonical API after Tailscale strips --set-path. Remove
      // only that exact owned route before creating the corrected one.
      await this.options.tailscale.disconnect(ownership.target, ownership, () =>
        this.options.state.commitTailscaleOutcome(undefined),
      );
      ownership = undefined;
    }
    try {
      await this.options.tailscale.connect(target, ownership, (nextOwnership) =>
        this.options.state.commitTailscaleOutcome(nextOwnership),
      );
      this.tailscalePermissionDenied = false;
    } catch (error) {
      if (error instanceof Error && error.message === "tailscale_permission_denied") {
        this.tailscalePermissionDenied = true;
      }
      throw error;
    }
  }

  async reviewTailscaleTakeover(): Promise<AidenTailscaleTakeoverReview> {
    return this.serialized(async () => {
      const state = await this.options.state.snapshot();
      if (state.tailscalePendingOutcome) throw new Error("tailscale_reconciliation_required");
      if (
        !state.enabled ||
        (state.connectionMode !== "tailscale" && state.connectionMode !== "both")
      ) {
        throw new Error("tailscale_takeover_unavailable");
      }
      if (!this.tailscaleServer || !this.options.tailscale.reviewTakeover) {
        throw new Error("tailscale_takeover_unavailable");
      }
      return this.options.tailscale.reviewTakeover(
        this.loopbackTarget(state),
        state.tailscaleOwnership,
      );
    });
  }

  async takeOverTailscale(token: string): Promise<void> {
    await this.serialized(async () => {
      const state = await this.options.state.snapshot();
      if (state.tailscalePendingOutcome) throw new Error("tailscale_reconciliation_required");
      if (
        !state.enabled ||
        (state.connectionMode !== "tailscale" && state.connectionMode !== "both")
      ) {
        throw new Error("tailscale_takeover_unavailable");
      }
      if (!this.tailscaleServer || !this.options.tailscale.takeOver) {
        throw new Error("tailscale_takeover_unavailable");
      }
      await this.options.tailscale.takeOver(this.loopbackTarget(state), token, (ownership) =>
        this.options.state.commitTailscaleOutcome(ownership),
      );
    });
  }

  private async disconnectTailscaleInternal(state: AidenRemoteStateDocument): Promise<void> {
    if (state.tailscalePendingOutcome) throw new Error("tailscale_reconciliation_required");
    if (!state.tailscaleOwnership) return;
    await this.options.tailscale.disconnect(
      state.tailscaleOwnership.target,
      state.tailscaleOwnership,
      () => this.options.state.commitTailscaleOutcome(undefined),
    );
  }

  async disconnectTailscale(): Promise<void> {
    await this.serialized(async () => {
      await this.disconnectTailscaleInternal(await this.options.state.snapshot());
    });
  }

  async reconcileTailscale(): Promise<void> {
    await this.serialized(async () => {
      const state = await this.options.state.snapshot();
      if (!state.tailscalePendingOutcome) {
        throw new Error("tailscale_reconciliation_unavailable");
      }
      if (
        !state.enabled ||
        !this.tailscaleServer ||
        !this.options.tailscale.reconcilePendingOutcome
      ) {
        throw new Error("tailscale_reconciliation_unavailable");
      }
      await this.options.tailscale.reconcilePendingOutcome();
    });
  }

  async beginPairing(transport: "lan" | "tailscale"): Promise<AidenRemoteDesktopPairing> {
    return this.serialized(() => this.beginPairingInternal(transport));
  }

  private async beginPairingInternal(
    transport: "lan" | "tailscale",
  ): Promise<AidenRemoteDesktopPairing> {
    const state = await this.options.state.snapshot();
    if (!state.enabled) {
      throw new Error("Enable Aiden Remote before pairing a device.");
    }
    if (!this.pairing || !this.tlsIdentity) {
      throw new Error(
        "Aiden Remote is enabled, but its local service is not running. Check Technical details before pairing.",
      );
    }
    const { endpoint, serverSpkiSha256 } = await this.transportEndpoint(
      transport,
      state,
      this.tlsIdentity,
    );
    const pairing = this.pairing.begin(endpoint, serverSpkiSha256, transport);
    try {
      const qrPayload = this.pairingQrPayload(pairing.bootstrap, transport);
      this.pairing.sealManualPayload(pairing.sessionId, qrPayload);
      return { ...pairing, qrPayload };
    } catch (error) {
      this.pairing.close(pairing.sessionId);
      throw error;
    }
  }

  /**
   * The endpoint and certificate pin a client must use on one transport.
   * Throws when that transport is not currently and privately serving this
   * profile. `cachedTailscalePin` reuses a recent Serve pin probe.
   */
  private async transportEndpoint(
    transport: "lan" | "tailscale",
    state: AidenRemoteStateDocument,
    tlsIdentity: AidenRemoteTlsIdentity,
    options: { cachedTailscalePin?: boolean } = {},
  ): Promise<{ endpoint: string; serverSpkiSha256: string }> {
    if (transport === "lan") {
      if (!this.lanServer || (state.connectionMode !== "lan" && state.connectionMode !== "both"))
        throw new Error("Local-network access is not enabled.");
      return {
        endpoint: `https://${localDnsName(this.hostname)}:${state.lanPort}${AIDEN_REMOTE_BASE_PATH}`,
        serverSpkiSha256: tlsIdentity.serverSpkiSha256,
      };
    }
    if (state.tailscalePendingOutcome) {
      throw new Error("Verify the previous Tailscale route update before pairing.");
    }
    if (
      !state.tailscaleOwnership ||
      !this.tailscaleServer ||
      (state.connectionMode !== "tailscale" && state.connectionMode !== "both")
    ) {
      throw new Error("Connect the Aiden Tailscale Serve route before pairing.");
    }
    const inspection = this.options.tailscale.inspectRoute
      ? await this.options.tailscale.inspectRoute(
          this.loopbackTarget(state),
          state.tailscaleOwnership,
        )
      : undefined;
    const status = inspection?.connectionStatus ?? (await this.options.tailscale.status());
    if (inspection || this.options.tailscale.assessRoute) {
      const assessment =
        inspection?.assessment ??
        (await this.options.tailscale.assessRoute!(
          this.loopbackTarget(state),
          state.tailscaleOwnership,
        ));
      if (assessment.state !== "owned" || assessment.errorCode) {
        throw new Error("The Tailscale route is not privately connected to this Aiden profile.");
      }
    } else {
      let connected = false;
      try {
        connected =
          status.serveStatus !== undefined &&
          planAidenTailscaleConnect(
            status.serveStatus,
            this.loopbackTarget(state),
            state.tailscaleOwnership,
            status.httpsAvailable,
          ).action === "noop";
      } catch {
        connected = false;
      }
      if (!connected) {
        throw new Error("The Tailscale route is not privately connected to this Aiden profile.");
      }
    }
    const dnsName = status.dnsName;
    if (!dnsName) throw new Error("Tailscale does not report a stable DNS name.");
    const endpoint = `https://${dnsName}${AIDEN_REMOTE_BASE_PATH}`;
    const cached = this.tailscalePinCache;
    if (
      options.cachedTailscalePin &&
      cached &&
      cached.dnsName === dnsName &&
      this.now() < cached.expiresAt
    ) {
      return { endpoint, serverSpkiSha256: cached.pin };
    }
    let serverSpkiSha256: string;
    try {
      serverSpkiSha256 = await (this.options.resolveTlsEndpointPin ?? fetchTlsServerSpkiSha256)(
        dnsName,
        443,
      );
    } catch (error) {
      throw classifyAidenRemoteTlsEndpointFailure(error);
    }
    this.tailscalePinCache = {
      dnsName,
      pin: serverSpkiSha256,
      expiresAt: this.now() + TAILSCALE_PIN_CACHE_MS,
    };
    return { endpoint, serverSpkiSha256 };
  }

  /** How a client on `transport` should trust this host's TLS certificate. */
  private transportTrust(
    transport: "lan" | "tailscale",
    tlsIdentity: AidenRemoteTlsIdentity,
  ): AidenPairingRequestTrust {
    return transport === "lan"
      ? {
          mode: "private-ca",
          caCertificateDerBase64: new X509Certificate(tlsIdentity.caCertificate).raw.toString(
            "base64",
          ),
        }
      : { mode: "system" };
  }

  /**
   * The transport identity sealed into an approved connection request. It
   * describes the listener the request actually arrived on.
   */
  private async resolvePairingRequestTransport(
    transport: AidenPairingRequestTransport,
    tlsIdentity: AidenRemoteTlsIdentity,
  ): Promise<AidenPairingRequestTransportIdentity> {
    const state = await this.options.state.snapshot();
    if (!state.enabled) throw new Error("Aiden Remote is off.");
    const { endpoint, serverSpkiSha256 } = await this.transportEndpoint(
      transport,
      { ...state, connectionMode: this.activeState?.connectionMode ?? state.connectionMode },
      tlsIdentity,
      { cachedTailscalePin: true },
    );
    return { endpoint, serverSpkiSha256, trust: this.transportTrust(transport, tlsIdentity) };
  }

  private async loadPairingRequestSetting(): Promise<boolean> {
    if (this.acceptPairingRequests === undefined && this.options.pairingRequestSettings) {
      this.acceptPairingRequests = await this.options.pairingRequestSettings.load();
    }
    return this.acceptPairingRequests !== false;
  }

  /** Persist "Accept connection requests"; turning it off cancels open requests. */
  async setAcceptPairingRequests(accept: boolean): Promise<void> {
    const settings = this.options.pairingRequestSettings;
    if (!settings) throw new Error("Connection requests are not available on this computer.");
    await this.serialized(async () => {
      await settings.save(accept);
      this.acceptPairingRequests = accept;
      if (!accept) this.pairingRequests?.cancelOpen();
      this.options.notifyPairingRequestsChanged?.();
    });
  }

  /** Connection requests waiting for a decision on this host, oldest first. */
  listPairingRequests(): AidenPairingRequestPrompt[] {
    return this.pairingRequests?.list() ?? [];
  }

  /** Allow or deny one connection request; null when it no longer exists. */
  async respondPairingRequest(
    requestId: string,
    decision: "allow" | "deny",
  ): Promise<AidenPairingRequestDecisionResult | null> {
    return (await this.pairingRequests?.respond(requestId, decision)) ?? null;
  }

  /** One acknowledged desktop action; shares the service mutation lane with advanced controls. */
  async setupPairing(
    transport: "lan" | "tailscale",
    expected: { instanceId: string; enabled: boolean; connectionMode: AidenRemoteConnectionMode },
    isCurrent: () => boolean = () => true,
  ): Promise<AidenRemoteDesktopPairing> {
    if (this.setupInFlight) throw new Error("Phone setup is already in progress.");
    this.setupInFlight = true;
    try {
      return await this.serialized(async () => {
        const current = await this.options.state.snapshot();
        const checkOwner = () => {
          if (!isCurrent())
            throw new Error("Phone setup was cancelled. Return to Settings to try again.");
        };
        checkOwner();
        if (
          current.instanceId !== expected.instanceId ||
          current.enabled !== expected.enabled ||
          current.connectionMode !== expected.connectionMode
        ) {
          throw new Error("Phone access changed. Review the setup again before continuing.");
        }
        if (current.tailscalePendingOutcome) throw new Error("tailscale_reconciliation_required");
        const mode = current.connectionMode === "both" ? "both" : transport;
        // Changing a saved transport can strand existing devices. Keep that an
        // explicit advanced operation, rather than silently choosing both.
        if (
          mode !== current.connectionMode &&
          (current.devices.some(isAidenRemoteLivePairedDevice) || current.tailscaleOwnership)
        ) {
          throw new Error(
            "This computer already has a saved connection. Use its current method, or review Technical details before changing it.",
          );
        }
        if (["finishing", "awaiting_scan"].includes(this.pairingStatus()?.state ?? "")) {
          throw new Error(
            "A phone connection is already open. Finish or close it before adding another device.",
          );
        }
        if (transport === "tailscale") {
          const inspection = await this.options.tailscale.inspectRoute?.(
            this.loopbackTarget(current),
            current.tailscaleOwnership,
          );
          const connection =
            inspection?.connectionStatus ?? (await this.options.tailscale.status());
          checkOwner();
          if (!connection.installed) throw new Error("tailscale_not_installed");
          if (connection.errorCode) throw new Error(`tailscale_${connection.errorCode}`);
          if (!connection.dnsName) throw new Error("tailscale_not_connected");
          if (connection.httpsAvailable !== true) throw new Error("tailscale_https_unavailable");
          if (inspection && !["available", "owned"].includes(inspection.assessment.state)) {
            throw new Error(
              "This phone connection is already in use or needs review. Open Technical details to resolve it; nothing was replaced.",
            );
          }
        }
        let pairing: AidenRemoteDesktopPairing | undefined;
        try {
          if (mode !== current.connectionMode) await this.setConnectionModeInternal(mode);
          checkOwner();
          await this.setEnabledInternal(true);
          checkOwner();
          if (transport === "tailscale") await this.connectTailscaleInternal();
          checkOwner();
          pairing = await this.beginPairingInternal(transport);
          checkOwner();
          return pairing;
        } catch (error) {
          if (pairing) this.pairing?.close(pairing.sessionId);
          const after = await this.options.state.snapshot();
          // Keep uncertain external results available for explicit reconciliation.
          // Roll back only the access introduced by this acknowledged attempt.
          if (!after.tailscalePendingOutcome) {
            let routeCleanupFailed = false;
            let localCleanupFailed = false;
            if (!current.tailscaleOwnership && after.tailscaleOwnership) {
              try {
                await this.disconnectTailscaleInternal(after);
              } catch {
                routeCleanupFailed = true;
              }
            }
            if (!current.enabled) {
              try {
                await this.stopListeners();
              } catch {
                localCleanupFailed = true;
              }
              try {
                await this.options.state.setEnabled(false);
              } catch {
                localCleanupFailed = true;
              }
              if (mode !== current.connectionMode) {
                try {
                  await this.options.state.setConnectionMode(current.connectionMode);
                } catch {
                  localCleanupFailed = true;
                }
              }
            } else if (mode !== current.connectionMode) {
              try {
                await this.setConnectionModeInternal(current.connectionMode);
              } catch {
                localCleanupFailed = true;
              }
            }
            if (localCleanupFailed) {
              throw new Error(
                "Phone setup did not finish and cleanup could not be confirmed. Check Technical details before trying again.",
              );
            }
            if (routeCleanupFailed) {
              throw new Error(
                current.enabled
                  ? "Phone setup did not finish, and the new Tailscale route could not be removed. Existing local access stayed on; check Technical details before trying again."
                  : "Phone setup did not finish. Local access was turned off, but the new Tailscale route could not be removed. Check Technical details before trying again.",
              );
            }
          }
          throw error;
        }
      });
    } finally {
      this.setupInFlight = false;
    }
  }

  async closePairing(sessionId: string): Promise<boolean> {
    return this.serialized(async () => {
      return this.pairing?.close(sessionId) ?? false;
    });
  }

  pairingStatus(): AidenRemotePairingWindowStatus | undefined {
    return this.pairing?.status();
  }

  pairingQrPayload(bootstrap: AidenRemotePairingBootstrap, transport: "lan" | "tailscale"): string {
    if (!this.tlsIdentity) throw new Error("Aiden Remote transport identity is unavailable.");
    const trust = this.transportTrust(transport, this.tlsIdentity);
    const payload = JSON.stringify({
      kind: "aiden-pairing-v1",
      bootstrap,
      trust,
    });
    if (Buffer.byteLength(payload, "utf8") > 4_096) {
      throw new Error("Aiden Remote pairing payload is too large.");
    }
    return payload;
  }

  async status(): Promise<AidenRemoteServiceStatus> {
    await this.operationTail;
    const state = await this.options.state.snapshot();
    let tailscaleStatus: AidenTailscaleConnectionStatus = { installed: false };
    const target = this.loopbackTarget(state);
    const shouldAssessRoute =
      !state.tailscalePendingOutcome &&
      (state.connectionMode === "tailscale" || state.connectionMode === "both");
    const inspection =
      shouldAssessRoute && this.options.tailscale.inspectRoute
        ? await this.options.tailscale.inspectRoute(target, state.tailscaleOwnership)
        : undefined;
    if (inspection) {
      tailscaleStatus = inspection.connectionStatus;
    } else if (state.connectionMode !== "lan" || state.tailscaleOwnership) {
      tailscaleStatus = await this.options.tailscale.status();
    }
    const lanEndpoint =
      this.lanServer && (state.connectionMode === "lan" || state.connectionMode === "both")
        ? `https://${localDnsName(this.hostname)}:${state.lanPort}${AIDEN_REMOTE_BASE_PATH}`
        : undefined;
    const tailscaleEndpoint = tailscaleStatus.dnsName
      ? `https://${tailscaleStatus.dnsName}${AIDEN_REMOTE_BASE_PATH}`
      : undefined;
    let tailscaleConnected = false;
    let tailscaleRouteState: AidenTailscaleRouteState = "unavailable";
    let tailscaleErrorCode = tailscaleStatus.errorCode;
    if (state.tailscalePendingOutcome) {
      tailscaleRouteState = "reconciliation_required";
    } else if (inspection || (this.options.tailscale.assessRoute && shouldAssessRoute)) {
      const assessment =
        inspection?.assessment ??
        (await this.options.tailscale.assessRoute!(target, state.tailscaleOwnership));
      tailscaleRouteState = assessment.state;
      tailscaleErrorCode = assessment.errorCode;
      tailscaleConnected = assessment.state === "owned" && assessment.errorCode === undefined;
    } else if (state.tailscaleOwnership && tailscaleStatus.serveStatus) {
      try {
        tailscaleConnected =
          planAidenTailscaleConnect(tailscaleStatus.serveStatus, target, state.tailscaleOwnership)
            .action === "noop";
        tailscaleRouteState = tailscaleConnected ? "owned" : "unavailable";
      } catch {
        tailscaleConnected = false;
      }
    } else if (tailscaleStatus.installed) {
      tailscaleRouteState = "available";
    }
    return {
      enabled: state.enabled,
      running: this.lanServer !== null || this.tailscaleServer !== null,
      connectionMode: state.connectionMode,
      lanPort: state.lanPort,
      ...(lanEndpoint ? { lanEndpoint } : {}),
      ...(tailscaleEndpoint ? { tailscaleEndpoint } : {}),
      ...(state.connectionMode === "tailscale" || state.connectionMode === "both"
        ? {
            tailscaleRoutePreview: `tailscale serve --yes --bg --https=443 --set-path=${AIDEN_REMOTE_BASE_PATH} ${target}`,
          }
        : {}),
      tailscaleConnected,
      tailscaleInstalled: tailscaleStatus.installed,
      tailscaleRouteState,
      ...(this.tailscalePermissionDenied && !tailscaleConnected && !tailscaleErrorCode
        ? { tailscaleErrorCode: "permission_denied" as const }
        : tailscaleErrorCode
          ? { tailscaleErrorCode }
          : {}),
      pairedDeviceCount: state.devices.filter(isAidenRemoteLivePairedDevice).length,
      approvedRootCount: state.approvedRoots.filter((root) => !root.botsOnly).length,
      ...(this.options.pairingRequestSettings
        ? { acceptPairingRequests: await this.loadPairingRequestSetting() }
        : {}),
      ...(this.lastErrorCode ? { errorCode: this.lastErrorCode } : {}),
      ...(this.lastError ? { error: this.lastError } : {}),
    };
  }
}

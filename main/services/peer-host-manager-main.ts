import os from "node:os";
import type { NotificationChannel } from "../../renderer/preload-channels.js";
import { app, ipcMain, powerMonitor } from "../platform.js";
import type { DiagnosticCode } from "./diagnostics-contract.js";
import { writeDiagnosticEvent } from "./diagnostic-journal.js";
import {
  PeerHostManager,
  peerNetworkFingerprint,
  type PeerHostFailureDiagnostic,
} from "./peer-host-manager.js";
import { peekPeerHostManager, setActivePeerHostManager } from "./peer-host-manager-peek.js";
import { getPeerHostRegistry } from "./peer-host-service-main.js";

function peerFailureDiagnosticCode(info: PeerHostFailureDiagnostic): DiagnosticCode {
  switch (info.failure) {
    case "auth":
      return "authentication-failed";
    case "invalid_response":
    case "identity_changed":
    case "protocol":
      return "contract-rejected";
    case "timeout":
      return "timed-out";
    default:
      return "network-failed";
  }
}

let manager: PeerHostManager | undefined;

/** How often the network fingerprint is compared while any host is supervised. */
const NETWORK_CHECK_MS = 15_000;

/**
 * The connection supervisor, started on first use so a launch with no device
 * UI makes no peer traffic. Sleep/resume, unlock and network changes wake it.
 *
 * Kept apart from the registry singleton so modules that only read paired
 * devices (and the headless CLI that bundles them) do not load the supervisor.
 */
export function getPeerHostManager(): PeerHostManager {
  if (manager) return manager;
  let closed = false;
  let watcher: ReturnType<typeof setInterval> | undefined;
  let network = peerNetworkFingerprint(os.networkInterfaces());
  const currentRef: { current?: PeerHostManager } = {};
  const syncWatcher = (supervising: number): void => {
    if (!closed && supervising > 0) {
      if (!watcher) {
        network = peerNetworkFingerprint(os.networkInterfaces());
        watcher = setInterval(() => {
          if (!currentRef.current || currentRef.current.supervising === 0) return;
          const next = peerNetworkFingerprint(os.networkInterfaces());
          if (next === network) return;
          network = next;
          currentRef.current.wake();
        }, NETWORK_CHECK_MS);
        watcher.unref?.();
      }
      return;
    }
    if (watcher) {
      clearInterval(watcher);
      watcher = undefined;
    }
  };
  const current = new PeerHostManager({
    registry: getPeerHostRegistry(),
    broadcast: (channel, payload) => ipcMain.broadcast(channel as NotificationChannel, payload),
    onSupervisingChange: syncWatcher,
    // No host name, ID, address or key leaves the supervisor in diagnostics.
    onConnectionFailure: (info) =>
      void writeDiagnosticEvent({
        level: "warn",
        area: "remote",
        event: "peer-host-connection-failed",
        outcome: info.blocked ? "rejected" : "degraded",
        code: peerFailureDiagnosticCode(info),
        fields: {
          failurePhase: info.phase,
          peerFailure: info.failure,
          peerRoute: info.route,
          attempt: info.attempt,
          errorType: info.errorType,
          ...(info.httpStatus === undefined ? {} : { httpStatus: info.httpStatus }),
        },
      }),
  });
  currentRef.current = current;
  manager = current;
  setActivePeerHostManager(current);
  const wake = (): void => current.wake();
  powerMonitor.on("resume", wake);
  powerMonitor.on("unlock-screen", wake);
  syncWatcher(current.supervising);
  app.once("before-quit", () => {
    closed = true;
    syncWatcher(0);
    powerMonitor.removeListener("resume", wake);
    powerMonitor.removeListener("unlock-screen", wake);
    current.close();
  });
  return current;
}

export { peekPeerHostManager };

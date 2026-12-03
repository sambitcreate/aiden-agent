import { BrowserWindow, dialog, ipcMain, logger } from "../platform.js";
import { getAidenRemoteRuntime } from "../services/aiden-remote-service-main.js";
import type { AidenRemoteSettingsSnapshot } from "../../renderer/shared/aiden-remote.js";
import { AidenRemoteTlsEndpointError } from "../services/aiden-remote-tls-identity.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { parseToolApprovalScope } from "../../renderer/shared/tool-approval-scope.js";
import {
  parseAidenPairingRequestDecision,
  parseAidenPairingRequestId,
  parseAidenRemoteConnectionMode,
  parseAidenRemoteScopedIdentifier,
  parseAidenRemoteTakeoverToken,
  parseAidenRemoteTransport,
} from "./aiden-remote-parse.js";

function parseIdentifier(value: unknown, prefix: "device_" | "root_" | "pairing_"): string {
  if (
    typeof value !== "string" ||
    !value.startsWith(prefix) ||
    value.length > 128 ||
    !/^[A-Za-z0-9_-]+$/u.test(value)
  ) {
    throw new Error("Invalid Aiden Remote identifier.");
  }
  return value;
}

async function settingsSnapshot(): Promise<AidenRemoteSettingsSnapshot> {
  const runtime = await getAidenRemoteRuntime();
  const state = await runtime.state.snapshot();
  const pairing = runtime.service.pairingStatus();
  return {
    instanceId: state.instanceId,
    displayName: state.displayName,
    status: await runtime.service.status(),
    devices: await runtime.state.listDevices(),
    ...(pairing ? { pairing } : {}),
    approvedRoots: state.approvedRoots
      .filter((root) => !root.botsOnly)
      .map((root) => ({
        id: root.id,
        label: root.label,
        folderPath: root.folderPath,
        createdAt: root.createdAt,
      })),
  };
}

export interface AidenRemoteHandlerOptions {
  /** Loads handler groups Remote serves (the Simulator share host) before Remote is turned on. */
  readonly beforeEnable?: () => Promise<void>;
}

export function registerAidenRemoteHandlers(options: AidenRemoteHandlerOptions = {}): void {
  ipcMain.handle("remote:get", settingsSnapshot);

  ipcMain.handle("remote:getPendingQuestion", async (event, chatId: unknown) => {
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Questions require the active application document."),
    );
    const question = (await getAidenRemoteRuntime()).pendingQuestionForChat(
      parseAidenRemoteScopedIdentifier(chatId),
    );
    if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
    return question ? { ...question, version: 1, source: "remote" } : null;
  });

  ipcMain.handle(
    "remote:respondQuestionFromHost",
    async (event, chatId: unknown, promptId: unknown, response: unknown) => {
      const owner = rendererDocumentOwner(
        event,
        () => new Error("Questions require the active application document."),
      );
      const runtime = await getAidenRemoteRuntime();
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      const resolved = runtime.respondQuestionFromHost(
        parseAidenRemoteScopedIdentifier(chatId),
        parseAidenRemoteScopedIdentifier(promptId),
        response,
      );
      return { status: resolved ? "answered" : "elsewhere" };
    },
  );

  ipcMain.handle("remote:getPendingApproval", async (event, chatId: unknown) => {
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Remote approvals require the active application document."),
    );
    const approval = (await getAidenRemoteRuntime()).pendingApprovalForChat(
      parseAidenRemoteScopedIdentifier(chatId),
    );
    if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
    return approval;
  });

  ipcMain.handle(
    "remote:respondApprovalFromHost",
    async (event, chatId: unknown, approvalId: unknown, decision: unknown, scope?: unknown) => {
      const owner = rendererDocumentOwner(
        event,
        () => new Error("Remote approvals require the active application document."),
      );
      if (decision !== "allow" && decision !== "deny") {
        throw new Error("Invalid Aiden Remote approval decision.");
      }
      const parsedScope = scope === undefined ? undefined : parseToolApprovalScope(scope);
      if (scope !== undefined && (!parsedScope || decision !== "allow")) {
        throw new Error("Invalid Aiden Remote approval scope.");
      }
      const runtime = await getAidenRemoteRuntime();
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      const resolved = runtime.respondApprovalFromHost(
        parseAidenRemoteScopedIdentifier(chatId),
        parseAidenRemoteScopedIdentifier(approvalId),
        decision,
        parsedScope,
      );
      if (!resolved) throw new Error("This approval is no longer available.");
      return { resolved: true };
    },
  );

  ipcMain.handle("remote:setEnabled", async (_event, enabled: unknown) => {
    if (typeof enabled !== "boolean") throw new Error("Invalid Aiden Remote enabled state.");
    if (enabled && options.beforeEnable) {
      // Without these, paired devices see Simulators as unavailable; Remote still turns on.
      await options.beforeEnable().catch((error: unknown) => {
        logger.warn(
          "aiden-remote",
          "Could not load the handlers Remote Access serves to paired devices.",
          error,
        );
      });
    }
    await (await getAidenRemoteRuntime()).service.setEnabled(enabled);
    return settingsSnapshot();
  });

  ipcMain.handle("remote:setConnectionMode", async (_event, mode: unknown) => {
    await (
      await getAidenRemoteRuntime()
    ).service.setConnectionMode(parseAidenRemoteConnectionMode(mode));
    return settingsSnapshot();
  });

  ipcMain.handle("remote:setDisplayName", async (_event, displayName: unknown) => {
    if (typeof displayName !== "string") {
      throw new Error("Invalid Aiden Remote display name.");
    }
    await (await getAidenRemoteRuntime()).service.setDisplayName(displayName);
    return settingsSnapshot();
  });

  ipcMain.handle("remote:moveToAvailablePort", async () => {
    await (await getAidenRemoteRuntime()).service.moveToAvailablePort();
    return settingsSnapshot();
  });

  ipcMain.handle("remote:tailscaleConnect", async () => {
    await (await getAidenRemoteRuntime()).service.connectTailscale();
    return settingsSnapshot();
  });

  ipcMain.handle("remote:tailscaleDisconnect", async () => {
    await (await getAidenRemoteRuntime()).service.disconnectTailscale();
    return settingsSnapshot();
  });

  ipcMain.handle("remote:tailscaleReconcile", async () => {
    await (await getAidenRemoteRuntime()).service.reconcileTailscale();
    return settingsSnapshot();
  });

  ipcMain.handle("remote:tailscaleReviewTakeover", async () => {
    return (await getAidenRemoteRuntime()).service.reviewTailscaleTakeover();
  });

  ipcMain.handle("remote:tailscaleTakeOver", async (_event, token: unknown) => {
    await (
      await getAidenRemoteRuntime()
    ).service.takeOverTailscale(parseAidenRemoteTakeoverToken(token));
    return settingsSnapshot();
  });

  ipcMain.handle("remote:setupPairing", async (event, transport: unknown, expected: unknown) => {
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Phone setup requires the active application document."),
    );
    const selectedTransport = parseAidenRemoteTransport(transport);
    if (!expected || typeof expected !== "object" || Array.isArray(expected))
      throw new Error("Invalid phone setup review.");
    const review = expected as Record<string, unknown>;
    if (
      typeof review.instanceId !== "string" ||
      review.instanceId.length > 128 ||
      typeof review.enabled !== "boolean"
    )
      throw new Error("Invalid phone setup review.");
    const connectionMode = parseAidenRemoteConnectionMode(review.connectionMode);
    const service = (await getAidenRemoteRuntime()).service;
    try {
      const pairing = await service.setupPairing(
        selectedTransport,
        {
          instanceId: review.instanceId,
          enabled: review.enabled,
          connectionMode,
        },
        () => !owner.isDestroyed(),
      );
      return {
        ...pairing.bootstrap,
        pairingSessionId: pairing.sessionId,
        qrPayload:
          pairing.qrPayload ?? service.pairingQrPayload(pairing.bootstrap, selectedTransport),
        manualCode: pairing.manualCode,
      };
    } catch (error) {
      if (error instanceof AidenRemoteTlsEndpointError) {
        return { ok: false as const, code: error.code, message: error.message };
      }
      throw error;
    }
  });

  ipcMain.handle("remote:beginPairing", async (_event, transport: unknown) => {
    const selectedTransport = parseAidenRemoteTransport(transport);
    const service = (await getAidenRemoteRuntime()).service;
    try {
      const pairing = await service.beginPairing(selectedTransport);
      return {
        ...pairing.bootstrap,
        pairingSessionId: pairing.sessionId,
        qrPayload:
          pairing.qrPayload ?? service.pairingQrPayload(pairing.bootstrap, selectedTransport),
        manualCode: pairing.manualCode,
      };
    } catch (error) {
      if (error instanceof AidenRemoteTlsEndpointError) {
        return { ok: false as const, code: error.code, message: error.message };
      }
      throw error;
    }
  });

  ipcMain.handle("remote:closePairing", async (_event, sessionId: unknown) => {
    const closed = await (
      await getAidenRemoteRuntime()
    ).service.closePairing(parseIdentifier(sessionId, "pairing_"));
    return { closed };
  });

  ipcMain.handle("remote:revokeDevice", async (_event, deviceId: unknown) => {
    const runtime = await getAidenRemoteRuntime();
    const revoked = await runtime.revokeDevice(parseIdentifier(deviceId, "device_"));
    if (!revoked) throw new Error("This Aiden Remote device is already revoked or unavailable.");
    return settingsSnapshot();
  });

  ipcMain.handle("remote:addApprovedRoot", async (event) => {
    const parent = BrowserWindow.fromWebContents(event.sender);
    const selection = parent
      ? await dialog.showOpenDialog(parent, {
          title: "Approve a folder for Aiden On The Go",
          buttonLabel: "Review Folder",
          properties: ["openDirectory", "createDirectory"],
        })
      : await dialog.showOpenDialog({
          title: "Approve a folder for Aiden On The Go",
          buttonLabel: "Review Folder",
          properties: ["openDirectory", "createDirectory"],
        });
    const selectedPath = selection.filePaths[0];
    if (selection.canceled || !selectedPath) return settingsSnapshot();
    const runtime = await getAidenRemoteRuntime();
    try {
      await runtime.approvedRoots.addLocalFolder(selectedPath);
    } catch (error) {
      if (!(error instanceof Error) || !error.message.includes("entire home directory"))
        throw error;
      const warning = parent
        ? await dialog.showMessageBox(parent, {
            type: "warning",
            title: "Approve your entire home folder?",
            message: "A paired device could browse every non-hidden folder in your home directory.",
            detail:
              "Approve a smaller project folder when possible. Provider credentials and hidden/system folders remain excluded by policy.",
            buttons: ["Cancel", "Approve Home Folder"],
            defaultId: 0,
            cancelId: 0,
            noLink: true,
          })
        : await dialog.showMessageBox({
            type: "warning",
            title: "Approve your entire home folder?",
            message: "A paired device could browse every non-hidden folder in your home directory.",
            detail:
              "Approve a smaller project folder when possible. Provider credentials and hidden/system folders remain excluded by policy.",
            buttons: ["Cancel", "Approve Home Folder"],
            defaultId: 0,
            cancelId: 0,
            noLink: true,
          });
      if (warning.response !== 1) return settingsSnapshot();
      await runtime.approvedRoots.addLocalFolder(selectedPath, { confirmHomeDirectory: true });
    }
    return settingsSnapshot();
  });

  ipcMain.handle("remote:removeApprovedRoot", async (_event, rootId: unknown) => {
    const runtime = await getAidenRemoteRuntime();
    const removed = await runtime.approvedRoots.removeLocalRoot(parseIdentifier(rootId, "root_"));
    if (!removed) throw new Error("This approved root is no longer available.");
    return settingsSnapshot();
  });

  ipcMain.handle("remote:listPairingRequests", async (event) => {
    const owner = rendererDocumentOwner(
      event,
      () => new Error("Connection requests require the active application document."),
    );
    const prompts = (await getAidenRemoteRuntime()).service.listPairingRequests();
    if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
    return prompts;
  });

  ipcMain.handle(
    "remote:respondPairingRequest",
    async (event, requestId: unknown, decision: unknown) => {
      const owner = rendererDocumentOwner(
        event,
        () => new Error("Connection requests require the active application document."),
      );
      const id = parseAidenPairingRequestId(requestId);
      const parsedDecision = parseAidenPairingRequestDecision(decision);
      const service = (await getAidenRemoteRuntime()).service;
      if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
      const result = await service.respondPairingRequest(id, parsedDecision);
      if (!result) throw new Error("This connection request is no longer available.");
      return result;
    },
  );

  ipcMain.handle("remote:setAcceptPairingRequests", async (_event, accept: unknown) => {
    if (typeof accept !== "boolean") throw new Error("Invalid connection request setting.");
    await (await getAidenRemoteRuntime()).service.setAcceptPairingRequests(accept);
    return settingsSnapshot();
  });
}

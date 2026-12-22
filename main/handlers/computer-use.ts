import { createTrustedIpc } from "../platform.js";
import { noArgs, singleArg } from "../trusted-ipc-core.js";
import { computerUseStatus } from "../services/computer-use/status.js";
import { computerUseSettings } from "../services/computer-use/settings.js";
import { resetComputerUseGrants } from "../services/computer-use/access-gate.js";
import { chatStore } from "../services/chat-store.js";
import { configStore } from "../services/config-store.js";
import { llmClient } from "../services/llm-client.js";
import {
  computerUseSupported,
  unsupportedComputerUseStatus,
} from "../services/computer-use/platform.js";
import {
  rendererDocumentOwner,
  type RendererDocumentOwner,
} from "../services/renderer-document-owner.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { COMPUTER_USE_IPC_GROUP } from "./core-lazy-groups.js";

function requestOwner(event: Electron.IpcMainInvokeEvent): RendererDocumentOwner {
  return rendererDocumentOwner(
    event,
    () => new Error("Computer Use settings require the active application document."),
  );
}

async function ownedStatusRequest<T>(
  event: Electron.IpcMainInvokeEvent,
  request: (owner: RendererDocumentOwner, signal: AbortSignal) => Promise<T>,
): Promise<T> {
  const owner = requestOwner(event);
  const controller = new AbortController();
  const removeInvalidation = owner.onInvalidated(() =>
    controller.abort(new Error("The renderer document is no longer active.")),
  );
  try {
    const result = await request(owner, controller.signal);
    if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
    return result;
  } finally {
    removeInvalidation();
  }
}

export function registerComputerUseHandlers(): void {
  bindTrustedIpcGroup(COMPUTER_USE_IPC_GROUP, createTrustedIpc(), {
    "computerUse:status": {
      decode: singleArg((force) => force === true),
      handle: async (event, force) => {
        if (!computerUseSupported()) {
          requestOwner(event);
          return unsupportedComputerUseStatus();
        }
        return ownedStatusRequest(event, (_owner, signal) =>
          computerUseStatus.status({ force, signal }),
        );
      },
    },
    "computerUse:setEnabled": {
      decode: singleArg((enabled) => {
        if (typeof enabled !== "boolean") throw new Error("Invalid Computer Use setting.");
        return enabled;
      }),
      handle: async (event, enabled) => {
        if (!computerUseSupported()) {
          requestOwner(event);
          if (enabled) throw new Error("Computer Use is not available on this platform.");
          return unsupportedComputerUseStatus();
        }
        return ownedStatusRequest(event, async (owner, signal) => {
          await computerUseSettings.setEnabled(enabled, () => !owner.isDestroyed());
          if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
          return computerUseStatus.status({ force: enabled, signal });
        });
      },
    },
    // Revoke every chat's grant and Always allow; returns { cleared }.
    "computerUse:resetChatGrants": {
      decode: noArgs,
      handle: async (event) => {
        requestOwner(event);
        return resetComputerUseGrants({
          cancelActivatedStreams: () => llmClient.cancelComputerUseGenerations(),
          clearAlwaysAllow: () => configStore.setSettings({ computerUseAlwaysAllow: false }),
          clearChatGrants: () => chatStore.clearAllComputerUseAllowed(),
        });
      },
    },
    "computerUse:requestPermissions": {
      decode: noArgs,
      handle: async (event) => {
        if (!computerUseSupported()) {
          requestOwner(event);
          return unsupportedComputerUseStatus();
        }
        return ownedStatusRequest(event, (_owner, signal) =>
          computerUseStatus.requestPermissions({ signal }),
        );
      },
    },
  });
}

import {
  FORM_FILL_MUTATION_AVAILABLE,
  FORM_FILL_UNAVAILABLE_MESSAGE,
} from "../../renderer/shared/form-fill-availability.js";
import { llmClient } from "../services/llm-client.js";
import { createTrustedIpc } from "../platform.js";
import { noArgs, singleArg } from "../trusted-ipc-core.js";
import { formFillArtifacts, formFillRuntime } from "../services/form-fill/artifacts.js";
import {
  formFillSpecialistEnabled,
  setFormFillSpecialistEnabled,
} from "../services/form-fill/settings.js";
import {
  rendererDocumentOwner,
  type RendererDocumentOwner,
} from "../services/renderer-document-owner.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { FORM_FILL_IPC_GROUP } from "./core-lazy-groups.js";

function requestOwner(event: Electron.IpcMainInvokeEvent): RendererDocumentOwner {
  return rendererDocumentOwner(
    event,
    () => new Error("Form fill settings require the active application document."),
  );
}

export interface FormFillSettingsView {
  enabled: boolean;
  status: ReturnType<typeof formFillArtifacts.status>;
}

/**
 * Form Fill Specialist lifecycle IPC. Status reads stay local — `refresh()`
 * only verifies already-downloaded files and never contacts Hugging Face.
 */
export function registerFormFillHandlers(): void {
  bindTrustedIpcGroup(FORM_FILL_IPC_GROUP, createTrustedIpc(), {
    "formFill:status": {
      decode: noArgs,
      handle: async (event) => {
        requestOwner(event);
        const status = await formFillArtifacts.refresh();
        return { enabled: await formFillSpecialistEnabled(), status };
      },
    },
    "formFill:setEnabled": {
      decode: singleArg((enabled) => {
        if (typeof enabled !== "boolean") throw new Error("Invalid form fill setting.");
        return enabled;
      }),
      handle: async (event, enabled) => {
        const owner = requestOwner(event);
        await setFormFillSpecialistEnabled(enabled);
        if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
        return { enabled, status: await formFillArtifacts.refresh() };
      },
    },
    "formFill:download": {
      decode: noArgs,
      handle: async (event) => {
        const owner = requestOwner(event);
        if (!FORM_FILL_MUTATION_AVAILABLE) throw new Error(FORM_FILL_UNAVAILABLE_MESSAGE);
        const unsubscribe = owner.onInvalidated(() => formFillArtifacts.cancel());
        try {
          if (owner.isDestroyed()) throw new Error("The renderer document is no longer active.");
          await formFillArtifacts.download();
        } finally {
          unsubscribe();
        }
        return formFillArtifacts.status();
      },
    },
    "formFill:cancel": {
      decode: noArgs,
      handle: async (event) => {
        requestOwner(event);
        formFillArtifacts.cancel();
        return formFillArtifacts.status();
      },
    },
    "formFill:remove": {
      decode: noArgs,
      handle: async (event) => {
        requestOwner(event);
        const settled = llmClient.cancelComputerUseGenerationsAndSettle();
        // Observe a rejection immediately even while an in-flight download drains.
        void settled.catch(() => {});
        await formFillArtifacts.remove(async () => {
          await settled;
          await formFillRuntime.shutdown();
        });
        return formFillArtifacts.status();
      },
    },
  });
}

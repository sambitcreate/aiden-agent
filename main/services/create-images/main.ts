// Production wiring for Create Images. Imported only by main/index.ts and the
// IPC registration; tests construct CreateImagesRuntime directly. No logic here:
// the assembly lives in port-wiring-core.ts and runtime.ts, which are tested.
import path from "node:path";
import { app, ipcMain, logger } from "../../platform.js";
import {
  IMAGE_GENERATION_PROVIDER_NAMES,
  isImageGenerationProviderId,
} from "../../../renderer/shared/image-generation/types.js";
import { configStore } from "../config-store.js";
import { CreateImagesPreferencesStore } from "../create-images-preferences.js";
import { imageGeneration } from "../image-generation/runtime-main.js";
import { listProvidersWithLegacyPiCredentialMigration } from "../legacy-pi-credential-migration.js";
import { resolveModelRuntime } from "../model-runtime.js";
import { providerConnectionSnapshot } from "../provider-credential-rotation-core.js";
import { secrets } from "../secrets.js";
import { spending } from "../spending-main.js";
import { studioAssetStore } from "../studio-assets/main.js";
import { usageStore } from "../usage-store.js";
import { SAVE_FOLDER_SEGMENTS } from "./image-export.js";
import { createPiLlmPromptPort } from "./llm-prompt-port.js";
import { createWiredImagePort } from "./port-wiring-core.js";
import { CreateImagesRuntime } from "./runtime.js";

const IMAGE_RUN_CHANGED_CHANNEL = "imageWorkflows:run-changed";

const createImagesPreferences = new CreateImagesPreferencesStore({
  userDataDir: () => app.getPath("userData"),
  defaultSaveFolder: () => path.join(app.getPath("pictures"), ...SAVE_FOLDER_SEGMENTS),
});

export const createImagesRuntime = new CreateImagesRuntime({
  root: () => path.join(app.getPath("userData"), "create-images"),
  assets: studioAssetStore,
  port: () =>
    createWiredImagePort({
      models: imageGeneration.models,
      providerLabel: (providerId) =>
        isImageGenerationProviderId(providerId) ? IMAGE_GENERATION_PROVIDER_NAMES[providerId] : providerId,
      // Offline: loads image settings and registers providers; never contacts a provider.
      ready: () => imageGeneration.ready(),
      // Cached and offline: the Settings default preselects new Generate Image steps.
      defaultModel: async () => (await imageGeneration.snapshot()).defaultModel,
      maker: (providerId, modelId) => imageGeneration.imageModelMaker(providerId, modelId),
      recordUsage: (record) => usageStore.record(record),
    }),
  llmPort: () =>
    createPiLlmPromptPort({
      listProviders: () => listProvidersWithLegacyPiCredentialMigration(),
      defaultModel: async () => {
        const settings = await configStore.getSettings();
        return settings.lastProviderId && settings.lastModel
          ? { provider: settings.lastProviderId, id: settings.lastModel }
          : undefined;
      },
      hasCredentials: async (provider) => {
        const key = await secrets.getProviderKey(provider.id, JSON.stringify(providerConnectionSnapshot(provider)));
        return typeof key === "string" && key.trim().length > 0;
      },
      resolveRuntime: (providerId, modelId, signal, requestId) =>
        resolveModelRuntime(providerId, modelId, signal, requestId),
      onUsage: (record) => usageStore.record(record),
    }),
  notify: (snapshot) => ipcMain.broadcast(IMAGE_RUN_CHANGED_CHANNEL, snapshot),
  spending: {
    forWorkflow: (workflowId) => {
      const owner = { kind: "chat" as const, id: `create-images:${workflowId}` };
      return {
        refusal: () => spending.refusal(owner),
        record: (usd) => spending.record(owner, usd),
      };
    },
  },
  // Generated images auto-save here by default (macOS ~/Pictures, Linux the XDG pictures folder),
  // unless Create Images preferences disable auto-save or point to a custom folder.
  // Read lazily: E2E's bootstrap points "pictures" inside its temporary home before Aiden starts.
  saveRoot: () => path.join(app.getPath("pictures"), ...SAVE_FOLDER_SEGMENTS),
  preferences: async () => {
    const view = await createImagesPreferences.getView();
    return {
      autoSave: view.preferences.autoSave,
      saveFolder: view.preferences.saveFolder,
      saveFolderLabel: view.saveFolderLabel,
    };
  },
  reportIssue: (message, error) => logger.warn("create-images", message, error),
});

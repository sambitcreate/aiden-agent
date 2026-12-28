import { createTrustedIpc } from "../platform.js";
import { foundationModelsConnection } from "../services/foundation-models-connection.js";
import { hostPlatformCapabilities } from "../services/host-platform-capabilities.js";
import { TITLE_PROVIDER_IPC_GROUP } from "./core-lazy-groups.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";

export function registerTitleProviderHandlers(): void {
  bindTrustedIpcGroup(TITLE_PROVIDER_IPC_GROUP, createTrustedIpc(), {
    "titleProviders:status": {
      handle: async () => {
        if (!hostPlatformCapabilities().appleFoundationModels) return null;
        return foundationModelsConnection.status();
      },
    },
    "titleProviders:refresh": {
      handle: async () => {
        if (!hostPlatformCapabilities().appleFoundationModels) return null;
        return foundationModelsConnection.status({ force: true });
      },
    },
  });
}

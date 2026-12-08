/**
 * Lazy entry point. The provider object must exist when the provider
 * registry loads, but the service needs Electron's userData path, so every
 * service call is deferred to first use.
 */
import path from "node:path";

import { app, logger } from "../../platform.js";
import { AntigravityService } from "./service.js";
export { ANTIGRAVITY_DISABLE_FLAG, antigravityEnabled, antigravityProvider } from "./provider.js";

let service: AntigravityService | undefined;

export function antigravityService(): AntigravityService {
  if (!service) {
    service = new AntigravityService({
      baseDir: path.join(app.getPath("userData"), "acp", "antigravity"),
    });
    service.runtime.onBridgeOmissions = (omissions) =>
      logger.warn(
        "acp",
        `Some of Aiden's tools were left off the agent's tool bridge: ${omissions.join("; ")}`,
      );
  }
  return service;
}

/** Shut down only if the service was ever started. */
export async function shutdownAntigravity(): Promise<void> {
  await service?.shutdown();
}

import { registerLoadedSubsystem } from "../../loaded-subsystems.js";
registerLoadedSubsystem("antigravity", { shutdownAntigravity });

/**
 * Lazy entry point. The provider object must exist when the provider
 * registry loads, but the service needs Electron's userData path, so every
 * service call is deferred to first use.
 */
import path from "node:path";

import { app } from "../../platform.js";
import { AntigravityService } from "./service.js";
export { ANTIGRAVITY_DISABLE_FLAG, antigravityEnabled, antigravityProvider } from "./provider.js";

let service: AntigravityService | undefined;

export function antigravityService(): AntigravityService {
  service ??= new AntigravityService({
    baseDir: path.join(app.getPath("userData"), "acp", "antigravity"),
  });
  return service;
}

/** Shut down only if the service was ever started. */
export async function shutdownAntigravity(): Promise<void> {
  await service?.shutdown();
}

import { registerLoadedSubsystem } from "../../loaded-subsystems.js";
registerLoadedSubsystem("antigravity", { shutdownAntigravity });

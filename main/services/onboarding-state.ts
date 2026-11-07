import { configStore } from "./config-store.js";
import { listConfiguredProviders } from "./provider-list-main.js";
import { createOnboardingStateService } from "./onboarding-state-service.js";

export const { getOnboardingSnapshot, setOnboardingProgress, setOnboardingOutcome } =
  createOnboardingStateService({ settings: configStore, listProviders: listConfiguredProviders });

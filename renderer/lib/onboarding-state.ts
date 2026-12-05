import { ONBOARDING_COMPLETE_STORAGE_KEY } from "../shared/onboarding.js";

export { ONBOARDING_COMPLETE_STORAGE_KEY } from "../shared/onboarding.js";

export const ONBOARDING_GET_STARTED_DISMISSED_KEY = "aiden:onboarding:v2:get-started-dismissed";
export const ONBOARDING_GET_STARTED_CHANGE_EVENT = "aiden:get-started-changed";

type OnboardingReadStorage = Pick<Storage, "getItem">;
type OnboardingWriteStorage = Pick<Storage, "setItem">;
type OnboardingRemoveStorage = Pick<Storage, "removeItem">;

function defaultStorage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

function notifyGetStartedChanged(): void {
  if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
    window.dispatchEvent(new Event(ONBOARDING_GET_STARTED_CHANGE_EVENT));
  }
}

export function shouldShowOnboarding(
  storage: OnboardingReadStorage | null = defaultStorage(),
): boolean {
  return storage?.getItem(ONBOARDING_COMPLETE_STORAGE_KEY) !== "true";
}

export function markOnboardingComplete(
  storage: OnboardingWriteStorage | null = defaultStorage(),
): void {
  try {
    storage?.setItem(ONBOARDING_COMPLETE_STORAGE_KEY, "true");
  } catch {
    // Ignore storage quota / security errors.
  }
}

/** Compatibility cleanup for the retired renderer-owned completion marker and post-onboarding strip state. */
export function clearLegacyOnboardingCompletion(
  storage: OnboardingRemoveStorage | null = defaultStorage(),
): void {
  try {
    storage?.removeItem(ONBOARDING_COMPLETE_STORAGE_KEY);
    storage?.removeItem(ONBOARDING_GET_STARTED_DISMISSED_KEY);
  } catch {
    // Ignore storage security errors.
  }
  notifyGetStartedChanged();
}

export function isGetStartedDismissed(
  storage: OnboardingReadStorage | null = defaultStorage(),
): boolean {
  try {
    return storage?.getItem(ONBOARDING_GET_STARTED_DISMISSED_KEY) === "true";
  } catch {
    return false;
  }
}

export function dismissGetStarted(
  storage: OnboardingWriteStorage | null = defaultStorage(),
): void {
  try {
    storage?.setItem(ONBOARDING_GET_STARTED_DISMISSED_KEY, "true");
  } catch {
    // Ignore storage quota / security errors.
  }
  notifyGetStartedChanged();
}

export function resetGetStartedDismissed(
  storage: OnboardingRemoveStorage | null = defaultStorage(),
): void {
  try {
    storage?.removeItem(ONBOARDING_GET_STARTED_DISMISSED_KEY);
  } catch {
    // Ignore storage security errors.
  }
  notifyGetStartedChanged();
}

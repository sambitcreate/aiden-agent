import assert from "node:assert/strict";
import test from "node:test";
import {
  clearLegacyOnboardingCompletion,
  dismissGetStarted,
  isGetStartedDismissed,
  markOnboardingComplete,
  ONBOARDING_COMPLETE_STORAGE_KEY,
  ONBOARDING_GET_STARTED_CHANGE_EVENT,
  ONBOARDING_GET_STARTED_DISMISSED_KEY,
  resetGetStartedDismissed,
  shouldShowOnboarding,
} from "./onboarding-state.js";

function storage(initial?: string, initialEntries?: Readonly<Record<string, string>>) {
  const values = new Map<string, string>();
  if (initial !== undefined) values.set(ONBOARDING_COMPLETE_STORAGE_KEY, initial);
  if (initialEntries) {
    for (const [key, value] of Object.entries(initialEntries)) {
      values.set(key, value);
    }
  }
  return {
    getItem(key: string) {
      return values.get(key) ?? null;
    },
    setItem(key: string, value: string) {
      values.set(key, value);
    },
    removeItem(key: string) {
      values.delete(key);
    },
  };
}

test("onboarding is shown until its completion marker is set", () => {
  const values = storage();
  assert.equal(shouldShowOnboarding(values), true);

  markOnboardingComplete(values);
  assert.equal(shouldShowOnboarding(values), false);
});

test("the compatibility marker can be removed for non-destructive re-entry and restores get started", () => {
  const values = storage("true", { [ONBOARDING_GET_STARTED_DISMISSED_KEY]: "true" });
  assert.equal(isGetStartedDismissed(values), true);
  clearLegacyOnboardingCompletion(values);
  assert.equal(shouldShowOnboarding(values), true);
  assert.equal(isGetStartedDismissed(values), false);
});

test("only the exact current completion marker skips onboarding", () => {
  assert.equal(shouldShowOnboarding(storage("false")), true);
  assert.equal(shouldShowOnboarding(storage("1")), true);
  assert.equal(shouldShowOnboarding(storage("true")), false);
});

test("get started dismissal persists as an exact boolean string and can be reset", () => {
  const values = storage();
  assert.equal(isGetStartedDismissed(values), false);
  assert.equal(
    isGetStartedDismissed(storage(undefined, { [ONBOARDING_GET_STARTED_DISMISSED_KEY]: "1" })),
    false,
  );

  dismissGetStarted(values);
  assert.equal(values.getItem(ONBOARDING_GET_STARTED_DISMISSED_KEY), "true");
  assert.equal(isGetStartedDismissed(values), true);

  resetGetStartedDismissed(values);
  assert.equal(values.getItem(ONBOARDING_GET_STARTED_DISMISSED_KEY), null);
  assert.equal(isGetStartedDismissed(values), false);
});

test("dismissing and resetting get started dispatches the change event when window is present", () => {
  const originalWindow = (globalThis as { window?: unknown }).window;
  const target = new EventTarget();
  let notifications = 0;
  target.addEventListener(ONBOARDING_GET_STARTED_CHANGE_EVENT, () => {
    notifications += 1;
  });
  (globalThis as { window?: unknown }).window = target;

  try {
    const values = storage();
    dismissGetStarted(values);
    assert.equal(notifications, 1);
    resetGetStartedDismissed(values);
    assert.equal(notifications, 2);
  } finally {
    if (originalWindow === undefined) {
      delete (globalThis as { window?: unknown }).window;
    } else {
      (globalThis as { window?: unknown }).window = originalWindow;
    }
  }
});

// Main-window entry. Kept deliberately small: it applies the cached theme and
// issues the single consolidated `app:bootstrap` read, then loads the app. The
// read resolves in the main process while the renderer parses and evaluates the
// app chunk, so first render has every initial workspace, chat, settings, and
// onboarding answer in one roundtrip.

import "../styles.css";
// Bot heads can also live inside this window (window-host.tsx); their styles load
// here so the component module stays importable by node tests.
import "../bot-bubbles/bot-bubbles.css";
import { invoke } from "../lib/ipc-bridge";
import { applyCachedAppearance } from "../lib/appearance-runtime";
import { installInputModality } from "../lib/input-modality";
import { watchDocumentVisibility } from "../lib/offscreen-pause";
import type { AppBootstrapPayload } from "../shared/app-bootstrap";
import { ONBOARDING_COMPLETE_STORAGE_KEY } from "../shared/onboarding";
import type { StartupReads } from "./app";

applyCachedAppearance();
installInputModality();
watchDocumentVisibility();

function safeLocalStorageGet(key: string): string | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage.getItem(key);
  } catch {
    return null;
  }
}

const startup: StartupReads = {
  bootstrap: invoke<AppBootstrapPayload>("app:bootstrap", {
    legacyOnboardingComplete: safeLocalStorageGet(ONBOARDING_COMPLETE_STORAGE_KEY) === "true",
    preferredWorkspaceId: safeLocalStorageGet("aiden-agent.workspaceId"),
  }),
};
// The app awaits the bootstrap payload and handles failures gracefully; never
// report it as unhandled if the app chunk itself fails to load.
startup.bootstrap?.catch(() => undefined);

void import("./app").then(
  ({ startApp }) => startApp(startup),
  (error: unknown) => {
    console.error("Aiden failed to load the app bundle", error);
  },
);

// Hot Module Replacement (HMR) support
if (import.meta.hot) {
  import.meta.hot.accept();
}

/** Electron-main binding of product analytics. */

import { readFileSync } from "node:fs";
import { release } from "node:os";
import { join } from "node:path";

import { app, ipcMain, logger } from "../../platform.js";
import { configStore } from "../config-store.js";
import { observeDiagnosticEvents } from "../diagnostic-journal.js";
import { SETTINGS_FILENAME } from "../portable-config-core.js";
import { ANALYTICS_BUILD_CONFIG } from "./analytics-build-config.js";
import type { PostHogTransport } from "./analytics-client.js";
import { parseAnalyticsState, type AnalyticsState } from "./analytics-consent.js";
import type { AnalyticsSuperProperties } from "./analytics-events.js";
import { setAnalyticsReporter } from "./analytics-report.js";
import {
  createAnalyticsService,
  createLoggingTransport,
  type AnalyticsService,
} from "./analytics-service.js";

// macOS reports its own major (26); elsewhere this is the kernel major, which
// docs/analytics.md says for Linux.
function osMajor(): number {
  const version = process.platform === "darwin" ? process.getSystemVersion() : release();
  const major = Number.parseInt(version, 10);
  return Number.isSafeInteger(major) && major >= 0 && major <= 999 ? major : 0;
}

function superProperties(): AnalyticsSuperProperties {
  return {
    app_version: app.getVersion(),
    platform:
      process.platform === "darwin" || process.platform === "linux" || process.platform === "win32"
        ? process.platform
        : "other",
    arch: process.arch === "arm64" || process.arch === "x64" ? process.arch : "other",
    os_major: osMajor(),
    surface: "desktop",
    channel: ANALYTICS_BUILD_CONFIG.channel,
  };
}

// Only a build with a project key can send. A development build can instead
// print would-be events to the dev log with AIDEN_ANALYTICS_DEBUG=1.
function transportFactory(): (() => Promise<PostHogTransport>) | undefined {
  const apiKey = ANALYTICS_BUILD_CONFIG.projectKey;
  if (apiKey) {
    return async () => {
      const { createPostHogTransport } = await import("./analytics-client.js");
      return createPostHogTransport({
        apiKey,
        onError: (error) =>
          logger.warn("analytics", "Usage data could not be sent.", {
            errorType: error instanceof Error ? error.name : typeof error,
          }),
      });
    };
  }
  if (!app.isPackaged && process.env.AIDEN_ANALYTICS_DEBUG === "1") {
    return async () => createLoggingTransport((line) => logger.info("analytics", line));
  }
  return undefined;
}

// A fatal crash cannot wait for the store, which is asynchronous. Anything
// unreadable means no consent, so nothing is captured.
function readStateSync(): AnalyticsState | undefined {
  try {
    const document = JSON.parse(
      readFileSync(join(app.getPath("userData"), SETTINGS_FILENAME), "utf8"),
    ) as { analytics?: unknown };
    return document.analytics === undefined ? undefined : parseAnalyticsState(document.analytics);
  } catch {
    return undefined;
  }
}

let service: AnalyticsService | undefined;

// Created on first use, after main has settled the userData path.
export function analyticsService(): AnalyticsService {
  if (service) return service;
  const created = createAnalyticsService({
    store: {
      read: () => configStore.getAnalyticsState(),
      update: (mutate, isCurrent) => configStore.updateAnalyticsState(mutate, isCurrent),
    },
    env: process.env,
    createTransport: transportFactory(),
    superProperties: superProperties(),
    appRoots: [app.getAppPath()],
    runDirectory: app.getPath("userData"),
    isBuiltinProvider: async (providerId) => {
      const { providerRegistry } = await import("../provider-registry.js");
      return providerRegistry.isBuiltinProvider(providerId);
    },
    readStateSync,
    onSendingChanged: (sending) => ipcMain.broadcast("analytics:sending-changed", { sending }),
    log: (message, error) =>
      logger.warn("analytics", message, {
        errorType: error instanceof Error ? error.name : typeof error,
      }),
  });
  service = created;
  // Shared services report through the seam, so they never import this file.
  setAnalyticsReporter(
    (event, props) => created.track(event, props),
    () => created.actionReporter(),
  );
  return created;
}

// Crashes and uncaught errors reach analytics through the diagnostics journal.
export function installAnalyticsCrashCapture(): void {
  const analytics = analyticsService();
  analytics.beginRun();
  observeDiagnosticEvents((event, detail) => analytics.handleDiagnosticEvent(event, detail));
}

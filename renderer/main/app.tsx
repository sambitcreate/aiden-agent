import React from "react";
import ReactDOM from "react-dom/client";
import { RouterProvider } from "@tanstack/react-router";
import { router, queryClient } from "./router";
import { QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "../components/ui-overlays";
import { Toaster, toast } from "../components/ui-toast";
import { seedInitialOnboardingNeeded } from "../components/onboarding-gate";
import { initLogging } from "../lib/ui-utils";
import { installRendererDiagnostics, reportRendererDiagnostic } from "../lib/dev-log";
import { markChatRecentlyPromoted, subscribeCodexProviderState } from "../lib/queries";
import { migrateGoogleProviderPreferences } from "../lib/google-provider-migration";
import { appApi, providersApi, unwrapChatReadResponse, type AppInfo } from "../lib/ipc";
import { shouldShowOnboarding } from "../lib/onboarding-state";
import { startProviderCatalogRevalidation } from "../lib/provider-catalog-revalidation";
import { appendReconciliationRequired } from "../lib/append-reconciliation";
import { seedChatActivitySnapshot } from "../lib/use-chat-activity";
import { seedBootstrapTheme } from "../lib/use-theme";
import type { AppBootstrapPayload } from "../shared/app-bootstrap";

const DesignAppProblemToasts = React.lazy(() =>
  import("../design/design-app-consent").then((m) => ({ default: m.DesignAppProblemToasts })),
);
import type { Provider } from "../lib/types";
import { queryKeys } from "../lib/queries";
import {
  AppCapabilitiesProvider,
  DISABLED_APP_CAPABILITIES,
  parseAppCapabilities,
} from "../lib/app-capabilities";
import { currentWindowChrome } from "../lib/window-chrome";

declare const __APP_DISPLAY_NAME__: string | undefined;

const WORKSPACE_STORAGE_KEY = "aiden-agent.workspaceId";

/** Startup reads the entry module issues before this module is evaluated. */
export interface StartupReads {
  bootstrap?: Promise<AppBootstrapPayload>;
  info?: Promise<AppInfo>;
  providers?: Promise<Provider[]>;
}

initLogging();
void installRendererDiagnostics();
migrateGoogleProviderPreferences(localStorage);

const unsubscribeCodexProviderState = subscribeCodexProviderState(queryClient);
if (import.meta.hot) import.meta.hot.dispose(unsubscribeCodexProviderState);

document.title = __APP_DISPLAY_NAME__ || document.title;
// "mac", "aiden" (Linux, Aiden-drawn controls) or "system" (desktop title bar).
document.documentElement.dataset.windowChrome = currentWindowChrome();

// Get the root element
const rootElement = document.getElementById("root");
if (!rootElement) {
  throw new Error("Root element not found");
}

function safeReadWorkspacePreference(): string | null {
  try {
    return localStorage.getItem(WORKSPACE_STORAGE_KEY);
  } catch {
    return null;
  }
}

function hydrateProvidersAndRevalidate(providers: Provider[]): void {
  const aliases = Object.fromEntries(
    providers.flatMap((provider) =>
      (provider.legacyIds ?? []).map((legacyId) => [legacyId, provider.id]),
    ),
  );
  migrateGoogleProviderPreferences(localStorage, aliases);
  queryClient.setQueryData(queryKeys.providers, providers);
  // First paint uses the durable cache. Then explicitly revalidate stale
  // provider catalogs once per renderer launch; this never contacts models.dev.
  void providersApi
    .refreshIfStale()
    .then((result) => {
      queryClient.setQueryData(queryKeys.providers, result.providers);
      if (result.errors.length > 0) {
        toast.warning(
          `${result.errors.length} provider catalog${result.errors.length === 1 ? "" : "s"} could not refresh; cached models were kept. Retry in Provider Settings.`,
        );
      }
    })
    .catch(() => undefined);
  // Then check hourly while the window stays open, quietly, so models
  // released while Aiden runs show up without a restart; main refreshes only
  // lists older than 4 hours.
  startProviderCatalogRevalidation({
    refresh: () => providersApi.refreshIfStale(),
    onProviders: (nextProviders) => queryClient.setQueryData(queryKeys.providers, nextProviders),
  });
}

export async function startApp(startup: StartupReads): Promise<void> {
  let appCapabilities = DISABLED_APP_CAPABILITIES;
  let hydratedFromBootstrap = false;

  const bootstrapPromise =
    startup.bootstrap ??
    (!startup.info && !startup.providers
      ? appApi.bootstrap({
          legacyOnboardingComplete: !shouldShowOnboarding(),
          preferredWorkspaceId: safeReadWorkspacePreference(),
        })
      : undefined);

  if (bootstrapPromise) {
    try {
      const bootstrap = await bootstrapPromise;
      hydratedFromBootstrap = true;
      appCapabilities = parseAppCapabilities(bootstrap.info.capabilities);
      hydrateProvidersAndRevalidate(bootstrap.providers);

      queryClient.setQueryData(queryKeys.settings, bootstrap.settings);
      queryClient.setQueryData(queryKeys.workspaces, bootstrap.workspaces);
      queryClient.setQueryData(queryKeys.chatsIn(undefined), bootstrap.regularChats);

      if (bootstrap.initialWorkspaceId) {
        const stored = safeReadWorkspacePreference();
        const storedValid =
          stored !== null && bootstrap.workspaces.some((workspace) => workspace.id === stored);
        if (!storedValid) {
          try {
            localStorage.setItem(WORKSPACE_STORAGE_KEY, bootstrap.initialWorkspaceId);
          } catch {
            // Ignore storage quota / security errors.
          }
        }
        queryClient.setQueryData(
          queryKeys.chatsIn(bootstrap.initialWorkspaceId),
          bootstrap.regularChats.filter(
            (chat) => chat.workspaceId === bootstrap.initialWorkspaceId,
          ),
        );
      }

      seedInitialOnboardingNeeded(bootstrap.onboardingNeeded);
      seedChatActivitySnapshot(bootstrap.activitySnapshot);
      seedBootstrapTheme({
        appearance: bootstrap.appearance,
        nativeTheme: bootstrap.nativeTheme,
      });

      if (
        !bootstrap.onboardingNeeded &&
        !appendReconciliationRequired() &&
        bootstrap.initialChat?.chat
      ) {
        const initialChat = unwrapChatReadResponse(
          bootstrap.initialChat,
          bootstrap.initialChat.chat.id,
        );
        if (initialChat) {
          queryClient.setQueryData(queryKeys.chat(initialChat.id), initialChat);
          markChatRecentlyPromoted(initialChat.id);
          if (router.history.location.pathname === "/") {
            // Replace history + preload before RouterProvider mounts; calling
            // router.navigate() pre-mount deadlocks waiting on Transitioner's
            // history subscription.
            const target = router.buildLocation({
              to: "/chat/$chatId",
              params: { chatId: initialChat.id },
            });
            router.history.replace(target.href);
            await router.load().catch(() => undefined);
          }
        }
      }
    } catch {
      // Fall back to individual IPCs below if bootstrap fails.
    }
  }

  if (!hydratedFromBootstrap) {
    try {
      const appInfo = await (startup.info ?? appApi.getInfo());
      appCapabilities = parseAppCapabilities(appInfo.capabilities);
    } catch {
      // Feature capabilities fail closed until main explicitly enables them.
    }

    // Resolve persisted custom aliases before any component reads provider/model
    // preferences. A failed IPC read is non-fatal; the narrow Pi-ID migration
    // above still protects older Gemini/Moonshot selections.
    try {
      const providers = await (startup.providers ?? providersApi.list());
      hydrateProvidersAndRevalidate(providers);
    } catch {
      // Provider Settings will surface an actionable main-process error after render.
    }
  }

  const root = ReactDOM.createRoot(rootElement!, {
    onUncaughtError: (error) => reportRendererDiagnostic("react-uncaught", error, "root"),
    onCaughtError: (error) => reportRendererDiagnostic("react-caught", error, "root"),
    onRecoverableError: (error) => reportRendererDiagnostic("react-recoverable", error, "root"),
  });
  const refreshAppCapabilities = async () => {
    const appInfo = await appApi.getInfo();
    return parseAppCapabilities(appInfo.capabilities);
  };
  root.render(
    <React.StrictMode>
      <QueryClientProvider client={queryClient}>
        <AppCapabilitiesProvider capabilities={appCapabilities} refresh={refreshAppCapabilities}>
          <TooltipProvider>
            <RouterProvider router={router} />
          </TooltipProvider>
        </AppCapabilitiesProvider>
        <Toaster />
        <React.Suspense fallback={null}>
          <DesignAppProblemToasts />
        </React.Suspense>
      </QueryClientProvider>
    </React.StrictMode>,
  );
}

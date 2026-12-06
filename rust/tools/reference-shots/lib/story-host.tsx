// Mounts one per-package reference story inside the app's own provider tree, so container
// components (sidebar, chat top bar, composer, chat pane, Settings pages, onboarding, providers)
// render headlessly with the data in the story's fixture:
//
//   story-host.html?shard=<shard>&story=<story>&path=<route>
//
// Component stories (`stories/<shard>/<story>.jsx`, which import real components from
// `renderer/` read-only) get what `renderer/main/app.tsx` and `RootView` put around every view:
// `QueryClientProvider` (the app's query defaults, no retries), `AppCapabilitiesProvider` (from
// `app:getInfo`), `TooltipProvider`, a TanStack memory router at `path` with the app's route
// shapes, and RootView's `WorkspaceProvider > WorkspaceTerminalProvider >
// SubagentModelCatalogProvider > EnvironmentPanelProvider > RoutedBotPanelProvider >
// CommandSystemProvider`, plus `useTheme` and the `Toaster`.
//
// A story that exports `app = true` (the desktop scenes and accessibility states) mounts the
// real app instead: `renderer/main/index.tsx` and its router, at `path`.
//
// The host records render failures in `window.__aidenStub.errors` (caught and uncaught React
// errors, router errors); `run.mjs` fails the capture on any of them.

import * as React from "react";
import { createRoot } from "react-dom/client";
import { QueryClientProvider } from "@tanstack/react-query";
import {
  Outlet,
  RouterProvider,
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
} from "@tanstack/react-router";
import "../../../../renderer/styles.css";

type StoryModule = { default?: React.ComponentType; app?: boolean };

type StubState = { errors: string[]; mounted?: boolean };

const stories = import.meta.glob<StoryModule>("../stories/*/*.jsx");

function stub(): StubState {
  const holder = window as unknown as { __aidenStub?: StubState };
  if (!holder.__aidenStub) holder.__aidenStub = { errors: [] };
  holder.__aidenStub.errors ??= [];
  return holder.__aidenStub;
}

function describe(error: unknown): string {
  if (error instanceof Error) return `${error.name}: ${error.message}\n${error.stack ?? ""}`.slice(0, 2000);
  return String(error).slice(0, 2000);
}

function recordError(kind: string, error: unknown): void {
  stub().errors.push(`${kind}: ${describe(error)}`);
}

async function mountApp(initialPath: string): Promise<void> {
  // The app router is a module singleton on a memory history: move it to the scene's route
  // before the entry module renders it, exactly as a restored window would open there.
  const { router } = await import("../../../../renderer/main/router");
  if (initialPath !== "/") router.history.push(initialPath);
  else router.history.replace(initialPath);
  window.addEventListener("error", (event) => recordError("window-error", event.error ?? event.message));
  window.addEventListener("unhandledrejection", (event) => recordError("unhandled-rejection", event.reason));
  // Any route error renders `ErrorBoundaryView`; record it as the failure it is.
  const routes = router.routesById as unknown as Record<string, { options: { errorComponent?: unknown } }>;
  const original = routes.__root__.options.errorComponent as React.ComponentType<{ error?: unknown; reset?: () => void }>;
  routes.__root__.options.errorComponent = function RecordedRouteError(props: { error?: unknown; reset?: () => void }) {
    React.useEffect(() => recordError("route-error", props.error), [props.error]);
    return React.createElement(original, props);
  };
  await import("../../../../renderer/main/index");
  const root = document.getElementById("root");
  await new Promise<void>((resolve) => {
    const check = () => {
      if ((root && root.childElementCount > 0) || stub().errors.length > 0) resolve();
      else requestAnimationFrame(check);
    };
    check();
  });
}

async function mountComponentStory(Story: React.ComponentType, initialPath: string): Promise<void> {
  const [
    { createAppQueryClient },
    { AppCapabilitiesProvider, parseAppCapabilities },
    { TooltipProvider, Toaster, ErrorBoundaryView },
    { WorkspaceProvider },
    { WorkspaceTerminalProvider },
    { SubagentModelCatalogProvider },
    { EnvironmentPanelProvider },
    { RoutedBotPanelProvider },
    { CommandSystemProvider },
    { NewChatActionsProvider },
    { useTheme },
    { applyCachedAppearance },
    { installInputModality },
    { parseSettingsSearch },
  ] = await Promise.all([
    import("../../../../renderer/lib/query-client"),
    import("../../../../renderer/lib/app-capabilities"),
    import("../../../../renderer/components/ui"),
    import("../../../../renderer/lib/workspace-context"),
    import("../../../../renderer/components/workspace-terminal-provider"),
    import("../../../../renderer/lib/subagent-model-name"),
    import("../../../../renderer/components/environment-panel"),
    import("../../../../renderer/main/bots/bot-panel-context"),
    import("../../../../renderer/lib/command-system"),
    import("../../../../renderer/lib/new-chat-actions"),
    import("../../../../renderer/lib/use-theme"),
    import("../../../../renderer/lib/appearance-runtime"),
    import("../../../../renderer/lib/input-modality"),
    import("../../../../renderer/lib/settings-section"),
  ]);
  // What `renderer/main/index.tsx` does before the app loads.
  applyCachedAppearance();
  installInputModality();

  const queryClient = createAppQueryClient();
  queryClient.setDefaultOptions({ queries: { ...queryClient.getDefaultOptions().queries, retry: false } });
  let info: { capabilities?: unknown } | null = null;
  try {
    info = (await window.aidenAPI.ipc.invoke("app:getInfo")) as { capabilities?: unknown };
  } catch (error) {
    recordError("app:getInfo", error);
  }
  const capabilities = parseAppCapabilities(info?.capabilities);

  const newChatActions = {
    openNewChatIn: async () => undefined,
    openFolderForNewChat: async () => undefined,
    cloneRepositoryForNewChat: async () => undefined,
  };

  function StoryRoot() {
    useTheme();
    return (
      <WorkspaceProvider>
        <WorkspaceTerminalProvider>
          <SubagentModelCatalogProvider>
            <EnvironmentPanelProvider>
              <RoutedBotPanelProvider>
                <CommandSystemProvider>
                  <NewChatActionsProvider value={newChatActions}>
                    <Story />
                    <Outlet />
                  </NewChatActionsProvider>
                </CommandSystemProvider>
              </RoutedBotPanelProvider>
            </EnvironmentPanelProvider>
          </SubagentModelCatalogProvider>
        </WorkspaceTerminalProvider>
      </WorkspaceProvider>
    );
  }

  // The app's route shapes (renderer/main/router.tsx), so `useParams`/`useSearch` and links
  // resolve as they do in the app; the routes themselves render nothing but the story.
  const rootRoute = createRootRoute({
    component: StoryRoot,
    errorComponent: function RecordedRouteError(props: { error?: unknown; reset?: () => void }) {
      React.useEffect(() => recordError("route-error", props.error), [props.error]);
      return <ErrorBoundaryView {...props} />;
    },
  });
  const chatLayoutRoute = createRoute({ getParentRoute: () => rootRoute, id: "chatLayout" });
  const routeTree = rootRoute.addChildren([
    chatLayoutRoute.addChildren([
      createRoute({ getParentRoute: () => chatLayoutRoute, path: "/" }),
      createRoute({ getParentRoute: () => chatLayoutRoute, path: "/chat/$chatId" }),
    ]),
    createRoute({ getParentRoute: () => rootRoute, path: "/settings", validateSearch: parseSettingsSearch }),
  ]);
  const router = createRouter({
    routeTree,
    history: createMemoryHistory({ initialEntries: [initialPath] }),
    context: { queryClient },
  });

  const element = document.getElementById("root");
  if (!element) throw new Error("no #root");
  createRoot(element, {
    onUncaughtError: (error) => recordError("react-uncaught", error),
    onCaughtError: (error) => recordError("react-caught", error),
  }).render(
    <QueryClientProvider client={queryClient}>
      <AppCapabilitiesProvider capabilities={capabilities}>
        <TooltipProvider>
          <RouterProvider router={router} />
        </TooltipProvider>
      </AppCapabilitiesProvider>
      <Toaster />
    </QueryClientProvider>,
  );
}

export async function mountStory(shard: string, story: string, initialPath = "/"): Promise<void> {
  const load = stories[`../stories/${shard}/${story}.jsx`];
  if (!load) throw new Error(`no story ${shard}/${story}`);
  const module = await load();
  if (module.app) return mountApp(initialPath);
  if (!module.default) throw new Error(`story ${shard}/${story} exports no component`);
  return mountComponentStory(module.default, initialPath);
}

const params = new URLSearchParams(window.location.search);
const shard = params.get("shard");
const story = params.get("story");
if (shard && story) {
  mountStory(shard, story, params.get("path") ?? "/").then(
    () => {
      stub().mounted = true;
      document.documentElement.dataset.storyMounted = "true";
    },
    (error: unknown) => recordError("mount", error),
  );
}

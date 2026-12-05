// Mounts a per-package reference story (`stories/<shard>/<story>.jsx`, which imports real
// components from `renderer/` read-only) inside the providers container components expect: a
// `QueryClient` that never refetches and a memory router at the story's path. The design shard
// needs neither: it captures `component-sink.html` directly.

import * as React from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { RouterProvider, createMemoryHistory, createRootRoute, createRouter } from "@tanstack/react-router";
import "../../../../renderer/styles.css";

type StoryModule = { default: React.ComponentType };

const stories = import.meta.glob<StoryModule>("../stories/*/*.jsx");

export async function mountStory(shard: string, story: string, initialPath = "/"): Promise<void> {
  const load = stories[`../stories/${shard}/${story}.jsx`];
  if (!load) throw new Error(`no story ${shard}/${story}`);
  const { default: Story } = await load();
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity, refetchOnWindowFocus: false } } });
  const rootRoute = createRootRoute({ component: () => <Story /> });
  const router = createRouter({ routeTree: rootRoute, history: createMemoryHistory({ initialEntries: [initialPath] }) });
  const element = document.getElementById("root");
  if (!element) throw new Error("no #root");
  createRoot(element).render(
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
}

const params = new URLSearchParams(window.location.search);
const shard = params.get("shard");
const story = params.get("story");
if (shard && story) {
  void mountStory(shard, story, params.get("path") ?? "/").then(() => {
    document.documentElement.dataset.storyMounted = "true";
  });
}

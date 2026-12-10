import {
  Navigate,
  createMemoryHistory,
  createRootRouteWithContext,
  createRoute,
  lazyRouteComponent,
} from "@tanstack/react-router";
import * as React from "react";
import { preloadBotSidebar } from "../components/chat-sidebar";
import { RootView } from "./root-view";
import { ChatLayout, ChatIndex } from "./chat-layout";
import { ChatPane } from "./chat-pane";
import type { QueryClient } from "@tanstack/react-query";
import { createAppQueryClient } from "../lib/query-client";
import { EmptyState, ErrorBoundaryView } from "../components/ui-core";
import { parseRemoteNewChatSearch } from "../lib/hosts/remote-new-chat-search";
import { parseSettingsSearch } from "../lib/settings-section";
import { useAppCapabilities } from "../lib/app-capabilities";
import { parseBotPageSearch } from "./bots/bot-page-search";
import { parseImagesHomeSearch } from "./images-home-search";
import { redirectRetiredRoute, StudioCapabilityRoute } from "./studio-capability-route";
import { createAppRouter } from "../lib/app-router";
import { reopenClosedChatDraft } from "../lib/chat-draft";

// Chat is the startup surface, so only its shell and pane are in the entry
// chunk. Every other route loads its own chunk; the router awaits the chunk
// before committing the navigation, so the previous view stays on screen
// instead of flashing a placeholder.
const SettingsView = lazyRouteComponent(() => import("./settings-view"), "SettingsView");
const ProfileView = lazyRouteComponent(() => import("./profile-view"), "ProfileView");
const ScheduledTasksView = lazyRouteComponent(
  () => import("../components/scheduled-tasks-view"),
  "ScheduledTasksView",
);
const BotsView = lazyRouteComponent(() => import("./bots-view"), "BotsView");
const BotChatRouteView = lazyRouteComponent(() => import("./bot-chat-route"), "BotChatRoute");
const ImagesView = lazyRouteComponent(() => import("../images/images-route"), "ImagesRoute");
const RemoteChatView = lazyRouteComponent(() => import("./remote-chat-view"), "RemoteChatView");
const RemoteNewChatView = lazyRouteComponent(
  () => import("./remote-new-chat-view"),
  "RemoteNewChatView",
);
const RemoteBotChatView = lazyRouteComponent(
  () => import("./remote-bot-chat-view"),
  "RemoteBotChatView",
);

/** Let the router preload the lazy view a wrapper route component renders. */
function preloadsWith<P>(
  component: (props: P) => React.ReactNode,
  ...lazy: Array<{ preload?: () => Promise<void> }>
) {
  return Object.assign(component, {
    preload: () => Promise.all(lazy.map((view) => view.preload?.())).then(() => undefined),
  });
}

function BotsCapabilityRoute({ children }: React.PropsWithChildren) {
  const capabilities = useAppCapabilities();
  return capabilities.bots ? children : <Navigate to="/" replace />;
}

const BotsRoute = preloadsWith(
  function BotsRoute() {
    return (
      <BotsCapabilityRoute>
        <BotsView />
      </BotsCapabilityRoute>
    );
  },
  BotsView,
  { preload: preloadBotSidebar },
);

const rootRoute = createRootRouteWithContext<{
  queryClient: QueryClient;
}>()({
  component: RootView,
  errorComponent: ErrorBoundaryView,
  notFoundComponent: () => {
    return (
      <div className="flex flex-col items-center justify-center h-screen">
        <div className="drag-region fixed top-0 left-0 right-0 h-13" />
        <EmptyState title="Route not found" />
      </div>
    );
  },
});

// Persistent chat shell (sidebar + content) hosting the index redirect and chats.
const chatLayoutRoute = createRoute({
  getParentRoute: () => rootRoute,
  id: "chatLayout",
  component: ChatLayout,
});

const indexRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/",
  component: ChatIndex,
  staticData: { title: "Aiden Agent" },
});

const chatRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/chat/$chatId",
  // No `key={chatId}`: ChatPane resets its own per-chat state (see the chatId
  // layout effects there), so remounting only throws away the measured chrome
  // and scroll position, which reads as a blank-then-snap on every switch.
  // Going Back to a new agent that was left empty opens it blank again.
  beforeLoad: ({ params }) => {
    reopenClosedChatDraft(params.chatId);
  },
  component: function ChatRoute() {
    const { chatId } = chatRoute.useParams();
    return <ChatPane chatId={chatId} />;
  },
  staticData: { title: "Chat" },
});

const profileRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/profile",
  component: ProfileView,
  staticData: { title: "Profile" },
});

const scheduledRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/scheduled",
  // `?task=<id>` opens that task's details (the composer's task chip links here).
  validateSearch: (search: Record<string, unknown>): { task?: string } =>
    typeof search.task === "string" && search.task ? { task: search.task.slice(0, 200) } : {},
  component: ScheduledTasksView,
  staticData: { title: "Scheduled tasks" },
});

const botsRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/bots",
  component: BotsRoute,
  staticData: { title: "Bots" },
});

const botRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/bots/$botId",
  validateSearch: parseBotPageSearch,
  component: BotsRoute,
  staticData: { title: "Bot" },
});

const botChatRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/bots/$botId/chat",
  component: preloadsWith(
    function BotChatRoute() {
      const { botId } = botChatRoute.useParams();
      return (
        <BotsCapabilityRoute>
          <BotChatRouteView botId={botId} />
        </BotsCapabilityRoute>
      );
    },
    BotChatRouteView,
    { preload: preloadBotSidebar },
  ),
  staticData: { title: "Bot conversation" },
});

// A chat that lives on a paired host. The placeholder pane is replaced by the
// remote chat pane; the route shape is the contract the sidebar links to.
const hostChatRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/host/$hostId/chat/$chatId",
  component: preloadsWith(function HostChatRoute() {
    const { hostId, chatId } = hostChatRoute.useParams();
    return <RemoteChatView key={`${hostId}/${chatId}`} hostId={hostId} chatId={chatId} />;
  }, RemoteChatView),
  staticData: { title: "Remote chat" },
});

// A Bot that lives on a paired host: its one durable conversation, run there.
const hostBotChatRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/host/$hostId/bots/$botId/chat",
  component: preloadsWith(function HostBotChatRoute() {
    const { hostId, botId } = hostBotChatRoute.useParams();
    return <RemoteBotChatView key={`${hostId}/${botId}`} hostId={hostId} botId={botId} />;
  }, RemoteBotChatView),
  staticData: { title: "Remote Bot conversation" },
});

// A new chat that runs on a paired host, in one of that host's projects.
const hostNewChatRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/host/$hostId/new",
  validateSearch: parseRemoteNewChatSearch,
  component: preloadsWith(function HostNewChatRoute() {
    const { hostId } = hostNewChatRoute.useParams();
    const { workspaceId } = hostNewChatRoute.useSearch();
    return (
      <RemoteNewChatView
        key={`${hostId}/${workspaceId ?? ""}`}
        hostId={hostId}
        {...(workspaceId ? { workspaceId } : {})}
      />
    );
  }, RemoteNewChatView),
  staticData: { title: "New remote chat" },
});

// Design Studio was removed. A stale `/design` link or restored window goes home.
const retiredDesignRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/design",
  beforeLoad: redirectRetiredRoute,
});

const retiredDesignProjectRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/design/$projectId",
  beforeLoad: redirectRetiredRoute,
});

// Studio surfaces keep the chat shell's sidebar. ChatLayout suppresses the
// Environment workbench and terminal on these paths (isStudioPath).
const imagesRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/images",
  validateSearch: parseImagesHomeSearch,
  component: preloadsWith(function CreateImagesRoute() {
    const { view } = imagesRoute.useSearch();
    return (
      <StudioCapabilityRoute feature="createImages">
        <ImagesView view={view ?? "workflows"} />
      </StudioCapabilityRoute>
    );
  }, ImagesView),
  staticData: { title: "Images" },
});

const imagesWorkflowRoute = createRoute({
  getParentRoute: () => chatLayoutRoute,
  path: "/images/$workflowId",
  component: preloadsWith(function CreateImagesWorkflowRoute() {
    const { workflowId } = imagesWorkflowRoute.useParams();
    return (
      <StudioCapabilityRoute feature="createImages">
        <ImagesView workflowId={workflowId} />
      </StudioCapabilityRoute>
    );
  }, ImagesView),
  staticData: { title: "Image workflow" },
});

// Full-screen settings (outside the chat shell).
const settingsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/settings",
  validateSearch: parseSettingsSearch,
  component: preloadsWith(function SettingsRoute() {
    const { section } = settingsRoute.useSearch();
    return <SettingsView initialSection={section} />;
  }, SettingsView),
  staticData: { title: "Settings" },
});

const routeTree = rootRoute.addChildren([
  chatLayoutRoute.addChildren([
    indexRoute,
    chatRoute,
    profileRoute,
    scheduledRoute,
    botsRoute,
    botRoute,
    botChatRoute,
    hostChatRoute,
    hostBotChatRoute,
    hostNewChatRoute,
    retiredDesignRoute,
    retiredDesignProjectRoute,
    imagesRoute,
    imagesWorkflowRoute,
  ]),
  settingsRoute,
]);

const queryClient = createAppQueryClient();

// Back/Forward (sidebar history buttons, Settings' Back to app) run leave
// guards too, and an ask for the Bot list rides on the entries it commits.
const router = createAppRouter({
  routeTree,
  history: createMemoryHistory(),
  defaultPreloadStaleTime: 0,
  scrollRestoration: true,
  context: {
    queryClient,
  },
});

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
  interface StaticDataRouteOption {
    title?: string;
    component?: unknown;
  }
}

export { router, queryClient };

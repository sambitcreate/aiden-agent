// In-app full-screen settings: left nav + section content, with "Back to app" (or the
// workspace return bridge's "Back to <workspace>").

import { HistoryNavButtons } from "../components/history-nav";
import "./settings/settings.css";
import * as React from "react";
import { useLocation, useNavigate, useRouter, useRouterState } from "@tanstack/react-router";
import { AlertDialog, ScrollArea, SplitView } from "../components/ui";
import { ProvidersSettings } from "../components/settings/providers-settings";
import { AppearanceSettings } from "../components/settings/appearance-settings";
import { NotificationsSettingsPage } from "../components/settings/notifications-settings";
import { SkillsSettings } from "../components/settings/skills-settings";
import { McpSettings } from "../components/settings/mcp-settings";
import { WebSearchSettings } from "../components/settings/web-search-settings";
import { ImageGenerationSettings } from "../components/settings/image-generation-settings";
import { VoiceSettings } from "../components/settings/voice-settings";
import { TtsSettings } from "../components/settings/tts-settings";
import { ShortcutSettings } from "../components/settings/shortcut-settings";
import { ComputerUseSettings } from "../components/settings/computer-use-settings";
import { BotComputersSettings } from "../components/settings/bot-computers-settings";
import { BotsGeneralSettings } from "../components/settings/bot-bubbles-settings";
import { AgentSliderSettings } from "../components/settings/agent-slider-settings";
import { AboutSettings } from "../components/settings/about-settings";
import { ScheduledTasksSettings } from "../components/settings/scheduled-tasks-settings";
import { AidenLiveSettings } from "../components/settings/gemini-live-settings";
import { RemoteAccessSettings } from "../components/settings/remote-access-settings";
import { PeerHostsSettingsPage } from "../components/settings/peer-hosts-settings";
import { AidenMcpSettings } from "../components/settings/aiden-mcp-settings";
import { AppControlSettings } from "../components/settings/app-control-settings";
import { SimulatorSettingsPage } from "../components/settings/device-workspace-settings";
import {
  ApprovalLockedCallout,
  ApprovalRulesSettings,
} from "../components/settings/approval-rules-settings";
import { ApprovalModeSettings } from "../components/settings/approval-mode-settings";
import {
  clearWorkspaceSettingsReturnContext,
  consumeWorkspaceSettingsReturnContext,
  getWorkspaceSettingsReturnContext,
  openWorkspaceSettings,
  subscribeWorkspaceSettingsReturnContext,
} from "../lib/workspace-settings-dialog-state";

/** Settings → Approvals: the mode first, then the rules page, then Advanced, then the locked note. */
function ApprovalsSettings() {
  return (
    <>
      <ApprovalModeSettings>
        <ApprovalRulesSettings showLockedNote={false} />
      </ApprovalModeSettings>
      <ApprovalLockedCallout />
    </>
  );
}
import { LimitsSettings } from "../components/settings/limits-settings";
import { HooksSettings } from "../components/settings/hooks-settings";
import { SubagentAgentsSettings } from "../components/settings/subagent-agents-settings";
import { SubagentModelsSettings } from "../components/settings/subagent-models-settings";
import { SubagentWatchdogSettings } from "../components/settings/subagent-watchdog-settings";
import {
  availableSettingsPages,
  isSettingsAnchor,
  matchingSettingsSections,
  pageFor,
  resolveSettingsSection,
  settingsTabFor,
  type SettingsSection,
  settingsLocation,
} from "../lib/settings-section";
import { useAppCapabilities } from "../lib/app-capabilities";
import { localComputerNoun } from "../shared/computer-noun";
import { settingsDescriptions } from "../shared/settings-descriptions";
import {
  SettingsAnchorContext,
  SettingsDirtyContext,
  SettingsOpenContext,
  SettingsPage,
  SettingsPageTabs,
  type SettingsDirtyRegistry,
} from "../components/settings/settings-page";
import { SettingsSidebar } from "../components/settings/settings-sidebar";
import { MemorySettings } from "../components/settings/memory-settings";
import { LiveGuard } from "../components/live-guard";
import { StorageSettingsPage } from "../components/settings/storage-settings";

const CONTENT: Record<SettingsSection, React.ComponentType> = {
  providers: ProvidersSettings,
  agentSlider: AgentSliderSettings,
  limits: LimitsSettings,
  subagentModels: SubagentModelsSettings,
  subagents: SubagentAgentsSettings,
  subagentWatchdog: SubagentWatchdogSettings,
  skills: SkillsSettings,
  remoteAccess: RemoteAccessSettings,
  peerHosts: PeerHostsSettingsPage,
  otherApps: AidenMcpSettings,
  mcp: McpSettings,
  hooks: HooksSettings,
  websearch: WebSearchSettings,
  imageGeneration: ImageGenerationSettings,
  approvals: ApprovalsSettings,
  appControls: AppControlSettings,
  computerUse: ComputerUseSettings,
  bots: BotsGeneralSettings,
  botComputers: BotComputersSettings,
  botBubbles: BotsGeneralSettings,
  simulator: SimulatorSettingsPage,
  memory: MemorySettings,
  scheduledTasks: ScheduledTasksSettings,
  geminiLive: AidenLiveSettings,
  voice: VoiceSettings,
  tts: TtsSettings,
  links: AppearanceSettings,
  shortcut: ShortcutSettings,
  appearance: AppearanceSettings,
  notifications: NotificationsSettingsPage,
  storage: StorageSettingsPage,
  experiments: AppearanceSettings,
  about: AboutSettings,
};

// Pages that grant access, pair devices, set approvals or spending, run
// commands (MCP servers), work in the background, choose where chats, search
// queries, prompts, recordings or keys are sent (endpoints, providers, voice
// and speech providers and routing), download models, fetch catalogs over the
// network or install updates are the user's alone: Aiden
// Live can read them but never use them (portaled menus and dialogs too).
const LIVE_USER_ONLY_SECTIONS = new Set<SettingsSection>([
  "providers",
  "agentSlider",
  "websearch",
  "imageGeneration",
  "about",
  "voice",
  "tts",
  "geminiLive",
  "computerUse",
  "approvals",
  "appControls",
  "remoteAccess",
  "peerHosts",
  "otherApps",
  "bots",
  "botBubbles",
  "botComputers",
  "simulator",
  "mcp",
  "scheduledTasks",
  "limits",
  "subagentModels",
  "subagents",
  "subagentWatchdog",
  "hooks",
  "notifications",
  "storage",
]);

// Live may flip switches only where they change how Aiden looks; every other
// switch or checkbox is the user's (main's guard rule treats them as "you").
const LIVE_SAFE_TOGGLE_SECTIONS = new Set<SettingsSection>(["appearance", "links", "experiments"]);

function SettingsLiveGuard({
  section,
  children,
}: {
  section: SettingsSection;
  children: React.ReactNode;
}) {
  if (LIVE_USER_ONLY_SECTIONS.has(section)) return <LiveGuard guard="you">{children}</LiveGuard>;
  if (LIVE_SAFE_TOGGLE_SECTIONS.has(section)) {
    return (
      <div className="contents" data-live-safe="">
        {children}
      </div>
    );
  }
  return <>{children}</>;
}

export function SettingsView({ initialSection }: { initialSection?: SettingsSection }) {
  const router = useRouter();
  const navigate = useNavigate();
  const [search, setSearch] = React.useState("");
  const capabilities = useAppCapabilities();
  const descriptions = React.useMemo(
    () => settingsDescriptions(localComputerNoun(capabilities.platform)),
    [capabilities.platform],
  );
  const query = search.trim().toLocaleLowerCase();
  const workspaceReturn = React.useSyncExternalStore(
    subscribeWorkspaceSettingsReturnContext,
    getWorkspaceSettingsReturnContext,
    () => null,
  );
  const backLabel = workspaceReturn
    ? `Back to ${workspaceReturn.workspaceName || "workspace"}`
    : "Back to app";
  // The return context belongs to one Settings visit. Any route change while
  // Settings is open (a palette jump, a sidebar page) or leaving it (Go back,
  // back navigation, a link out) clears it, so a later visit never offers a
  // stale "Back to <workspace>" that would force-open that workspace's dialog.
  // The first render is the visit itself, so only later location changes clear.
  const routeKey = useRouterState({
    select: (state) => `${state.location.pathname}${state.location.searchStr}`,
  });
  const routeKeyRef = React.useRef(routeKey);
  React.useEffect(() => {
    if (routeKeyRef.current === routeKey) return;
    routeKeyRef.current = routeKey;
    clearWorkspaceSettingsReturnContext();
  }, [routeKey]);
  React.useEffect(
    () => () => {
      // Skip transient unmount/remount on the same Settings visit; only leaving
      // the /settings route drops the context.
      if (router.state.location.pathname !== "/settings") clearWorkspaceSettingsReturnContext();
    },
    [router],
  );

  // The location changes a moment before the page's search does, so for one render the page
  // still shows the last section under the next location. A request counts only for the
  // section it was made for; otherwise leaving the Links spot for Appearance asks for the
  // Links row again on the way out, and that smooth scroll outlives the reset to the top.
  const anchorRequest = useLocation({
    select: (location) =>
      location.search.section === initialSection ? (location.state.aidenSettingsAnchor ?? 0) : null,
  });
  const openRequest = useLocation({
    select: (location) =>
      location.search.section === initialSection ? (location.state.aidenSettingsOpen ?? 0) : 0,
  });
  const section = resolveSettingsSection(initialSection, capabilities);
  const anchor = React.useMemo(
    () =>
      isSettingsAnchor(section) && anchorRequest !== null
        ? { section, request: anchorRequest }
        : null,
    [section, anchorRequest],
  );
  const pages = availableSettingsPages(capabilities);
  const activePage = pages.find((page) => page.id === pageFor(section).id)!;
  // An anchor (links on Appearance, bot bubbles on Bots) belongs to its page's
  // selected tab, so the page heading keeps that tab's copy while the anchor's own
  // description still feeds sidebar search below.
  const activeTab = settingsTabFor(activePage, section);
  const rows = pages.flatMap((page) => {
    const targets = matchingSettingsSections(page, query, (item) => descriptions[item]);
    return targets.length > 0 ? [{ page, target: targets[0]!, targets }] : [];
  });
  const dirtyFormsRef = React.useRef(new Set<string>());
  const dirtyRegistry = React.useMemo<SettingsDirtyRegistry>(
    () => ({
      setDirty: (id, isDirty) => {
        if (isDirty) dirtyFormsRef.current.add(id);
        else dirtyFormsRef.current.delete(id);
      },
    }),
    [],
  );
  const [pendingNavigation, setPendingNavigation] = React.useState<(() => void) | null>(null);
  const guardNavigation = (action: () => void) => {
    if (dirtyFormsRef.current.size > 0) {
      setPendingNavigation(() => action);
      return;
    }
    action();
  };
  const open = (next: SettingsSection) => {
    const run = () => void navigate({ ...settingsLocation(next), replace: true });
    if (next === section) {
      run();
      return;
    }
    guardNavigation(run);
  };
  const handleBack = () => {
    guardNavigation(() => {
      const returnContext = consumeWorkspaceSettingsReturnContext();
      router.history.back();
      if (returnContext) {
        openWorkspaceSettings(returnContext.workspaceId, returnContext.tab);
      }
    });
  };
  const ActiveSection = CONTENT[section];
  // Each section is its own scrollport for the router's scroll restoration, so a page, a tab
  // or an anchor opens without the last one's offset: the router copies a saved offset only
  // to the same ID. An anchor (Links on Appearance, Bot bubbles on Bots) gets its own
  // ID too, so going from it to its page starts at the top; the anchor's own scroll request
  // then moves it to its spot.
  const scrollId = `settings-${section}`;
  const contentRef = React.useRef<HTMLDivElement>(null);
  const headingRef = React.useRef<HTMLHeadingElement>(null);
  const compactFocusFramesRef = React.useRef<[number, number] | null>(null);
  React.useEffect(
    () => () => {
      if (compactFocusFramesRef.current) {
        cancelAnimationFrame(compactFocusFramesRef.current[0]);
        cancelAnimationFrame(compactFocusFramesRef.current[1]);
      }
    },
    [],
  );
  const focusHeadingAfterCompactClose = React.useCallback(() => {
    if (compactFocusFramesRef.current) {
      cancelAnimationFrame(compactFocusFramesRef.current[0]);
      cancelAnimationFrame(compactFocusFramesRef.current[1]);
    }
    // Wait two frames so SplitView's compact-close cleanup finishes removing
    // `inert` from `<main>` and its single-frame focus return doesn't win.
    const outer = requestAnimationFrame(() => {
      const inner = requestAnimationFrame(() => {
        compactFocusFramesRef.current = null;
        headingRef.current?.focus({ preventScroll: true });
      });
      compactFocusFramesRef.current = [outer, inner];
    });
    compactFocusFramesRef.current = [outer, 0];
  }, []);
  // The scrollport stays mounted across tabs (so focus stays on the tab you chose), so the
  // new tab starts at the top here. This runs before the router's own restore, which then
  // puts Back and Forward back on the entry's own offset.
  React.useLayoutEffect(() => {
    const viewport = contentRef.current?.closest<HTMLElement>("[data-scroll-restoration-id]");
    if (viewport) viewport.scrollTop = 0;
  }, [scrollId]);

  return (
    <>
      <SplitView
        storageKey="aiden-agent"
        sidebarSize={{ default: 272, min: 236, max: 340 }}
        sidebar={
          <SettingsSidebar
            search={search}
            onSearchChange={setSearch}
            rows={rows}
            activePageId={activePage.id}
            activeSection={section}
            onSelect={open}
            onCompactSelect={focusHeadingAfterCompactClose}
            backLabel={backLabel}
            backTitle={workspaceReturn ? backLabel : undefined}
            onBack={handleBack}
            actions={
              <SplitView.SidebarToggle>
                <HistoryNavButtons />
              </SplitView.SidebarToggle>
            }
          />
        }
      >
        <ScrollArea className="h-full" title="Settings" scrollRestorationId={scrollId}>
          <div ref={contentRef} className="settings-responsive mx-auto w-full max-w-5xl px-5 py-6">
            <SettingsDirtyContext.Provider value={dirtyRegistry}>
              <SettingsOpenContext.Provider value={openRequest}>
                <SettingsPage
                  title={activePage.title}
                  description={descriptions[activeTab]}
                  headingRef={headingRef}
                  section={section}
                >
                  <SettingsPageTabs page={activePage} section={section} onSelect={open}>
                    <SettingsAnchorContext.Provider value={anchor}>
                      <SettingsLiveGuard section={section}>
                        <ActiveSection />
                      </SettingsLiveGuard>
                    </SettingsAnchorContext.Provider>
                  </SettingsPageTabs>
                </SettingsPage>
              </SettingsOpenContext.Provider>
            </SettingsDirtyContext.Provider>
          </div>
        </ScrollArea>
      </SplitView>
      <AlertDialog
        open={pendingNavigation !== null}
        onOpenChange={(nextOpen) => {
          if (!nextOpen) setPendingNavigation(null);
        }}
        title="Discard unsaved changes?"
        description="You have unsaved changes on this page. Leaving now will discard them."
        cancelLabel="Keep editing"
        confirmLabel="Discard changes"
        confirmVariant="destructive"
        onConfirm={() => {
          const action = pendingNavigation;
          dirtyFormsRef.current.clear();
          setPendingNavigation(null);
          action?.();
        }}
      />
    </>
  );
}

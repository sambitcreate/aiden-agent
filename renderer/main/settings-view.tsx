// In-app full-screen settings: left nav + section content, with "Back to app" (or the
// workspace return bridge's "Back to <workspace>").

import { HistoryNavButtons } from "../components/history-nav";
import "./settings/settings.css";
import * as React from "react";
import { useLocation, useNavigate, useRouter, useRouterState } from "@tanstack/react-router";
import { Button, ScrollArea, Sidebar, SplitView } from "../components/ui";
import { ListSearchField } from "../components/list-search-field";
import {
  ChevronLeft,
  Server,
  Palette,
  Plug,
  Wand2,
  Globe,
  Image as ImageIcon,
  Mic,
  Keyboard,
  ListFilter,
  Monitor,
  SlidersHorizontal,
  Info,
  Clock3,
  Smartphone,
  TabletSmartphone,
  Hourglass,
  Bot,
  HardDrive,
  MessageCircle,
  Webhook,
  Users,
} from "lucide-react";
import { ProvidersSettings } from "../components/settings/providers-settings";
import { AppearanceSettings } from "../components/settings/appearance-settings";
import { SkillsSettings } from "../components/settings/skills-settings";
import { McpSettings } from "../components/settings/mcp-settings";
import { WebSearchSettings } from "../components/settings/web-search-settings";
import { ImageGenerationSettings } from "../components/settings/image-generation-settings";
import { VoiceSettings } from "../components/settings/voice-settings";
import { TtsSettings } from "../components/settings/tts-settings";
import { ShortcutSettings } from "../components/settings/shortcut-settings";
import { ComputerUseSettings } from "../components/settings/computer-use-settings";
import { BotComputersSettings } from "../components/settings/bot-computers-settings";
import { BotBubblesSettings } from "../components/settings/bot-bubbles-settings";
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
import { isEscapeKey } from "../lib/dismiss-key";
import {
  clearWorkspaceSettingsReturnContext,
  consumeWorkspaceSettingsReturnContext,
  getWorkspaceSettingsReturnContext,
  openWorkspaceSettings,
  subscribeWorkspaceSettingsReturnContext,
} from "../lib/workspace-settings-dialog-state";

/** Settings → Approvals: the mode first, then the rules page, then Advanced (which holds Bot messaging), then the locked note. */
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
  firstMatchingSettingsSection,
  isSettingsAnchor,
  pageFor,
  resolveSettingsSection,
  SETTINGS_GROUPS,
  type SettingsPageId,
  type SettingsSection,
  settingsLocation,
} from "../lib/settings-section";
import { useAppCapabilities } from "../lib/app-capabilities";
import { localComputerNoun, type LocalComputerNoun } from "../shared/computer-noun";
import { MemoryCardIcon } from "../components/memory-card-icon";
import {
  SettingsAnchorContext,
  SettingsOpenContext,
  SettingsPage,
  SettingsPageTabs,
} from "../components/settings/settings-page";
import { MemorySettings } from "../components/settings/memory-settings";
import { LiveGuard } from "../components/live-guard";
import { StorageSettingsPage } from "../components/settings/storage-settings";

const NAV_ICONS: Record<SettingsPageId, React.ReactNode> = {
  providers: <Server className="size-5" />,
  agentSlider: <SlidersHorizontal className="size-5" />,
  limits: <Hourglass className="size-5" />,
  subagents: <Users className="size-5" />,
  skills: <Wand2 className="size-5" />,
  mcp: <Plug className="size-5" />,
  hooks: <Webhook className="size-5" />,
  websearch: <Globe className="size-5" />,
  imageGeneration: <ImageIcon className="size-5" />,
  memory: <MemoryCardIcon className="size-5" />,
  approvals: <Bot className="size-5" />,
  scheduledTasks: <Clock3 className="size-5" />,
  computers: <Monitor className="size-5" />,
  botBubbles: <MessageCircle className="size-5" />,
  simulator: <TabletSmartphone className="size-5" />,
  voiceSpeech: <Mic className="size-5" />,
  connections: <Smartphone className="size-5" />,
  appearance: <Palette className="size-5" />,
  shortcut: <Keyboard className="size-5" />,
  storage: <HardDrive className="size-5" />,
  about: <Info className="size-5" />,
};

/** These pages draw their own heading. */
const OWN_HEADING = new Set<SettingsPageId>([
  "providers",
  "skills",
  "mcp",
  "hooks",
  "appearance",
  "websearch",
  "shortcut",
]);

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
  bots: ApprovalsSettings,
  botComputers: BotComputersSettings,
  botBubbles: BotBubblesSettings,
  simulator: SimulatorSettingsPage,
  memory: MemorySettings,
  scheduledTasks: ScheduledTasksSettings,
  geminiLive: AidenLiveSettings,
  voice: VoiceSettings,
  tts: TtsSettings,
  links: AppearanceSettings,
  shortcut: ShortcutSettings,
  appearance: AppearanceSettings,
  storage: StorageSettingsPage,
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
  "botComputers",
  "simulator",
  "mcp",
  "scheduledTasks",
  "limits",
  "subagentModels",
  "subagents",
  "subagentWatchdog",
  "hooks",
  "storage",
]);

// Live may flip switches only where they change how Aiden looks; every other
// switch or checkbox is the user's (main's guard rule treats them as "you").
const LIVE_SAFE_TOGGLE_SECTIONS = new Set<SettingsSection>(["appearance", "links"]);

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

/** Each section's description; `computer` names this one ("Mac" on macOS). */
const settingsDescriptions = (computer: LocalComputerNoun): Record<SettingsSection, string> => ({
  providers: "Connect models to Aiden and manage the providers you use.",
  agentSlider:
    "Choose the model and effort behind each stop of the composer’s slider. Changes save as you make them.",
  limits:
    "Choose how long chats stay manageable, how replies wait out usage limits, and how much chats and Bots may spend.",
  subagentModels:
    "Choose default models for subagent roles, constrain allowed models, and verify response model IDs.",
  subagents: "Review built-in subagent roles and approve custom Markdown agents by digest.",
  subagentWatchdog:
    "Configure local LSP verification, the opt-in second-model subagent watchdog, and digest-approved WATCHDOG.md rules.",
  skills: "Choose the reusable instructions Aiden can load in chats.",
  mcp: "Connect tools and services to extend what Aiden can do.",
  hooks:
    "Run your own shell commands at points in a chat, such as before a tool runs. Each one runs only after you approve it.",
  remoteAccess: `Use Aiden on this ${computer} from your phone or another computer.`,
  peerHosts: "Pair the other computers you control from here, and manage them.",
  otherApps:
    "Let apps on this computer, such as Claude Code and Codex, read your chats and work in them.",
  websearch: "Choose how Aiden searches and reads the web.",
  imageGeneration: "Connect image providers and choose the models Aiden uses to make images.",
  approvals: "Choose when Aiden asks before acting, and review what it may repeat without asking.",
  appControls:
    "Ask Aiden how a feature works or to show its settings. Chat controls use the same settings and permissions as the app.",
  computerUse: "Manage Aiden’s access to native apps and your screen.",
  bots: "Choose when Aiden asks before acting, and review what it may repeat without asking.",
  botComputers: "Give Bots a shared or dedicated Linux computer to work in, apart from yours.",
  botBubbles: "Choose whether Bot chats can shrink into floating bubbles, and where they float.",
  simulator: "Control iOS Simulator streaming, agent access, and the helper tools on this Mac.",
  memory: "Control what Aiden remembers across chats and Workspaces.",
  scheduledTasks: "Manage when Aiden works in the background.",
  geminiLive: "Set up Aiden’s real-time voice, screen context, and approved actions.",
  voice: "Set up voice input, transcription, and dictation.",
  tts: "Read Aiden’s latest response aloud with Google Gemini.",
  links: "Choose where links you click open.",
  shortcut: "Customize the keyboard controls for Aiden and the app.",
  appearance:
    "Pick a theme, choose when Aiden uses its light or dark look, and set how wide conversations read.",
  storage: `See how much disk Aiden uses on this ${computer}, and clear out what you no longer need.`,
  about: "App information, updates, and diagnostics.",
});

export function SettingsView({ initialSection }: { initialSection?: SettingsSection }) {
  const router = useRouter();
  const navigate = useNavigate();
  const capabilities = useAppCapabilities();
  const descriptions = React.useMemo(
    () => settingsDescriptions(localComputerNoun(capabilities.platform)),
    [capabilities.platform],
  );
  const [search, setSearch] = React.useState("");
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
  const query = search.trim().toLocaleLowerCase();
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
  const rows = pages.flatMap((page) => {
    const target = firstMatchingSettingsSection(page, query, (item) => descriptions[item]);
    return target ? [{ page, target }] : [];
  });
  const open = (next: SettingsSection) =>
    void navigate({ ...settingsLocation(next), replace: true });
  const ActiveSection = CONTENT[section];
  // Each section is its own scrollport for the router's scroll restoration, so a page, a tab
  // or an anchor opens without the last one's offset: the router copies a saved offset only
  // to the same ID. An anchor (Links on Appearance, Bot messaging on Approvals) gets its own
  // ID too, so going from it to its page starts at the top; the anchor's own scroll request
  // then moves it to its spot.
  const scrollId = `settings-${section}`;
  const contentRef = React.useRef<HTMLDivElement>(null);
  // The scrollport stays mounted across tabs (so focus stays on the tab you chose), so the
  // new tab starts at the top here. This runs before the router's own restore, which then
  // puts Back and Forward back on the entry's own offset.
  React.useLayoutEffect(() => {
    const viewport = contentRef.current?.closest<HTMLElement>("[data-scroll-restoration-id]");
    if (viewport) viewport.scrollTop = 0;
  }, [scrollId]);

  return (
    <SplitView
      storageKey="aiden-agent"
      sidebarSize={{ default: 272, min: 236, max: 340 }}
      sidebar={
        <Sidebar
          actions={
            <SplitView.SidebarToggle>
              <HistoryNavButtons />
            </SplitView.SidebarToggle>
          }
        >
          <div className="flex min-h-full flex-col px-3 pb-4">
            <Button
              variant="transparent"
              className="mb-2 min-h-10 max-w-full justify-start gap-3 px-2 text-regular font-normal text-secondary"
              title={workspaceReturn ? backLabel : undefined}
              onClick={() => {
                const returnContext = consumeWorkspaceSettingsReturnContext();
                router.history.back();
                if (returnContext) {
                  openWorkspaceSettings(returnContext.workspaceId, returnContext.tab);
                }
              }}
            >
              <ChevronLeft className="size-5 shrink-0" />
              <span className="min-w-0 truncate">{backLabel}</span>
            </Button>

            <div className="mb-4 flex min-h-10 items-center gap-3 px-2 text-primary">
              <ListFilter className="size-5 shrink-0" />
              <span className="text-large-strong font-medium">All settings</span>
            </div>

            <div
              className="mb-6"
              onKeyDownCapture={(event) => {
                if (isEscapeKey(event)) {
                  event.preventDefault();
                  event.stopPropagation();
                  setSearch("");
                  if (event.target instanceof HTMLElement) event.target.blur();
                }
              }}
            >
              <ListSearchField
                noun="settings"
                value={search}
                onChange={setSearch}
                placeholder="Search settings…"
                fullWidth
                clearable
              />
            </div>

            <nav aria-label="Settings" className="space-y-5">
              {SETTINGS_GROUPS.map((group) => {
                const items = rows.filter((row) => row.page.group === group);
                if (items.length === 0) return null;

                return (
                  <div key={group}>
                    <div className="mb-2 px-3 text-small-strong font-medium text-tertiary">
                      {group}
                    </div>
                    <div className="space-y-0.5">
                      {items.map(({ page, target }) => {
                        const selected = activePage.id === page.id;
                        return (
                          <button
                            key={page.id}
                            type="button"
                            aria-current={selected ? "page" : undefined}
                            onClick={() => open(target)}
                            className={`flex min-h-10 w-full items-center gap-3 px-3 py-2 text-left text-regular outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection focus-visible:bg-list-selection ${
                              selected
                                ? "bg-list-selection text-primary hover:bg-list-selection"
                                : "text-primary"
                            }`}
                          >
                            <span className="shrink-0 text-secondary">{NAV_ICONS[page.id]}</span>
                            <span className="min-w-0 truncate">{page.title}</span>
                          </button>
                        );
                      })}
                    </div>
                  </div>
                );
              })}

              {rows.length === 0 ? (
                <p role="status" className="px-3 py-2 text-small leading-relaxed text-tertiary">
                  No settings match “{search.trim()}”.
                </p>
              ) : null}
            </nav>
          </div>
        </Sidebar>
      }
    >
      <ScrollArea className="h-full" title="Settings" scrollRestorationId={scrollId}>
        <div ref={contentRef} className="settings-responsive mx-auto w-full max-w-5xl px-5 py-6">
          <SettingsPage
            heading={!OWN_HEADING.has(activePage.id)}
            title={activePage.title}
            description={descriptions[section]}
          >
            <SettingsPageTabs page={activePage} section={section} onSelect={open}>
              <SettingsAnchorContext.Provider value={anchor}>
                <SettingsOpenContext.Provider value={openRequest}>
                  <SettingsLiveGuard section={section}>
                    <ActiveSection />
                  </SettingsLiveGuard>
                </SettingsOpenContext.Provider>
              </SettingsAnchorContext.Provider>
            </SettingsPageTabs>
          </SettingsPage>
        </div>
      </ScrollArea>
    </SplitView>
  );
}

// In-app full-screen settings: left nav + section content, with "Back to app".

import { HistoryNavButtons } from "../components/history-nav";
import "./settings/settings.css";
import * as React from "react";
import { useLocation, useNavigate, useRouter } from "@tanstack/react-router";
import { Button, ScrollArea, Sidebar, SplitView } from "../components/ui";
import { ListSearchField } from "../components/list-search-field";
import {
  ChevronLeft,
  Hash,
  PanelTop,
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
import { MatchText } from "../components/match-text";
import { titleRanges } from "../lib/text-match";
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
import { ApprovalRulesSettings } from "../components/settings/approval-rules-settings";
import { ApprovalModeSettings } from "../components/settings/approval-mode-settings";
import { isEscapeKey } from "../lib/dismiss-key";

/** Settings → Approvals: the mode first, then the rules page, then Advanced (which holds Bot messaging). */
function ApprovalsSettings() {
  return (
    <>
      <ApprovalModeSettings>
        <ApprovalRulesSettings />
      </ApprovalModeSettings>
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
  SETTINGS_GROUPS,
  settingsTabLabel,
  type SettingsPageEntry,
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

/** Quiet context cues shown in search mode so similar page titles read clearly at a glance. */
const SEARCH_SUBTITLES: Partial<Record<SettingsPageId, string>> = {
  mcp: "MCP tools & integrations",
  connections: "Paired devices & local apps",
};

interface SettingsSearchRow {
  page: SettingsPageEntry;
  targets: SettingsSection[];
  showSubTargets: boolean;
}

interface SettingsSearchOption {
  id: string;
  pageId: SettingsPageId;
  target: SettingsSection;
}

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

export interface SettingsSidebarProps {
  pages: readonly SettingsPageEntry[];
  activePage: SettingsPageEntry;
  section: SettingsSection;
  descriptions: Record<SettingsSection, string>;
  onOpen: (next: SettingsSection) => void;
  onBack: () => void;
}

export function SettingsSidebar({
  pages,
  activePage,
  section,
  descriptions,
  onOpen,
  onBack,
}: SettingsSidebarProps) {
  const [search, setSearch] = React.useState("");
  const [activeOptionIndex, setActiveOptionIndex] = React.useState(0);
  const listboxId = React.useId();

  const query = search.trim().toLocaleLowerCase();
  const isSearching = query.length > 0;
  const rows: SettingsSearchRow[] = pages.flatMap((page) => {
    const targets = matchingSettingsSections(page, query, (item) => descriptions[item]);
    if (targets.length === 0) return [];
    const showSubTargets =
      isSearching &&
      targets.some((target) => isSettingsAnchor(target) || settingsTabLabel(target) !== page.title);
    return [{ page, targets, showSubTargets }];
  });
  const groupedRows = SETTINGS_GROUPS.map((group) => ({
    group,
    items: rows.filter((row) => row.page.group === group),
  })).filter((entry) => entry.items.length > 0);
  const searchOptions: SettingsSearchOption[] = isSearching
    ? groupedRows.flatMap(({ items }) =>
        items.flatMap(({ page, targets, showSubTargets }) =>
          showSubTargets
            ? targets.map((target) => ({
                id: `${listboxId}-option-${page.id}-${target}`,
                pageId: page.id,
                target,
              }))
            : [
                {
                  id: `${listboxId}-option-${page.id}-${targets[0]!}`,
                  pageId: page.id,
                  target: targets[0]!,
                },
              ],
        ),
      )
    : [];
  const optionIndexByKey = new Map<string, number>();
  searchOptions.forEach((option, index) => {
    optionIndexByKey.set(`${option.pageId}:${option.target}`, index);
  });
  const clampedActiveIndex =
    isSearching && searchOptions.length > 0
      ? Math.min(activeOptionIndex, searchOptions.length - 1)
      : -1;
  const activeOption = clampedActiveIndex >= 0 ? searchOptions[clampedActiveIndex] : undefined;
  const handleSearchChange = (next: string) => {
    setSearch(next);
    setActiveOptionIndex(0);
  };

  React.useEffect(() => {
    if (!activeOption) return;
    document.getElementById(activeOption.id)?.scrollIntoView?.({ block: "nearest" });
  }, [activeOption]);

  const liveAnnouncement = !isSearching
    ? ""
    : searchOptions.length === 0
      ? `No settings match “${search.trim()}”.`
      : searchOptions.length === 1
        ? "1 matching setting"
        : `${searchOptions.length} matching settings`;

  return (
    <div className="flex min-h-full flex-col px-3 pb-4">
      <Button
        variant="transparent"
        className="mb-2 min-h-10 justify-start gap-3 px-2 text-regular font-normal text-secondary"
        onClick={onBack}
      >
        <ChevronLeft className="size-5 shrink-0" />
        Back to app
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
            handleSearchChange("");
            if (event.target instanceof HTMLElement) event.target.blur();
            return;
          }
          if (!isSearching || searchOptions.length === 0) return;
          if (event.key === "ArrowDown") {
            event.preventDefault();
            setActiveOptionIndex((current) => (current + 1) % searchOptions.length);
          } else if (event.key === "ArrowUp") {
            event.preventDefault();
            setActiveOptionIndex(
              (current) => (current - 1 + searchOptions.length) % searchOptions.length,
            );
          } else if (event.key === "Home") {
            event.preventDefault();
            setActiveOptionIndex(0);
          } else if (event.key === "End") {
            event.preventDefault();
            setActiveOptionIndex(searchOptions.length - 1);
          } else if (event.key === "Enter" && activeOption) {
            event.preventDefault();
            onOpen(activeOption.target);
          }
        }}
      >
        <ListSearchField
          noun="settings"
          value={search}
          onChange={handleSearchChange}
          placeholder="Search settings…"
          fullWidth
          clearable
          inputRole={isSearching ? "combobox" : undefined}
          ariaAutocomplete={isSearching ? "list" : undefined}
          ariaExpanded={isSearching ? searchOptions.length > 0 : undefined}
          ariaControls={isSearching ? listboxId : undefined}
          ariaActiveDescendant={activeOption?.id}
        />
      </div>

      <div role="status" aria-live="polite" aria-atomic="true" className="sr-only">
        {liveAnnouncement}
      </div>

      <nav aria-label="Settings" className="space-y-5">
        {isSearching ? (
          <div
            id={listboxId}
            role="listbox"
            aria-label="Settings search results"
            className="space-y-5"
          >
            {groupedRows.map(({ group, items }) => (
              <div key={group} role="group" aria-label={group}>
                <div className="mb-2 px-3 text-small-strong font-medium text-tertiary">{group}</div>
                <div className="space-y-0.5">
                  {items.map(({ page, targets, showSubTargets }) => {
                    const subtitle = SEARCH_SUBTITLES[page.id];
                    const titleMatchRanges = titleRanges(page.title, query);

                    if (!showSubTargets) {
                      const target = targets[0]!;
                      const optionIndex = optionIndexByKey.get(`${page.id}:${target}`) ?? -1;
                      const optionId = searchOptions[optionIndex]?.id;
                      const isKeyboardActive = optionIndex === clampedActiveIndex;
                      const selected = activePage.id === page.id;

                      return (
                        <button
                          key={page.id}
                          id={optionId}
                          type="button"
                          role="option"
                          aria-selected={isKeyboardActive}
                          aria-current={selected ? "page" : undefined}
                          onMouseEnter={() => {
                            if (optionIndex >= 0) setActiveOptionIndex(optionIndex);
                          }}
                          onClick={() => onOpen(target)}
                          className={`flex min-h-10 w-full items-center gap-3 rounded-menu px-3 py-2 text-left text-regular outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection focus-visible:bg-list-selection ${
                            isKeyboardActive
                              ? "bg-list-selection text-primary hover:bg-list-selection"
                              : "text-primary"
                          }`}
                        >
                          <span className="shrink-0 text-secondary">{NAV_ICONS[page.id]}</span>
                          <span className="flex min-w-0 flex-1 flex-col">
                            <span className="min-w-0 truncate" title={page.title}>
                              <MatchText text={page.title} ranges={titleMatchRanges} />
                            </span>
                            {subtitle ? (
                              <span
                                className="min-w-0 truncate text-small text-secondary"
                                title={subtitle}
                              >
                                {subtitle}
                              </span>
                            ) : null}
                          </span>
                        </button>
                      );
                    }

                    return (
                      <div key={page.id} className="space-y-0.5">
                        <button
                          type="button"
                          tabIndex={-1}
                          onClick={() => onOpen(targets[0]!)}
                          className="flex min-h-10 w-full items-center gap-3 rounded-menu px-3 py-2 text-left text-regular text-primary outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection"
                        >
                          <span className="shrink-0 text-secondary">{NAV_ICONS[page.id]}</span>
                          <span className="flex min-w-0 flex-1 flex-col">
                            <span className="min-w-0 truncate" title={page.title}>
                              <MatchText text={page.title} ranges={titleMatchRanges} />
                            </span>
                            {subtitle ? (
                              <span
                                className="min-w-0 truncate text-small text-secondary"
                                title={subtitle}
                              >
                                {subtitle}
                              </span>
                            ) : null}
                          </span>
                        </button>
                        <div className="space-y-0.5 pl-5">
                          {targets.map((target) => {
                            const optionIndex = optionIndexByKey.get(`${page.id}:${target}`) ?? -1;
                            const optionId = searchOptions[optionIndex]?.id;
                            const isKeyboardActive = optionIndex === clampedActiveIndex;
                            const isCurrent = section === target;
                            const label = settingsTabLabel(target);
                            const isAnchor = isSettingsAnchor(target);

                            return (
                              <button
                                key={target}
                                id={optionId}
                                type="button"
                                role="option"
                                aria-selected={isKeyboardActive}
                                aria-current={isCurrent ? "page" : undefined}
                                onMouseEnter={() => {
                                  if (optionIndex >= 0) setActiveOptionIndex(optionIndex);
                                }}
                                onClick={() => onOpen(target)}
                                className={`flex min-h-8 w-full items-center justify-between gap-2 rounded-menu px-2.5 py-1.5 text-left text-regular outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection focus-visible:bg-list-selection ${
                                  isKeyboardActive
                                    ? "bg-list-selection text-primary hover:bg-list-selection"
                                    : "text-primary"
                                }`}
                              >
                                <span className="flex min-w-0 flex-1 items-center gap-2">
                                  {isAnchor ? (
                                    <Hash
                                      aria-hidden="true"
                                      className={`size-3.5 shrink-0 ${
                                        isKeyboardActive ? "text-accent-text" : "text-tertiary"
                                      }`}
                                    />
                                  ) : (
                                    <PanelTop
                                      aria-hidden="true"
                                      className={`size-3.5 shrink-0 ${
                                        isKeyboardActive ? "text-accent-text" : "text-tertiary"
                                      }`}
                                    />
                                  )}
                                  <span className="min-w-0 truncate" title={label}>
                                    <MatchText text={label} ranges={titleRanges(label, query)} />
                                  </span>
                                </span>
                                <span className="shrink-0 whitespace-nowrap text-mini text-tertiary">
                                  {isAnchor ? "Section" : "Tab"}
                                </span>
                              </button>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>
        ) : (
          groupedRows.map(({ group, items }) => (
            <div key={group}>
              <div className="mb-2 px-3 text-small-strong font-medium text-tertiary">{group}</div>
              <div className="space-y-0.5">
                {items.map(({ page, targets }) => {
                  const selected = activePage.id === page.id;
                  return (
                    <button
                      key={page.id}
                      type="button"
                      aria-current={selected ? "page" : undefined}
                      onClick={() => onOpen(targets[0]!)}
                      className={`flex min-h-10 w-full items-center gap-3 px-3 py-2 text-left text-regular outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection focus-visible:bg-list-selection ${
                        selected
                          ? "bg-list-selection text-primary hover:bg-list-selection"
                          : "text-primary"
                      }`}
                    >
                      <span className="shrink-0 text-secondary">{NAV_ICONS[page.id]}</span>
                      <span className="min-w-0 truncate" title={page.title}>
                        {page.title}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>
          ))
        )}

        {rows.length === 0 ? (
          <p className="px-3 py-2 text-small leading-relaxed text-tertiary">
            No settings match “{search.trim()}”.
          </p>
        ) : null}
      </nav>
    </div>
  );
}

export function SettingsView({ initialSection }: { initialSection?: SettingsSection }) {
  const router = useRouter();
  const navigate = useNavigate();
  const capabilities = useAppCapabilities();
  const descriptions = React.useMemo(
    () => settingsDescriptions(localComputerNoun(capabilities.platform)),
    [capabilities.platform],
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
          <SettingsSidebar
            pages={pages}
            activePage={activePage}
            section={section}
            descriptions={descriptions}
            onOpen={open}
            onBack={() => router.history.back()}
          />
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

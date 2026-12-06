import {
  AppWindow,
  AudioWaveform,
  Blocks,
  Bot,
  CalendarClock,
  Repeat,
  ChartBar,
  ChartColumn,
  Command,
  Eye,
  FileDiff,
  Files,
  FolderGit2,
  GitBranch,
  Globe2,
  LayoutDashboard,
  ListTodo,
  MessageSquare,
  MessagesSquare,
  MessageSquarePlus,
  Mic2,
  Monitor,
  MousePointer2,
  Palette,
  Plug,
  Send,
  Settings2,
  ShieldCheck,
  SlidersHorizontal,
  Smartphone,
  SquareTerminal,
  UsersRound,
  Wand2,
  type LucideIcon,
} from "lucide-react";
import "./onboarding-art/onboarding-art.css";
import { EmptyState, Text } from "./ui";
import { onboardingModelDescription } from "../lib/onboarding-provider";
import { pauseWhenUnseen } from "../lib/offscreen-pause";
import { localComputerNoun, type LocalComputerNoun } from "../shared/computer-noun";
import type { KeyboardPlatform } from "../shared/keybindings";
import {
  FeatureArt,
  featureArtTintStyle,
  type FeatureArtId,
  type FeatureArtSize,
} from "./onboarding-art/feature-art";

export type FeatureGroupId = "create" | "extend" | "control";

export interface OnboardingFeature {
  id: FeatureArtId;
  group: FeatureGroupId;
  title: string;
  /** Plain text, or text that names this computer ("Mac" on macOS, "computer" elsewhere). */
  description: string | ((computer: LocalComputerNoun) => string);
  icon: LucideIcon;
  size: FeatureArtSize;
}

/** A tile's description as this platform reads it. */
export function onboardingFeatureDescription(
  feature: Pick<OnboardingFeature, "description">,
  platform: string,
): string {
  return typeof feature.description === "function"
    ? feature.description(localComputerNoun(platform))
    : feature.description;
}

export const ONBOARDING_FEATURE_GROUPS: ReadonlyArray<{ id: FeatureGroupId; title: string }> = [
  { id: "create", title: "Build in your workspace" },
  { id: "extend", title: "Choose and extend" },
  { id: "control", title: "Automate and stay in control" },
];

export function filterOnboardingFeatures<
  T extends Pick<OnboardingFeature, "group" | "title" | "description">,
>(
  features: readonly T[],
  filter: { group?: FeatureGroupId | "all" | null; query?: string; platform?: string } = {},
): T[] {
  const activeGroup = filter.group && filter.group !== "all" ? filter.group : null;
  const normalizedQuery = filter.query?.trim().toLowerCase() ?? "";
  const platform = filter.platform ?? "darwin";
  return features.filter((feature) => {
    if (activeGroup && feature.group !== activeGroup) return false;
    if (!normalizedQuery) return true;
    const description = onboardingFeatureDescription(feature, platform);
    return (
      feature.title.toLowerCase().includes(normalizedQuery) ||
      description.toLowerCase().includes(normalizedQuery)
    );
  });
}

export const onboardingFeatures: OnboardingFeature[] = [
  {
    id: "workspace",
    group: "create",
    title: "Workspace Agent",
    description:
      "Read, search, edit, and run commands in your workspace. Queue follow-ups, edit them, or steer the next response. Aiden follows your global and workspace AGENTS.md guidance, refreshing it between model turns.",
    icon: MessageSquare,
    size: "hero",
  },
  {
    id: "computerUse",
    group: "create",
    title: "Computer Use",
    description:
      "Inspect and operate Mac apps. Aiden asks once in each chat before it uses your computer.",
    icon: MousePointer2,
    size: "tall",
  },
  {
    id: "subagents",
    group: "create",
    title: "Helpers",
    description:
      "Delegate research, plans, reviews, or coding to a helper. Each helper has its own chat where you can read its findings and ask a follow-up. Helper edits and commands follow your workspace permission.",
    icon: UsersRound,
    size: "standard",
  },
  {
    id: "browser",
    group: "create",
    title: "Browser & Annotations",
    description:
      "Browse beside your chat, grab React or DOM components directly into the composer as inspectable context chips, annotate pages, and let Aiden use the same tabs. Browser profiles keep their own local sign-ins; Incognito is temporary. Manage agent access in Browser settings.",
    icon: Globe2,
    size: "standard",
  },
  {
    id: "inlineVisuals",
    group: "create",
    title: "Inline Visuals",
    description:
      "Ask for a chart, dashboard, or checklist and Aiden draws it right in the reply with the app's own components. Tabs, filters, and sliders work without another message, and your phone shows each one as a picture.",
    icon: ChartColumn,
    size: "standard",
  },
  {
    id: "workspaceArtifacts",
    group: "create",
    title: "Workspace Artifacts",
    description:
      "Ask for a page you'll come back to, like your open pull requests or a release checklist. Aiden keeps it in an Artifacts tab beside the chat, refreshes it from your workspace under its access setting, and its buttons can ask Aiden or run commands you approve.",
    icon: LayoutDashboard,
    size: "standard",
  },
  {
    id: "designMode",
    group: "create",
    title: "Design Mode",
    description:
      "Turn a chat into a design canvas with the Design button or /design. Run your web app's routes and component cards live (localhost only, after approval), inspect real values and tokens, compare directions, and adopt one.",
    icon: Palette,
    size: "standard",
  },
  {
    id: "filesEditor",
    group: "create",
    title: "Files & Text Editor",
    description:
      "Open Files from the workspace tools launcher to browse, search, edit, and safely save text files beside the chat. On your phone, expand folders on demand and preview source before editing. Activity confirms files written or edited. Large workspace tool outputs can be recovered in the same chat for up to seven days.",
    icon: Files,
    size: "standard",
  },
  {
    id: "reviewDiffs",
    group: "create",
    title: "Review & Diffs",
    description: "Inspect staged, unstaged, and branch-to-branch diffs before you commit.",
    icon: FileDiff,
    size: "standard",
  },
  {
    id: "terminal",
    group: "create",
    title: "Integrated Terminal",
    description:
      "Open Terminal from the workspace tools launcher. Keep shell tabs and split panes at the bottom or move them beside your chat, then reopen it with sanitized local history.",
    icon: SquareTerminal,
    size: "standard",
  },
  {
    id: "gitWorkflows",
    group: "create",
    title: "Git Workflows",
    description:
      "Switch branches, create reviewed commits, push with stale-state guards, and link or open pull requests right from the chat.",
    icon: GitBranch,
    size: "wide",
  },
  {
    id: "workspaces",
    group: "create",
    title: "Workspaces & Worktrees",
    description:
      "Start a chat in any folder, clone a repository, use a scratch space, or just chat with no workspace while Aiden keeps a private folder for files and Git. Chats stay grouped with isolated worktrees in one workspace outline.",
    icon: FolderGit2,
    size: "wide",
  },
  {
    id: "models",
    group: "extend",
    title: "Model Freedom",
    description: onboardingModelDescription("other"),
    icon: Blocks,
    size: "hero",
  },
  {
    id: "toolScripts",
    group: "extend",
    title: "Tool Scripts",
    description:
      "Combine workspace and connected-service tools in short scripts. Every tool keeps its normal permission checks; scripts cannot access your files or network directly.",
    icon: SquareTerminal,
    size: "standard",
  },
  {
    id: "agentSlider",
    group: "extend",
    title: "Agent Slider",
    description:
      "Slide between the models and reasoning efforts you choose, right in the composer, and follow thinking as it streams. Set its 3 to 7 stops, configured custom models included, in Settings → Agent Slider. Live catalog checks happen only when you choose provider setup or Update model catalogs; ordinary browsing stays offline.",
    icon: SlidersHorizontal,
    size: "tall",
  },
  {
    id: "vision",
    group: "extend",
    title: "Attachments & Vision",
    description:
      "Attach images directly to vision models, explicitly choose an image-understanding companion for a text-only Bot, and let the workspace agent show raster images inline. Generate or edit attached images with configured image models after approving the prompt, reference images, and possible provider charges.",
    icon: Eye,
    size: "standard",
  },
  {
    id: "webSearch",
    group: "extend",
    title: "Web Search",
    description:
      "Search the live web when needed—on by default with anonymous Exa, with a reviewed provider zoo in Settings.",
    icon: Globe2,
    size: "standard",
  },
  {
    id: "skills",
    group: "extend",
    title: "Reusable Skills",
    description:
      "Use your local skill folders and enabled installed Claude Code plugin skills. Skills can allow automatic use, explicit attachment with $, or both. Turn all skills off anytime in Settings → Skills.",
    icon: Wand2,
    size: "wide",
  },
  {
    id: "mcp",
    group: "extend",
    title: "Connectors",
    description:
      "Connect apps like Linear, Notion and GitHub, or any MCP server, to use their tools and read the resources they share. Connected services may also provide guidance for using those tools.",
    icon: Plug,
    size: "wide",
  },
  {
    id: "otherApps",
    group: "extend",
    title: "Apps using Aiden",
    description: (computer) =>
      `Let apps like Claude Code or Codex on this ${computer} list and read your Aiden chats. With Supervised access they can also start work, which follows each workspace's approval mode, and only you answer approvals. Turn it on and add each app in Settings → Connections → Apps using Aiden; nothing listens until you do.`,
    icon: AppWindow,
    size: "wide",
  },
  {
    id: "geminiLive",
    group: "control",
    title: "Aiden Live",
    description:
      "Press the waveform where Send sits to talk to Aiden. A floating ribbon above your chat lets you pick its voice and speed and approve each app action; say goodbye when you’re done. Live can move through Aiden's screens, read and send to the open chat, and take allow or deny out loud for approvals; you can turn each off in Settings.",
    icon: AudioWaveform,
    size: "hero",
  },
  {
    id: "bots",
    group: "control",
    title: "Meet your Bots",
    description:
      "Your first Bot asks what you need and sets itself up. Bots remember, ask each other for help, start chats in the workspaces you allow, run routines, hand steps back to you, and shrink into floating bubbles. Approve a whole plan in Aiden Agent or on your phone, follow its checklist, or stop it. Approval covers only listed actions within the Bot's access and limits, for this run and up to 60 minutes.",
    icon: Bot,
    size: "standard",
  },
  {
    id: "botComputers",
    group: "control",
    title: "Bot computers",
    description:
      "Give Bots a shared or dedicated Linux virtual machine (Debian with XFCE), apart from your Mac. Watch them work in the Computer view and take over anytime. Set it up in Settings → Computers & VMs → Bot computers; nothing downloads until you choose Set up.",
    icon: Monitor,
    size: "standard",
  },
  {
    id: "botWatches",
    group: "control",
    title: "Connected-app watches",
    description:
      "Watch upcoming Calendar events on Mac or Linux, or a Mail mailbox on Mac. Choose the connected source in a Bot’s Profile, preview its matching metadata, and tell the Bot what to do. Checks continue while Aiden is running and the computer is awake. Manage them from Aiden Agent or a paired phone.",
    icon: CalendarClock,
    size: "standard",
  },
  {
    id: "botOpenWork",
    group: "control",
    title: "Open work",
    description:
      "Bots keep track of tasks they accept. See what is open or waiting, edit a note, mark work done, dismiss it or undo a change from Aiden Agent or a paired phone.",
    icon: ListTodo,
    size: "standard",
  },
  {
    id: "botRoutineModels",
    group: "control",
    title: "Models for each routine",
    description:
      "Choose a model, thinking level and optional fallback for each Bot routine. Each accepted run keeps its choice, including after a restart. Manage these choices from Aiden Agent or a paired phone.",
    icon: Blocks,
    size: "standard",
  },
  {
    id: "botPeers",
    group: "control",
    title: "Bot messaging",
    description:
      "Approve named Bot pairs to exchange requests. Each Bot keeps its own rules and access. Inspect exchanges and ask its computer to stop linked work from Aiden Agent or a paired phone.",
    icon: UsersRound,
    size: "standard",
  },
  {
    id: "schedules",
    group: "control",
    title: "Scheduled Automations",
    description:
      "Ask Aiden in any chat to schedule recurring work, review its unattended access, then run, change, or pause it anytime. A task made in a chat posts each result there, and Aiden can check back in a chat later.",
    icon: CalendarClock,
    size: "tall",
  },
  {
    id: "keepGoing",
    group: "control",
    title: "Keep Going Until Done",
    description:
      "Give a chat a goal with /goal, or /until npm test, and Aiden keeps working in new rounds until it is done or needs you, with a bar to pause or clear it. Aiden can suggest a goal too; only your Start begins one.",
    icon: Repeat,
    size: "standard",
  },
  {
    id: "chatsRunChats",
    group: "control",
    title: "Chats that run chats",
    description:
      "Ask a chat to split up a job: it starts other chats, in this workspace or their own worktrees, and hears back as each finishes. Their approvals still come to you, and Stop all ends the ones you haven't taken over.",
    icon: MessagesSquare,
    size: "tall",
  },
  {
    id: "voice",
    group: "control",
    title: "Voice & Dictation",
    description: (computer) =>
      `Speak in the composer or dictate system-wide. Tap, hold, or both, and teach Aiden your names and terms in Voice & Speech settings. On-device models keep audio on this ${computer}, and on Apple silicon your words appear as you speak. Or explicitly connect cloud transcription and review what it can access.`,
    icon: Mic2,
    size: "standard",
  },
  {
    id: "quickChat",
    group: "control",
    title: "Floating Quick Chat",
    description:
      "Summon Aiden from any app with a global hotkey. Start in a Temporary chat, read the reply in a floating mini-modal, attach it to a workspace later, or expand straight into Aiden without interrupting a live stream.",
    icon: MessageSquarePlus,
    size: "standard",
  },
  {
    id: "commands",
    group: "control",
    title: "Command Palette",
    description: "Use Command-K or / for app commands, and $ to attach a reusable skill.",
    icon: Command,
    size: "standard",
  },
  {
    id: "chatControls",
    group: "control",
    title: "Settings in chat",
    description:
      "Ask how Aiden works or request settings in a conversation. Change theme, memory, Web Search, and skills with real controls. Enabling features needs confirmation; controls for paired devices start off until you allow them in Appearance.",
    icon: Settings2,
    size: "standard",
  },
  {
    id: "telegram",
    group: "control",
    title: "Aiden in Telegram",
    description:
      "Use models, skills, files, and voice from your paired account. Queue follow-ups, steer a running response, interrupt a turn, or stop pending work.",
    icon: Send,
    size: "standard",
  },
  {
    id: "aidenOnTheGo",
    group: "control",
    title: "Aiden On The Go",
    description: (computer) =>
      `Connect your phone or tablet with a guided setup and one-time code. Add custom providers from the paired client; connections and keys stay on your ${computer}.`,
    icon: Smartphone,
    size: "standard",
  },
  {
    id: "peerProjects",
    group: "control",
    title: "Projects on paired computers",
    description:
      "Clone a local repository onto a paired computer from the new-chat computer menu. Choose an approved destination and optionally copy selected environment files. Git credentials stay on each computer; environment files are never selected automatically.",
    icon: FolderGit2,
    size: "standard",
  },
  {
    id: "usage",
    group: "control",
    title: "Private Usage Profile",
    description: "See on-device activity, token mix, cost coverage, and your top models.",
    icon: ChartBar,
    size: "standard",
  },
  {
    id: "permissions",
    group: "control",
    title: "Permissioned by Default",
    description: "Choose Auto, Ask, or Never ask, per workspace if you like; keys stay encrypted.",
    icon: ShieldCheck,
    size: "wide",
  },
  {
    id: "themes",
    group: "control",
    title: "Themes & Accessibility",
    description: "Pick a theme and follow the system, light, or dark appearance.",
    icon: Palette,
    size: "wide",
  },
];

const FEATURE_LAYOUTS: Readonly<Record<FeatureArtSize, string>> = {
  hero: "col-span-4 row-span-2 max-[560px]:col-span-2 max-[560px]:row-span-1 max-[420px]:col-span-1",
  tall: "col-span-2 row-span-2 max-[560px]:col-span-1 max-[560px]:row-span-1 max-[420px]:col-span-1",
  standard: "col-span-2 max-[560px]:col-span-1 max-[420px]:col-span-1",
  wide: "col-span-3 max-[560px]:col-span-2 max-[420px]:col-span-1",
};

/** Feature gallery: grouped bento tiles with code-drawn art and always-visible copy. */
export function OnboardingFeatureGallery({
  features,
  platform,
}: {
  features: readonly OnboardingFeature[];
  /** Keyboard platform, so drawn shortcuts match the ones this machine uses. */
  platform: KeyboardPlatform;
}) {
  return (
    <div
      data-onboarding-bento
      data-onboarding-feature-count={features.length}
      className="mt-5 space-y-7 pb-1"
    >
      {features.length === 0 ? (
        <EmptyState placement="inline" role="status" title="No capabilities match your search." />
      ) : (
        ONBOARDING_FEATURE_GROUPS.map((group) => {
          const groupFeatures = features.filter((feature) => feature.group === group.id);
          if (groupFeatures.length === 0) return null;
          const headingId = `onboarding-feature-group-${group.id}`;
          return (
            <section key={group.id} aria-labelledby={headingId}>
              <div className="mb-2.5 flex items-center justify-between gap-3 px-0.5">
                <Text id={headingId} as="h3" variant="small-strong" color="secondary">
                  {group.title}
                </Text>
                <Text variant="mini" color="tertiary">
                  {groupFeatures.length} {groupFeatures.length === 1 ? "feature" : "features"}
                </Text>
              </div>
              <div className="grid auto-rows-[minmax(180px,auto)] grid-cols-6 gap-2.5 max-[560px]:grid-cols-2 max-[420px]:grid-cols-1">
                {groupFeatures.map((feature) => {
                  const Icon = feature.icon;
                  const description = onboardingFeatureDescription(feature, platform);
                  return (
                    <article
                      key={feature.id}
                      ref={pauseWhenUnseen}
                      tabIndex={0}
                      aria-label={`${feature.title}. ${description}`}
                      data-onboarding-feature={feature.id}
                      style={featureArtTintStyle(feature.id)}
                      className={`oa-tile group relative flex flex-col overflow-hidden rounded-card shadow-control outline-none transition-[background-color,box-shadow] duration-(--motion-duration) ease-standard hover:shadow-control-hover focus-visible:shadow-control-hover motion-reduce:transition-none ${FEATURE_LAYOUTS[feature.size]}`}
                    >
                      <div
                        aria-hidden="true"
                        className="relative h-[116px] shrink-0 grow overflow-hidden [&_.oa-art]:bottom-0"
                      >
                        <FeatureArt id={feature.id} size={feature.size} platform={platform} />
                      </div>
                      <div className="relative flex flex-col gap-1 bg-popover p-3">
                        <div className="flex min-w-0 items-center gap-2">
                          <Icon aria-hidden="true" className="size-4 shrink-0 text-accent-text" />
                          <Text variant="small-strong" className="min-w-0 break-words leading-4">
                            {feature.title}
                          </Text>
                        </div>
                        <Text
                          variant="small"
                          color="secondary"
                          className="block break-words text-small leading-4"
                          data-onboarding-feature-description
                        >
                          {description}
                        </Text>
                      </div>
                    </article>
                  );
                })}
              </div>
            </section>
          );
        })
      )}
    </div>
  );
}

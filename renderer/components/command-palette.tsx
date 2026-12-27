import * as React from "react";
import { useNavigate, useRouter } from "@tanstack/react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Dialog as DialogPrimitive } from "radix-ui";
import {
  ArrowLeft,
  Bot,
  Check,
  ChevronRight,
  Clock3,
  CircleAlert,
  Ellipsis,
  Folder,
  FolderDown,
  FolderPlus,
  Keyboard,
  MessageCircle,
  MessageSquare,
  Moon,
  Palette,
  RefreshCw,
  Search,
  Settings,
  Sun,
  Wrench,
} from "lucide-react";
import { Button } from "./ui-core";
import { Command, CommandEmpty, CommandInput, CommandItem, CommandList } from "./ui-command";
import { keepOpenWhileComposing } from "./ui-overlay-core";
import { toast } from "./ui-toast";
import { Kbd } from "./ui-primitives";
import { ProviderIcon } from "./provider-icon";
import { cn } from "../lib/ui-utils";
import { paletteCommands } from "../lib/command-system-core";
import {
  ariaKeyShortcut,
  prettyAccelerator,
  type CommandCategory,
  type CommandId,
} from "../shared/keybindings";
import {
  COMMAND_PALETTE_LAYER,
  useCommandActions,
  useCommandAvailability,
  useCommandHandler,
  useCommandPalette,
  type CommandPaletteMode,
} from "../lib/command-system";
import {
  useAllRegularChats,
  useProviders,
  useProvidersModelInfo,
  useSettings,
  queryKeys,
} from "../lib/queries";
import { useActiveWorkspace } from "../lib/workspace-context";
import { useNewChatActions } from "../lib/new-chat-actions";
import { newChatWorkspaceChoices } from "../lib/new-chat-workspaces";
import {
  NO_WORKSPACE_GROUP_LABEL,
  NO_WORKSPACE_LABEL,
  isNoWorkspace,
  noWorkspaceHome,
} from "../lib/no-workspace";
import { useOpenWorkspacePathRow, useWorkspacePathIntake } from "../lib/use-workspace-path-intake";
import type { WorkspacePathRow } from "../lib/workspace-menu";
import {
  formatWorkspacePath,
  workspaceDisplayName,
  workspaceDisplayNameMap,
} from "../lib/workspace-path-display";
import { useWorkspacePathPreferences } from "../lib/use-workspace-path-preferences";
import { botsApi } from "../lib/ipc-bots";
import { providersApi, settingsApi } from "../lib/ipc";
import { botChatPath } from "../lib/bot-routes";
import {
  readActiveChatModelTarget,
  readModelSelectionRevision,
  useActiveChatModelTarget,
  useModelSelection,
} from "../lib/use-model-selection";
import {
  createModelEntries,
  isUsable,
  modelInfoByValue,
  visibleModelEntries,
} from "../lib/model-picker-data";
import type { Provider } from "../lib/types";
import {
  availableSettingsDestinations,
  availableSettingsPages,
  pageFor,
  settingsLocation,
  settingsTabLabel,
} from "../lib/settings-section";
import { useAppCapabilities } from "../lib/app-capabilities";
import { useLayer } from "../lib/layer-stack";
import {
  createDefaultAppearanceConfig,
  normalizeAppearanceConfig,
  type AppearanceMode,
} from "../shared/appearance";
import {
  announceAppearanceIntentFailure,
  applyAppearanceConfig,
  beginAppearanceIntent,
  readCachedAppearance,
  runAppearanceIntent,
} from "../lib/appearance-runtime";
import {
  COMMAND_PALETTE_RECENT_KEY,
  normalizeRecentCommands,
  persistRecentCommands,
  recordRecentCommand,
} from "../lib/command-palette-recent";
import {
  paletteResult,
  rankPaletteResults,
  reconcilePaletteResult,
  type PaletteResult,
} from "../lib/command-palette-results";
import { rankChatPaletteResults } from "../lib/command-palette-chat-search";
import { isUserVisibleChat } from "../shared/chat-visibility";
import { persistedChatWorkspaceId } from "../shared/chat-workspace";
import { parseChatDeepLink } from "../shared/deep-link";
import { resultCountMessage, useDebouncedAnnouncement } from "../lib/use-debounced-announcement";
import { limitRows, showMoreLabel, useListLimit } from "../lib/list-limit";
import { MatchText } from "./match-text";

const NO_PROVIDERS: Provider[] = [];
/** Chat rows the palette renders before a Show more row. */
const CHAT_RESULTS_PAGE = 50;
const SHOWN_ALL_CHATS = paletteResult("show-more-chats", "", [], { disabled: true });
/** Model rows the palette renders before a Show more row. */
const MODEL_RESULTS_PAGE = 50;
const SHOWN_ALL_MODELS = paletteResult("show-more-models", "", [], { disabled: true });

const MODE_LABELS: Record<CommandPaletteMode, string> = {
  root: "Commands",
  chats: "Chats",
  bots: "Bots",
  newChatIn: "New chat in",
  models: "Models",
  providers: "Providers",
  settings: "Settings",
};

const CATEGORY_ICON: Record<CommandCategory, React.ComponentType<{ className?: string }>> = {
  Aiden: Bot,
  Chat: MessageSquare,
  Navigate: Search,
  Tools: Wrench,
  Settings,
};

function Shortcut({ commandId }: { commandId: CommandId }) {
  const { binding } = useCommandActions();
  const value = binding(commandId);
  if (!value) return null;
  return <Kbd className="ml-auto shrink-0 bg-control/55">{prettyAccelerator(value)}</Kbd>;
}

function ItemDetail({ children }: { children: React.ReactNode }) {
  return <span className="ml-auto min-w-0 truncate text-small text-tertiary">{children}</span>;
}

function PaletteResultItem({
  result,
  className,
  ...props
}: Omit<
  React.ComponentProps<typeof CommandItem>,
  "value" | "keywords" | "disabled" | "forceMount"
> & {
  result: PaletteResult;
}) {
  return (
    <CommandItem
      {...props}
      className={cn("min-h-11 px-3", className)}
      value={result.identity}
      disabled={result.disabled}
    />
  );
}

function LoadingRow({ label }: { label: string }) {
  return (
    <CommandItem disabled value={label} className="min-h-11 px-3 text-tertiary">
      <span>{label}…</span>
    </CommandItem>
  );
}

function RetryRow({ result, onSelect }: { result: PaletteResult; onSelect: () => void }) {
  return (
    <PaletteResultItem result={result} onSelect={onSelect}>
      <RefreshCw className="size-4 text-secondary" />
      <span>{result.title}</span>
      <ItemDetail>Retry</ItemDetail>
    </PaletteResultItem>
  );
}

export function AppCommandPalette({
  navigationBlockedReason,
}: {
  navigationBlockedReason: string | null;
}) {
  const capabilities = useAppCapabilities();
  const palette = useCommandPalette();
  useCommandHandler("chat.search", () => palette.openMode("chats"));
  useCommandHandler("model.change", () => palette.openMode("models"));
  useCommandHandler("provider.manage", () => palette.openMode("providers"));
  useCommandHandler("settings.search", () => palette.openMode("settings"));
  useCommandHandler("bots.search", () => palette.openMode("bots"), capabilities.bots);

  if (!palette.open) return null;
  return <AppCommandPaletteContent navigationBlockedReason={navigationBlockedReason} />;
}

export function AppCommandPaletteContent({
  navigationBlockedReason,
}: {
  navigationBlockedReason: string | null;
}) {
  const capabilities = useAppCapabilities();
  const navigate = useNavigate();
  const router = useRouter();
  const queryClient = useQueryClient();
  const { activeId, workspaces } = useActiveWorkspace();
  const { binding, execute } = useCommandActions();
  const palette = useCommandPalette();
  const { canExecute } = useCommandAvailability(palette.open);
  useLayer(palette.open, "modal", { name: COMMAND_PALETTE_LAYER });
  const newChat = useNewChatActions();
  const pathPreferences = useWorkspacePathPreferences();
  const choosingWorkspace = palette.open && palette.mode === "newChatIn";
  const allChats = useAllRegularChats(
    palette.open && (palette.mode === "chats" || (choosingWorkspace && workspaces.length > 0)),
  );
  const providers = useProviders();
  const settings = useSettings();
  const selection = useModelSelection(
    providers.data,
    settings.data?.hiddenModelsByProvider,
    settings.data !== undefined,
  );
  // In an open chat with messages, a model change applies to that chat only.
  const chatModelTarget = useActiveChatModelTarget();
  const currentModel = chatModelTarget?.selection ?? selection;
  const [query, setQuery] = React.useState("");
  const [activeResult, setActiveResult] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const modelSelectionEpoch = React.useRef(0);
  const [recentCommands, setRecentCommands] = React.useState<CommandId[]>(() => {
    try {
      return normalizeRecentCommands(
        JSON.parse(localStorage.getItem(COMMAND_PALETTE_RECENT_KEY) ?? "[]"),
      );
    } catch {
      return [];
    }
  });
  // The same cached model names the composer's picker reads, so a model is named alike in both.
  const modelInfo = useProvidersModelInfo(
    palette.mode === "models" ? (providers.data ?? NO_PROVIDERS) : NO_PROVIDERS,
  );
  const models = React.useMemo(
    () =>
      palette.mode === "models" && settings.data
        ? visibleModelEntries(
            createModelEntries(
              providers.data ?? [],
              modelInfoByValue(providers.data ?? [], modelInfo.data),
            ),
            settings.data?.hiddenModelsByProvider,
          )
        : [],
    [palette.mode, providers.data, settings.data, modelInfo.data],
  );
  const unavailableModelProviders = React.useMemo(
    () =>
      palette.mode === "models"
        ? (providers.data ?? []).filter((provider) => !isUsable(provider))
        : NO_PROVIDERS,
    [palette.mode, providers.data],
  );
  // Not memoized: which commands something on screen handles changes as views mount.
  const rootCommands =
    palette.mode === "root"
      ? (() => {
          const recentOrder = new Map(recentCommands.map((id, index) => [id, index]));
          return paletteCommands(capabilities, canExecute).sort(
            (left, right) =>
              (recentOrder.get(left.id) ?? Number.POSITIVE_INFINITY) -
              (recentOrder.get(right.id) ?? Number.POSITIVE_INFINITY),
          );
        })()
      : [];
  const bots = useQuery({
    queryKey: [...queryKeys.bots, "active"],
    queryFn: () => botsApi.list(false),
    enabled: capabilities.bots && palette.open && palette.mode === "bots",
  });
  const botResults = React.useMemo(
    () =>
      palette.mode === "bots"
        ? (bots.data ?? []).map((bot) => ({
            bot,
            result: paletteResult(`bot:${bot.id}`, bot.name, [bot.description ?? ""]),
          }))
        : [],
    [bots.data, palette.mode],
  );
  // Hidden No workspace records all read as the Chats group, never their
  // disambiguated internal identifiers; visible workspaces keep stable labels.
  const workspaceNamesById = React.useMemo(() => {
    const names = new Map(workspaceDisplayNameMap(workspaces.filter((w) => !isNoWorkspace(w))));
    for (const workspace of workspaces) {
      if (isNoWorkspace(workspace)) names.set(workspace.id, NO_WORKSPACE_GROUP_LABEL);
    }
    return names;
  }, [workspaces]);
  // The unscoped chat list includes Assistant threads and chats whose
  // workspace record was removed; only ordinary chats in existing workspaces
  // are openable in the main window's chat search.
  const openableChats = React.useMemo(() => {
    const workspaceIds = new Set(workspaces.map((workspace) => workspace.id));
    return (allChats.data ?? []).filter(
      (chat) =>
        isUserVisibleChat(chat) && workspaceIds.has(persistedChatWorkspaceId(chat.workspaceId)),
    );
  }, [allChats.data, workspaces]);
  // Chats match on title, workspace name, exact/prefix ID, and pasted aiden://chat/<id> links.
  // Dates stay out of keywords so a day number doesn't match every chat from that date.
  const chatResults = React.useMemo(
    () =>
      palette.mode === "chats"
        ? openableChats.map((chat) => {
            const workspaceName = chat.workspaceId
              ? (workspaceNamesById.get(chat.workspaceId) ?? "")
              : "";
            return {
              chat,
              workspaceName,
              result: paletteResult(
                `chat:${chat.id}`,
                chat.title,
                workspaceName ? [workspaceName] : [],
              ),
            };
          })
        : [],
    [openableChats, palette.mode, workspaceNamesById],
  );
  const modelRows = React.useMemo(
    () =>
      palette.mode === "models"
        ? [
            ...models.map((entry) => ({
              kind: "model" as const,
              entry,
              result: paletteResult(
                `model:${entry.value}`,
                entry.label,
                [entry.model, entry.providerLabel],
                {
                  disabled: busy,
                },
              ),
            })),
            ...unavailableModelProviders.map((provider) => ({
              kind: "unavailable" as const,
              provider,
              result: paletteResult(
                `unavailable-provider:${provider.id}`,
                `${provider.label} models`,
                [...provider.models, "unavailable setup provider"],
              ),
            })),
          ]
        : [],
    [models, unavailableModelProviders, busy, palette.mode],
  );
  const providerResults = React.useMemo(
    () =>
      palette.mode === "providers"
        ? (providers.data ?? []).map((provider) => ({
            provider,
            result: paletteResult(`provider:${provider.id}`, provider.label, [
              provider.id,
              "manage connection models",
            ]),
          }))
        : [],
    [palette.mode, providers.data],
  );
  const appearanceResults =
    (palette.mode === "root" && query.trim()) || palette.mode === "settings"
      ? [
          { mode: "system" as const, title: "Follow system appearance", icon: Palette },
          { mode: "light" as const, title: "Use light appearance", icon: Sun },
          { mode: "dark" as const, title: "Use dark appearance", icon: Moon },
        ].map((item) => ({
          kind: "appearance" as const,
          ...item,
          result: paletteResult(`appearance:${item.mode}`, item.title, ["theme"], {
            disabled: busy,
          }),
        }))
      : [];
  const rootRows =
    palette.mode === "root"
      ? [
          ...rootCommands.map((definition) => ({
            kind: "command" as const,
            definition,
            result: paletteResult(
              `command:${definition.id}`,
              definition.title,
              [definition.description, ...definition.keywords],
              { disabled: !canExecute(definition.id) },
            ),
          })),
          // Appearance rows also answer a typed search at the top level ("dark").
          ...(query.trim() ? appearanceResults : []),
        ]
      : [];
  const newChatResult = paletteResult("new-chat", "New chat", ["conversation"], {
    disabled: !canExecute("chat.new"),
  });
  const workspaceResults = React.useMemo(
    () =>
      palette.mode === "newChatIn"
        ? newChatWorkspaceChoices(workspaces, allChats.data ?? [], activeId).map((choice) => {
            const name = workspaceDisplayName(choice.workspace, workspaces);
            return {
              ...choice,
              name,
              // The folder path matches without being highlighted.
              result: paletteResult(`new-chat-in:${choice.workspace.id}`, name, [
                choice.workspace.name,
                choice.workspace.folderPath ?? "",
              ]),
            };
          })
        : [],
    [activeId, allChats.data, palette.mode, workspaces],
  );
  const noWorkspaceHomeId = noWorkspaceHome(workspaces)?.id;
  const noWorkspaceCurrent = isNoWorkspace(
    workspaces.find((workspace) => workspace.id === activeId),
  );
  const noWorkspaceResult = paletteResult("no-workspace", NO_WORKSPACE_LABEL, [
    "just chat global settings",
  ]);
  const openFolderResult = paletteResult("open-folder", "Open folder…", [
    "add workspace directory",
  ]);
  const cloneResult = paletteResult("clone", "Clone repository…", ["git url github"]);
  // A typed path (`/`, `~`, `.`) is answered by one row: select, open or create.
  const pathIntake = useWorkspacePathIntake(query, {
    enabled: choosingWorkspace,
    relativeToWorkspaceId: activeId,
    workspaces,
  });
  const openPathRow = useOpenWorkspacePathRow(activeId);
  const pathRow = pathIntake.row;
  const pathRowResult =
    pathRow && pathRow.action !== "invalid"
      ? paletteResult(`path:${pathRow.action}:${pathRow.input}`, pathRow.label)
      : null;
  const chatRetryResult = paletteResult("retry-chats", "Chats could not be loaded", [], {
    forceMount: true,
  });
  const modelRetryResult = paletteResult("retry-models", "Models could not be loaded", [], {
    forceMount: true,
  });
  const providerRetryResult = paletteResult(
    "retry-providers",
    "Providers could not be loaded",
    [],
    {
      forceMount: true,
    },
  );
  const refreshResult = paletteResult(
    "refresh-providers",
    "Refresh provider catalogs",
    ["model update"],
    {
      disabled: busy,
    },
  );
  const settingsRows =
    palette.mode === "settings"
      ? (() => {
          const settingsPages = availableSettingsPages(capabilities);
          return [
            ...appearanceResults,
            ...availableSettingsDestinations(capabilities).map((destination) => {
              const pageId = pageFor(destination.id).id;
              const pageTitle = settingsPages.find((page) => page.id === pageId)?.title ?? "";
              return {
                kind: "destination" as const,
                destination,
                pageTitle,
                result: paletteResult(
                  `settings:${destination.id}`,
                  destination.paletteTitle ?? settingsTabLabel(destination.id),
                  [destination.title, ...destination.keywords, pageTitle],
                ),
              };
            }),
          ];
        })()
      : [];
  // What the open mode shows, filtered and ranked by what was typed. One
  // inventory owns both rendering and selection, in render order.
  const visible = (result: PaletteResult) => rankPaletteResults([{ result }], query)[0] ?? null;
  const shownRoot = palette.mode === "root" ? rankPaletteResults(rootRows, query) : [];
  const shownBots = React.useMemo(
    () => (palette.mode === "bots" ? rankPaletteResults(botResults, query) : []),
    [botResults, palette.mode, query],
  );
  const matchedChats = React.useMemo(
    () => (palette.mode === "chats" ? rankChatPaletteResults(chatResults, query, activeId) : []),
    [activeId, chatResults, palette.mode, query],
  );
  const missingDeepLinkChat =
    palette.mode === "chats" &&
    !allChats.isLoading &&
    !allChats.isError &&
    matchedChats.length === 0 &&
    parseChatDeepLink(query.trim()) !== null;
  const chatLimit = useListLimit(CHAT_RESULTS_PAGE, `${palette.open}:${palette.mode}:${query}`);
  const chatPage = limitRows([matchedChats], chatLimit.limit);
  const shownChats = chatPage.sections[0];
  const showMoreChats =
    chatPage.hidden > 0 ? showMoreLabel(chatPage.hidden, CHAT_RESULTS_PAGE) : null;
  const showMoreChatsResult = showMoreChats
    ? paletteResult("show-more-chats", showMoreChats.title)
    : null;
  const matchedModels = React.useMemo(
    () => (palette.mode === "models" ? rankPaletteResults(modelRows, query) : []),
    [modelRows, palette.mode, query],
  );
  const modelLimit = useListLimit(MODEL_RESULTS_PAGE, `${palette.open}:${palette.mode}:${query}`);
  const modelPage = limitRows(
    [matchedModels],
    modelLimit.limit,
    (row) =>
      row.kind === "model" &&
      row.entry.providerId === currentModel.providerId &&
      row.entry.model === currentModel.model,
  );
  const shownModels = modelPage.sections[0];
  const showMoreModels =
    modelPage.hidden > 0 ? showMoreLabel(modelPage.hidden, MODEL_RESULTS_PAGE) : null;
  const showMoreModelsResult = showMoreModels
    ? paletteResult("show-more-models", showMoreModels.title)
    : null;
  const shownProviders = React.useMemo(
    () => (palette.mode === "providers" ? rankPaletteResults(providerResults, query) : []),
    [palette.mode, providerResults, query],
  );
  const shownWorkspaces = React.useMemo(
    () => (palette.mode === "newChatIn" ? rankPaletteResults(workspaceResults, query) : []),
    [palette.mode, query, workspaceResults],
  );
  const shownSettings = palette.mode === "settings" ? rankPaletteResults(settingsRows, query) : [];
  const shownNewChat = palette.mode === "chats" ? visible(newChatResult) : null;
  const shownNoWorkspace =
    palette.mode === "newChatIn" && noWorkspaceHomeId ? visible(noWorkspaceResult) : null;
  const shownOpenFolder = palette.mode === "newChatIn" ? visible(openFolderResult) : null;
  const shownClone = palette.mode === "newChatIn" ? visible(cloneResult) : null;
  const shownRefresh = palette.mode === "providers" ? visible(refreshResult) : null;
  const results = (rows: ReadonlyArray<{ result: PaletteResult } | null>) =>
    rows.flatMap((row) => (row ? [row.result] : []));
  const resultsByMode: Record<CommandPaletteMode, PaletteResult[]> = {
    root: results(shownRoot),
    bots: results(shownBots),
    chats: [
      ...results([shownNewChat]),
      ...(allChats.isError ? [chatRetryResult] : []),
      ...results(shownChats),
      ...(showMoreChatsResult ? [showMoreChatsResult] : []),
    ],
    newChatIn: pathIntake.pathQuery
      ? pathRowResult
        ? [pathRowResult]
        : []
      : results([...shownWorkspaces, shownNoWorkspace, shownOpenFolder, shownClone]),
    models: providers.isLoading
      ? []
      : providers.isError
        ? [modelRetryResult]
        : [...results(shownModels), ...(showMoreModelsResult ? [showMoreModelsResult] : [])],
    providers: [
      ...results([shownRefresh]),
      ...(providers.isError ? [providerRetryResult] : []),
      ...results(shownProviders),
    ],
    settings: results(shownSettings),
  };
  const currentResults = resultsByMode[palette.mode];
  const selectedResultValue = reconcilePaletteResult(activeResult, currentResults);
  const [announcement] = useDebouncedAnnouncement(
    palette.mode === "newChatIn" && pathIntake.pathQuery
      ? ""
      : resultCountMessage(
          currentResults.filter((result) => !result.forceMount).length +
            // The Show more row stands for the items it leaves out.
            (palette.mode === "chats" && showMoreChatsResult ? chatPage.hidden - 1 : 0) +
            (palette.mode === "models" && showMoreModelsResult ? modelPage.hidden - 1 : 0),
          query,
        ),
    500,
  );
  React.useLayoutEffect(() => {
    // Persist a fallback too, so a removed result cannot reclaim selection if it
    // later reappears. Do not overwrite a newer keyboard/pointer selection.
    if (selectedResultValue !== activeResult) {
      setActiveResult((current) => (current === activeResult ? selectedResultValue : current));
    }
  }, [activeResult, selectedResultValue]);
  const appearanceMode = normalizeAppearanceConfig(
    settings.data?.appearance ?? createDefaultAppearanceConfig(),
  ).mode;

  React.useEffect(() => {
    if (palette.open) setQuery("");
  }, [palette.mode, palette.open]);

  const close = React.useCallback(() => palette.setOpen(false), [palette]);
  const rememberCommand = React.useCallback((commandId: CommandId) => {
    setRecentCommands((current) => {
      const next = recordRecentCommand(current, commandId);
      persistRecentCommands(localStorage, next);
      return next;
    });
  }, []);
  const allowNavigation = React.useCallback(() => {
    if (!navigationBlockedReason) return true;
    toast.info(navigationBlockedReason);
    return false;
  }, [navigationBlockedReason]);
  const enterMode = React.useCallback(
    (mode: CommandPaletteMode) => {
      setQuery("");
      palette.openMode(mode);
    },
    [palette],
  );
  const runCommand = React.useCallback(
    (commandId: CommandId) => {
      rememberCommand(commandId);
      if (commandId === "chat.search") return enterMode("chats");
      if (commandId === "chat.newIn") return enterMode("newChatIn");
      if (commandId === "model.change") return enterMode("models");
      if (commandId === "provider.manage") return enterMode("providers");
      if (commandId === "settings.search") return enterMode("settings");
      if (commandId === "bots.search") return enterMode("bots");
      close();
      requestAnimationFrame(() => execute(commandId));
    },
    [close, enterMode, execute, rememberCommand],
  );

  const openChat = async (chatId: string) => {
    if (!allowNavigation()) return;
    rememberCommand("chat.search");
    close();
    await navigate({ to: "/chat/$chatId", params: { chatId } });
  };

  // ⌥↵ on a New chat in… row opens the draft with New worktree selected.
  const newWorktreeKeyRef = React.useRef(false);
  const startChatIn = (workspaceId: string) => {
    const newWorktree = newWorktreeKeyRef.current;
    newWorktreeKeyRef.current = false;
    if (!allowNavigation()) return;
    rememberCommand("chat.newIn");
    close();
    void newChat
      .openNewChatIn(workspaceId, newWorktree ? { newWorktree } : undefined)
      .catch((error: unknown) => {
        toast.error(error instanceof Error ? error.message : "Aiden could not start a chat there.");
      });
  };

  const openFolderForChat = () => {
    if (!allowNavigation()) return;
    rememberCommand("chat.newIn");
    close();
    void newChat.openFolderForNewChat().catch((error: unknown) => {
      toast.error(error instanceof Error ? error.message : "Aiden could not open that folder.");
    });
  };

  const cloneForChat = () => {
    if (!allowNavigation()) return;
    rememberCommand("chat.newIn");
    close();
    void newChat.cloneRepositoryForNewChat().catch((error: unknown) => {
      toast.error(error instanceof Error ? error.message : "Aiden could not start a chat there.");
    });
  };

  const choosePathRow = (row: WorkspacePathRow) => {
    if (row.action === "invalid") return;
    if (row.action === "select") {
      startChatIn(row.workspaceId);
      return;
    }
    if (!allowNavigation()) return;
    rememberCommand("chat.newIn");
    close();
    void openPathRow(row)
      .then((workspace) => newChat.openNewChatIn(workspace.id))
      .catch((error: unknown) => {
        toast.error(error instanceof Error ? error.message : "Aiden could not open that folder.");
      });
  };

  const selectModel = async (providerId: string, model: string) => {
    const epoch = ++modelSelectionEpoch.current;
    const selectionRevision = readModelSelectionRevision();
    const targetChatId = readActiveChatModelTarget()?.chatId;
    // This action belongs to the palette session where the click happened.
    // Close that session synchronously so a delayed provider revalidation
    // cannot close a newer session the user opens while this work is pending.
    close();
    setBusy(true);
    try {
      const latest = await providersApi.list();
      if (
        epoch !== modelSelectionEpoch.current ||
        selectionRevision !== readModelSelectionRevision()
      )
        return;
      queryClient.setQueryData(queryKeys.providers, latest);
      const provider = latest.find((candidate) => candidate.id === providerId);
      if (!provider || !isUsable(provider) || !provider.models.includes(model)) {
        toast.error("That model is no longer available. The model list has been refreshed.");
        return;
      }
      if (targetChatId) {
        // The pick belongs to the chat that was open; drop it if that chat closed.
        const target = readActiveChatModelTarget();
        if (target?.chatId !== targetChatId) return;
        target.select(providerId, model);
      } else {
        selection.select(providerId, model);
      }
      rememberCommand("model.change");
      toast.success(`Model changed to ${model}`);
    } catch (error) {
      if (epoch !== modelSelectionEpoch.current) return;
      toast.error(error instanceof Error ? error.message : "The model could not be selected.");
    } finally {
      if (epoch === modelSelectionEpoch.current) setBusy(false);
    }
  };

  const refreshProviders = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const result = await providersApi.refresh();
      queryClient.setQueryData(queryKeys.providers, result.providers);
      if (result.errors.length > 0) {
        toast.warning(
          `${result.providers.length > 0 ? "Available catalogs refreshed; " : ""}${result.errors.length} provider catalog${result.errors.length === 1 ? "" : "s"} kept cached models.`,
        );
      } else {
        toast.success("Provider model catalogs refreshed");
      }
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Providers could not be refreshed.");
    } finally {
      setBusy(false);
    }
  };

  const setAppearance = async (mode: AppearanceMode) => {
    if (busy) return;
    const revision = beginAppearanceIntent();
    // Persist in the background after dismissing the originating session.
    // Never close later: the user may have reopened Command-K meanwhile.
    close();
    setBusy(true);
    try {
      await runAppearanceIntent(revision, async (isCurrent) => {
        let previousAppearance: ReturnType<typeof normalizeAppearanceConfig> | null = null;
        let persisted = false;
        try {
          const currentSettings = await settingsApi.get();
          if (!isCurrent()) return;
          previousAppearance = normalizeAppearanceConfig(
            readCachedAppearance() ?? currentSettings.appearance ?? createDefaultAppearanceConfig(),
          );
          const appearance = {
            ...previousAppearance,
            mode,
          };
          await settingsApi.previewAppearance(appearance);
          if (!isCurrent()) return;
          await settingsApi.set({ appearance });
          persisted = true;
          if (!isCurrent()) return;
          await window.aidenAPI.nativeTheme.setThemeSource(mode);
          if (!isCurrent()) {
            const latest = readCachedAppearance();
            if (latest) {
              await window.aidenAPI.nativeTheme.setThemeSource(latest.mode);
            }
            return;
          }
          const native = await window.aidenAPI.nativeTheme.getInfo();
          if (!isCurrent()) return;
          applyAppearanceConfig(
            appearance,
            native.shouldUseDarkColors,
            native.shouldUseHighContrastColors === true,
          );
          await queryClient.invalidateQueries({ queryKey: queryKeys.settings });
          if (!isCurrent()) return;
          toast.success(
            mode === "system"
              ? "Appearance now follows the system"
              : `${mode === "dark" ? "Dark" : "Light"} appearance enabled`,
          );
        } catch (error) {
          if (!isCurrent()) return;
          let rollbackError: unknown = null;
          if (!persisted && previousAppearance) {
            try {
              await settingsApi.previewAppearance(previousAppearance);
            } catch (reason) {
              rollbackError = reason;
            }
          } else if (persisted && previousAppearance) {
            try {
              await settingsApi.set({ appearance: previousAppearance });
              if (!isCurrent()) return;
              await window.aidenAPI.nativeTheme.setThemeSource(previousAppearance.mode);
              if (!isCurrent()) return;
              const native = await window.aidenAPI.nativeTheme.getInfo();
              if (!isCurrent()) return;
              applyAppearanceConfig(
                previousAppearance,
                native.shouldUseDarkColors,
                native.shouldUseHighContrastColors === true,
              );
              await queryClient.invalidateQueries({ queryKey: queryKeys.settings });
              if (!isCurrent()) return;
            } catch (reason) {
              rollbackError = reason;
            }
          }
          if (!isCurrent()) return;
          const message =
            error instanceof Error ? error.message : "Appearance could not be changed.";
          toast.error(
            rollbackError
              ? `${message} The previous appearance could not be restored; reopen Appearance settings.`
              : message,
          );
          announceAppearanceIntentFailure(revision);
        }
      });
    } finally {
      setBusy(false);
    }
  };

  return (
    <DialogPrimitive.Root open={palette.open} onOpenChange={palette.setOpen}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay
          data-slot="dialog-overlay"
          className="fixed inset-0 z-50 bg-transparent"
        />
        <DialogPrimitive.Content
          data-slot="dialog-content"
          data-command-palette-content
          aria-describedby={undefined}
          className="fixed left-1/2 top-[16vh] z-50 w-[min(92vw,640px)] -translate-x-1/2 overflow-hidden rounded-dialog bg-popover shadow-modal outline-none"
          onOpenAutoFocus={(event) => {
            event.preventDefault();
            requestAnimationFrame(() =>
              document.querySelector<HTMLInputElement>("[data-command-palette-input]")?.focus(),
            );
          }}
          onEscapeKeyDown={keepOpenWhileComposing((event) => {
            if (palette.mode === "root") return;
            event.preventDefault();
            enterMode("root");
          })}
        >
          <DialogPrimitive.Title className="sr-only">
            {MODE_LABELS[palette.mode]}
          </DialogPrimitive.Title>
          <Command
            value={selectedResultValue}
            onValueChange={setActiveResult}
            className="min-h-[420px] [&_[cmdk-item][data-selected=true]]:bg-control"
            // Rows are filtered and ranked here (rankPaletteResults), in render order.
            shouldFilter={false}
          >
            <div className="flex h-10 items-center px-3">
              {palette.mode === "root" ? (
                <span className="mr-2 flex size-6 items-center justify-center rounded-menu bg-control text-secondary">
                  <Keyboard className="size-3.5" aria-hidden="true" />
                </span>
              ) : (
                <Button
                  variant="transparent"
                  size="small"
                  iconOnly
                  onClick={() => enterMode("root")}
                  className="mr-1 text-secondary"
                  aria-label="Back to commands"
                >
                  <ArrowLeft className="size-4" aria-hidden="true" />
                </Button>
              )}
              <span className="text-small-strong text-secondary">{MODE_LABELS[palette.mode]}</span>
              <span className="mx-2 text-tertiary">/</span>
              <span className="truncate text-small text-tertiary">
                {palette.mode === "chats"
                  ? "All workspaces"
                  : activeId
                    ? "Active workspace"
                    : "Aiden"}
              </span>
              <Kbd className="ml-auto text-tertiary">Esc</Kbd>
            </div>
            <CommandInput
              data-command-palette-input
              containerClassName="px-4"
              showSeparator={false}
              value={query}
              onValueChange={setQuery}
              placeholder={
                palette.mode === "root"
                  ? "Search commands, chats, models, providers, or settings…"
                  : palette.mode === "newChatIn"
                    ? "Search workspaces or paste a path…"
                    : `Search ${MODE_LABELS[palette.mode].toLocaleLowerCase()}…`
              }
              aria-label={
                palette.mode === "newChatIn"
                  ? "Search workspaces"
                  : `Search ${MODE_LABELS[palette.mode].toLocaleLowerCase()}`
              }
              className="h-11"
              onKeyDown={(event) => {
                // Read by the row cmdk selects for this Enter, right after this handler.
                newWorktreeKeyRef.current =
                  palette.mode === "newChatIn" && event.key === "Enter" && event.altKey;
                if (
                  palette.mode !== "root" &&
                  query.length === 0 &&
                  (event.key === "Backspace" || event.key === "ArrowLeft")
                ) {
                  event.preventDefault();
                  enterMode("root");
                }
              }}
            />
            <CommandList className="h-[320px] max-h-[min(320px,calc(100vh-12rem))] p-2">
              {palette.mode === "newChatIn" &&
              pathIntake.pathQuery ? null : missingDeepLinkChat ? null : (
                <CommandEmpty>
                  <Search className="mx-auto mb-2 size-5 text-tertiary" />
                  No{" "}
                  {palette.mode === "newChatIn"
                    ? "workspaces"
                    : MODE_LABELS[palette.mode].toLocaleLowerCase()}{" "}
                  match “{query.trim()}”.
                </CommandEmpty>
              )}

              {shownRoot.map((row) => {
                if (row.kind === "appearance") {
                  const item = row;
                  return (
                    <PaletteResultItem
                      key={item.mode}
                      result={item.result}
                      onSelect={() => void setAppearance(item.mode)}
                      aria-current={appearanceMode === item.mode ? "true" : undefined}
                    >
                      <item.icon className="size-4 shrink-0 text-secondary" />
                      <span className="min-w-0 flex-1 truncate">
                        <MatchText text={item.title} ranges={item.ranges} />
                      </span>
                      {appearanceMode === item.mode ? (
                        <>
                          <span className="sr-only">Current</span>
                          <Check aria-hidden="true" className="ml-auto size-4 text-accent-text" />
                        </>
                      ) : null}
                    </PaletteResultItem>
                  );
                }
                const { definition } = row;
                const Icon = CATEGORY_ICON[definition.category];
                const opensMode = [
                  "bots.search",
                  "chat.search",
                  "chat.newIn",
                  "model.change",
                  "provider.manage",
                  "settings.search",
                ].includes(definition.id);
                return (
                  <PaletteResultItem
                    key={definition.id}
                    result={row.result}
                    onSelect={() => runCommand(definition.id)}
                    aria-keyshortcuts={ariaKeyShortcut(binding(definition.id))}
                  >
                    <Icon className="size-4 shrink-0 text-secondary" />
                    <span className="min-w-0 flex-1 truncate">
                      <MatchText text={definition.title} ranges={row.ranges} />
                    </span>
                    {opensMode ? (
                      <ChevronRight className="size-4 shrink-0 text-tertiary" />
                    ) : (
                      <Shortcut commandId={definition.id} />
                    )}
                  </PaletteResultItem>
                );
              })}

              {palette.mode === "bots" ? (
                <>
                  {bots.isLoading ? <LoadingRow label="Loading Bots" /> : null}
                  {shownBots.map(({ bot, result, ranges }) => (
                    <PaletteResultItem
                      key={bot.id}
                      result={result}
                      onSelect={() => {
                        if (!allowNavigation()) return;
                        rememberCommand("bots.search");
                        close();
                        void navigate(botChatPath(bot.id));
                      }}
                    >
                      <Bot className="size-4 shrink-0 text-secondary" />
                      <span className="min-w-0 flex-1 truncate">
                        <MatchText text={bot.name} ranges={ranges} />
                      </span>
                      {bot.description ? <ItemDetail>{bot.description}</ItemDetail> : null}
                    </PaletteResultItem>
                  ))}
                </>
              ) : null}

              {palette.mode === "chats" ? (
                <>
                  {shownNewChat ? (
                    <PaletteResultItem
                      result={newChatResult}
                      onSelect={() => runCommand("chat.new")}
                      aria-keyshortcuts={ariaKeyShortcut(binding("chat.new"))}
                      className="mb-1"
                    >
                      <MessageSquare className="size-4 text-secondary" />
                      <span>
                        <MatchText text={newChatResult.title} ranges={shownNewChat.ranges} />
                      </span>
                      {canExecute("chat.new") ? (
                        <Shortcut commandId="chat.new" />
                      ) : (
                        <ItemDetail>Open a workspace first</ItemDetail>
                      )}
                    </PaletteResultItem>
                  ) : null}
                  {allChats.isLoading ? <LoadingRow label="Loading chats" /> : null}
                  {allChats.isError ? (
                    <RetryRow result={chatRetryResult} onSelect={() => void allChats.refetch()} />
                  ) : null}
                  {missingDeepLinkChat ? (
                    <p
                      role="status"
                      data-chat-deep-link-missing
                      className="flex items-start gap-2 px-3 py-3 text-small text-secondary"
                    >
                      <CircleAlert className="mt-px size-4 shrink-0 text-tertiary" />
                      <span className="min-w-0 flex-1">
                        No saved chat matches that link. Check that the link points to a chat on
                        this computer.
                      </span>
                    </p>
                  ) : null}
                  {shownChats.map(({ chat, workspaceName, result, ranges }) => (
                    <PaletteResultItem
                      key={chat.id}
                      result={result}
                      onSelect={() => void openChat(chat.id)}
                    >
                      <Clock3 className="size-4 shrink-0 text-secondary" />
                      <span className="flex min-w-0 flex-1 items-baseline gap-2">
                        <span className="min-w-0 shrink truncate">
                          <MatchText text={chat.title} ranges={ranges} />
                        </span>
                        {workspaceName ? (
                          <span className="min-w-0 truncate text-small text-tertiary">
                            {workspaceName}
                          </span>
                        ) : null}
                      </span>
                      <ItemDetail>{new Date(chat.updatedAt).toLocaleDateString()}</ItemDetail>
                    </PaletteResultItem>
                  ))}
                  {showMoreChats || chatLimit.grown ? (
                    // Stays mounted, hidden, once every chat is shown (see useListLimit).
                    <PaletteResultItem
                      result={showMoreChatsResult ?? SHOWN_ALL_CHATS}
                      hidden={!showMoreChats}
                      aria-label={showMoreChats?.label}
                      onSelect={() => {
                        // Keep the keyboard where it was: the first chat revealed
                        // takes this row's place.
                        if (chatPage.next) setActiveResult(chatPage.next.result.identity);
                        chatLimit.showMore();
                      }}
                    >
                      <Ellipsis className="size-4 shrink-0 text-secondary" />
                      <span className="min-w-0 flex-1 truncate">{showMoreChats?.title}</span>
                      <ItemDetail>{showMoreChats?.detail}</ItemDetail>
                    </PaletteResultItem>
                  ) : null}
                </>
              ) : null}

              {palette.mode === "newChatIn" && pathIntake.pathQuery ? (
                pathRow && pathRowResult && pathRow.action !== "invalid" ? (
                  <PaletteResultItem
                    result={pathRowResult}
                    onSelect={() => choosePathRow(pathRow)}
                    data-path-row={pathRow.action}
                  >
                    {pathRow.action === "select" ? (
                      <Folder className="size-4 shrink-0 text-secondary" />
                    ) : (
                      <FolderPlus className="size-4 shrink-0 text-secondary" />
                    )}
                    <span className="min-w-0 flex-1 truncate" title={pathRow.path}>
                      {pathRow.label}
                    </span>
                    {pathRow.action !== "create" && pathRow.detail ? (
                      <ItemDetail>{pathRow.detail}</ItemDetail>
                    ) : null}
                  </PaletteResultItem>
                ) : pathRow?.action === "invalid" ? (
                  <p
                    role="status"
                    data-path-row="invalid"
                    className="flex items-start gap-2 px-3 py-3 text-small text-secondary"
                  >
                    <CircleAlert className="mt-px size-4 shrink-0 text-tertiary" />
                    <span className="min-w-0 flex-1">{pathRow.message}</span>
                  </p>
                ) : (
                  <p
                    role="status"
                    className="flex items-center gap-2 px-3 py-3 text-small text-tertiary"
                  >
                    Checking path…
                  </p>
                )
              ) : palette.mode === "newChatIn" ? (
                <>
                  {shownWorkspaces.map(({ workspace, name, current, result, ranges }) => (
                    <PaletteResultItem
                      key={workspace.id}
                      result={result}
                      onSelect={() => startChatIn(workspace.id)}
                      aria-current={current ? "true" : undefined}
                    >
                      <Folder className="size-4 shrink-0 text-secondary" />
                      <span className="flex min-w-0 flex-1 items-baseline gap-2">
                        <span className="min-w-0 shrink truncate">
                          <MatchText text={name} ranges={ranges} />
                        </span>
                        {workspace.folderPath ? (
                          <span
                            className="min-w-0 flex-1 truncate text-small text-tertiary"
                            title={workspace.folderPath}
                          >
                            {formatWorkspacePath(
                              workspace.folderPath,
                              pathPreferences.workspacePathFormat,
                              48,
                            )}
                          </span>
                        ) : null}
                      </span>
                      {current ? (
                        <span className="shrink-0 text-small text-tertiary">current</span>
                      ) : null}
                    </PaletteResultItem>
                  ))}
                  {noWorkspaceHomeId && shownNoWorkspace ? (
                    <PaletteResultItem
                      result={noWorkspaceResult}
                      onSelect={() => startChatIn(noWorkspaceHomeId)}
                      aria-current={noWorkspaceCurrent ? "true" : undefined}
                      className="mt-1"
                    >
                      <MessageCircle className="size-4 shrink-0 text-secondary" />
                      <span className="flex min-w-0 flex-1 items-baseline gap-2">
                        <span className="min-w-0 shrink truncate">
                          <MatchText text={NO_WORKSPACE_LABEL} ranges={shownNoWorkspace.ranges} />
                        </span>
                        <span className="min-w-0 flex-1 truncate text-small text-tertiary">
                          Just chat, with your global settings
                        </span>
                      </span>
                      {noWorkspaceCurrent ? (
                        <span className="shrink-0 text-small text-tertiary">current</span>
                      ) : null}
                    </PaletteResultItem>
                  ) : null}
                  {shownOpenFolder ? (
                    <PaletteResultItem
                      result={openFolderResult}
                      onSelect={openFolderForChat}
                      className={shownNoWorkspace ? undefined : "mt-1"}
                    >
                      <FolderPlus className="size-4 shrink-0 text-secondary" />
                      <span className="min-w-0 flex-1 truncate">
                        <MatchText text={openFolderResult.title} ranges={shownOpenFolder.ranges} />
                      </span>
                      <Shortcut commandId="workspace.openFolder" />
                    </PaletteResultItem>
                  ) : null}
                  {shownClone ? (
                    <PaletteResultItem result={cloneResult} onSelect={cloneForChat}>
                      <FolderDown className="size-4 shrink-0 text-secondary" />
                      <span className="min-w-0 flex-1 truncate">
                        <MatchText text={cloneResult.title} ranges={shownClone.ranges} />
                      </span>
                    </PaletteResultItem>
                  ) : null}
                </>
              ) : null}

              {palette.mode === "models" ? (
                providers.isLoading ? (
                  <LoadingRow label="Loading models" />
                ) : providers.isError ? (
                  <RetryRow result={modelRetryResult} onSelect={() => void providers.refetch()} />
                ) : (
                  <>
                    {shownModels.map((row) => {
                      if (row.kind === "unavailable") {
                        const { provider } = row;
                        return (
                          <PaletteResultItem
                            key={`unavailable-${provider.id}`}
                            result={row.result}
                            onSelect={() => {
                              if (!allowNavigation()) return;
                              rememberCommand("model.change");
                              close();
                              void navigate(settingsLocation("providers", router.state.location));
                            }}
                          >
                            <ProviderIcon
                              providerId={provider.id}
                              providerLabel={provider.label}
                              artwork={provider.artwork}
                              className="size-4 text-secondary"
                            />
                            <span className="min-w-0 flex-1 truncate">
                              <MatchText text={row.result.title} ranges={row.ranges} />
                            </span>
                            <ItemDetail>
                              {provider.models.length > 0 ? "Setup needed" : "No models available"}
                            </ItemDetail>
                            <ChevronRight className="size-4 shrink-0 text-tertiary" />
                          </PaletteResultItem>
                        );
                      }
                      const { entry } = row;
                      const selected =
                        currentModel.providerId === entry.providerId &&
                        currentModel.model === entry.model;
                      return (
                        <PaletteResultItem
                          key={entry.value}
                          result={row.result}
                          onSelect={() => void selectModel(entry.providerId, entry.model)}
                          aria-current={selected ? "true" : undefined}
                        >
                          <ProviderIcon
                            providerId={entry.providerId}
                            providerLabel={entry.providerLabel}
                            modelId={entry.model}
                            artwork={entry.providerArtwork}
                            className="size-4 text-secondary"
                          />
                          <span className="min-w-0 flex-1 truncate">
                            <MatchText text={entry.label} ranges={row.ranges} />
                          </span>
                          <ItemDetail>{entry.providerLabel}</ItemDetail>
                          {selected ? (
                            <>
                              <span className="sr-only">Current</span>
                              <Check
                                aria-hidden="true"
                                className="size-4 shrink-0 text-accent-text"
                              />
                            </>
                          ) : null}
                        </PaletteResultItem>
                      );
                    })}
                    {showMoreModels || modelLimit.grown ? (
                      // Stays mounted, hidden, once every model is shown (see useListLimit).
                      <PaletteResultItem
                        result={showMoreModelsResult ?? SHOWN_ALL_MODELS}
                        hidden={!showMoreModels}
                        aria-label={showMoreModels?.label}
                        onSelect={() => {
                          if (modelPage.next) setActiveResult(modelPage.next.result.identity);
                          modelLimit.showMore();
                        }}
                      >
                        <Ellipsis className="size-4 shrink-0 text-secondary" />
                        <span className="min-w-0 flex-1 truncate">{showMoreModels?.title}</span>
                        <ItemDetail>{showMoreModels?.detail}</ItemDetail>
                      </PaletteResultItem>
                    ) : null}
                  </>
                )
              ) : null}

              {palette.mode === "providers" ? (
                <>
                  {shownRefresh ? (
                    <PaletteResultItem
                      result={refreshResult}
                      onSelect={() => void refreshProviders()}
                      className="mb-1"
                    >
                      <RefreshCw
                        className={cn(
                          "size-4 text-secondary",
                          busy && "motion-safe:animate-spin motion-reduce:animate-none",
                        )}
                      />
                      <span>
                        {busy ? (
                          "Refreshing providers…"
                        ) : (
                          <MatchText text={refreshResult.title} ranges={shownRefresh.ranges} />
                        )}
                      </span>
                    </PaletteResultItem>
                  ) : null}
                  {providers.isLoading ? <LoadingRow label="Loading providers" /> : null}
                  {providers.isError ? (
                    <RetryRow
                      result={providerRetryResult}
                      onSelect={() => void providers.refetch()}
                    />
                  ) : null}
                  {shownProviders.map(({ provider, result, ranges }) => (
                    <PaletteResultItem
                      key={provider.id}
                      result={result}
                      onSelect={() => {
                        if (!allowNavigation()) return;
                        close();
                        void navigate(settingsLocation("providers", router.state.location));
                      }}
                    >
                      <ProviderIcon
                        providerId={provider.id}
                        providerLabel={provider.label}
                        artwork={provider.artwork}
                        className="size-4 text-secondary"
                      />
                      <span className="min-w-0 flex-1 truncate">
                        <MatchText text={provider.label} ranges={ranges} />
                      </span>
                      <ItemDetail>
                        {provider.hasKey || !provider.needsKey ? "Connected" : "Setup needed"}
                      </ItemDetail>
                      <ChevronRight className="size-4 shrink-0 text-tertiary" />
                    </PaletteResultItem>
                  ))}
                </>
              ) : null}

              {shownSettings.map((row, index) => {
                if (row.kind === "appearance") {
                  const item = row;
                  return (
                    <PaletteResultItem
                      key={item.mode}
                      result={item.result}
                      onSelect={() => void setAppearance(item.mode)}
                      aria-current={appearanceMode === item.mode ? "true" : undefined}
                      className={cn(!query.trim() && index === 2 && "mb-1")}
                    >
                      <item.icon className="size-4 text-secondary" />
                      <span>
                        <MatchText text={item.title} ranges={item.ranges} />
                      </span>
                      {appearanceMode === item.mode ? (
                        <>
                          <span className="sr-only">Current</span>
                          <Check aria-hidden="true" className="ml-auto size-4 text-accent-text" />
                        </>
                      ) : null}
                    </PaletteResultItem>
                  );
                }
                const { destination, pageTitle } = row;
                return (
                  <PaletteResultItem
                    key={destination.id}
                    result={row.result}
                    onSelect={() => {
                      if (!allowNavigation()) return;
                      close();
                      void navigate(settingsLocation(destination.id, router.state.location));
                    }}
                  >
                    <Settings className="size-4 shrink-0 text-secondary" />
                    <span className="min-w-0 flex-1 truncate">
                      <MatchText text={row.result.title} ranges={row.ranges} />
                    </span>
                    <ItemDetail>{pageTitle}</ItemDetail>
                    <ChevronRight className="size-4 shrink-0 text-tertiary" />
                  </PaletteResultItem>
                );
              })}
            </CommandList>
            <div className="sr-only" aria-live="polite" aria-atomic="true">
              {announcement}
            </div>
            {palette.mode === "newChatIn" ? (
              <p className="px-5 pb-3 pt-1 text-mini text-tertiary" data-new-chat-in-footer>
                ⌥↵ in a new worktree
              </p>
            ) : null}
          </Command>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}

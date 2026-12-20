// The Bot side panel (spec §8) on the C1 workbench shell, beside a Bot's chat:
// calm inspector chrome with a centered Bot hero (avatar + name) and three primary
// pill tabs (Activity, Library, Settings), plus focused sub-views for Memory,
// Routines, Browser (once the Bot's own browser has a tab), and Computer (while
// the Bot has a computer on a Mac with Bot computers). A tab's body mounts the
// first time it is shown, then stays mounted like the workspace views. The panel
// has its own state, id, surface name, width key, focus hand-off and Escape, so
// the workspace Environment panel (suppressed on Bots pages) is never touched.
// Floating over a narrow chat, it repeats a waiting hand-off card's buttons.

import * as React from "react";
import "../settings/settings.css";
import { LiveGuard } from "../../components/live-guard";
import {
  WorkbenchPanel,
  useWorkbenchWidth,
  type WorkbenchTab,
  type WorkbenchView,
} from "../../components/workbench-panel";
import {
  BOT_PANEL_WIDTH_BOUNDS,
  resolveEnvironmentPanelLayout,
} from "../../lib/environment-panel-layout";
import { returnFocus } from "../../lib/focus-return";
import { useLayer } from "../../lib/layer-stack";
import { useBot } from "../../lib/queries-bots";
import { useBotLiveCommitted } from "../../lib/use-bot-live";
import type { BotDefinition } from "../../shared/bots";
import { cn } from "../../lib/ui-utils";
import { useContainerWidth } from "../../lib/use-container-width";
import { BotAdvancedTab, clearUnsavedBotName, getUnsavedBotName } from "./bot-advanced";
import { BotBrowserTab, useBotBrowserPresence } from "./bot-browser-tab";
import { useBotChatHome } from "./bot-bubble-card";
import { BotComputerFloat } from "./bot-computer-float";
import {
  BotComputerSignInReveal,
  BotComputerTab,
  useBotComputer,
  useBotComputerStart,
} from "./bot-computer-tab";
import { BotConnectorWatches } from "./bot-connector-watches";
import { BotEventRoutines } from "./bot-event-routines";
import { BotMemoryContent } from "./bot-memory-page";
import {
  BOT_PANEL_ID,
  BOT_PANEL_TABS,
  BOT_PANEL_WIDTH_KEY,
  useBotPanel,
  type BotPanelTab,
} from "./bot-panel-context";
import { BotPanelFiles } from "./bot-panel-files";
import { BotPanelHandoff } from "./bot-panel-handoff";
import { BOT_PANEL_PRIMARY_TABS, BotPanelHeader, isBotPanelSubView } from "./bot-panel-header";
import { BotPanelOverview } from "./bot-panel-overview";
import { BotRoutines } from "./bot-routines";

/**
 * Wraps a Bot's chat with its side panel. The chat holds the Bot's live
 * subscription for as long as it is shown; the Activity tab shares it.
 */
export function BotWorkbench({ botId, children }: React.PropsWithChildren<{ botId: string }>) {
  const {
    open,
    tab: storedTab,
    fileRequest,
    sectionRequest,
    focusRequest,
    close,
    consumeFocusRequest,
    setTab,
    reveal,
    show,
  } = useBotPanel();
  const bot = useBot(botId).data ?? null;
  // While the Bot is bubbled its chat lives in the bubble: nothing here reads its live feed.
  const { liveHere } = useBotChatHome(botId);
  const revealBrowser = React.useCallback(() => reveal("browser"), [reveal]);
  const revealComputer = React.useCallback(() => reveal("computer"), [reveal]);
  const browser = useBotBrowserPresence(botId, revealBrowser);
  // Once shown, Browser stays while this chat is open, so closing the last tab doesn't move the panel.
  const [browserSeen, setBrowserSeen] = React.useState(false);
  if (browser.hasTabs && !browserSeen) setBrowserSeen(true);
  const browserShown =
    (browser.workspaceId !== null && (browser.hasTabs || browserSeen)) ||
    (!browser.resolved && storedTab === "browser");
  const computer = useBotComputer(botId);
  // Never on a Mac without Bot computers; a stored Computer tab waits for the status before falling back.
  const computerShown =
    computer.supported &&
    (computer.computer !== undefined ||
      (!computer.loaded && !computer.failed && storedTab === "computer"));
  const computerStart = useBotComputerStart({ id: botId, name: bot?.name ?? "this Bot" });
  const [computerFloating, setComputerFloating] = React.useState(false);
  if (computerFloating && !computer.computer) setComputerFloating(false);
  const hidden = (id: BotPanelTab) =>
    (id === "browser" && !browserShown) || (id === "computer" && !computerShown);
  const tab: BotPanelTab = hidden(storedTab) ? "activity" : storedTab;
  const shownTabs = BOT_PANEL_TABS.filter((id) => !hidden(id));

  const containerRef = React.useRef<HTMLDivElement>(null);
  const activeTabRef = React.useRef<HTMLButtonElement | null>(null);
  const backButtonRef = React.useRef<HTMLButtonElement | null>(null);
  const searchButtonRef = React.useRef<HTMLButtonElement | null>(null);
  const focusAfterNavigationRef = React.useRef<"subview" | "primary" | null>(null);
  const containerWidth = useContainerWidth(containerRef);
  const panelWidth = useWorkbenchWidth(BOT_PANEL_WIDTH_KEY, BOT_PANEL_WIDTH_BOUNDS);
  // Beside the chat, reflowing it, wherever the chat keeps a usable column.
  const { width, inline } = resolveEnvironmentPanelLayout(
    panelWidth.preferredWidth,
    containerWidth,
    BOT_PANEL_WIDTH_BOUNDS,
  );
  const [visited, setVisited] = React.useState<ReadonlySet<BotPanelTab>>(() => new Set());
  // Mark the shown tab visited in the same render, so its body never paints a blank frame.
  if (open && !visited.has(tab)) setVisited(new Set([...visited, tab]));

  const [librarySearchOpen, setLibrarySearchOpen] = React.useState(false);
  const [libraryFileOpen, setLibraryFileOpen] = React.useState(false);
  const [librarySearchRequest, setLibrarySearchRequest] = React.useState(0);
  const [nameEdit, setNameEdit] = React.useState<string | null>(() => getUnsavedBotName(botId));
  const lastPrimaryTabRef = React.useRef<BotPanelTab>("activity");
  if (!isBotPanelSubView(tab)) lastPrimaryTabRef.current = tab;

  // Reset inline Library search when switching away from Library.
  React.useEffect(() => {
    if (tab !== "files" && librarySearchOpen) setLibrarySearchOpen(false);
  }, [librarySearchOpen, tab]);

  // A person-initiated open focuses the selected primary tab (or sub-view Back button);
  // wait until the target is mounted so a loading Bot never drops the focus request.
  // A panel restored open at launch does not steal focus.
  const hasBot = bot !== null;
  const openingSettingsDialog =
    tab === "advanced" &&
    sectionRequest !== null &&
    sectionRequest.botId === botId &&
    (sectionRequest.section === "instructions" || sectionRequest.section === "quiet-hours");
  React.useEffect(() => {
    if (!open) return;
    if (openingSettingsDialog) {
      consumeFocusRequest();
      return;
    }
    const frame = requestAnimationFrame(() => {
      const target = isBotPanelSubView(tab) ? backButtonRef.current : activeTabRef.current;
      if (!target) return;
      if (!consumeFocusRequest()) return;
      target.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [open, tab, hasBot, focusRequest, consumeFocusRequest, openingSettingsDialog]);

  // Entering or leaving a sub-view unmounts/hides the clicked trigger; move focus cleanly
  // inside the panel so Escape keeps working and focus never falls to document.body.
  React.useLayoutEffect(() => {
    const pending = focusAfterNavigationRef.current;
    if (!pending) return;
    focusAfterNavigationRef.current = null;
    const target = pending === "subview" ? () => backButtonRef.current : () => activeTabRef.current;
    returnFocus([target], { region: null });
  }, [tab]);

  // Arrow keys in the pill tab strip select a tab; focus follows to the strip's one tab stop.
  React.useEffect(() => {
    const active = document.activeElement;
    if (
      active instanceof HTMLElement &&
      active.getAttribute("role") === "tab" &&
      active.closest(`#${BOT_PANEL_ID}`) &&
      active !== activeTabRef.current
    ) {
      activeTabRef.current?.focus();
    }
  }, [tab]);

  // The workspace's Escape handler is not installed on Bots pages; this one closes the Bot panel.
  useLayer(open, "panel", {
    onEscape: (event) => {
      const active = document.activeElement;
      if (!(active instanceof HTMLElement) || !active.closest(`#${BOT_PANEL_ID}`)) return;
      event.preventDefault();
      close();
    },
  });

  const openSubView = React.useCallback(
    (next: BotPanelTab) => {
      focusAfterNavigationRef.current = "subview";
      setTab(next);
    },
    [setTab],
  );

  const openComputer = React.useCallback(() => {
    // The person choosing Computer starts a stopped computer; a tab restored at launch never does.
    if (computer.computer?.state === "stopped") computerStart.start();
    openSubView("computer");
  }, [computer.computer?.state, computerStart, openSubView]);

  const handleSelectTab = React.useCallback(
    (next: BotPanelTab) => {
      if (next === "computer" && tab !== "computer" && computer.computer?.state === "stopped")
        computerStart.start();
      if (isBotPanelSubView(next)) focusAfterNavigationRef.current = "subview";
      setTab(next);
    },
    [computer.computer?.state, computerStart, setTab, tab],
  );

  const handleBackFromSubView = React.useCallback(() => {
    focusAfterNavigationRef.current = "primary";
    setTab(lastPrimaryTabRef.current);
  }, [setTab]);

  const externalNameDraft = React.useMemo(
    () => ({ nameEdit, onNameChange: setNameEdit }),
    [nameEdit],
  );

  const fallbackPanelFocus = React.useCallback(
    () => (isBotPanelSubView(tab) ? backButtonRef.current : activeTabRef.current),
    [tab],
  );

  const handleToggleLibrarySearch = React.useCallback(() => {
    if (libraryFileOpen) {
      setLibrarySearchOpen(true);
      setLibrarySearchRequest((value) => value + 1);
      return;
    }
    setLibrarySearchOpen((value) => !value);
  }, [libraryFileOpen]);

  const handleDraftNameRevert = React.useCallback(() => {
    clearUnsavedBotName(botId);
    setNameEdit(null);
  }, [botId]);

  const tabs: WorkbenchTab[] = BOT_PANEL_PRIMARY_TABS.map((entry) => ({
    id: entry.id,
    viewId: entry.id,
    label: entry.label,
    selected: tab === entry.id,
    closable: false,
  }));

  const body = (id: BotPanelTab, active: boolean): React.ReactNode => {
    if (!bot) return null;
    switch (id) {
      case "activity":
        return (
          <BotPanelOverview
            bot={bot}
            liveHere={liveHere}
            computer={computer.supported ? computer.computer : undefined}
            browserShown={browserShown}
            onOpenComputer={openComputer}
            onOpenBrowser={() => openSubView("browser")}
            onOpenMemory={() => openSubView("memory")}
            onOpenRoutines={() => openSubView("routines")}
            onOpenSettingsSection={(section) => show("advanced", { botId: bot.id, section })}
            fallbackFocus={fallbackPanelFocus}
          />
        );
      case "files":
        return (
          <BotPanelFiles
            botId={bot.id}
            botName={bot.name}
            active={active}
            request={fileRequest}
            searchOpen={librarySearchOpen}
            searchRequest={librarySearchRequest}
            searchButtonRef={searchButtonRef}
            onSearchOpenChange={setLibrarySearchOpen}
            onFileOpenChange={setLibraryFileOpen}
          />
        );
      case "memory":
        // Editing or deleting what the Bot remembers is the person's to do.
        return (
          <LiveGuard guard="you">
            <BotMemoryContent bot={bot} compact />
          </LiveGuard>
        );
      case "routines":
        // Routines run prompts in the background: the user's to change. Scheduled
        // routines and wake-ups list first, then event routines and app watches.
        return (
          <LiveGuard guard="you">
            <BotWorkbenchRoutinesSection bot={bot} liveHere={liveHere} />
            <BotEventRoutines bot={bot} />
            <BotConnectorWatches bot={bot} />
          </LiveGuard>
        );
      case "advanced":
        // A Bot's settings are the person's to change, never Aiden Live's.
        return (
          <LiveGuard guard="you">
            <BotAdvancedTab
              bot={bot}
              sectionRequest={sectionRequest}
              externalNameDraft={externalNameDraft}
              fallbackFocus={fallbackPanelFocus}
            />
          </LiveGuard>
        );
      case "browser":
        return browser.workspaceId === null ? null : (
          <BotBrowserTab workspaceId={browser.workspaceId} botName={bot.name} active={active} />
        );
      case "computer":
        // The VM's screen, sign-in and hand-back are the person's own.
        return computer.computer ? (
          <LiveGuard guard="you">
            <BotComputerTab
              bot={bot}
              computer={computer.computer}
              active={active}
              floating={computerFloating}
              onFloat={() => setComputerFloating(true)}
              onDock={() => setComputerFloating(false)}
              start={computerStart}
            />
          </LiveGuard>
        ) : null;
    }
  };

  const views: WorkbenchView[] = shownTabs.map((id) => ({
    id,
    role: isBotPanelSubView(id) ? "region" : "tabpanel",
    ...(isBotPanelSubView(id) ? { labelledBy: `${BOT_PANEL_ID}-${id}-heading` } : {}),
    render: ({ presented, selected }) =>
      id === "browser" || id === "computer" ? (
        // The page owns the whole area: no padding or scroller of its own.
        visited.has(id) ? (
          <div className="flex h-full min-h-0 flex-col">{body(id, presented && selected)}</div>
        ) : null
      ) : visited.has(id) ? (
        <div
          // The Activity view's scroller takes a tab stop to scroll by keyboard.
          {...(id === "activity" ? { tabIndex: 0 } : {})}
          className={cn(
            "h-full min-h-0 overflow-y-auto px-4 pt-2 outline-none [--keyboard-focus-offset:-2px]",
            // `!` keeps the sticky Save flush: `.settings-page` would add its own bottom padding.
            id === "advanced" ? "pb-0!" : "pb-5",
            (id === "memory" || id === "routines" || id === "advanced") &&
              "settings-responsive settings-page",
          )}
        >
          {body(id, presented && selected)}
        </div>
      ) : null,
  }));

  return (
    <div ref={containerRef} className="relative flex h-full min-h-0 w-full flex-1 overflow-clip">
      {computer.computer && liveHere ? (
        // A computer sign-in the person holds (from a phone's Finish on your Mac, too) shows the computer,
        // unless it already floats over the chat.
        <BotComputerSignInReveal
          botId={botId}
          controller={computerFloating ? undefined : computer.computer.controller}
          onReveal={revealComputer}
        />
      ) : null}
      <div className="h-full min-h-0 min-w-0 flex-1">{children}</div>
      <div
        aria-hidden="true"
        className={cn(
          "h-full shrink-0 transition-[width] duration-(--motion-duration) ease-standard motion-reduce:transition-none",
          panelWidth.resizing && "transition-none",
        )}
        style={{ width: open && inline ? width : 0 }}
      />
      <WorkbenchPanel
        id={BOT_PANEL_ID}
        surface="bot-panel"
        label="Bot panel"
        resizeLabel="Resize Bot panel"
        open={open}
        presented={open}
        inline={inline}
        width={width}
        containerWidth={containerWidth}
        widthBounds={BOT_PANEL_WIDTH_BOUNDS}
        resizing={panelWidth.resizing}
        onResizingChange={panelWidth.setResizing}
        onWidthChange={panelWidth.setPreferredWidth}
        onWidthCommit={panelWidth.commitPreferredWidth}
        views={views}
        selectedViewId={tab}
        header={
          <BotPanelHeader
            bot={bot}
            open={open}
            tab={tab}
            activeTabRef={activeTabRef}
            backButtonRef={backButtonRef}
            searchButtonRef={searchButtonRef}
            librarySearchOpen={librarySearchOpen}
            libraryFileOpen={libraryFileOpen}
            onToggleLibrarySearch={handleToggleLibrarySearch}
            draftName={nameEdit}
            onDraftNameChange={setNameEdit}
            onDraftNameRevert={handleDraftNameRevert}
            onSelectTab={handleSelectTab}
            onBackFromSubView={handleBackFromSubView}
            onClose={close}
          />
        }
        // Floating, the panel covers the hand-off card above the composer; it carries the card's buttons instead.
        notice={
          open && !inline && bot && liveHere ? (
            <BotPanelHandoff botId={bot.id} name={bot.name} avatar={bot.avatar} />
          ) : null
        }
        activeTabRef={activeTabRef}
        tabs={tabs}
        idPrefix={BOT_PANEL_ID}
        tabListLabel="Bot panel views"
        tabMenu={false}
        onSelectTab={(entry) => handleSelectTab(entry.viewId as BotPanelTab)}
        onCloseTab={() => undefined}
        closeLabel="Close Bot panel"
        closeTitle="Close panel"
        onClose={close}
      />
      {bot && computer.computer && computerFloating ? (
        <LiveGuard guard="you">
          <BotComputerFloat
            bot={bot}
            computer={computer.computer}
            start={computerStart}
            onDock={() => {
              setComputerFloating(false);
              show("computer");
            }}
            onClose={() => setComputerFloating(false)}
          />
        </LiveGuard>
      ) : null}
    </div>
  );
}

function BotWorkbenchRoutinesSection({
  bot,
  liveHere,
}: {
  bot: Pick<BotDefinition, "id" | "name">;
  liveHere: boolean;
}) {
  const live = useBotLiveCommitted(liveHere ? bot.id : undefined);
  return <BotRoutines bot={bot} compact activeRoutines={live.snapshot?.activeRoutines} />;
}

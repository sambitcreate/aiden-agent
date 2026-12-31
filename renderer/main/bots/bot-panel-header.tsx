import * as React from "react";
import { ChevronLeft, Search, X } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { BotAvatar } from "../../components/bot-avatar";
import { LiveGuard } from "../../components/live-guard";
import { Button, Input, Popover, PopoverContent, PopoverTrigger, toast } from "../../components/ui";
import { invalidateBotCanonicalPhotos } from "../../lib/bot-canonical-photo-cache";
import { useShortcutBinding, useShortcutLabel } from "../../lib/command-system";
import { isEscapeKey } from "../../lib/dismiss-key";
import { returnFocus } from "../../lib/focus-return";
import { botsApi } from "../../lib/ipc-bots";
import { userFacingErrorMessage } from "../../lib/ipc-error";
import { cn } from "../../lib/ui-utils";
import { useTrailingWindowControlsClearance } from "../../lib/window-chrome";
import {
  BOT_LIMITS,
  DEFAULT_BOT_AVATAR,
  resolveBotAvatar,
  type BotDefinition,
} from "../../shared/bots";
import { ariaKeyShortcut } from "../../shared/keybindings";
import { BotLookPicker } from "./bot-character-card";
import { updateBotIdentity } from "./bot-identity";
import { BOT_PANEL_ID, type BotPanelTab } from "./bot-panel-context";

/** The three primary top-level views anchored beneath the centered Bot hero. */
export const BOT_PANEL_PRIMARY_TABS: readonly { id: BotPanelTab; label: string }[] = [
  { id: "activity", label: "Activity" },
  { id: "files", label: "Library" },
  { id: "advanced", label: "Settings" },
];

const SUBVIEW_TITLES: Partial<Record<BotPanelTab, string>> = {
  memory: "Memory",
  routines: "Routines",
  browser: "Browser",
  computer: "Computer",
};

export function isBotPanelSubView(tab: BotPanelTab): boolean {
  return tab === "memory" || tab === "routines" || tab === "browser" || tab === "computer";
}

function sameBotLook(left: BotDefinition["avatar"], right: BotDefinition["avatar"]): boolean {
  const a = resolveBotAvatar(left);
  const b = resolveBotAvatar(right);
  return a.color === b.color && a.shape === b.shape;
}

function readFileAsBase64(file: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error ?? new Error("The photo could not be read."));
    reader.onload = () => {
      const result = typeof reader.result === "string" ? reader.result : "";
      const comma = result.indexOf(",");
      resolve(comma === -1 ? "" : result.slice(comma + 1));
    };
    reader.readAsDataURL(file);
  });
}

export interface BotPanelHeaderProps {
  bot: BotDefinition | null;
  open: boolean;
  tab: BotPanelTab;
  activeTabRef: React.RefObject<HTMLButtonElement | null>;
  backButtonRef: React.RefObject<HTMLButtonElement | null>;
  searchButtonRef: React.RefObject<HTMLButtonElement | null>;
  librarySearchOpen: boolean;
  libraryFileOpen: boolean;
  onToggleLibrarySearch(): void;
  /** Controlled name draft when Settings (`advanced`) owns the unsaved edit. */
  draftName: string | null;
  onDraftNameChange(next: string): void;
  onDraftNameRevert(): void;
  onSelectTab(tab: BotPanelTab): void;
  onBackFromSubView(): void;
  onClose(): void;
}

/**
 * Calm Bot inspector header:
 * - Minimal top utility bar (Search on Library, Back on sub-views, Close on right).
 * - Centered Bot hero (64 px interactive avatar, Bot name, centered pill tabs) on
 *   Activity, Library, and Settings; collapses cleanly into a compact back bar on
 *   focused sub-views (Memory, Routines, Browser, Computer).
 */
export function BotPanelHeader({
  bot,
  open,
  tab,
  activeTabRef,
  backButtonRef,
  searchButtonRef,
  librarySearchOpen,
  libraryFileOpen,
  onToggleLibrarySearch,
  draftName,
  onDraftNameChange,
  onDraftNameRevert,
  onSelectTab,
  onBackFromSubView,
  onClose,
}: BotPanelHeaderProps) {
  const qc = useQueryClient();
  const headerRef = React.useRef<HTMLElement>(null);
  const trailingClearance = useTrailingWindowControlsClearance(headerRef);
  const toggleShortcut = useShortcutLabel("environment.toggle");
  const toggleShortcutBinding = useShortcutBinding("environment.toggle");

  const [editingName, setEditingName] = React.useState(false);
  const [inlineName, setInlineName] = React.useState("");
  const [photoBusy, setPhotoBusy] = React.useState(false);
  const photoInputRef = React.useRef<HTMLInputElement | null>(null);
  const nameButtonRef = React.useRef<HTMLButtonElement | null>(null);
  const restoreNameFocusRef = React.useRef(false);
  const openRef = React.useRef(open);
  openRef.current = open;

  const subView = isBotPanelSubView(tab);
  const subViewTitle = SUBVIEW_TITLES[tab];
  const isSettingsTab = tab === "advanced";

  // Close inline name editing without saving when switching Bots, entering a sub-view, or closing the panel.
  React.useEffect(() => {
    if (!open || subView) {
      restoreNameFocusRef.current = false;
      setEditingName(false);
    }
  }, [bot?.id, open, subView]);

  React.useEffect(() => {
    restoreNameFocusRef.current = false;
    setEditingName(false);
  }, [bot?.id]);

  React.useLayoutEffect(() => {
    if (editingName || !restoreNameFocusRef.current) return;
    restoreNameFocusRef.current = false;
    returnFocus([() => nameButtonRef.current], { region: null });
  }, [editingName]);

  const settingsNameCleared = isSettingsTab && draftName !== null && !draftName.trim();
  const shownName = settingsNameCleared
    ? "Unnamed Bot"
    : (isSettingsTab ? draftName : null)?.trim() || bot?.name || "Bot";

  const finishNameEdit = (restoreFocus: boolean) => {
    restoreNameFocusRef.current = restoreFocus;
    setEditingName(false);
  };

  const commitQuickRename = async (restoreFocus: boolean) => {
    if (!bot || !openRef.current) {
      finishNameEdit(false);
      return;
    }
    const trimmed = inlineName.trim();
    if (!trimmed || trimmed === bot.name) {
      finishNameEdit(restoreFocus);
      return;
    }
    finishNameEdit(restoreFocus);
    // Clear any stale unsaved Settings name draft synchronously before awaiting IPC
    // so switching to Settings mid-flight and typing a new name won't be wiped on settle.
    onDraftNameRevert();
    try {
      await updateBotIdentity(qc, bot.id, { name: trimmed });
    } catch (error) {
      toast.error(userFacingErrorMessage(error, `Aiden couldn’t rename ${bot.name}.`));
    }
  };

  const saveLook = (avatar: BotDefinition["avatar"]) => {
    if (!bot) return;
    void updateBotIdentity(qc, bot.id, { avatar }).catch((error: unknown) =>
      toast.error(userFacingErrorMessage(error, `Aiden couldn’t change ${bot.name}’s look.`)),
    );
  };

  const choosePhoto = async (file: File) => {
    if (!bot) return;
    if (file.type !== "image/png" && file.type !== "image/jpeg") {
      toast.error("Choose a PNG or JPEG photo.");
      return;
    }
    setPhotoBusy(true);
    try {
      const data = await readFileAsBase64(file);
      await botsApi.setPhoto(bot.id, { mimeType: file.type, data });
      invalidateBotCanonicalPhotos();
    } catch (error) {
      toast.error(userFacingErrorMessage(error, `Aiden couldn’t change ${bot.name}’s photo.`));
    } finally {
      setPhotoBusy(false);
    }
  };

  const removePhoto = async () => {
    if (!bot) return;
    setPhotoBusy(true);
    try {
      await botsApi.removePhoto(bot.id);
      invalidateBotCanonicalPhotos();
    } catch (error) {
      toast.error(userFacingErrorMessage(error, `Aiden couldn’t remove ${bot.name}’s photo.`));
    } finally {
      setPhotoBusy(false);
    }
  };

  const closeButton = (
    <Button
      variant="bar"
      size="small"
      iconOnly
      onClick={onClose}
      aria-label="Close Bot panel"
      aria-keyshortcuts={ariaKeyShortcut(toggleShortcutBinding)}
      title={`Close panel (${toggleShortcut})`}
      className="no-drag"
    >
      <X />
    </Button>
  );

  // Keep one persistent <header ref={headerRef}> across hero and sub-view modes so
  // useTrailingWindowControlsClearance never loses its ResizeObserver target on Linux.
  return (
    <header
      ref={headerRef}
      data-bot-panel-header={subView ? "subview" : "hero"}
      className={cn(
        "drag-region shrink-0",
        subView
          ? "grid h-13 grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-center gap-2 border-b border-separator px-3"
          : "flex flex-col pb-3 pt-2.5",
      )}
      style={subView && trailingClearance ? { paddingRight: trailingClearance + 8 } : undefined}
    >
      {subView ? (
        <>
          <div className="flex min-w-0 items-center justify-start">
            <Button
              ref={backButtonRef}
              variant="bar"
              size="small"
              className="no-drag -ml-1 max-w-full gap-1 pl-1.5 pr-2.5 text-secondary hover:text-primary"
              aria-label={`Back to ${bot?.name ?? "Activity"}`}
              onClick={onBackFromSubView}
            >
              <ChevronLeft aria-hidden="true" className="size-4 shrink-0" />
              <span className="truncate">{bot?.name ?? "Back"}</span>
            </Button>
          </div>
          <h2
            id={`${BOT_PANEL_ID}-${tab}-heading`}
            className="truncate text-center text-strong font-medium text-primary"
          >
            {subViewTitle}
          </h2>
          <div className="flex items-center justify-end">{closeButton}</div>
        </>
      ) : (
        <>
          <div
            className="flex items-center justify-between px-3"
            style={trailingClearance ? { paddingRight: trailingClearance + 8 } : undefined}
          >
            <div className="flex min-w-7 items-center">
              {tab === "files" ? (
                <Button
                  ref={searchButtonRef}
                  variant="bar"
                  size="small"
                  iconOnly
                  className="no-drag"
                  aria-label="Search library"
                  aria-pressed={librarySearchOpen && !libraryFileOpen}
                  title="Search library"
                  onClick={onToggleLibrarySearch}
                >
                  <Search />
                </Button>
              ) : null}
            </div>
            {closeButton}
          </div>

          <div
            className="no-drag mt-1 flex flex-col items-center px-5"
            data-bot-panel-hero={bot?.id}
          >
            {bot ? (
              <LiveGuard guard="you">
                <div className="flex w-full flex-col items-center">
                  <Popover>
                    <PopoverTrigger asChild>
                      <button
                        type="button"
                        aria-label={`Change ${bot.name}’s look`}
                        className="shrink-0 rounded-button outline-none transition-transform duration-(--motion-duration) ease-standard hover:scale-[1.02] active:scale-[0.98] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring motion-reduce:transition-none motion-reduce:hover:scale-100 motion-reduce:active:scale-100"
                      >
                        <BotAvatar
                          botId={bot.id}
                          avatar={bot.avatar}
                          name={shownName}
                          photoLoading="immediate"
                          size="hero"
                        />
                      </button>
                    </PopoverTrigger>
                    <PopoverContent
                      align="center"
                      aria-label={`${bot.name}’s look`}
                      className="flex w-72 flex-col gap-3 p-3"
                    >
                      <BotLookPicker avatar={bot.avatar} onChange={saveLook} />
                      <div className="flex flex-wrap gap-2">
                        <Button
                          size="small"
                          variant="transparent"
                          disabled={sameBotLook(bot.avatar, DEFAULT_BOT_AVATAR)}
                          onClick={() => saveLook({ ...DEFAULT_BOT_AVATAR })}
                        >
                          Default look
                        </Button>
                        <Button
                          size="small"
                          variant="filled"
                          disabled={photoBusy}
                          onClick={() => photoInputRef.current?.click()}
                        >
                          Choose photo
                        </Button>
                        <Button
                          size="small"
                          variant="transparent"
                          disabled={photoBusy}
                          onClick={() => void removePhoto()}
                        >
                          Remove photo
                        </Button>
                      </div>
                    </PopoverContent>
                  </Popover>
                  <input
                    ref={photoInputRef}
                    type="file"
                    accept="image/png,image/jpeg"
                    className="sr-only"
                    tabIndex={-1}
                    aria-hidden="true"
                    onChange={(event) => {
                      const file = event.target.files?.[0];
                      event.target.value = "";
                      if (file) void choosePhoto(file);
                    }}
                  />

                  <div className="mt-2.5 flex w-full max-w-64 justify-center">
                    {editingName ? (
                      <Input
                        autoFocus
                        aria-label="Name"
                        className="text-center text-large-strong font-medium"
                        value={isSettingsTab ? (draftName ?? bot.name) : inlineName}
                        maxLength={BOT_LIMITS.nameChars}
                        onChange={(event) => {
                          if (isSettingsTab) onDraftNameChange(event.target.value);
                          else setInlineName(event.target.value);
                        }}
                        onBlur={() => {
                          if (!openRef.current) {
                            finishNameEdit(false);
                            return;
                          }
                          if (isSettingsTab) finishNameEdit(false);
                          else void commitQuickRename(false);
                        }}
                        onKeyDown={(event) => {
                          if (event.key === "Enter") {
                            event.preventDefault();
                            if (isSettingsTab) finishNameEdit(true);
                            else void commitQuickRename(true);
                          }
                          if (isEscapeKey(event)) {
                            event.preventDefault();
                            // Escape closes the edit only, never the panel.
                            event.stopPropagation();
                            if (isSettingsTab) onDraftNameRevert();
                            finishNameEdit(true);
                          }
                        }}
                      />
                    ) : (
                      <button
                        ref={nameButtonRef}
                        type="button"
                        aria-label={settingsNameCleared ? "Rename Bot" : `Rename ${shownName}`}
                        title="Rename"
                        className={cn(
                          "max-w-full truncate rounded-control px-2.5 py-0.5 text-center text-large-strong font-medium outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring motion-reduce:transition-none",
                          settingsNameCleared ? "text-tertiary" : "text-primary",
                        )}
                        onClick={() => {
                          if (!isSettingsTab) setInlineName(bot.name);
                          setEditingName(true);
                        }}
                      >
                        {shownName}
                      </button>
                    )}
                  </div>
                </div>
              </LiveGuard>
            ) : null}

            <div
              role="tablist"
              aria-label="Bot panel views"
              className="mt-3 flex items-center justify-center gap-1"
            >
              {BOT_PANEL_PRIMARY_TABS.map((entry, index) => {
                const selected = tab === entry.id;
                return (
                  <button
                    key={entry.id}
                    ref={selected ? activeTabRef : undefined}
                    id={`${BOT_PANEL_ID}-${entry.id}-tab`}
                    type="button"
                    role="tab"
                    tabIndex={selected ? 0 : -1}
                    aria-selected={selected}
                    aria-controls={`${BOT_PANEL_ID}-${entry.id}-panel`}
                    onClick={() => onSelectTab(entry.id)}
                    onKeyDown={(event) => {
                      if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
                      event.preventDefault();
                      const next =
                        event.key === "Home"
                          ? 0
                          : event.key === "End"
                            ? BOT_PANEL_PRIMARY_TABS.length - 1
                            : (index +
                                (event.key === "ArrowRight" ? 1 : -1) +
                                BOT_PANEL_PRIMARY_TABS.length) %
                              BOT_PANEL_PRIMARY_TABS.length;
                      onSelectTab(BOT_PANEL_PRIMARY_TABS[next]!.id);
                    }}
                    className={cn(
                      "px-3 py-1 text-small font-medium outline-none transition-colors duration-(--motion-duration) ease-standard focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring motion-reduce:transition-none",
                      selected
                        ? "bg-control text-primary shadow-control"
                        : "bg-transparent text-secondary hover:bg-list-hover hover:text-primary",
                    )}
                  >
                    {entry.label}
                  </button>
                );
              })}
            </div>
          </div>
        </>
      )}
    </header>
  );
}

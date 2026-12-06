import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ChevronLeft, Search, SlidersHorizontal } from "lucide-react";
import { Button, Text } from "./ui-core";
import { PopoverContent } from "./ui-overlays";
import { toast } from "./ui-toast";
import { AgentSlider } from "./agent-slider";
import {
  ModelHoverDetails,
  ModelListPanel,
  useExternalModelDetails,
  useRecordRecentModel,
} from "./model-list-panel";
import { cn } from "../lib/ui-utils";
import {
  alsoViaLabel,
  encodeSelection,
  modelSiblings,
  parseModel,
  type ModelEntry,
} from "../lib/model-picker-data";
import {
  agentSliderPosition,
  agentSliderStopViews,
  effortLabel,
  homeStopIndex,
} from "../lib/agent-slider-view";
import { composerThinkingLevels } from "../lib/composer-thinking-levels";
import { saveAgentSlider, seedAgentSliderIfAbsent } from "../lib/agent-slider-seed";
import type { AgentSliderSettings } from "../shared/agent-slider";
import type { GenerationThinkingLevel } from "../shared/generation-thinking";
import type { HiddenModelsByProvider } from "../shared/model-visibility";
import type { SettingsSection } from "../shared/settings-section";
import { OTHER_MODELS_SHORTCUT } from "../shared/built-in-keys";
import { ariaKeyShortcut, matchesAccelerator, prettyAccelerator } from "../shared/keybindings";
import { isComposingKey } from "../lib/dismiss-key";
import type { Provider } from "../lib/types";

export const AGENT_SLIDER_SETTINGS_SECTION: SettingsSection = "agentSlider";

type View = { kind: "slider" } | { kind: "list" } | { kind: "reassign"; stopId: string };

export interface AgentModelPopoverContentProps {
  open: boolean;
  providers: Provider[];
  providerId: string;
  model: string;
  thinkingLevel?: GenerationThinkingLevel;
  slider: AgentSliderSettings | undefined;
  settingsLoaded: boolean;
  seedThinkingLevel?: GenerationThinkingLevel;
  catalogLoading: boolean;
  allEntries: ModelEntry[];
  entries: ModelEntry[];
  selectedValue: string;
  selected: ModelEntry | undefined;
  hiddenModelsByProvider?: HiddenModelsByProvider;
  disabled?: boolean;
  settingsBlockedReason?: string;
  showDetails: boolean;
  onChange: (providerId: string, model: string) => void;
  onSelectStop: (
    providerId: string,
    model: string,
    thinkingLevel: GenerationThinkingLevel | undefined,
  ) => void;
  onSavingChange?: (saving: boolean) => void;
  openSettings: (section: SettingsSection) => void;
  onClosePopover: () => void;
  onDismissPopover: () => void;
}

export function AgentModelPopoverContent({
  open,
  providers,
  providerId,
  model,
  thinkingLevel,
  slider,
  settingsLoaded,
  seedThinkingLevel,
  catalogLoading,
  allEntries,
  entries,
  selectedValue,
  selected,
  hiddenModelsByProvider,
  disabled,
  settingsBlockedReason,
  showDetails,
  onChange,
  onSelectStop,
  onSavingChange,
  openSettings,
  onClosePopover,
  onDismissPopover,
}: AgentModelPopoverContentProps) {
  const queryClient = useQueryClient();
  const [view, setView] = React.useState<View>({ kind: "slider" });
  const [search, setSearch] = React.useState("");
  const [previewValue, setPreviewValue] = React.useState<string | undefined>(
    () => selectedValue || undefined,
  );
  const [listShowing, setListShowing] = React.useState(0);
  const [saving, setSaving] = React.useState(false);
  const thumbRef = React.useRef<HTMLDivElement | null>(null);
  const searchRef = React.useRef<HTMLInputElement | null>(null);
  const otherModelsRef = React.useRef<HTMLButtonElement | null>(null);
  const wide = useExternalModelDetails();
  const recordRecent = useRecordRecentModel();
  const popoverId = React.useId();
  const listId = `${popoverId}-list`;
  const listHeadingId = `${popoverId}-list-heading`;
  const customizeReasonId = `${popoverId}-customize-reason`;

  const prevOpenRef = React.useRef(open);
  React.useEffect(() => {
    const wasOpen = prevOpenRef.current;
    prevOpenRef.current = open;
    if (open && !wasOpen) {
      setView({ kind: "slider" });
      setSearch("");
      setPreviewValue(selectedValue || undefined);
    } else if (!open && wasOpen) {
      setPreviewValue(undefined);
    }
  }, [open, selectedValue]);

  const views = React.useMemo(() => {
    if (!slider) return [];
    const entryByValue = new Map(allEntries.map((entry) => [entry.value, entry]));
    return agentSliderStopViews(
      slider,
      { providers, hiddenModelsByProvider },
      {
        providerLabel: (id) => providers.find((provider) => provider.id === id)?.label,
        modelLabel: (id, stopModel) => entryByValue.get(encodeSelection(id, stopModel))?.label,
      },
    );
  }, [slider, allEntries, providers, hiddenModelsByProvider]);
  const position = React.useMemo(
    () =>
      slider ? agentSliderPosition(slider, views, { providerId, model, thinkingLevel }) : undefined,
    [slider, views, providerId, model, thinkingLevel],
  );
  const homeIndex = slider ? homeStopIndex(slider) : 0;
  const modelLabel = selected?.label ?? (model ? parseModel(model).label : "");
  const customDetail = [modelLabel || "No model", effortLabel(thinkingLevel)]
    .filter(Boolean)
    .join(" · ");

  // First run: build the slider around the model in use and save it once.
  // Main writes only while config.json has no slider at all, so other windows
  // seeding at the same time, or a malformed hand edit, are left alone.
  const seedAttemptedRef = React.useRef(false);
  React.useEffect(() => {
    if (!open || slider || !settingsLoaded || seedAttemptedRef.current) return;
    if (!selectedValue || catalogLoading) return;
    seedAttemptedRef.current = true;
    const provider = providers.find((candidate) => candidate.id === providerId);
    const { levels } = composerThinkingLevels(provider, model, selected?.info?.reasoning);
    const level = thinkingLevel ?? seedThinkingLevel;
    void seedAgentSliderIfAbsent(
      { providerId, model, ...(level && levels.includes(level) ? { thinkingLevel: level } : {}) },
      levels,
      queryClient,
    ).catch((error: unknown) => {
      // The list still works; the next window to open the popover tries again.
      seedAttemptedRef.current = false;
      console.warn("Couldn’t set up the Agent Slider.", error);
    });
  }, [
    open,
    slider,
    settingsLoaded,
    selectedValue,
    catalogLoading,
    providers,
    providerId,
    model,
    selected?.info?.reasoning,
    thinkingLevel,
    seedThinkingLevel,
    queryClient,
  ]);

  const focusSlider = React.useCallback(() => {
    requestAnimationFrame(() => {
      if (thumbRef.current) thumbRef.current.focus();
      else otherModelsRef.current?.focus();
    });
  }, []);

  // Focus moves in the same commit that swaps the view, so keys typed right
  // after the first (typing "zz" on the slider) land in the filter.
  const pendingFocusRef = React.useRef<"search" | "slider" | null>(null);
  React.useLayoutEffect(() => {
    const pending = pendingFocusRef.current;
    if (!pending) return;
    pendingFocusRef.current = null;
    if (pending === "search") searchRef.current?.focus();
    else (thumbRef.current ?? otherModelsRef.current)?.focus();
  });
  const showList = (next: View, seed = "") => {
    setSearch(seed);
    setView(next);
    setListShowing((count) => count + 1);
    setPreviewValue(selectedValue || entries[0]?.value);
    pendingFocusRef.current = "search";
  };
  const backToSlider = () => {
    setView({ kind: "slider" });
    setSearch("");
    pendingFocusRef.current = "slider";
  };

  const selectStop = (index: number) => {
    const stop = views[index];
    if (!stop?.available || !stop.providerId || !stop.model) return;
    onSelectStop(stop.providerId, stop.model, stop.thinkingLevel);
  };

  const busyReason = "You can change the agent after this response finishes";
  const chooseFromList = (entry: ModelEntry) => {
    // A list opened before a send or reply began stays open; picks wait.
    if (disabled) {
      toast.info(busyReason);
      return;
    }
    if (entry.value !== selectedValue) onChange(entry.providerId, entry.model);
    recordRecent(entry.value);
    onClosePopover();
  };

  const reassignStop =
    view.kind === "reassign" ? slider?.stops.find((stop) => stop.id === view.stopId) : undefined;
  const reassignView = reassignStop ? views.find((stop) => stop.id === reassignStop.id) : undefined;
  const reassign = async (entry: ModelEntry) => {
    if (!slider || !reassignStop || saving) return;
    if (disabled) {
      toast.info(busyReason);
      return;
    }
    const provider = providers.find((candidate) => candidate.id === entry.providerId);
    const { levels, defaultLevel } = composerThinkingLevels(
      provider,
      entry.model,
      entry.info?.reasoning,
    );
    const level = levels.length ? defaultLevel : undefined;
    const next: AgentSliderSettings = {
      ...slider,
      stops: slider.stops.map((stop) => {
        if (stop.id !== reassignStop.id) return stop;
        const { thinkingLevel: _replaced, ...rest } = stop;
        return {
          ...rest,
          providerId: entry.providerId,
          model: entry.model,
          ...(level ? { thinkingLevel: level } : {}),
        };
      }),
    };
    setSaving(true);
    onSavingChange?.(true);
    try {
      await saveAgentSlider(next, queryClient);
      recordRecent(entry.value);
      onSelectStop(entry.providerId, entry.model, level);
      onClosePopover();
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn’t save the slider stop.");
    } finally {
      setSaving(false);
      onSavingChange?.(false);
    }
  };

  const openCustomize = () => {
    if (settingsBlockedReason) return;
    onDismissPopover();
    openSettings(AGENT_SLIDER_SETTINGS_SECTION);
  };

  const listView = view.kind !== "slider";
  const siblingsByValue = React.useMemo(
    () => (open && listView ? modelSiblings(entries) : new Map<string, ModelEntry[]>()),
    [open, listView, entries],
  );
  const detailEntry = listView
    ? (entries.find((entry) => entry.value === previewValue) ??
      entries.find((entry) => entry.value === selectedValue) ??
      entries[0])
    : undefined;

  return (
    <PopoverContent
      side="top"
      align="end"
      sideOffset={8}
      collisionPadding={{ top: 40, right: 12, bottom: 12, left: 12 }}
      aria-label="Choose agent"
      className="flex w-max max-w-[calc(100vw-1.5rem)] items-start gap-2 overflow-visible bg-transparent p-0 shadow-none"
      onOpenAutoFocus={(event) => {
        event.preventDefault();
        focusSlider();
      }}
      onEscapeKeyDown={(event) => {
        // From the list, Escape goes back to the slider without saving anything.
        if (view.kind === "slider") return;
        event.preventDefault();
        backToSlider();
      }}
      onKeyDown={(event) => {
        if (view.kind !== "slider" || isComposingKey(event)) return;
        if (!matchesAccelerator(event, OTHER_MODELS_SHORTCUT)) return;
        event.preventDefault();
        showList({ kind: "list" });
      }}
    >
      <div className="relative w-[min(20rem,calc(100vw-1.5rem))] overflow-hidden rounded-popover bg-popover shadow-popover">
        {view.kind === "slider" ? (
          <div className="pt-2.5 pb-1.5">
            {slider && position ? (
              <AgentSlider
                views={views}
                position={position}
                homeIndex={homeIndex}
                customDetail={customDetail}
                disabled={disabled}
                disabledReason={disabled ? busyReason : undefined}
                onSelectStop={selectStop}
                onUnavailableStop={(index) => {
                  const stop = views[index];
                  if (stop) showList({ kind: "reassign", stopId: stop.id });
                }}
                onTypeToSearch={(character) => showList({ kind: "list" }, character)}
                thumbRef={thumbRef}
              />
            ) : null}
            {slider && views.some((stop) => !stop.available) ? (
              // The track's own stop targets are pointer-only; these give every
              // stop that can't run a keyboard path to the same reassign view.
              <ul aria-label="Stops without a model to run" className="mt-1.5 flex flex-col px-1.5">
                {views.map((stop) =>
                  stop.available ? null : (
                    <li key={stop.id}>
                      <Button
                        variant="transparent"
                        size="small"
                        className="w-full justify-start gap-1.5 px-2.5 font-normal"
                        onClick={() => showList({ kind: "reassign", stopId: stop.id })}
                      >
                        <span className="min-w-0 shrink-0 truncate text-primary">{stop.label}</span>{" "}
                        <span className="min-w-0 flex-1 truncate text-left text-tertiary">
                          · {stop.reasonText}
                        </span>
                      </Button>
                    </li>
                  ),
                )}
              </ul>
            ) : null}
            {slider ? (
              <div role="separator" className="mx-2 mt-2.5 mb-1 h-px bg-separator" />
            ) : null}
            <div className="flex flex-col px-1.5">
              <Button
                ref={otherModelsRef}
                variant="transparent"
                size="small"
                className="w-full justify-start gap-2 px-2.5 font-normal"
                aria-keyshortcuts={ariaKeyShortcut(OTHER_MODELS_SHORTCUT)}
                onClick={() => showList({ kind: "list" })}
              >
                <Search className="size-4 text-tertiary" />
                <span className="min-w-0 flex-1 truncate text-left">Other models…</span>
                <kbd className="shrink-0 font-sans text-mini text-tertiary">
                  {prettyAccelerator(OTHER_MODELS_SHORTCUT)}
                </kbd>
              </Button>
              <Button
                variant="transparent"
                size="small"
                className={cn(
                  "w-full justify-start gap-2 px-2.5 font-normal",
                  settingsBlockedReason && "opacity-45",
                )}
                aria-disabled={Boolean(settingsBlockedReason)}
                aria-describedby={settingsBlockedReason ? customizeReasonId : undefined}
                title={settingsBlockedReason}
                onClick={openCustomize}
              >
                <SlidersHorizontal className="size-4 text-tertiary" />
                <span className="min-w-0 flex-1 truncate text-left">Customize slider…</span>
              </Button>
              {settingsBlockedReason ? (
                <span id={customizeReasonId} className="sr-only">
                  {settingsBlockedReason}.
                </span>
              ) : null}
            </div>
          </div>
        ) : (
          <div className="pt-1.5">
            <div className="flex min-w-0 items-center gap-1 px-1.5">
              <Button
                variant="transparent"
                size="small"
                iconOnly
                aria-label="Back to slider"
                title="Back to slider"
                onClick={backToSlider}
              >
                <ChevronLeft className="size-4" />
              </Button>
              <div className="min-w-0 flex-1">
                <Text id={listHeadingId} variant="small-strong" as="h3" truncate>
                  {view.kind === "reassign"
                    ? `Choose a model for ${reassignStop?.label ?? "this stop"}`
                    : "Other models"}
                </Text>
                {view.kind === "reassign" && reassignView?.reasonText ? (
                  <Text variant="small" color="tertiary" as="p" truncate>
                    {reassignView.reasonText}
                  </Text>
                ) : null}
              </div>
            </div>
            <ModelListPanel
              entries={entries}
              selectedValue={view.kind === "reassign" ? "" : selectedValue}
              active={open}
              search={search}
              onSearchChange={setSearch}
              previewValue={previewValue}
              onPreviewChange={setPreviewValue}
              onChoose={(entry) => {
                if (view.kind === "reassign") void reassign(entry);
                else chooseFromList(entry);
              }}
              searchRef={searchRef}
              pageKey={`${listShowing}`}
              sectionProps={{ id: listId, "aria-labelledby": listHeadingId }}
            />
          </div>
        )}
      </div>
      {listView && showDetails && wide ? (
        <ModelHoverDetails
          model={detailEntry}
          alsoVia={detailEntry ? alsoViaLabel(siblingsByValue.get(detailEntry.value)) : undefined}
          metadataLoading={catalogLoading}
        />
      ) : null}
    </PopoverContent>
  );
}

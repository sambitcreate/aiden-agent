// The composer's model popover trigger. Its interactive slider and model list
// load lazily only after the person opens the popover.

import * as React from "react";
import { Button } from "./ui-core";
import { Popover, PopoverTrigger } from "./ui-overlays";
import { ProviderIcon } from "./provider-icon";
import { cn } from "../lib/ui-utils";
import {
  createModelEntries,
  encodeSelection,
  modelInfoByValue,
  visibleModelEntries,
} from "../lib/model-picker-data";
import { useProvidersModelInfo } from "../lib/queries";
import { agentSliderPosition, agentSliderStopViews } from "../lib/agent-slider-view";
import type { AgentSliderSettings } from "../shared/agent-slider";
import type { GenerationThinkingLevel } from "../shared/generation-thinking";
import type { HiddenModelsByProvider } from "../shared/model-visibility";
import type { SettingsSection } from "../shared/settings-section";
import type { Provider } from "../lib/types";
import { settingsPathLabel } from "../lib/settings-section";

/** Where "Customize slider…" goes: Settings → Agent Slider, the slider editor. */
export const AGENT_SLIDER_SETTINGS_SECTION: SettingsSection = "agentSlider";

const LazyAgentModelPopoverContent = React.lazy(() =>
  import("./agent-model-popover-content").then((module) => ({
    default: module.AgentModelPopoverContent,
  })),
);

export interface AgentModelPopoverProps {
  providers: Provider[];
  providerId: string;
  model: string;
  /** The chat's (or new-chat pick's) own effort; absent: the model's saved level. */
  thinkingLevel?: GenerationThinkingLevel;
  /** The saved slider; absent until seeded. */
  slider: AgentSliderSettings | undefined;
  /** Settings have loaded, so an absent slider really is absent. */
  settingsLoaded: boolean;
  /** The effort the current model runs at now, for the first-run seed's home stop. */
  seedThinkingLevel?: GenerationThinkingLevel;
  /** A model from the list: the same call the old picker made. */
  onChange: (providerId: string, model: string) => void;
  /** A stop: its model and effort. No level clears the chat's own level. */
  onSelectStop: (
    providerId: string,
    model: string,
    thinkingLevel: GenerationThinkingLevel | undefined,
  ) => void;
  disabled?: boolean;
  /**
   * True while a stop reassignment saves the slider, until it has moved the
   * chat; a window can hold Send so the turn runs on the reassigned stop.
   */
  onSavingChange?: (saving: boolean) => void;
  settingsBlockedReason?: string;
  hiddenModelsByProvider?: HiddenModelsByProvider;
  /** For windows without TanStack Router (Quick Chat). */
  onOpenSettings?: (section: SettingsSection) => void;
  onOpenChange?: (open: boolean) => void;
  /** Awaited before opening (return false to cancel). */
  beforeOpen?: () => Promise<boolean | void>;
  /** Incrementing signal that closes the popover and cancels pending opens. */
  closeSignal?: number;
  /** Show the model detail card beside the list (off in Quick Chat's small window). */
  showDetails?: boolean;
}

const NOOP_OPEN_SETTINGS = () => undefined;

export const AgentModelPopover = React.memo(function AgentModelPopover(
  props: AgentModelPopoverProps,
) {
  return (
    <AgentModelPopoverInner {...props} openSettings={props.onOpenSettings ?? NOOP_OPEN_SETTINGS} />
  );
});

function AgentModelPopoverInner({
  providers,
  providerId,
  model,
  thinkingLevel,
  slider,
  settingsLoaded,
  seedThinkingLevel,
  onChange,
  onSavingChange,
  onSelectStop,
  disabled,
  settingsBlockedReason,
  hiddenModelsByProvider,
  openSettings,
  onOpenChange,
  beforeOpen,
  closeSignal,
  showDetails = true,
}: AgentModelPopoverProps & { openSettings: (section: SettingsSection) => void }) {
  const [open, setOpen] = React.useState(false);
  const [hasOpened, setHasOpened] = React.useState(false);
  const openRequestRef = React.useRef(0);
  const prevCloseSignalRef = React.useRef(closeSignal);

  React.useEffect(
    () => () => {
      openRequestRef.current += 1;
    },
    [],
  );
  React.useEffect(() => {
    if (closeSignal === prevCloseSignalRef.current) return;
    prevCloseSignalRef.current = closeSignal;
    openRequestRef.current += 1;
    setOpen(false);
  }, [closeSignal]);

  const catalog = useProvidersModelInfo(providers);
  const allEntries = React.useMemo(
    () => createModelEntries(providers, modelInfoByValue(providers, catalog.data)),
    [providers, catalog.data],
  );
  const entries = React.useMemo(
    () => visibleModelEntries(allEntries, hiddenModelsByProvider),
    [allEntries, hiddenModelsByProvider],
  );
  const selectedValue = providerId && model ? encodeSelection(providerId, model) : "";
  const selected = allEntries.find((entry) => entry.value === selectedValue);
  const hasModels = entries.length > 0;
  const hasUnavailableSelection = Boolean(selectedValue && !selected);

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
  const onStop = position && !position.custom ? views[position.stopIndex] : undefined;

  const closePopover = React.useCallback(() => {
    setOpen(false);
    onOpenChange?.(false);
  }, [onOpenChange]);

  const applyOpenState = (next: boolean) => {
    if (next) setHasOpened(true);
    setOpen(next);
    onOpenChange?.(next);
  };
  const handleOpenChange = (next: boolean) => {
    const requestId = ++openRequestRef.current;
    if (next && beforeOpen) {
      void beforeOpen().then(
        (proceed) => {
          if (proceed !== false && openRequestRef.current === requestId) applyOpenState(true);
        },
        () => undefined,
      );
      return;
    }
    applyOpenState(next);
  };

  const triggerLabel = onStop
    ? onStop.label
    : selected
      ? selected.label
      : hasUnavailableSelection
        ? "Model unavailable"
        : hasModels
          ? "Select model"
          : "No models";
  const unavailableMessage = `No chat models are available. Open ${settingsPathLabel("providers")} to discover models for a connection.`;

  return (
    <Popover open={open} onOpenChange={handleOpenChange}>
      <PopoverTrigger asChild>
        <Button
          variant="transparent"
          size="small"
          disabled={disabled || !hasModels}
          className={cn(
            "min-w-0 shrink max-w-[min(14rem,45vw)] gap-1.5",
            selected && "composer-model-trigger",
          )}
          aria-label={
            hasUnavailableSelection
              ? "Selected model is unavailable. Choose a model."
              : selected
                ? `Selected model: ${selected.label}${onStop ? `, ${onStop.label} on the Agent Slider` : ""}. Choose a model.`
                : hasModels
                  ? "Choose a model"
                  : unavailableMessage
          }
          title={
            hasUnavailableSelection
              ? "Selected model is unavailable."
              : hasModels
                ? undefined
                : unavailableMessage
          }
        >
          {selected ? (
            <ProviderIcon
              providerId={selected.providerId}
              providerLabel={selected.providerLabel}
              modelId={selected.model}
              artwork={selected.providerArtwork}
              className="size-4 text-tertiary"
            />
          ) : null}
          {/* With a provider icon to stand in, a narrow composer drops the label (see styles.css). */}
          <span className={cn("min-w-0 truncate", selected && "composer-model-label")}>
            {triggerLabel}
          </span>
        </Button>
      </PopoverTrigger>

      {hasOpened || open ? (
        <React.Suspense fallback={null}>
          <LazyAgentModelPopoverContent
            open={open}
            providers={providers}
            providerId={providerId}
            model={model}
            thinkingLevel={thinkingLevel}
            slider={slider}
            settingsLoaded={settingsLoaded}
            seedThinkingLevel={seedThinkingLevel}
            catalogLoading={catalog.isLoading}
            allEntries={allEntries}
            entries={entries}
            selectedValue={selectedValue}
            selected={selected}
            hiddenModelsByProvider={hiddenModelsByProvider}
            disabled={disabled}
            settingsBlockedReason={settingsBlockedReason}
            showDetails={showDetails}
            onChange={onChange}
            onSelectStop={onSelectStop}
            onSavingChange={onSavingChange}
            openSettings={openSettings}
            onClosePopover={closePopover}
            onDismissPopover={() => handleOpenChange(false)}
          />
        </React.Suspense>
      ) : null}
    </Popover>
  );
}

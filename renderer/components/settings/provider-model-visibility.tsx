import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ChevronDown } from "lucide-react";

import { Button, Switch, Text, toast } from "../ui";
import { ListSearchField } from "../list-search-field";
import { settingsApi } from "../../lib/ipc";
import { createModelEntries } from "../../lib/model-picker-data";
import { queryKeys, useSettings } from "../../lib/queries";
import type { AppSettings, Provider } from "../../lib/types";
import { GOOGLE_PROVIDER_ID } from "../../shared/google-provider";
import { isModelHidden } from "../../shared/model-visibility";

export function ProviderModelVisibility({
  provider,
  policyHidden: policyHiddenOverride,
}: {
  provider: Provider;
  policyHidden?: boolean;
}) {
  const queryClient = useQueryClient();
  const settings = useSettings();
  const [query, setQuery] = React.useState("");
  const [expanded, setExpanded] = React.useState(false);
  const [pending, setPending] = React.useState<
    { kind: "model"; id: string } | { kind: "show-all" | "hide-all" }
  >();
  const entries = React.useMemo(() => createModelEntries([provider]), [provider]);
  const hidden = settings.data?.hiddenModelsByProvider;
  const hiddenCount = entries.filter((entry) =>
    isModelHidden(hidden, provider.id, entry.model),
  ).length;
  const shownCount = entries.length - hiddenCount;
  const policyHidden =
    policyHiddenOverride ??
    (provider.id === GOOGLE_PROVIDER_ID &&
      settings.data?.geminiUsageScope === "transcription_only");
  const normalizedQuery = query.trim().toLocaleLowerCase();
  const filtered = normalizedQuery
    ? entries.filter((entry) =>
        `${entry.label} ${entry.model}`.toLocaleLowerCase().includes(normalizedQuery),
      )
    : entries;

  const cache = (saved: AppSettings) => {
    queryClient.setQueryData(queryKeys.settings, saved);
  };

  const setVisible = async (modelId: string, visible: boolean) => {
    setPending({ kind: "model", id: modelId });
    try {
      cache(await settingsApi.setModelVisibility(provider.id, modelId, !visible));
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't update model visibility.");
    } finally {
      setPending(undefined);
    }
  };

  const showAll = async () => {
    setPending({ kind: "show-all" });
    try {
      cache(await settingsApi.showAllProviderModels(provider.id));
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't show all models.");
    } finally {
      setPending(undefined);
    }
  };

  const hideAll = async () => {
    setPending({ kind: "hide-all" });
    try {
      cache(await settingsApi.hideAllProviderModels(provider.id));
    } catch (error) {
      toast.error(error instanceof Error ? error.message : "Couldn't hide all models.");
    } finally {
      setPending(undefined);
    }
  };

  if (entries.length === 0) return null;

  return (
    <section
      className="mt-4 border-t border-separator pt-4"
      aria-labelledby={`model-visibility-${provider.id}`}
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <Text id={`model-visibility-${provider.id}`} variant="small-strong" as="h3">
            Model visibility
          </Text>
          <Text variant="small" color="tertiary" as="p" className="mt-0.5">
            Hidden models stay configured and keep working in existing chats, but disappear from
            model pickers on this device and paired Aiden clients. Models the provider adds later
            start shown.
          </Text>
        </div>
        {!policyHidden ? (
          <div
            className="flex flex-wrap items-center justify-end gap-1"
            role="group"
            aria-label={`${provider.label} model visibility actions`}
          >
            {shownCount > 0 ? (
              <Button
                size="small"
                variant="transparent"
                disabled={pending !== undefined}
                onClick={() => void hideAll()}
              >
                {pending?.kind === "hide-all" ? "Hiding…" : "Hide all"}
              </Button>
            ) : null}
            {hiddenCount > 0 ? (
              <Button
                size="small"
                variant="muted"
                disabled={pending !== undefined}
                onClick={() => void showAll()}
              >
                {pending?.kind === "show-all" ? "Showing…" : "Show all"}
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>

      <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
        <Text variant="small" color="tertiary" className="shrink-0 tabular-nums">
          {shownCount} shown · {hiddenCount} hidden
        </Text>
        {!policyHidden ? (
          <Button
            type="button"
            size="small"
            variant="transparent"
            aria-expanded={expanded}
            aria-controls={`model-visibility-controls-${provider.id}`}
            onClick={() => setExpanded((value) => !value)}
          >
            Manage individual models
            <ChevronDown
              className={`size-3.5 transition-transform motion-reduce:transition-none ${expanded ? "rotate-180" : ""}`}
              aria-hidden="true"
            />
          </Button>
        ) : null}
      </div>

      {policyHidden ? (
        <Text variant="small" color="tertiary" as="p" className="mt-2" role="status">
          Google chat models are hidden by transcription-only access. Change Gemini access to Full
          models before managing model visibility.
        </Text>
      ) : shownCount === 0 ? (
        <Text variant="small" color="tertiary" as="p" className="mt-2" role="status">
          All models are hidden from new model selections. Existing chats keep their configured
          model.
        </Text>
      ) : null}

      {expanded && !policyHidden ? (
        <div id={`model-visibility-controls-${provider.id}`} className="mt-2 grid gap-2">
          <ListSearchField
            noun={`${provider.label} models`}
            value={query}
            onChange={setQuery}
            placeholder="Search models"
            fullWidth
            clearable
          />
          <div className="max-h-72 overflow-y-auto rounded-card bg-well">
            {filtered.length > 0 ? (
              filtered.map((entry) => {
                const visible = !isModelHidden(hidden, provider.id, entry.model);
                return (
                  <label
                    key={entry.value}
                    className="relative flex min-h-11 items-center gap-3 px-4 py-2 after:pointer-events-none after:absolute after:inset-x-4 after:bottom-0 after:h-px after:bg-separator last:after:hidden"
                  >
                    <span className="min-w-0 flex-1">
                      <Text variant="small" as="span" truncate title={entry.model}>
                        {entry.label}
                      </Text>
                      {entry.label !== entry.model ? (
                        <Text
                          variant="mini"
                          color="tertiary"
                          as="span"
                          truncate
                          className="mt-0.5 block"
                          title={entry.model}
                        >
                          {entry.model}
                        </Text>
                      ) : null}
                    </span>
                    <Switch
                      checked={visible}
                      disabled={pending !== undefined}
                      onCheckedChange={(checked) => void setVisible(entry.model, checked)}
                      aria-label={`${visible ? "Hide" : "Show"} ${entry.label} in model pickers`}
                    />
                  </label>
                );
              })
            ) : (
              <Text variant="small" color="tertiary" as="p" className="px-3 py-4 text-center">
                No matching models.
              </Text>
            )}
          </div>
        </div>
      ) : null}
    </section>
  );
}

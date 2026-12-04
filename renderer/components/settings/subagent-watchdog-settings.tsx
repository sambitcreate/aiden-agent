// Settings → Subagents → Watchdog & Verification (Track B, Slice B4).
//
// Lets the user manage:
// 1. Deterministic workspace LSP pre-pass (Slice B3; default on, zero LLM cost).
// 2. Opt-in second-model Subagent Watchdog (default off, non-ACP local connected
//    catalog ONLY — zero models.dev calls, subagents-only, never weakens human approvals).
// 3. Trusted workspace `WATCHDOG.md` digest approval (`ApprovalCodeWell` + exact SHA-256).
// Wrapped in <LiveGuard guard="you"> by SettingsView (`LIVE_USER_ONLY_SECTIONS`).

import * as React from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Callout,
  Dialog,
  EmptyState,
  Field,
  FieldSet,
  Input,
  RadioGroup,
  RadioGroupItem,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Switch,
  Text,
  toast,
} from "../ui";
import { ApprovalCodeWell } from "../approval-code-well";
import { settingsApi, subagentWatchdogApi } from "../../lib/ipc";
import { isUsable } from "../../lib/model-picker-data";
import { queryKeys, useProviders, useSettings } from "../../lib/queries";
import { isAcpHarnessProvider } from "../../shared/acp-harness";
import type { GenerationThinkingLevel } from "../../shared/generation-thinking";
import type {
  SubagentWatchdogCadence,
  SubagentWatchdogSettings as SubagentWatchdogSettingsConfig,
} from "../../shared/ipc-settings-usage-contracts";
import type {
  SubagentWatchdogGuidanceItem,
  SubagentWatchdogGuidanceListResponse,
} from "../../shared/subagent-watchdog";
import type { AppSettings } from "../../lib/types";

export const SUBAGENT_WATCHDOG_GUIDANCE_QUERY_KEY = ["subagentWatchdogGuidance"] as const;

const MODEL_INHERIT = "__inherit__";
const EFFORT_INHERIT = "__inherit__";
const DEFAULT_MID_RUN_EVERY_TOOL_CALLS = 8;

const EFFORT_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
  { value: EFFORT_INHERIT, label: "Inherit" },
  { value: "off", label: "Off" },
  { value: "low", label: "Low" },
  { value: "medium", label: "Medium" },
  { value: "high", label: "High" },
  { value: "xhigh", label: "Extra high" },
  { value: "max", label: "Max" },
];

const STATUS_BADGE: Record<
  SubagentWatchdogGuidanceItem["status"],
  { readonly label: string; readonly color: "green" | "warning" | "red" | "gray" }
> = {
  approved: { label: "Approved", color: "green" },
  "waiting-for-approval": { label: "Needs approval", color: "warning" },
  changed: { label: "Changed on disk", color: "warning" },
  invalid: { label: "Invalid", color: "red" },
};

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function normalizeForSave(
  draft: SubagentWatchdogSettingsConfig | undefined,
): SubagentWatchdogSettingsConfig | null {
  if (!draft) return null;
  const next: SubagentWatchdogSettingsConfig = {};
  if (draft.enabled === true) next.enabled = true;
  if (draft.model && draft.model.includes("/")) next.model = draft.model;
  if (draft.effort) next.effort = draft.effort;
  if (draft.cadence === "mid_run") next.cadence = "mid_run";
  if (
    typeof draft.midRunEveryToolCalls === "number" &&
    Number.isSafeInteger(draft.midRunEveryToolCalls) &&
    draft.midRunEveryToolCalls >= 1 &&
    draft.midRunEveryToolCalls <= 64 &&
    draft.midRunEveryToolCalls !== DEFAULT_MID_RUN_EVERY_TOOL_CALLS
  ) {
    next.midRunEveryToolCalls = draft.midRunEveryToolCalls;
  }
  if (draft.lspPrepass === false) next.lspPrepass = false;
  if (draft.failClosedOnError === true) next.failClosedOnError = true;
  return Object.keys(next).length > 0 ? next : null;
}

function WatchdogGuidanceRow({
  item,
  busy,
  onReview,
  onRevoke,
}: {
  item: SubagentWatchdogGuidanceItem;
  busy: boolean;
  onReview: (item: SubagentWatchdogGuidanceItem) => void;
  onRevoke: (item: SubagentWatchdogGuidanceItem) => void;
}): React.ReactElement {
  const badge = STATUS_BADGE[item.status];
  return (
    <Field
      label={`${item.workspaceName} · ${item.relativePath}`}
      description={
        item.error
          ? item.error
          : item.status === "approved"
            ? "Digest verified. Injected into watchdog reviews for this workspace."
            : item.status === "changed"
              ? "File changed since approval. Ignored until you approve the updated digest."
              : "Ignored by watchdog runs until you inspect and approve its exact SHA-256 digest."
      }
    >
      <div className="flex items-center gap-2">
        <Badge color={badge.color}>{badge.label}</Badge>
        {item.status === "approved" ? (
          <Button
            size="small"
            variant="transparent"
            disabled={busy}
            onClick={() => onRevoke(item)}
          >
            Revoke
          </Button>
        ) : item.status !== "invalid" && item.digest ? (
          <Button
            size="small"
            variant="filled"
            disabled={busy}
            onClick={() => onReview(item)}
          >
            {item.status === "changed" ? "Review update" : "Inspect & approve"}
          </Button>
        ) : null}
      </div>
    </Field>
  );
}

export function SubagentWatchdogSettings(): React.ReactElement {
  const queryClient = useQueryClient();
  const settings = useSettings();
  const providers = useProviders();
  const guidanceQuery = useQuery<SubagentWatchdogGuidanceListResponse>({
    queryKey: SUBAGENT_WATCHDOG_GUIDANCE_QUERY_KEY,
    queryFn: () => subagentWatchdogApi.list(),
  });

  const current: SubagentWatchdogSettingsConfig = React.useMemo(
    () => settings.data?.subagentWatchdog ?? {},
    [settings.data?.subagentWatchdog],
  );

  const [saving, setSaving] = React.useState(false);
  const [saveError, setSaveError] = React.useState<string | null>(null);
  const [toolCountDraft, setToolCountDraft] = React.useState<string>(
    String(current.midRunEveryToolCalls ?? DEFAULT_MID_RUN_EVERY_TOOL_CALLS),
  );
  const [reviewing, setReviewing] = React.useState<SubagentWatchdogGuidanceItem | null>(null);
  const [busyId, setBusyId] = React.useState<string | null>(null);

  React.useEffect(() => {
    setToolCountDraft(
      String(current.midRunEveryToolCalls ?? DEFAULT_MID_RUN_EVERY_TOOL_CALLS),
    );
  }, [current.midRunEveryToolCalls]);

  // Local connected non-ACP models ONLY — never contacts models.dev.
  const modelOptions = React.useMemo(() => {
    const items: Array<{ value: string; label: string }> = [];
    for (const provider of providers.data ?? []) {
      if (!isUsable(provider) || isAcpHarnessProvider(provider.id)) continue;
      for (const modelId of provider.models ?? []) {
        if (!modelId) continue;
        items.push({
          value: `${provider.id}/${modelId}`,
          label: `${provider.label} · ${modelId}`,
        });
      }
    }
    return items;
  }, [providers.data]);

  const commit = React.useCallback(
    async (
      nextDraft: SubagentWatchdogSettingsConfig,
      summary: string,
      allowUndo = true,
    ) => {
      const previousSettings = queryClient.getQueryData<AppSettings>(queryKeys.settings);
      const previousWatchdog = previousSettings?.subagentWatchdog;
      const payload = normalizeForSave(nextDraft);
      setSaving(true);
      setSaveError(null);
      try {
        const saved = await settingsApi.setSubagentWatchdog(payload);
        queryClient.setQueryData(queryKeys.settings, saved);
        if (allowUndo) {
          toast.success(summary, {
            action: {
              label: "Undo",
              onClick: () => {
                void settingsApi
                  .setSubagentWatchdog(normalizeForSave(previousWatchdog))
                  .then((restored) => {
                    queryClient.setQueryData(queryKeys.settings, restored);
                  })
                  .catch((error: unknown) => {
                    toast.error(errorMessage(error, "Could not undo watchdog settings change."));
                  });
              },
            },
          });
        }
      } catch (error) {
        const message = errorMessage(error, "Could not save watchdog settings.");
        setSaveError(message);
        toast.error(message);
      } finally {
        setSaving(false);
      }
    },
    [queryClient],
  );

  const handleApprove = React.useCallback(
    async (item: SubagentWatchdogGuidanceItem) => {
      if (!item.digest) return;
      setBusyId(item.id);
      try {
        const updated = await subagentWatchdogApi.approve({
          workspaceId: item.workspaceId,
          relativePath: item.relativePath,
          expectedDigest: item.digest,
        });
        queryClient.setQueryData(SUBAGENT_WATCHDOG_GUIDANCE_QUERY_KEY, updated);
        setReviewing(null);
        toast.success(`Approved ${item.relativePath} for ${item.workspaceName}.`);
      } catch (error) {
        toast.error(errorMessage(error, "Could not approve WATCHDOG.md."));
      } finally {
        setBusyId(null);
      }
    },
    [queryClient],
  );

  const handleRevoke = React.useCallback(
    async (item: SubagentWatchdogGuidanceItem) => {
      setBusyId(item.id);
      try {
        const updated = await subagentWatchdogApi.revoke({
          workspaceId: item.workspaceId,
          relativePath: item.relativePath,
          ...(item.digest ? { digest: item.digest } : {}),
        });
        queryClient.setQueryData(SUBAGENT_WATCHDOG_GUIDANCE_QUERY_KEY, updated);
        toast.success(`Revoked ${item.relativePath} for ${item.workspaceName}.`);
      } catch (error) {
        toast.error(errorMessage(error, "Could not revoke WATCHDOG.md."));
      } finally {
        setBusyId(null);
      }
    },
    [queryClient],
  );

  const watchdogEnabled = current.enabled === true;
  const lspPrepassEnabled = current.lspPrepass !== false;
  const cadence: SubagentWatchdogCadence = current.cadence === "mid_run" ? "mid_run" : "boundary";
  const failClosedOnError = current.failClosedOnError === true;
  const guidanceItems = guidanceQuery.data?.items ?? [];

  const commitToolCount = () => {
    const parsed = Number.parseInt(toolCountDraft.trim(), 10);
    if (!Number.isSafeInteger(parsed) || parsed < 1 || parsed > 64) {
      setToolCountDraft(
        String(current.midRunEveryToolCalls ?? DEFAULT_MID_RUN_EVERY_TOOL_CALLS),
      );
      setSaveError("Mid-run tool-call interval must be a whole number from 1 to 64.");
      return;
    }
    if (parsed === (current.midRunEveryToolCalls ?? DEFAULT_MID_RUN_EVERY_TOOL_CALLS)) {
      setSaveError(null);
      return;
    }
    void commit(
      { ...current, midRunEveryToolCalls: parsed },
      `Watchdog mid-run cadence updated to every ${parsed} committed tool calls.`,
    );
  };

  return (
    <div className="flex flex-col gap-6" aria-busy={saving}>
      {saveError ? <Callout color="red">{saveError}</Callout> : null}

      {guidanceQuery.data?.enabled === false ? (
        <Callout color="warning">
          Subagent watchdog is disabled by environment configuration
          (AIDEN_SUBAGENT_WATCHDOG_ENABLED=0). Your preferences stay saved and apply once re-enabled.
        </Callout>
      ) : null}

      {guidanceQuery.data?.trustStoreError ? (
        <Callout color="red">
          Watchdog guidance trust store could not be read: {guidanceQuery.data.trustStoreError}.
          Project WATCHDOG.md files are blocked until repaired.
        </Callout>
      ) : null}

      <FieldSet
        title="Deterministic verification"
        hint="Runs locally with zero model calls before subagent acceptance."
      >
        <Field
          label="Workspace LSP pre-pass"
          description="In Full-permission chats, check TypeScript and JavaScript edits by implementers with the local language server and block newly introduced errors (baseline errors are ignored)."
        >
          <Switch
            aria-label="Workspace LSP pre-pass"
            checked={lspPrepassEnabled}
            disabled={saving}
            onCheckedChange={(checked) => {
              void commit(
                { ...current, lspPrepass: checked },
                checked ? "Workspace LSP pre-pass enabled." : "Workspace LSP pre-pass disabled.",
              );
            }}
          />
        </Field>
      </FieldSet>

      <FieldSet
        title="Second-model subagent watchdog"
        hint="Optional, tool-free review of subagent edits against their task. Runs for workspace subagents only (never Bots or nested depth-2 children) and never approves or bypasses human tool approvals."
      >
        <Field
          label="Enable second-model watchdog"
          description="Off by default. When enabled, runs a bounded tool-free JSON review in an isolated process (30 s cap, up to 4 reviews per run)."
        >
          <Switch
            aria-label="Enable second-model watchdog"
            checked={watchdogEnabled}
            disabled={saving}
            onCheckedChange={(checked) => {
              void commit(
                { ...current, enabled: checked },
                checked ? "Subagent watchdog enabled." : "Subagent watchdog disabled.",
              );
            }}
          />
        </Field>

        <Field
          label="Watchdog model"
          description="Connected non-ACP model used for watchdog reviews. Uses only your locally configured providers."
        >
          <Select
            value={current.model ?? MODEL_INHERIT}
            disabled={saving}
            onValueChange={(value) => {
              const next = { ...current };
              if (value === MODEL_INHERIT) delete next.model;
              else next.model = value;
              void commit(next, "Watchdog model updated.");
            }}
          >
            <SelectTrigger aria-label="Watchdog model" className="w-60">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={MODEL_INHERIT}>Inherit subagent model</SelectItem>
              {current.model && !modelOptions.some((option) => option.value === current.model) ? (
                <SelectItem value={current.model}>{current.model}</SelectItem>
              ) : null}
              {modelOptions.map((option) => (
                <SelectItem key={option.value} value={option.value}>
                  {option.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>

        <Field
          label="Watchdog reasoning effort"
          description="Optional reasoning effort override for watchdog checks."
        >
          <Select
            value={current.effort ?? EFFORT_INHERIT}
            disabled={saving}
            onValueChange={(value) => {
              const next = { ...current };
              if (value === EFFORT_INHERIT) delete next.effort;
              else next.effort = value as GenerationThinkingLevel;
              void commit(next, "Watchdog effort updated.");
            }}
          >
            <SelectTrigger aria-label="Watchdog reasoning effort" className="w-44">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {EFFORT_OPTIONS.map((option) => (
                <SelectItem key={option.value} value={option.value}>
                  {option.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>

        <div className="px-4 py-3">
          <Text as="p" variant="small" className="font-medium text-primary">
            Review cadence
          </Text>
          <Text as="p" variant="small" color="secondary" className="mt-0.5 mb-2.5">
            Choose whether the watchdog reviews only when a subagent finishes or also checks periodically during long runs.
          </Text>
          <RadioGroup
            value={cadence}
            disabled={saving}
            onValueChange={(value) => {
              const nextCadence: SubagentWatchdogCadence =
                value === "mid_run" ? "mid_run" : "boundary";
              void commit(
                { ...current, cadence: nextCadence },
                nextCadence === "mid_run"
                  ? "Watchdog cadence set to mid-run and completion."
                  : "Watchdog cadence set to completion boundary only.",
              );
            }}
            className="flex flex-col gap-1.5"
          >
            <label className="flex cursor-pointer items-start gap-3 rounded-lg bg-surface-secondary/50 px-3 py-2.5 transition-colors hover:bg-surface-secondary">
              <RadioGroupItem value="boundary" id="watchdog-cadence-boundary" className="mt-0.5" />
              <div className="flex flex-col">
                <span className="text-sm font-medium text-primary">Completion boundary only</span>
                <span className="text-xs text-secondary">
                  Reviews once after a subagent completes when repository changes occurred.
                </span>
              </div>
            </label>
            <label className="flex cursor-pointer items-start gap-3 rounded-lg bg-surface-secondary/50 px-3 py-2.5 transition-colors hover:bg-surface-secondary">
              <RadioGroupItem value="mid_run" id="watchdog-cadence-midrun" className="mt-0.5" />
              <div className="flex flex-col">
                <span className="text-sm font-medium text-primary">Mid-run and completion</span>
                <span className="text-xs text-secondary">
                  Checks periodically after committed file edits or shell commands and steers if blockers appear (halts after 2 consecutive blockers).
                </span>
              </div>
            </label>
          </RadioGroup>
        </div>

        {cadence === "mid_run" ? (
          <Field
            label="Mid-run interval (committed tool calls)"
            description="Run a mid-run check after every N committed file writes or shell calls (1–64, default 8)."
          >
            <Input
              aria-label="Mid-run interval"
              type="number"
              min={1}
              max={64}
              value={toolCountDraft}
              disabled={saving}
              onChange={(event) => setToolCountDraft(event.target.value)}
              onBlur={commitToolCount}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  commitToolCount();
                }
              }}
              className="w-24 tabular-nums"
            />
          </Field>
        ) : null}

        <Field
          label="Fail closed if watchdog is unavailable"
          description="Off by default: a provider timeout or outage falls back to deterministic LSP and acceptance checks with an unavailable badge. Turn on to reject acceptance instead."
        >
          <Switch
            aria-label="Fail closed if watchdog is unavailable"
            checked={failClosedOnError}
            disabled={saving}
            onCheckedChange={(checked) => {
              void commit(
                { ...current, failClosedOnError: checked },
                checked
                  ? "Watchdog will fail closed on provider outages."
                  : "Watchdog will fall back to deterministic checks on provider outages.",
              );
            }}
          />
        </Field>
      </FieldSet>

      <FieldSet
        title="Trusted workspace WATCHDOG.md guidance"
        hint="Optional repository checklist (.aiden/WATCHDOG.md or WATCHDOG.md, up to 16 KiB). Ignored until you inspect and approve its exact SHA-256 digest."
      >
        {guidanceItems.length === 0 ? (
          <EmptyState
            title="No workspace WATCHDOG.md files found"
            description="Add .aiden/WATCHDOG.md in a workspace to define project-specific watchdog rules. Every file requires digest-pinned approval before injection."
          />
        ) : (
          guidanceItems.map((item) => (
            <WatchdogGuidanceRow
              key={item.id}
              item={item}
              busy={busyId === item.id}
              onReview={setReviewing}
              onRevoke={handleRevoke}
            />
          ))
        )}
      </FieldSet>

      <Dialog
        open={reviewing !== null}
        onOpenChange={(open) => {
          if (!open && busyId === null) setReviewing(null);
        }}
        title={reviewing ? `Approve ${reviewing.relativePath}?` : "Approve WATCHDOG.md"}
        description="Approving pins this file's exact SHA-256 digest in your profile trust store. Any edit on disk invalidates approval until you review it again."
        cancelLabel="Cancel"
        confirmLabel="Approve digest"
        confirmDisabled={!reviewing?.digest}
        busy={busyId !== null}
        onConfirm={() => {
          if (reviewing) void handleApprove(reviewing);
        }}
      >
        {reviewing ? (
          <div className="flex flex-col gap-4">
            <Text as="p" variant="small" color="secondary">
              Workspace: <strong>{reviewing.workspaceName}</strong> ({reviewing.relativePath})
            </Text>
            <ApprovalCodeWell label="SHA-256 digest">
              {reviewing.digest ?? ""}
            </ApprovalCodeWell>
            <ApprovalCodeWell label="WATCHDOG.md contents">
              {reviewing.preview ?? ""}
            </ApprovalCodeWell>
          </div>
        ) : null}
      </Dialog>
    </div>
  );
}

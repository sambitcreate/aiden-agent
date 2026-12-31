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
  RadioChoiceCard,
  RadioGroup,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  SettingsDisclosure,
  Switch,
  Text,
  toast,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { SettingsSaveBanner } from "./settings-save-banner";
import { ApprovalCodeWell } from "../approval-code-well";
import { settingsApi } from "../../lib/ipc";
import { subagentWatchdogApi } from "../../lib/ipc-subagents";
import { isUsable } from "../../lib/model-picker-data";
import { queryKeys, useProviders, useSettings } from "../../lib/queries";
import { useSettingsSaveQueue } from "../../lib/use-settings-save";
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
  {
    readonly label: string;
    readonly color: "green" | "warning" | "red" | "gray";
  }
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
              : item.status === "invalid"
                ? "Invalid WATCHDOG.md. Ignored by watchdog runs until the file is fixed."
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
            aria-label={`Revoke ${item.relativePath} for ${item.workspaceName}`}
            onClick={() => onRevoke(item)}
          >
            Revoke
          </Button>
        ) : item.status !== "invalid" && item.digest ? (
          <Button
            size="small"
            variant="filled"
            disabled={busy}
            aria-label={`${item.status === "changed" ? "Review update for" : "Inspect & approve"} ${item.relativePath} for ${item.workspaceName}`}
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
  const settingsUnavailable = settings.isError;

  const saveQueue = useSettingsSaveQueue();
  const confirmedRef = React.useRef<SubagentWatchdogSettingsConfig>(current);
  React.useEffect(() => {
    if (!saveQueue.saving) {
      confirmedRef.current = current;
    }
  }, [current, saveQueue.saving]);
  const [toolCountError, setToolCountError] = React.useState<string | null>(null);
  const [toolCountDraft, setToolCountDraft] = React.useState<string>(
    String(current.midRunEveryToolCalls ?? DEFAULT_MID_RUN_EVERY_TOOL_CALLS),
  );
  const [reviewing, setReviewing] = React.useState<SubagentWatchdogGuidanceItem | null>(null);
  const [busyId, setBusyId] = React.useState<string | null>(null);

  React.useEffect(() => {
    setToolCountDraft(String(current.midRunEveryToolCalls ?? DEFAULT_MID_RUN_EVERY_TOOL_CALLS));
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
    (
      field: keyof SubagentWatchdogSettingsConfig,
      updater: (latest: SubagentWatchdogSettingsConfig) => SubagentWatchdogSettingsConfig,
      summary: string,
      failure: string,
      allowUndo = true,
    ) => {
      const beforeValue = (queryClient.getQueryData<AppSettings>(queryKeys.settings)
        ?.subagentWatchdog ?? confirmedRef.current)[field];
      const applyToCache = (
        fn: (latest: SubagentWatchdogSettingsConfig) => SubagentWatchdogSettingsConfig,
      ) => {
        queryClient.setQueryData<AppSettings>(queryKeys.settings, (existing) => {
          const base = existing?.subagentWatchdog ?? {};
          const payload = normalizeForSave(fn(base));
          const copy = { ...(existing ?? {}) } as AppSettings;
          if (payload === null) delete copy.subagentWatchdog;
          else copy.subagentWatchdog = payload;
          return copy;
        });
      };

      void saveQueue.enqueue({
        key: field,
        failure,
        optimistic: () => {
          applyToCache(updater);
        },
        write: async () => {
          const next = updater(confirmedRef.current);
          const payload = normalizeForSave(next);
          return settingsApi.setSubagentWatchdog(payload);
        },
        onSuccess: (saved) => {
          confirmedRef.current = saved.subagentWatchdog ?? {};
          applyToCache((latest) => {
            const next = { ...latest };
            const savedVal = saved.subagentWatchdog?.[field];
            if (savedVal === undefined) delete next[field];
            else (next as Record<string, unknown>)[field] = savedVal;
            return next;
          });
          if (allowUndo) {
            toast.success(summary, {
              action: {
                label: "Undo",
                onClick: () => {
                  commit(
                    field,
                    (latest) => {
                      const reverted = { ...latest };
                      if (beforeValue === undefined) delete reverted[field];
                      else (reverted as Record<string, unknown>)[field] = beforeValue;
                      return reverted;
                    },
                    "Reverted watchdog settings.",
                    "Could not undo watchdog settings change.",
                    false,
                  );
                },
              },
            });
          }
        },
        onRollback: () => {
          applyToCache((latest) => {
            const restored = { ...latest };
            const confirmedVal = confirmedRef.current[field];
            if (confirmedVal === undefined) delete restored[field];
            else (restored as Record<string, unknown>)[field] = confirmedVal;
            return restored;
          });
        },
      });
    },
    [queryClient, saveQueue],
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
  const guidanceItems = React.useMemo(
    () => guidanceQuery.data?.items ?? [],
    [guidanceQuery.data?.items],
  );

  const guidanceCounts = React.useMemo(() => {
    let approved = 0;
    let waiting = 0;
    let changed = 0;
    let invalid = 0;
    for (const item of guidanceItems) {
      if (item.status === "approved") approved += 1;
      else if (item.status === "waiting-for-approval") waiting += 1;
      else if (item.status === "changed") changed += 1;
      else if (item.status === "invalid") invalid += 1;
    }
    return {
      approved,
      waiting,
      changed,
      invalid,
      attention: waiting + changed + invalid,
    };
  }, [guidanceItems]);

  const guidanceSummary = React.useMemo(() => {
    if (guidanceQuery.isError) return "Could not load workspace files";
    if (guidanceQuery.isPending) return "Checking workspace files…";
    if (guidanceItems.length === 0) return "No workspace files found";
    const parts: string[] = [];
    if (guidanceCounts.approved > 0) parts.push(`${guidanceCounts.approved} approved`);
    if (guidanceCounts.waiting > 0) {
      parts.push(
        guidanceCounts.waiting === 1
          ? "1 needs approval"
          : `${guidanceCounts.waiting} need approval`,
      );
    }
    if (guidanceCounts.changed > 0) parts.push(`${guidanceCounts.changed} changed on disk`);
    if (guidanceCounts.invalid > 0) parts.push(`${guidanceCounts.invalid} invalid`);
    return parts.join(" · ");
  }, [guidanceItems.length, guidanceCounts, guidanceQuery.isError, guidanceQuery.isPending]);

  const guidanceBadge =
    guidanceCounts.attention > 0 ? (
      <Badge color={guidanceCounts.invalid > 0 ? "red" : "warning"}>
        {guidanceCounts.attention === 1
          ? guidanceCounts.changed === 1
            ? "Changed on disk"
            : guidanceCounts.invalid === 1
              ? "Invalid"
              : "Needs approval"
          : `${guidanceCounts.attention} need review`}
      </Badge>
    ) : null;

  const approvedGuidanceItems = React.useMemo(
    () => guidanceItems.filter((item) => item.status === "approved"),
    [guidanceItems],
  );
  const reviewGuidanceItems = React.useMemo(
    () => guidanceItems.filter((item) => item.status !== "approved"),
    [guidanceItems],
  );

  const commitToolCount = () => {
    const parsed = Number.parseInt(toolCountDraft.trim(), 10);
    if (!Number.isSafeInteger(parsed) || parsed < 1 || parsed > 64) {
      setToolCountDraft(String(current.midRunEveryToolCalls ?? DEFAULT_MID_RUN_EVERY_TOOL_CALLS));
      setToolCountError("Mid-run tool-call interval must be a whole number from 1 to 64.");
      return;
    }
    setToolCountError(null);
    if (parsed === (current.midRunEveryToolCalls ?? DEFAULT_MID_RUN_EVERY_TOOL_CALLS)) {
      return;
    }
    commit(
      "midRunEveryToolCalls",
      (latest) => ({ ...latest, midRunEveryToolCalls: parsed }),
      `Watchdog mid-run cadence updated to every ${parsed} committed tool calls.`,
      "Could not save mid-run tool-call interval.",
    );
  };

  return (
    <div aria-busy={saveQueue.saving}>
      <SettingsSaveBanner save={saveQueue} />

      {settings.isError ? (
        <Callout
          color="red"
          role="alert"
          className="mb-7 flex-row items-center justify-between gap-4"
        >
          <div>
            <Text variant="strong">Watchdog settings are unavailable</Text>
            <Text as="p" variant="small" color="secondary" className="mt-0.5">
              {errorMessage(settings.error, "Could not load watchdog settings.")} Retry before
              changing settings.
            </Text>
          </div>
          <Button
            size="small"
            disabled={settings.isFetching}
            onClick={() => void settings.refetch()}
          >
            Retry
          </Button>
        </Callout>
      ) : null}

      {guidanceQuery.data?.enabled === false ? (
        <Callout color="warning" className="mb-7">
          Subagent watchdog is disabled by environment configuration
          (AIDEN_SUBAGENT_WATCHDOG_ENABLED=0). Your preferences stay saved and apply once
          re-enabled.
        </Callout>
      ) : null}

      {guidanceQuery.data?.trustStoreError ? (
        <Callout color="red" className="mb-7">
          Watchdog guidance trust store could not be read: {guidanceQuery.data.trustStoreError}.
          Project WATCHDOG.md files are blocked until repaired.
        </Callout>
      ) : null}

      <FieldSet
        title="Deterministic verification"
        hint={
          <InfoHint topic="deterministic verification">
            Runs locally with zero model calls before subagent acceptance.
          </InfoHint>
        }
      >
        <Field
          label="Workspace LSP pre-pass"
          description="Checks TypeScript and JavaScript edits with the local language server in Full-permission chats, blocking new errors."
        >
          <Switch
            aria-label="Workspace LSP pre-pass"
            checked={lspPrepassEnabled}
            disabled={settingsUnavailable}
            onCheckedChange={(checked) => {
              commit(
                "lspPrepass",
                (latest) => ({ ...latest, lspPrepass: checked }),
                checked ? "Workspace LSP pre-pass enabled." : "Workspace LSP pre-pass disabled.",
                "Could not save Workspace LSP pre-pass.",
              );
            }}
          />
        </Field>
      </FieldSet>

      <FieldSet
        title="Second-model subagent watchdog"
        hint={
          <InfoHint topic="second-model watchdog">
            Isolated tool-free review (30 s cap, up to 4 per run) for workspace subagents only,
            never Bots or nested subagents.
          </InfoHint>
        }
      >
        <Field
          label="Enable second-model watchdog"
          description="Off by default. Runs a bounded review of workspace subagent edits without bypassing approvals."
        >
          <Switch
            aria-label="Enable second-model watchdog"
            checked={watchdogEnabled}
            disabled={settingsUnavailable}
            onCheckedChange={(checked) => {
              commit(
                "enabled",
                (latest) => ({ ...latest, enabled: checked }),
                checked ? "Subagent watchdog enabled." : "Subagent watchdog disabled.",
                "Could not save second-model watchdog.",
              );
            }}
          />
        </Field>

        {watchdogEnabled ? (
          <>
            <Field
              label="Watchdog model"
              description="Local connected non-ACP model used for watchdog reviews."
            >
              <Select
                value={current.model ?? MODEL_INHERIT}
                disabled={settingsUnavailable}
                onValueChange={(value) => {
                  commit(
                    "model",
                    (latest) => {
                      const next = { ...latest };
                      if (value === MODEL_INHERIT) delete next.model;
                      else next.model = value;
                      return next;
                    },
                    "Watchdog model updated.",
                    "Could not save watchdog model.",
                  );
                }}
              >
                <SelectTrigger size="small" aria-label="Watchdog model" className="w-60 max-w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={MODEL_INHERIT}>Inherit subagent model</SelectItem>
                  {current.model &&
                  !modelOptions.some((option) => option.value === current.model) ? (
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
                disabled={settingsUnavailable}
                onValueChange={(value) => {
                  commit(
                    "effort",
                    (latest) => {
                      const next = { ...latest };
                      if (value === EFFORT_INHERIT) delete next.effort;
                      else next.effort = value as GenerationThinkingLevel;
                      return next;
                    },
                    "Watchdog effort updated.",
                    "Could not save watchdog reasoning effort.",
                  );
                }}
              >
                <SelectTrigger
                  size="small"
                  aria-label="Watchdog reasoning effort"
                  className="w-44 max-w-full"
                >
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

            <Field
              orientation="vertical"
              label="Review cadence"
              description="Choose when the watchdog reviews subagent work."
            >
              <RadioGroup
                orientation="vertical"
                aria-label="Review cadence"
                value={cadence}
                disabled={settingsUnavailable}
                onValueChange={(value) => {
                  const nextCadence: SubagentWatchdogCadence =
                    value === "mid_run" ? "mid_run" : "boundary";
                  commit(
                    "cadence",
                    (latest) => ({ ...latest, cadence: nextCadence }),
                    nextCadence === "mid_run"
                      ? "Watchdog cadence set to mid-run and completion."
                      : "Watchdog cadence set to completion boundary only.",
                    "Could not save review cadence.",
                  );
                }}
                className="gap-1.5"
              >
                <RadioChoiceCard
                  value="boundary"
                  title="Completion boundary only"
                  description="Reviews once after a subagent finishes with repository changes."
                  radioProps={{
                    id: "watchdog-cadence-boundary",
                    "aria-label": "Completion boundary only",
                  }}
                />
                <RadioChoiceCard
                  value="mid_run"
                  title="Mid-run and completion"
                  description="Checks periodically after committed edits or shell calls and halts after 2 consecutive blockers."
                  radioProps={{
                    id: "watchdog-cadence-midrun",
                    "aria-label": "Mid-run and completion",
                  }}
                />
              </RadioGroup>
            </Field>

            {cadence === "mid_run" ? (
              <Field
                label="Mid-run interval (committed tool calls)"
                description="Check after every N committed file writes or shell calls (1–64, default 8)."
              >
                <div className="flex flex-col items-end gap-1">
                  <Input
                    aria-label="Mid-run interval"
                    type="number"
                    min={1}
                    max={64}
                    value={toolCountDraft}
                    disabled={settingsUnavailable}
                    aria-invalid={toolCountError ? true : undefined}
                    onChange={(event) => {
                      setToolCountDraft(event.target.value);
                      if (toolCountError) setToolCountError(null);
                    }}
                    onBlur={commitToolCount}
                    onKeyDown={(event) => {
                      if (event.key === "Enter") {
                        event.preventDefault();
                        commitToolCount();
                      }
                    }}
                    className="w-24 tabular-nums"
                  />
                  {toolCountError ? (
                    <Text variant="small" color="status-red">
                      {toolCountError}
                    </Text>
                  ) : null}
                </div>
              </Field>
            ) : null}

            <Field
              label="Fail closed if watchdog is unavailable"
              hint={
                <InfoHint topic="fail-closed behavior">
                  Blocks subagent acceptance when the watchdog provider times out or fails;
                  deterministic LSP and acceptance checks still run.
                </InfoHint>
              }
              description="Off by default. Reject subagent acceptance until the watchdog responds instead of falling back."
            >
              <Switch
                aria-label="Fail closed if watchdog is unavailable"
                checked={failClosedOnError}
                disabled={settingsUnavailable}
                onCheckedChange={(checked) => {
                  commit(
                    "failClosedOnError",
                    (latest) => ({ ...latest, failClosedOnError: checked }),
                    checked
                      ? "Watchdog will fail closed on provider outages."
                      : "Watchdog will fall back to deterministic checks on provider outages.",
                    "Could not save fail-closed setting.",
                  );
                }}
              />
            </Field>
          </>
        ) : null}
      </FieldSet>

      <SettingsDisclosure
        title="Workspace WATCHDOG.md guidance"
        summary={guidanceSummary}
        description={
          <>
            <span>
              Optional repository checklist per workspace (.aiden/WATCHDOG.md or WATCHDOG.md, up to
              16 KiB). Files stay ignored until you inspect and approve their exact SHA-256 digest.
            </span>
            <InfoHint topic="WATCHDOG.md digest approval">
              Approval pins this exact SHA-256 digest in your profile trust store; any edit on disk
              invalidates it until you review it again.
            </InfoHint>
          </>
        }
        badge={guidanceBadge}
        defaultOpen={watchdogEnabled || guidanceCounts.attention > 0 || guidanceQuery.isError}
      >
        {guidanceQuery.isPending ? (
          <Text role="status" variant="small" color="secondary" className="block px-4 py-3">
            Checking workspace WATCHDOG.md files…
          </Text>
        ) : guidanceQuery.isError ? (
          <div role="alert" className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
            <Text variant="small" color="red">
              {errorMessage(guidanceQuery.error, "Could not load workspace WATCHDOG.md files.")}
            </Text>
            <Button
              size="small"
              disabled={guidanceQuery.isFetching}
              onClick={() => void guidanceQuery.refetch()}
            >
              Try again
            </Button>
          </div>
        ) : guidanceItems.length === 0 ? (
          <EmptyState
            title="No workspace WATCHDOG.md files found"
            description="Add .aiden/WATCHDOG.md in a workspace for project rules. Each file needs digest approval before use."
          />
        ) : reviewGuidanceItems.length > 0 ? (
          reviewGuidanceItems.map((item) => (
            <WatchdogGuidanceRow
              key={item.id}
              item={item}
              busy={busyId === item.id}
              onReview={setReviewing}
              onRevoke={handleRevoke}
            />
          ))
        ) : (
          <Text variant="small" color="secondary" className="block px-4 py-3">
            All workspace WATCHDOG.md files are approved.
          </Text>
        )}
      </SettingsDisclosure>

      {approvedGuidanceItems.length > 0 ? (
        <FieldSet title="Approved WATCHDOG.md guidance">
          {approvedGuidanceItems.map((item) => (
            <WatchdogGuidanceRow
              key={item.id}
              item={item}
              busy={busyId === item.id}
              onReview={setReviewing}
              onRevoke={handleRevoke}
            />
          ))}
        </FieldSet>
      ) : null}

      <Dialog
        open={reviewing !== null}
        onOpenChange={(open) => {
          if (!open && busyId === null) setReviewing(null);
        }}
        title={reviewing ? `Approve ${reviewing.relativePath}?` : "Approve WATCHDOG.md"}
        description="Pins this file's SHA-256 digest in your trust store. Any edit on disk requires a fresh review."
        cancelLabel="Cancel"
        confirmLabel="Approve digest"
        confirmDisabled={!reviewing?.digest}
        confirmDisabledReason={
          !reviewing?.digest ? "No SHA-256 digest is available to approve." : undefined
        }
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
            <ApprovalCodeWell label="SHA-256 digest">{reviewing.digest ?? ""}</ApprovalCodeWell>
            <ApprovalCodeWell label="WATCHDOG.md contents">
              {reviewing.preview ?? ""}
            </ApprovalCodeWell>
          </div>
        ) : null}
      </Dialog>
    </div>
  );
}

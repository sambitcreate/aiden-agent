// Settings → Subagents (Agents tab, Slice C1).
//
// Displays built-in roles, user agents (~/.aiden/agents/*.md), and project agents
// (<workspace>/.aiden/agents/*.md) with soft-fill semantic status badges and an
// ApprovalCodeWell digest-pinned approval dialog. Wrapped in <LiveGuard guard="you">
// by SettingsView. Zero models.dev calls, zero brain icons.

import * as React from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Badge, Button, Callout, Dialog, EmptyState, Field, FieldSet, Text, toast } from "../ui";
import { ApprovalCodeWell } from "../approval-code-well";
import { MemoryCardIcon } from "../memory-card-icon";
import { SubagentAgentDetailSheet } from "./subagent-agent-detail-sheet";
import { subagentAgentsApi } from "../../lib/ipc-subagents";
import type {
  SubagentAgentListingItem,
  SubagentAgentsListResponse,
} from "../../shared/subagent-agents";

export const SUBAGENT_AGENTS_QUERY_KEY = ["subagents", "agents"] as const;

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function statusBadge(item: SubagentAgentListingItem): {
  color: "gray" | "green" | "red" | "blue" | "warning";
  label: string;
} {
  if (item.source === "builtin") {
    return { color: "gray", label: "Built-in" };
  }
  switch (item.status) {
    case "approved":
      return { color: "green", label: "Approved" };
    case "waiting-for-approval":
      return { color: "warning", label: "Waiting for approval" };
    case "changed":
      return { color: "warning", label: "Changed" };
    case "invalid":
      return { color: "red", label: "Invalid" };
  }
}

function formatFrontmatterSummary(item: SubagentAgentListingItem): string {
  const lines: string[] = [
    `name: ${item.name}`,
    `baseRole: ${item.baseRole}`,
    `source: ${item.source}${item.relativePath ? ` (${item.relativePath})` : ""}`,
  ];
  if (item.description) lines.push(`description: ${item.description}`);
  if (item.maxTurns !== undefined) lines.push(`maxTurns: ${item.maxTurns}`);
  if (item.defaultContext) lines.push(`defaultContext: ${item.defaultContext}`);
  if (item.model) lines.push(`model: ${item.model}`);
  if (item.effort) lines.push(`effort: ${item.effort}`);
  if (item.tools && item.tools.length > 0) lines.push(`tools: [${item.tools.join(", ")}]`);
  if (item.capabilities) {
    const entries = Object.entries(item.capabilities)
      .filter(([, value]) => value !== undefined)
      .map(([key, value]) => `${key}=${String(value)}`);
    if (entries.length > 0) lines.push(`capabilities: ${entries.join(", ")}`);
  }
  if (item.digest) lines.push(`sha256: ${item.digest}`);
  return lines.join("\n");
}

function AgentRow({
  item,
  busy,
  onReview,
  onRevoke,
  onInspect,
}: {
  item: SubagentAgentListingItem;
  busy: boolean;
  onReview: (item: SubagentAgentListingItem) => void;
  onRevoke: (item: SubagentAgentListingItem) => void;
  onInspect: (item: SubagentAgentListingItem) => void;
}) {
  const badge = statusBadge(item);
  const needsApproval =
    item.source !== "builtin" &&
    (item.status === "waiting-for-approval" || item.status === "changed") &&
    Boolean(item.digest);
  const canRevoke =
    item.source !== "builtin" &&
    item.status === "approved" &&
    (item.source === "project" || item.shadowsBuiltin);
  const canInspectMemory = item.source === "builtin" || item.status === "approved";

  const metaParts = [
    `Base role: ${item.baseRole}`,
    ...(item.relativePath ? [item.relativePath] : []),
    ...(item.maxTurns !== undefined ? [`Max turns: ${item.maxTurns}`] : []),
    ...(item.model ? [`Model: ${item.model}`] : []),
    ...(item.memoryEnabled ? ["Memory tool enabled"] : []),
  ];

  const description = item.error
    ? `${metaParts.join(" · ")} — ${item.error}`
    : [item.description, metaParts.join(" · ")].filter(Boolean).join(" · ");

  return (
    <Field
      label={
        <span className="inline-flex flex-wrap items-center gap-2">
          <span>{item.name}</span>
          <Badge color={badge.color}>{badge.label}</Badge>
          {item.shadowsBuiltin ? <Badge color="blue">Shadows built-in</Badge> : null}
        </span>
      }
      description={description}
    >
      <div className="flex items-center gap-2">
        {canInspectMemory ? (
          <Button
            size="small"
            variant="transparent"
            disabled={busy}
            aria-label={`Memory & refinements for ${item.name}`}
            onClick={() => onInspect(item)}
          >
            <MemoryCardIcon className="mr-1.5 size-3.5" />
            Memory &amp; refinements
          </Button>
        ) : null}
        {needsApproval ? (
          <Button
            size="small"
            variant="accent"
            disabled={busy}
            aria-label={`${item.status === "changed" ? "Re-approve" : "Review & approve"} ${item.name}`}
            onClick={() => onReview(item)}
          >
            {item.status === "changed" ? "Re-approve" : "Review & approve"}
          </Button>
        ) : null}
        {canRevoke ? (
          <Button
            size="small"
            variant="transparent"
            disabled={busy}
            aria-label={`Revoke ${item.name}`}
            onClick={() => onRevoke(item)}
          >
            Revoke
          </Button>
        ) : null}
      </div>
    </Field>
  );
}

export function SubagentAgentsSettings(): React.ReactElement {
  const queryClient = useQueryClient();
  const [reviewing, setReviewing] = React.useState<SubagentAgentListingItem | null>(null);
  const [inspecting, setInspecting] = React.useState<SubagentAgentListingItem | null>(null);
  const [busyId, setBusyId] = React.useState<string | null>(null);

  const query = useQuery<SubagentAgentsListResponse>({
    queryKey: SUBAGENT_AGENTS_QUERY_KEY,
    queryFn: () => subagentAgentsApi.list(),
  });

  const data = query.data;
  const builtins = React.useMemo(
    () => (data?.agents ?? []).filter((agent) => agent.source === "builtin"),
    [data],
  );
  const userAgents = React.useMemo(
    () => (data?.agents ?? []).filter((agent) => agent.source === "user"),
    [data],
  );
  const projectGroups = React.useMemo(() => {
    const map = new Map<string, { label: string; items: SubagentAgentListingItem[] }>();
    for (const agent of data?.agents ?? []) {
      if (agent.source !== "project") continue;
      const key = agent.workspaceId ?? agent.workspaceRoot ?? "workspace";
      const label = agent.workspaceName ?? agent.workspaceRoot ?? "Workspace";
      const existing = map.get(key) ?? { label, items: [] };
      existing.items.push(agent);
      map.set(key, existing);
    }
    return [...map.values()];
  }, [data]);

  const handleApprove = async (item: SubagentAgentListingItem) => {
    if (item.source === "builtin" || !item.relativePath || !item.digest) return;
    setBusyId(item.id);
    try {
      const updated = await subagentAgentsApi.approve({
        source: item.source,
        relativePath: item.relativePath,
        expectedDigest: item.digest,
        ...(item.workspaceId ? { workspaceId: item.workspaceId } : {}),
      });
      queryClient.setQueryData(SUBAGENT_AGENTS_QUERY_KEY, updated);
      setReviewing(null);
      toast.success(`Approved custom agent "${item.name}".`);
    } catch (error) {
      toast.error(errorMessage(error, "Could not approve custom agent."));
    } finally {
      setBusyId(null);
    }
  };

  const handleRevoke = async (item: SubagentAgentListingItem) => {
    if (item.source === "builtin" || !item.relativePath) return;
    setBusyId(item.id);
    try {
      const updated = await subagentAgentsApi.revoke({
        source: item.source,
        relativePath: item.relativePath,
        ...(item.digest ? { digest: item.digest } : {}),
        ...(item.workspaceId ? { workspaceId: item.workspaceId } : {}),
      });
      queryClient.setQueryData(SUBAGENT_AGENTS_QUERY_KEY, updated);
      toast.success(`Revoked approval for "${item.name}".`);
    } catch (error) {
      toast.error(errorMessage(error, "Could not revoke custom agent approval."));
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div>
      {data && !data.enabled ? (
        <Callout color="warning" className="mb-7">
          Custom Markdown subagents are disabled for this launch
          (`AIDEN_SUBAGENT_CUSTOM_AGENTS_ENABLED=0`).
        </Callout>
      ) : null}

      {data?.trustStoreError ? (
        <Callout color="red" className="mb-7">
          The custom agent trust store could not be loaded: {data.trustStoreError}
        </Callout>
      ) : null}

      {query.isError ? (
        <Callout color="red" className="mb-7">
          {errorMessage(query.error, "Could not load subagent definitions.")}
        </Callout>
      ) : null}

      <FieldSet title="Built-in roles">
        {builtins.map((item) => (
          <AgentRow
            key={item.id}
            item={item}
            busy={busyId === item.id}
            onReview={setReviewing}
            onRevoke={handleRevoke}
            onInspect={setInspecting}
          />
        ))}
      </FieldSet>

      <FieldSet title="User agents">
        {userAgents.length === 0 ? (
          <EmptyState
            title="No user custom agents"
            description="Add a Markdown agent file under ~/.aiden/agents/ to make it available across workspaces."
          />
        ) : (
          userAgents.map((item) => (
            <AgentRow
              key={item.id}
              item={item}
              busy={busyId === item.id}
              onReview={setReviewing}
              onRevoke={handleRevoke}
              onInspect={setInspecting}
            />
          ))
        )}
      </FieldSet>

      {projectGroups.length === 0 ? (
        <FieldSet title="Project agents">
          <EmptyState
            title="No project custom agents"
            description="When a workspace contains .aiden/agents/*.md files, they appear here for review and digest-pinned approval."
          />
        </FieldSet>
      ) : (
        projectGroups.map((group) => (
          <FieldSet key={group.label} title={`Project agents · ${group.label}`}>
            {group.items.map((item) => (
              <AgentRow
                key={item.id}
                item={item}
                busy={busyId === item.id}
                onReview={setReviewing}
                onRevoke={handleRevoke}
                onInspect={setInspecting}
              />
            ))}
          </FieldSet>
        ))
      )}

      <SubagentAgentDetailSheet agent={inspecting} onClose={() => setInspecting(null)} />

      <Dialog
        open={reviewing !== null}
        onOpenChange={(open) => {
          if (!open && busyId === null) setReviewing(null);
        }}
        title={reviewing ? `Approve "${reviewing.name}"?` : "Approve custom agent"}
        description={
          reviewing?.shadowsBuiltin
            ? `This ${reviewing.source} agent shadows the built-in "${reviewing.name}" role. Approving pins its exact SHA-256 digest; any edit on disk requires re-approval.`
            : "Approving pins this agent's exact SHA-256 digest. If the file changes on disk, it will be blocked until you approve the updated definition."
        }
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
              Custom agent instructions are wrapped inside Aiden&apos;s immutable security envelope
              and can only narrow base role <strong>{reviewing.baseRole}</strong>.
            </Text>
            <ApprovalCodeWell label="Parsed frontmatter & SHA-256 digest">
              {formatFrontmatterSummary(reviewing)}
            </ApprovalCodeWell>
            <ApprovalCodeWell label="Custom agent prompt body">
              {reviewing.promptBody ?? ""}
            </ApprovalCodeWell>
          </div>
        ) : null}
      </Dialog>
    </div>
  );
}

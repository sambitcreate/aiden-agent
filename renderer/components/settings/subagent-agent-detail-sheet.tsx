// Settings → Subagents → Agents detail sheet (Slice C2).
//
// Manages profile-side bounded per-agent MEMORY.md (using MemoryCardIcon exclusively,
// zero brain icons) and user-initiated evidence-backed refinement overlays with
// before/after diff review, Apply/Discard, 10-snapshot rollback, destructive
// AlertDialog for Clear memory, and shared Undo toast.

import * as React from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertDialog,
  Badge,
  Button,
  Callout,
  Dialog,
  EmptyState,
  Field,
  FieldSet,
  Input,
  SettingsDisclosure,
  Text,
  toast,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { MemoryCardIcon } from "../memory-card-icon";
import { subagentMemoryApi, subagentRefinementsApi } from "../../lib/ipc-subagents";
import type {
  SubagentAgentListingItem,
  SubagentAgentProfileScope,
  SubagentMemoryEntryView,
  SubagentMemoryView,
  SubagentRefinementProposal,
  SubagentRefinementView,
} from "../../shared/subagent-agents";

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function defaultScopeForAgent(agent: SubagentAgentListingItem): SubagentAgentProfileScope {
  if (agent.source === "project" && agent.workspaceId) {
    return { kind: "workspace", workspaceId: agent.workspaceId };
  }
  return { kind: "user" };
}

function scopeCacheKey(scope: SubagentAgentProfileScope): string {
  return scope.kind === "workspace" ? `workspace:${scope.workspaceId}` : "user";
}

function formatDate(timestamp: number): string {
  try {
    return new Date(timestamp).toLocaleString();
  } catch {
    return String(timestamp);
  }
}

export interface SubagentAgentDetailSheetProps {
  readonly agent: SubagentAgentListingItem | null;
  readonly onClose: () => void;
}

export function SubagentAgentDetailSheet({
  agent,
  onClose,
}: SubagentAgentDetailSheetProps): React.ReactElement | null {
  const queryClient = useQueryClient();
  const scope = React.useMemo(
    () => (agent ? defaultScopeForAgent(agent) : ({ kind: "user" } as const)),
    [agent],
  );
  const scopeTag = scopeCacheKey(scope);

  const memoryQueryKey = React.useMemo(
    () => ["subagents", "memory", agent?.name ?? "", scopeTag] as const,
    [agent?.name, scopeTag],
  );
  const refinementQueryKey = React.useMemo(
    () => ["subagents", "refinements", agent?.name ?? "", scopeTag] as const,
    [agent?.name, scopeTag],
  );

  const [newEntryText, setNewEntryText] = React.useState("");
  const [editingEntryId, setEditingEntryId] = React.useState<string | null>(null);
  const [editingEntryText, setEditingEntryText] = React.useState("");
  const [confirmClearOpen, setConfirmClearOpen] = React.useState(false);
  const [memoryBusy, setMemoryBusy] = React.useState(false);
  const [clearMemoryError, setClearMemoryError] = React.useState<string | null>(null);

  const [suggesting, setSuggesting] = React.useState(false);
  const [refinementBusy, setRefinementBusy] = React.useState(false);
  const [proposal, setProposal] = React.useState<SubagentRefinementProposal | null>(null);

  React.useEffect(() => {
    setNewEntryText("");
    setEditingEntryId(null);
    setEditingEntryText("");
    setConfirmClearOpen(false);
    setClearMemoryError(null);
    setProposal(null);
  }, [agent?.id]);

  const memoryQuery = useQuery<SubagentMemoryView>({
    queryKey: memoryQueryKey,
    enabled: Boolean(agent),
    queryFn: () => subagentMemoryApi.get({ agentName: agent!.name, scope }),
  });

  const refinementQuery = useQuery<SubagentRefinementView>({
    queryKey: refinementQueryKey,
    enabled: Boolean(agent),
    queryFn: () => subagentRefinementsApi.get({ agentName: agent!.name, scope }),
  });

  if (!agent) return null;

  const memory = memoryQuery.data;
  const refinement = refinementQuery.data;
  const budgetPct = memory
    ? Math.min(100, Math.round((memory.usedBytes / Math.max(1, memory.maxBytes)) * 100))
    : 0;

  const restoreMemory = async (texts: readonly string[]) => {
    setMemoryBusy(true);
    try {
      const restored = await subagentMemoryApi.edit({
        agentName: agent.name,
        scope,
        action: "restore",
        texts,
      });
      queryClient.setQueryData(memoryQueryKey, restored.view);
      if (restored.ok) {
        toast.success(`Restored memory for "${agent.name}".`);
      } else {
        toast.error(restored.error ?? "Could not restore agent memory.");
      }
    } catch (error) {
      toast.error(errorMessage(error, "Could not restore agent memory."));
    } finally {
      setMemoryBusy(false);
    }
  };

  const handleAddMemory = async () => {
    const trimmed = newEntryText.trim();
    if (!trimmed) return;
    setMemoryBusy(true);
    try {
      const res = await subagentMemoryApi.edit({
        agentName: agent.name,
        scope,
        action: "add",
        content: trimmed,
      });
      queryClient.setQueryData(memoryQueryKey, res.view);
      if (!res.ok) {
        toast.error(res.error ?? "Could not add memory note.");
        return;
      }
      setNewEntryText("");
      if (res.changed && res.previousTexts) {
        const previous = res.previousTexts;
        toast.success("Added memory note.", {
          action: {
            label: "Undo",
            onClick: () => void restoreMemory(previous),
          },
        });
      }
    } catch (error) {
      toast.error(errorMessage(error, "Could not add memory note."));
    } finally {
      setMemoryBusy(false);
    }
  };

  const handleSaveEntry = async (entry: SubagentMemoryEntryView) => {
    setMemoryBusy(true);
    try {
      const res = await subagentMemoryApi.edit({
        agentName: agent.name,
        scope,
        action: "update",
        id: entry.id,
        content: editingEntryText,
      });
      queryClient.setQueryData(memoryQueryKey, res.view);
      if (!res.ok) {
        toast.error(res.error ?? "Could not update memory note.");
        return;
      }
      setEditingEntryId(null);
      setEditingEntryText("");
      if (res.previousTexts) {
        const previous = res.previousTexts;
        toast.success("Updated memory note.", {
          action: {
            label: "Undo",
            onClick: () => void restoreMemory(previous),
          },
        });
      }
    } catch (error) {
      toast.error(errorMessage(error, "Could not update memory note."));
    } finally {
      setMemoryBusy(false);
    }
  };

  const handleDeleteEntry = async (entry: SubagentMemoryEntryView) => {
    setMemoryBusy(true);
    try {
      const res = await subagentMemoryApi.edit({
        agentName: agent.name,
        scope,
        action: "delete",
        id: entry.id,
      });
      queryClient.setQueryData(memoryQueryKey, res.view);
      if (!res.ok) {
        toast.error(res.error ?? "Could not remove memory note.");
        return;
      }
      if (res.previousTexts) {
        const previous = res.previousTexts;
        toast.success("Removed memory note.", {
          action: {
            label: "Undo",
            onClick: () => void restoreMemory(previous),
          },
        });
      }
    } catch (error) {
      toast.error(errorMessage(error, "Could not remove memory note."));
    } finally {
      setMemoryBusy(false);
    }
  };

  const handleClearMemory = async () => {
    setMemoryBusy(true);
    setClearMemoryError(null);
    try {
      const res = await subagentMemoryApi.edit({
        agentName: agent.name,
        scope,
        action: "clear",
      });
      queryClient.setQueryData(memoryQueryKey, res.view);
      setConfirmClearOpen(false);
      if (res.previousTexts && res.previousTexts.length > 0) {
        const previous = res.previousTexts;
        toast.success(`Cleared memory for "${agent.name}".`, {
          action: {
            label: "Undo",
            onClick: () => void restoreMemory(previous),
          },
        });
      } else {
        toast.success(`Cleared memory for "${agent.name}".`);
      }
    } catch (error) {
      setClearMemoryError(errorMessage(error, "Could not clear agent memory."));
    } finally {
      setMemoryBusy(false);
    }
  };

  const handleSuggestRefinement = async () => {
    setSuggesting(true);
    try {
      const suggested = await subagentRefinementsApi.suggest({
        agentName: agent.name,
        scope,
      });
      setProposal(suggested);
    } catch (error) {
      toast.error(errorMessage(error, "Could not generate a refinement suggestion."));
    } finally {
      setSuggesting(false);
    }
  };

  const undoRefinementChange = async (
    previousText: string | null,
    previousRevisionId: string | null,
  ) => {
    setRefinementBusy(true);
    try {
      if (previousRevisionId) {
        const restored = await subagentRefinementsApi.rollback({
          agentName: agent.name,
          scope,
          revisionId: previousRevisionId,
        });
        queryClient.setQueryData(refinementQueryKey, restored.view);
        toast.success("Reverted refinement overlay.");
      } else if (previousText) {
        const restored = await subagentRefinementsApi.apply({
          agentName: agent.name,
          scope,
          text: previousText,
          summary: "Undo refinement change",
        });
        queryClient.setQueryData(refinementQueryKey, restored.view);
        toast.success("Reverted refinement overlay.");
      } else {
        const cleared = await subagentRefinementsApi.clear({
          agentName: agent.name,
          scope,
        });
        queryClient.setQueryData(refinementQueryKey, cleared.view);
        toast.success("Removed refinement overlay.");
      }
    } catch (error) {
      toast.error(errorMessage(error, "Could not undo refinement change."));
    } finally {
      setRefinementBusy(false);
    }
  };

  const handleApplyProposal = async () => {
    if (!proposal) return;
    setRefinementBusy(true);
    try {
      const applied = await subagentRefinementsApi.apply({
        agentName: agent.name,
        scope,
        text: proposal.proposedText,
        summary: proposal.rationale,
      });
      queryClient.setQueryData(refinementQueryKey, applied.view);
      setProposal(null);
      toast.success(`Applied refinement overlay for "${agent.name}".`, {
        action: {
          label: "Undo",
          onClick: () =>
            void undoRefinementChange(applied.previousText, applied.previousRevisionId),
        },
      });
    } catch (error) {
      toast.error(errorMessage(error, "Could not apply refinement overlay."));
    } finally {
      setRefinementBusy(false);
    }
  };

  const handleRollback = async (revisionId: string) => {
    setRefinementBusy(true);
    try {
      const rolled = await subagentRefinementsApi.rollback({
        agentName: agent.name,
        scope,
        revisionId,
      });
      queryClient.setQueryData(refinementQueryKey, rolled.view);
      toast.success("Restored refinement snapshot.", {
        action: {
          label: "Undo",
          onClick: () => void undoRefinementChange(rolled.previousText, rolled.previousRevisionId),
        },
      });
    } catch (error) {
      toast.error(errorMessage(error, "Could not roll back refinement snapshot."));
    } finally {
      setRefinementBusy(false);
    }
  };

  const handleClearRefinement = async () => {
    setRefinementBusy(true);
    try {
      const cleared = await subagentRefinementsApi.clear({
        agentName: agent.name,
        scope,
      });
      queryClient.setQueryData(refinementQueryKey, cleared.view);
      toast.success("Cleared active refinement overlay.", {
        action: {
          label: "Undo",
          onClick: () =>
            void undoRefinementChange(cleared.previousText, cleared.previousRevisionId),
        },
      });
    } catch (error) {
      toast.error(errorMessage(error, "Could not clear refinement overlay."));
    } finally {
      setRefinementBusy(false);
    }
  };

  const scopeLabel =
    agent.source === "project" && agent.workspaceName
      ? `Workspace: ${agent.workspaceName}`
      : "User profile scope";

  const dirty = editingEntryId !== null || newEntryText.trim() !== "";

  return (
    <>
      <Dialog
        open={Boolean(agent)}
        onOpenChange={(open) => {
          if (!open) onClose();
        }}
        dirty={dirty}
        busy={memoryBusy || refinementBusy}
        onEscapeKeyDown={(event) => {
          if (
            event.target instanceof HTMLElement &&
            event.target.dataset.escapeCancelsEdit === "true"
          ) {
            event.preventDefault();
          }
        }}
        size="large"
        title={`${agent.name} — Memory & Refinements`}
        description={`Base role: ${agent.baseRole} · ${scopeLabel}. Stored locally in Aiden's profile (never committed to git).`}
        confirmHidden
        cancelLabel="Close"
      >
        <div className="flex flex-col gap-6 py-2">
          <FieldSet
            title="Agent memory"
            hint={
              <InfoHint topic="agent memory">
                Stores bounded notes for this agent (up to 16 KiB, 200 lines, and 80 entries). Notes
                are scanned for secrets and prompt injection on every read and write.
              </InfoHint>
            }
            className="mb-0"
          >
            {memory && !memory.enabled ? (
              <div className="px-4 py-3">
                <Callout color="warning">Per-agent memory is turned off for this launch.</Callout>
              </div>
            ) : null}

            {memory && !memory.readable ? (
              <div className="px-4 py-3">
                <Callout color="red">
                  This agent&apos;s MEMORY.md is unreadable (
                  {memory.unreadableReason ?? "corrupted"}). Clear memory to reset it.
                </Callout>
              </div>
            ) : null}

            <Field
              label={
                <span className="inline-flex items-center gap-2">
                  <MemoryCardIcon className="size-4 text-secondary" />
                  <span>Memory budget</span>
                  {memory ? (
                    <Badge color={budgetPct >= 85 ? "warning" : "gray"}>
                      {memory.entries.length}/{memory.maxEntries} entries
                    </Badge>
                  ) : null}
                </span>
              }
              description={
                memory
                  ? `${memory.usedBytes.toLocaleString("en-US")} / ${memory.maxBytes.toLocaleString("en-US")} bytes · ${memory.usedLines}/${memory.maxLines} lines`
                  : "Loading memory…"
              }
            >
              <Button
                size="small"
                variant="transparent"
                disabled={memoryBusy || (!memory?.entries.length && memory?.readable !== false)}
                onClick={() => setConfirmClearOpen(true)}
              >
                Clear memory…
              </Button>
            </Field>

            {memory ? (
              <div className="px-4 pb-3">
                <div
                  className="h-1.5 w-full overflow-hidden rounded-full bg-fill-2"
                  role="progressbar"
                  aria-label="Agent memory byte usage"
                  aria-valuenow={budgetPct}
                  aria-valuemin={0}
                  aria-valuemax={100}
                >
                  <div
                    className="h-full rounded-full bg-accent transition-[width]"
                    style={{ width: `${budgetPct}%` }}
                  />
                </div>
              </div>
            ) : null}

            <div className="flex flex-col gap-2 px-4 py-3">
              <div className="flex items-center gap-2">
                <Input
                  value={newEntryText}
                  onChange={(event) => setNewEntryText(event.target.value)}
                  placeholder="Add a short declarative note for future runs…"
                  aria-label="New memory note"
                  disabled={memoryBusy || memory?.readable === false}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      event.preventDefault();
                      void handleAddMemory();
                    }
                  }}
                />
                <Button
                  size="small"
                  variant="filled"
                  disabled={memoryBusy || !newEntryText.trim() || memory?.readable === false}
                  onClick={() => void handleAddMemory()}
                >
                  Add note
                </Button>
              </div>
            </div>

            {memory && memory.entries.length === 0 && memory.readable ? (
              <div className="px-4 py-3">
                <EmptyState
                  title="No saved notes yet"
                  description="Notes added here or saved by this agent during a run appear in future runs as read-only context."
                />
              </div>
            ) : null}

            {memory && memory.entries.length > 0 ? (
              <SettingsDisclosure
                variant="inset"
                title="Saved notes"
                summary={`${memory.entries.length} ${memory.entries.length === 1 ? "note" : "notes"} saved`}
              >
                {memory.entries.map((entry, index) => {
                  const isEditing = editingEntryId === entry.id;
                  return (
                    <div key={entry.id} className="flex flex-col gap-2 px-4 py-3">
                      {isEditing ? (
                        <div className="flex flex-col gap-2">
                          <Input
                            value={editingEntryText}
                            onChange={(event) => setEditingEntryText(event.target.value)}
                            aria-label="Edit memory note"
                            data-escape-cancels-edit="true"
                            disabled={memoryBusy}
                            onKeyDown={(event) => {
                              if (event.key === "Enter") {
                                event.preventDefault();
                                if (!memoryBusy && editingEntryText.trim()) {
                                  void handleSaveEntry(entry);
                                }
                              } else if (event.key === "Escape") {
                                event.preventDefault();
                                event.stopPropagation();
                                setEditingEntryId(null);
                                setEditingEntryText("");
                              }
                            }}
                          />
                          <div className="flex items-center justify-end gap-2">
                            <Button
                              size="small"
                              variant="transparent"
                              disabled={memoryBusy}
                              onClick={() => {
                                setEditingEntryId(null);
                                setEditingEntryText("");
                              }}
                            >
                              Cancel
                            </Button>
                            <Button
                              size="small"
                              variant="accent"
                              disabled={memoryBusy || !editingEntryText.trim()}
                              onClick={() => void handleSaveEntry(entry)}
                            >
                              Save
                            </Button>
                          </div>
                        </div>
                      ) : (
                        <div className="flex items-start justify-between gap-3">
                          <Text variant="small" className="whitespace-pre-wrap break-words">
                            {entry.text}
                          </Text>
                          <div className="flex shrink-0 items-center gap-1">
                            <Button
                              size="small"
                              variant="transparent"
                              disabled={memoryBusy}
                              aria-label={`Edit memory note ${index + 1}`}
                              onClick={() => {
                                setEditingEntryId(entry.id);
                                setEditingEntryText(entry.text);
                              }}
                            >
                              Edit
                            </Button>
                            <Button
                              size="small"
                              variant="transparent"
                              disabled={memoryBusy}
                              aria-label={`Delete memory note ${index + 1}`}
                              onClick={() => void handleDeleteEntry(entry)}
                            >
                              Delete
                            </Button>
                          </div>
                        </div>
                      )}
                    </div>
                  );
                })}
              </SettingsDisclosure>
            ) : null}
          </FieldSet>

          <FieldSet
            title="Refinement overlay"
            hint={
              <InfoHint topic="refinement overlay">
                Optional prompt habits stored locally in your Aiden profile. Never modifies the base
                agent definition or widens its capabilities.
              </InfoHint>
            }
            className="mb-0"
          >
            {refinement && !refinement.enabled ? (
              <div className="px-4 py-3">
                <Callout color="warning">
                  Refinement overlays are turned off for this launch.
                </Callout>
              </div>
            ) : null}

            {refinement && !refinement.readable ? (
              <div className="px-4 py-3">
                <Callout color="red">
                  Stored refinement overlay failed validation (
                  {refinement.unreadableReason ?? "unreadable"}) and is not injected.
                </Callout>
              </div>
            ) : null}

            <Field
              label="Evidence-backed suggestion"
              description={
                refinement
                  ? `Analyzes sanitized metadata from the last ${refinement.recentRunCount} terminal run(s) using one tool-free model call.`
                  : "Loading refinement status…"
              }
            >
              <div className="flex items-center gap-2">
                <Button
                  size="small"
                  variant="filled"
                  disabled={
                    suggesting ||
                    refinementBusy ||
                    refinement?.enabled === false ||
                    (refinement?.recentRunCount ?? 0) === 0
                  }
                  onClick={() => void handleSuggestRefinement()}
                >
                  {suggesting ? "Suggesting…" : "Suggest refinement from recent runs…"}
                </Button>
                {refinement?.activeText || refinement?.readable === false ? (
                  <Button
                    size="small"
                    variant="transparent"
                    disabled={refinementBusy}
                    onClick={() => void handleClearRefinement()}
                  >
                    Clear overlay
                  </Button>
                ) : null}
              </div>
            </Field>

            {proposal ? (
              <div className="flex flex-col gap-3 px-4 py-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <Text variant="small-strong">
                    Proposed refinement ({proposal.runCount} runs · {proposal.modelLabel})
                  </Text>
                  <Badge color="blue">Review diff before applying</Badge>
                </div>
                <Text variant="small" color="secondary">
                  {proposal.rationale}
                </Text>
                <div className="@container">
                  <div className="grid grid-cols-1 gap-3 @[540px]:grid-cols-2">
                    <div className="flex flex-col gap-1 rounded-lg bg-fill-2 p-3">
                      <Text variant="small-strong" color="secondary">
                        Before (active overlay)
                      </Text>
                      <pre className="m-0 whitespace-pre-wrap break-words font-mono text-xs text-secondary">
                        {proposal.currentText ?? "(none)"}
                      </pre>
                    </div>
                    <div className="flex flex-col gap-1 rounded-lg bg-fill-2 p-3">
                      <Text variant="small-strong">After (proposed overlay)</Text>
                      <pre className="m-0 whitespace-pre-wrap break-words font-mono text-xs">
                        {proposal.proposedText}
                      </pre>
                    </div>
                  </div>
                </div>
                <div className="flex items-center justify-end gap-2">
                  <Button
                    size="small"
                    variant="transparent"
                    disabled={refinementBusy}
                    onClick={() => setProposal(null)}
                  >
                    Discard
                  </Button>
                  <Button
                    size="small"
                    variant="accent"
                    disabled={refinementBusy}
                    onClick={() => void handleApplyProposal()}
                  >
                    Apply
                  </Button>
                </div>
              </div>
            ) : null}

            <div className="flex flex-col gap-2 px-4 py-3">
              <Text variant="small-strong">Active overlay</Text>
              {refinement?.activeText ? (
                <pre className="m-0 whitespace-pre-wrap break-words rounded-lg bg-fill-2 p-3 font-mono text-xs">
                  {refinement.activeText}
                </pre>
              ) : (
                <Text variant="small" color="secondary">
                  No active refinement overlay for this agent.
                </Text>
              )}
            </div>

            {refinement && refinement.revisions.length > 0 ? (
              <SettingsDisclosure
                variant="inset"
                title="Saved snapshots"
                summary={`${refinement.revisions.length} ${refinement.revisions.length === 1 ? "snapshot" : "snapshots"} saved`}
              >
                <div className="flex flex-col gap-2 px-4 py-3">
                  {refinement.revisions.map((rev) => {
                    const isActive = refinement.activeRevisionId === rev.revisionId;
                    return (
                      <div
                        key={rev.revisionId}
                        className="flex items-center justify-between gap-3 rounded-lg bg-fill-2 px-3 py-2"
                      >
                        <div className="flex min-w-0 flex-col gap-0.5">
                          <span className="inline-flex items-center gap-2 text-xs font-medium">
                            <span className="truncate">{rev.summary}</span>
                            {isActive ? <Badge color="green">Active</Badge> : null}
                          </span>
                          <span className="text-xs text-secondary">
                            {formatDate(rev.createdAt)} · {rev.charCount} chars
                          </span>
                        </div>
                        {!isActive ? (
                          <Button
                            size="small"
                            variant="transparent"
                            disabled={refinementBusy}
                            aria-label={`Rollback to ${rev.summary}`}
                            onClick={() => void handleRollback(rev.revisionId)}
                          >
                            Rollback
                          </Button>
                        ) : null}
                      </div>
                    );
                  })}
                </div>
              </SettingsDisclosure>
            ) : null}
          </FieldSet>
        </div>
      </Dialog>

      <AlertDialog
        open={confirmClearOpen}
        onOpenChange={(nextOpen) => {
          setConfirmClearOpen(nextOpen);
          if (!nextOpen) setClearMemoryError(null);
        }}
        title={`Clear memory for "${agent.name}"?`}
        description={
          <>
            This removes all saved notes in this agent&apos;s MEMORY.md file. You can still undo
            immediately from the confirmation toast.
            {clearMemoryError ? (
              <Text as="p" variant="small" color="status-red" role="alert" className="mt-2">
                {clearMemoryError}
              </Text>
            ) : null}
          </>
        }
        confirmLabel={memoryBusy ? "Clearing…" : clearMemoryError ? "Try again" : "Clear memory"}
        confirmVariant="destructive"
        busy={memoryBusy}
        keepOpenOnConfirm
        onConfirm={handleClearMemory}
      />
    </>
  );
}

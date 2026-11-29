// Profile → Permissions → Start chats in workspaces (docs/bots-start-chats.md):
// the project workspaces a Bot may start chats in, each set to Ask each time
// or Always allow. A workspace's managed worktrees come with it.

import * as React from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Button, Dialog, Field, FieldSet, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Text } from "../../components/ui";
import { botsApi } from "../../lib/ipc";
import { userFacingErrorMessage } from "../../lib/ipc-error";
import type { BotChatPlace, BotChatPlaceApproval, BotChatPlacesView } from "../../shared/bot-workspace-chats";

export const botChatPlacesKey = (botId: string) => ["bot-chat-places", botId] as const;

const APPROVAL_LABELS: Readonly<Record<BotChatPlaceApproval, string>> = {
  ask: "Ask each time",
  always: "Always allow",
};

export interface BotChatPlacesApi {
  chatPlaces(botId: string): Promise<BotChatPlacesView>;
  setChatPlaces(botId: string, places: BotChatPlace[]): Promise<BotChatPlacesView>;
}

/** How the Permissions row describes the list. */
export function botChatPlacesSummary(view: BotChatPlacesView | undefined): string {
  if (!view) return "Workspaces where it may start chats";
  if (!view.enabled) return "Off for every Bot in Settings → Approvals → Advanced";
  if (view.places.length === 0) return "Nowhere yet";
  if (view.places.length === 1) return view.places[0]!.name;
  return `${view.places.length} workspaces`;
}

export function BotChatPlacesDialog({
  botId,
  botName,
  onClose,
  api = botsApi,
}: {
  botId: string;
  botName: string;
  onClose(): void;
  api?: BotChatPlacesApi;
}) {
  const qc = useQueryClient();
  const view = useQuery({ queryKey: botChatPlacesKey(botId), queryFn: () => api.chatPlaces(botId) });
  const [candidate, setCandidate] = React.useState("");
  const [saving, setSaving] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const data = view.data;

  const save = async (places: BotChatPlace[]) => {
    setSaving(true);
    setError(null);
    try {
      qc.setQueryData(botChatPlacesKey(botId), await api.setChatPlaces(botId, places));
      setCandidate("");
    } catch (failure) {
      setError(userFacingErrorMessage(failure, "Aiden couldn’t save this list."));
    } finally {
      setSaving(false);
    }
  };
  const current = (): BotChatPlace[] => (data?.places ?? []).map((place) => ({ workspaceId: place.workspaceId, approval: place.approval ?? "ask" }));
  const disabled = saving || !data;

  return (
    <Dialog open confirmHidden title={`Start chats in workspaces · ${botName}`} onOpenChange={(open) => { if (!open) onClose(); }}>
      <Text variant="small" color="secondary">
        {botName} can start ordinary Aiden chats in these workspaces, or in a worktree of one, and hand each a task. Ask each time shows you a card before each start; Always allow also lets its routines and check-ins start chats there.
      </Text>
      {data && !data.enabled ? (
        <Text role="status" variant="small" color="tertiary">
          Chats can’t start other chats right now: it’s off in Settings → Approvals → Advanced.
        </Text>
      ) : null}
      {error ? <Text role="alert" variant="small" color="red">{error}</Text> : null}
      {view.isError && !data ? (
        <Field label="Couldn’t load the workspaces">
          <Button size="small" onClick={() => void view.refetch()}>Try again</Button>
        </Field>
      ) : !data ? (
        <Text role="status">Loading workspaces…</Text>
      ) : (
        <FieldSet title="Workspaces">
          {data.places.length === 0 ? (
            <Field orientation="vertical">
              <Text variant="small" color="tertiary">No workspaces yet.</Text>
            </Field>
          ) : (
            data.places.map((place) => (
              <Field key={place.workspaceId} label={place.name} description={place.folderPath}>
                <Select
                  value={place.approval ?? "ask"}
                  disabled={disabled}
                  onValueChange={(next) =>
                    void save(current().map((row) => (row.workspaceId === place.workspaceId ? { ...row, approval: next as BotChatPlaceApproval } : row)))}
                >
                  <SelectTrigger aria-label={`When ${botName} starts a chat in ${place.name}`}>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {(Object.keys(APPROVAL_LABELS) as BotChatPlaceApproval[]).map((approval) => (
                      <SelectItem key={approval} value={approval}>{APPROVAL_LABELS[approval]}</SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <Button
                  size="small"
                  variant="transparent"
                  disabled={disabled}
                  aria-label={`Remove ${place.name}`}
                  onClick={() => void save(current().filter((row) => row.workspaceId !== place.workspaceId))}
                >
                  Remove
                </Button>
              </Field>
            ))
          )}
          <Field orientation="vertical" label="Add a workspace">
            <Select value={candidate} disabled={disabled || data.available.length === 0} onValueChange={setCandidate}>
              <SelectTrigger aria-label="Workspace to add">
                <SelectValue placeholder={data.available.length === 0 ? "No other project workspaces" : "Choose a workspace"} />
              </SelectTrigger>
              <SelectContent>
                {data.available.map((workspace) => (
                  <SelectItem key={workspace.workspaceId} value={workspace.workspaceId}>{workspace.name}</SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Button
              size="small"
              disabled={disabled || !data.available.some((workspace) => workspace.workspaceId === candidate)}
              onClick={() => void save([...current(), { workspaceId: candidate, approval: "ask" }])}
            >
              Add
            </Button>
          </Field>
        </FieldSet>
      )}
    </Dialog>
  );
}

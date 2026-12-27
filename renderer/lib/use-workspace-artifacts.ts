import * as React from "react";
import type {
  WorkspaceArtifactsChangedEvent,
  WorkspaceArtifactView,
} from "../shared/workspace-artifacts";
import { workspaceArtifactsApi } from "./ipc";

export interface WorkspaceArtifactsState {
  /** The workspace this list belongs to; null when no workspace is active. */
  workspaceId: string | null;
  views: WorkspaceArtifactView[];
  /** The list for `workspaceId` has been read at least once. */
  loaded: boolean;
  error: string | null;
  reload: () => void;
  /** Records page state the person changed, so the list matches what was saved. */
  rememberState: (artifactId: string, revision: number, state: Record<string, unknown>) => void;
}

/** A chat that just created an artifact shows it beside that chat; other windows only update their list. */
export function revealsWorkspaceArtifact(
  event: WorkspaceArtifactsChangedEvent,
  activeChat: { chatId: string | null; workspaceId: string | null },
): boolean {
  return (
    event.reason === "created" &&
    Boolean(event.chatId) &&
    event.chatId === activeChat.chatId &&
    event.workspaceId === activeChat.workspaceId
  );
}

/**
 * The active workspace's artifacts, re-read whenever main reports a change
 * to that workspace. `onChange` sees every change event, for any workspace.
 * When `enabled` is false, `workspaces:artifacts:list` IPC fetches are skipped
 * while `onChange` stays subscribed so reveal events can still open the tab.
 */
export function useWorkspaceArtifacts(
  workspaceId: string | null,
  onChange?: (event: WorkspaceArtifactsChangedEvent) => void,
  enabled = true,
): WorkspaceArtifactsState {
  const [state, setState] = React.useState<
    Omit<WorkspaceArtifactsState, "reload" | "rememberState">
  >({
    workspaceId,
    views: [],
    loaded: workspaceId === null,
    error: null,
  });
  const requestRef = React.useRef(0);
  const workspaceRef = React.useRef(workspaceId);
  const enabledRef = React.useRef(enabled);
  const onChangeRef = React.useRef(onChange);
  React.useLayoutEffect(() => {
    onChangeRef.current = onChange;
    enabledRef.current = enabled;
  }, [enabled, onChange]);

  const load = React.useCallback((id: string | null) => {
    const request = ++requestRef.current;
    if (id === null) {
      setState({ workspaceId: null, views: [], loaded: true, error: null });
      return;
    }
    workspaceArtifactsApi.list(id).then(
      (views) => {
        if (request !== requestRef.current) return;
        React.startTransition(() => {
          setState({ workspaceId: id, views, loaded: true, error: null });
        });
      },
      (error: unknown) => {
        if (request !== requestRef.current) return;
        React.startTransition(() => {
          setState((current) => ({
            workspaceId: id,
            // Keep the last good list for this workspace; a failed re-read is not an empty one.
            views: current.workspaceId === id ? current.views : [],
            loaded: true,
            error: error instanceof Error ? error.message : "Could not load artifacts.",
          }));
        });
      },
    );
  }, []);

  React.useEffect(() => {
    workspaceRef.current = workspaceId;
    enabledRef.current = enabled;
    if (!enabled) {
      requestRef.current += 1;
      setState((current) =>
        current.workspaceId === workspaceId &&
        current.views.length === 0 &&
        current.loaded === (workspaceId === null) &&
        current.error === null
          ? current
          : { workspaceId, views: [], loaded: workspaceId === null, error: null },
      );
      return;
    }
    setState((current) =>
      current.workspaceId === workspaceId
        ? current
        : { workspaceId, views: [], loaded: false, error: null },
    );
    load(workspaceId);
  }, [enabled, load, workspaceId]);

  React.useEffect(
    () =>
      workspaceArtifactsApi.onChanged((event) => {
        if (enabledRef.current && event.workspaceId === workspaceRef.current) {
          load(event.workspaceId);
        }
        onChangeRef.current?.(event);
      }),
    [load],
  );

  const reload = React.useCallback(() => load(workspaceRef.current), [load]);
  const rememberState = React.useCallback(
    (artifactId: string, revision: number, pageState: Record<string, unknown>) => {
      setState((current) => ({
        ...current,
        views: current.views.map((view) =>
          view.artifact.id === artifactId && view.artifact.revision === revision
            ? {
                ...view,
                artifact: {
                  ...view.artifact,
                  visual: { ...view.artifact.visual, state: pageState },
                },
              }
            : view,
        ),
      }));
    },
    [],
  );
  return React.useMemo(() => ({ ...state, reload, rememberState }), [reload, rememberState, state]);
}

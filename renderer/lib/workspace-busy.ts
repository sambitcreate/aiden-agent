export function workspaceChangeBusyReason(state: {
  sending: boolean;
  generating: boolean;
  gitBusy: boolean;
}): string | undefined {
  if (state.sending) return "Wait for the message to finish sending before changing workspaces.";
  if (state.generating) return "Stop the current response before changing workspaces.";
  if (state.gitBusy)
    return "Wait for the current Git operation to finish before switching workspaces.";
  return undefined;
}

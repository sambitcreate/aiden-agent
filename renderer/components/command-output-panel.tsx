import * as React from "react";
import {
  applyCommandOutputFrame,
  applyCommandOutputSnapshot,
  initialCommandOutputViewState,
  parseCommandOutputFrame,
  type CommandOutputViewState,
} from "../shared/command-output";
import { onNotification } from "../lib/ipc-bridge";
import { subscribeCommandOutput, unsubscribeCommandOutput } from "../lib/ipc";

let nextCommandOutputSubscriptionSeq = 0;

function createCommandOutputSubscriptionId(): string {
  nextCommandOutputSubscriptionSeq += 1;
  return `cmd-sub-${nextCommandOutputSubscriptionSeq}`;
}

function emptyCommandOutputLabel(output: CommandOutputViewState): string {
  if (!output.loaded) return "Loading output…";
  if (output.status === "evicted") return "Command output is no longer buffered.";
  if (output.status === "unavailable") return "Output is no longer available.";
  if (output.status === "finished") return "Command finished with no output.";
  return "No output yet.";
}

export const CommandOutputPanel = React.memo(function CommandOutputPanel({
  streamId,
  toolCallId,
}: {
  streamId: string;
  toolCallId: string;
}) {
  const [output, setOutput] = React.useState<CommandOutputViewState>(initialCommandOutputViewState);

  React.useEffect(() => {
    let active = true;
    const subscriptionId = createCommandOutputSubscriptionId();
    // check-aiden-rules: allow no-unreasoned-state-sync resets buffered output before subscribing to a new streamId/toolCallId IPC channel
    setOutput(initialCommandOutputViewState());
    const unsub = onNotification<unknown>("chat:command-output", (payload) => {
      if (!active) return;
      const frame = parseCommandOutputFrame(payload);
      if (!frame || frame.streamId !== streamId || frame.toolCallId !== toolCallId) return;
      if (frame.subscriptionId !== undefined && frame.subscriptionId !== subscriptionId) return;
      setOutput((prev) => applyCommandOutputFrame(prev, frame));
    });

    void subscribeCommandOutput(streamId, toolCallId, subscriptionId)
      .then((snapshot) => {
        if (!active) return;
        if (snapshot) {
          setOutput((prev) => applyCommandOutputSnapshot(prev, snapshot));
        } else {
          setOutput((prev) =>
            prev.loaded ? prev : { ...prev, status: "unavailable", finished: true, loaded: true },
          );
        }
      })
      .catch(() => {
        if (active) {
          setOutput((prev) =>
            prev.loaded ? prev : { ...prev, status: "unavailable", finished: true, loaded: true },
          );
        }
      });

    return () => {
      active = false;
      unsub();
      void unsubscribeCommandOutput(streamId, toolCallId, subscriptionId).catch(() => undefined);
    };
  }, [streamId, toolCallId]);

  return (
    <div className="mt-1 mb-1.5 min-w-0 rounded-control bg-list-hover px-2.5 py-1.5">
      {output.truncated ? (
        <div className="mb-1 text-mini text-tertiary">Showing latest output (truncated)</div>
      ) : null}
      {output.status === "evicted" ? (
        <div className="mb-1 text-mini text-tertiary">Live output buffer was evicted.</div>
      ) : null}
      <pre
        data-testid="command-output-text"
        data-command-output-status={output.status}
        data-command-output-finished={output.finished ? "true" : "false"}
        className="max-h-48 overflow-auto whitespace-pre-wrap break-words font-mono text-mini text-secondary"
      >
        {output.text || emptyCommandOutputLabel(output)}
      </pre>
    </div>
  );
});

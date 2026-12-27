import * as React from "react";
import { peerHostsApi } from "../ipc-remote";
import { animationFrame } from "./frame-scheduler";
import {
  RemoteBotSessionFollower,
  type RemoteBotOlderOutcome,
  type RemoteBotSessionState,
  type RemoteBotSessionTransport,
} from "./remote-bot-session-follower";

export interface RemoteBotPartialSource {
  subscribe(listener: () => void): () => void;
  getSnapshot(): string | null;
}

const transport: RemoteBotSessionTransport = {
  subscribe: (hostId, botId) => peerHostsApi.botSessionSubscribe(hostId, botId),
  unsubscribe: (subscriptionId) => peerHostsApi.botSessionUnsubscribe(subscriptionId),
  onMessage: (handler) => peerHostsApi.onBotSession(handler),
  read: (hostId, botId) =>
    peerHostsApi.call(hostId, { operation: "botSession", resourceId: botId }),
  older: (hostId, botId, before, limit) =>
    peerHostsApi.call(hostId, {
      operation: "botSessionEntries",
      resourceId: botId,
      before,
      ...(limit === undefined ? {} : { limit }),
    }),
};

const IDLE: RemoteBotSessionState = { view: null, stream: "waiting", failed: null, gone: false };

/**
 * A paired host's Bot conversation, live, for as long as the caller is mounted
 * and `enabled`. Subscribes the caller to committed state (ignoring repeated
 * non-empty partial deltas) and exposes `partialSource` for leaf partial rows.
 */
export function useRemoteBotSession(
  hostId: string,
  botId: string,
  enabled = true,
): RemoteBotSessionState & {
  reload(): void;
  loadOlder(): Promise<RemoteBotOlderOutcome>;
  partialSource: RemoteBotPartialSource | null;
} {
  const [follower, setFollower] = React.useState<RemoteBotSessionFollower | null>(null);
  React.useEffect(() => {
    if (!enabled) {
      setFollower(null);
      return;
    }
    const next = new RemoteBotSessionFollower(transport, hostId, botId, animationFrame);
    setFollower(next);
    next.start();
    return () => next.stop();
  }, [hostId, botId, enabled]);
  const current =
    follower && follower.hostId === hostId && follower.botId === botId ? follower : null;
  const state = React.useSyncExternalStore(
    current?.subscribeCommitted ?? noSubscribe,
    current?.getCommittedState ?? idleState,
  );
  const reload = React.useCallback(() => current?.reload(), [current]);
  const loadOlder = React.useCallback(
    (): Promise<RemoteBotOlderOutcome> =>
      current?.loadOlder() ?? Promise.resolve({ kind: "loaded" }),
    [current],
  );
  const partialSource = React.useMemo<RemoteBotPartialSource | null>(
    () =>
      current
        ? {
            subscribe: current.subscribePartial,
            getSnapshot: current.getPartial,
          }
        : null,
    [current],
  );
  return React.useMemo(
    () => ({ ...state, reload, loadOlder, partialSource }),
    [state, reload, loadOlder, partialSource],
  );
}

const noSubscribe = () => () => undefined;
const idleState = () => IDLE;

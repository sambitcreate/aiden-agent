import * as React from "react";
import { useCommandHandler } from "../lib/command-system";
import type { ChatSearchResponse } from "../lib/types";

export const CHAT_TRANSCRIPT_FLUSH_EVENT = "aiden:transcript-flush";

export interface ChatFindLocalSearch {
  search: (query: string) => Promise<ChatSearchResponse>;
  onJumpToMessage: (messageId: string) => Promise<void> | void;
}

const LazyChatFindBar = React.lazy(() =>
  import("./chat-find-bar").then((module) => ({ default: module.ChatFindBar })),
);

/**
 * ⌘F for the conversation on screen. Returns the bar to pass as the
 * transcript ScrollArea's `overlay`; `scopeKey` (the chat) closes it on change.
 */
export function useChatFind(
  scopeKey: string,
  enabled = true,
  localSearch?: ChatFindLocalSearch,
): React.ReactNode {
  const [state, setState] = React.useState<{ scope: string; request: number } | null>(null);
  useCommandHandler(
    "chat.find",
    () => setState((open) => ({ scope: scopeKey, request: (open?.request ?? 0) + 1 })),
    enabled,
  );
  // Leaving the chat forgets the bar, so coming back doesn't reopen it.
  if (state && state.scope !== scopeKey) setState(null);
  if (!enabled || state?.scope !== scopeKey) return null;
  return (
    <React.Suspense fallback={null}>
      <LazyChatFindBar
        request={state.request}
        onClose={() => setState(null)}
        localSearch={localSearch}
      />
    </React.Suspense>
  );
}

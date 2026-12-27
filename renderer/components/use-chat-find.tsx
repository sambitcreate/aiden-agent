import * as React from "react";
import { useCommandHandler } from "../lib/command-system";
import { isDismissKey } from "../lib/dismiss-key";
import type { ChatSearchResponse } from "../lib/types";
import type { TurnCard } from "../lib/turn-deck";

export const CHAT_TRANSCRIPT_FLUSH_EVENT = "aiden:transcript-flush";

export interface ChatFindLocalSearch {
  search: (query: string) => Promise<ChatSearchResponse>;
  onJumpToMessage: (messageId: string) => Promise<void> | void;
}

export interface TurnDeckFindAdapter {
  getCards: () => readonly TurnCard[];
  onSelectTurnIndex: (index: number) => void;
}

const LazyChatFindBar = React.lazy(() =>
  import("./chat-find-bar").then((module) => ({ default: module.ChatFindBar })),
);

function PendingChatFindEscape({ onClose }: { onClose: () => void }): null {
  React.useLayoutEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!isDismissKey(event)) return;
      event.preventDefault();
      onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);
  return null;
}

/**
 * ⌘F for the conversation on screen. Returns the bar to pass as the
 * transcript ScrollArea's `overlay`; `scopeKey` (the chat) closes it on change.
 */
export function useChatFind(
  scopeKey: string,
  enabled = true,
  localSearch?: ChatFindLocalSearch,
  turnDeck?: TurnDeckFindAdapter,
): React.ReactNode {
  const [state, setState] = React.useState<{ scope: string; request: number } | null>(null);
  const handleClose = React.useCallback(() => setState(null), []);
  useCommandHandler(
    "chat.find",
    () => setState((open) => ({ scope: scopeKey, request: (open?.request ?? 0) + 1 })),
    enabled,
  );
  // Leaving the chat forgets the bar, so coming back doesn't reopen it.
  if (state && state.scope !== scopeKey) setState(null);
  if (!enabled || state?.scope !== scopeKey) return null;
  return (
    <React.Suspense fallback={<PendingChatFindEscape onClose={handleClose} />}>
      <LazyChatFindBar
        request={state.request}
        onClose={handleClose}
        localSearch={localSearch}
        turnDeck={turnDeck}
      />
    </React.Suspense>
  );
}

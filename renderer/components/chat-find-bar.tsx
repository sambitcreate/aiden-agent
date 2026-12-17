// ⌘F in a conversation: a small bar over the transcript's top right. ↩ (or
// ⌘G) goes to the next match and ⇧↩ (or ⇧⌘G) to the previous one, Esc closes
// it and puts focus back where it was. Matches follow the transcript as
// replies stream in.

import * as React from "react";
import { ChevronDown, ChevronUp, X } from "lucide-react";
import { Button, Input } from "./ui-core";
import { useCommandHandler } from "../lib/command-system";
import {
  chatFindStatus,
  clearChatMatches,
  findChatMatches,
  paintChatMatches,
} from "../lib/chat-find";
import { isEscapeKey } from "../lib/dismiss-key";
import { returnFocus } from "../lib/focus-return";

import type { ChatSearchMatch, ChatSearchResponse } from "../lib/types";

const REFRESH_DELAY_MS = 120;
const LOCAL_SEARCH_DEBOUNCE_MS = 120;
const MAX_LOCAL_SEARCH_QUERY_CHARS = 512;
export const CHAT_TRANSCRIPT_FLUSH_EVENT = "aiden:transcript-flush";

export interface ChatFindLocalSearch {
  search: (query: string) => Promise<ChatSearchResponse>;
  onJumpToMessage: (messageId: string) => Promise<void> | void;
}

function transcriptOf(element: HTMLElement | null): HTMLElement | null {
  return (
    element?.closest("[data-scroll-area]")?.querySelector<HTMLElement>("[data-scroll-content]") ??
    null
  );
}

function scrollportOf(transcript: HTMLElement | null): HTMLElement | null {
  return transcript?.parentElement ?? null;
}

function scrolls(element: HTMLElement, axis: "x" | "y"): boolean {
  const overflow = getComputedStyle(element)[axis === "y" ? "overflowY" : "overflowX"];
  const room =
    axis === "y"
      ? element.scrollHeight > element.clientHeight
      : element.scrollWidth > element.clientWidth;
  return room && (overflow === "auto" || overflow === "scroll");
}

/**
 * Centre the match itself, not its element: one text node can be a whole
 * code block, taller than the conversation. Inner scrollers (a wide code
 * block) move first, then each one out to the conversation's scrollport.
 */
function revealMatch(range: Range | undefined, scrollport: HTMLElement | null): void {
  if (!range || typeof range.getBoundingClientRect !== "function") return;
  for (let element = range.startContainer.parentElement; element; element = element.parentElement) {
    const scrollY = scrolls(element, "y");
    const scrollX = scrolls(element, "x");
    if (scrollY || scrollX) {
      const match = range.getBoundingClientRect();
      const box = element.getBoundingClientRect();
      element.scrollBy({
        top: scrollY ? match.top - box.top - (box.height - match.height) / 2 : 0,
        left: scrollX ? match.left - box.left - (box.width - match.width) / 2 : 0,
      });
    }
    if (element === scrollport) return;
  }
}

function findMessageElement(transcript: HTMLElement, messageId: string): HTMLElement | null {
  const nodes = transcript.querySelectorAll<HTMLElement>("[data-message-id]");
  for (let i = 0; i < nodes.length; i++) {
    const node = nodes[i]!;
    if (node.dataset.messageId === messageId) return node;
  }
  return null;
}

/**
 * Reconciles main-process match entries for messages currently mounted in the
 * DOM against actual DOM `Range` matches so the displayed match count always
 * matches what can be highlighted and stepped through.
 */
function reconcileRemoteMatchesWithDom(
  transcript: HTMLElement,
  rawMatches: readonly ChatSearchMatch[],
  activeQuery: string,
): ChatSearchMatch[] {
  if (rawMatches.length === 0 || !activeQuery.trim()) return [];
  const domCountByMessageId = new Map<string, number>();
  const reconciled: ChatSearchMatch[] = [];
  const emittedMounted = new Set<string>();

  for (let i = 0; i < rawMatches.length; i++) {
    const entry = rawMatches[i]!;
    if (emittedMounted.has(entry.messageId)) continue;
    let domCount = domCountByMessageId.get(entry.messageId);
    if (domCount === undefined) {
      const el = findMessageElement(transcript, entry.messageId);
      domCount = el ? findChatMatches(el, activeQuery).length : -1;
      domCountByMessageId.set(entry.messageId, domCount);
    }
    if (domCount >= 0) {
      emittedMounted.add(entry.messageId);
      for (let matchIdx = 0; matchIdx < domCount; matchIdx++) {
        reconciled.push({
          messageId: entry.messageId,
          messageIndex: entry.messageIndex,
          matchIndexInMessage: matchIdx,
        });
      }
    } else {
      reconciled.push(entry);
    }
  }
  return reconciled;
}

export function ChatFindBar({
  request,
  onClose,
  localSearch,
}: {
  request: number;
  onClose(): void;
  localSearch?: ChatFindLocalSearch;
}) {
  const barRef = React.useRef<HTMLDivElement>(null);
  const inputRef = React.useRef<HTMLInputElement>(null);
  // Esc gives focus back to whatever had it when ⌘F opened the bar.
  const returnFocusRef = React.useRef<HTMLElement | null>(null);
  const [query, setQuery] = React.useState("");
  const [matches, setMatches] = React.useState<Range[]>([]);
  const [remoteMatches, setRemoteMatches] = React.useState<ChatSearchMatch[]>([]);
  const [remoteTruncated, setRemoteTruncated] = React.useState(false);
  const [current, setCurrent] = React.useState(0);
  const localSearchRef = React.useRef(localSearch);
  localSearchRef.current = localSearch;
  const rawRemoteMatchesRef = React.useRef<ChatSearchMatch[]>([]);
  const pendingJumpRef = React.useRef<ChatSearchMatch | null>(null);
  const searchSeqRef = React.useRef(0);
  const hasLocalSearch = Boolean(localSearch);

  React.useLayoutEffect(() => {
    const active = document.activeElement;
    if (active instanceof HTMLElement && !barRef.current?.contains(active))
      returnFocusRef.current = active;
    inputRef.current?.focus();
    inputRef.current?.select();
    if (!localSearchRef.current) {
      transcriptOf(barRef.current)?.dispatchEvent(new CustomEvent(CHAT_TRANSCRIPT_FLUSH_EVENT));
    }
  }, [request]);

  const highlightLocalMatchInDom = React.useCallback(
    (target: ChatSearchMatch | null, activeQuery: string, reveal: boolean) => {
      const transcript = transcriptOf(barRef.current);
      if (!transcript || !activeQuery.trim()) {
        setMatches([]);
        clearChatMatches();
        return false;
      }
      const domRanges = findChatMatches(transcript, activeQuery);
      setMatches(domRanges);
      if (!target) {
        paintChatMatches(domRanges, 0);
        return false;
      }
      const messageEl = findMessageElement(transcript, target.messageId);
      if (!messageEl) {
        paintChatMatches(domRanges, -1);
        return false;
      }
      const inMessageRanges = findChatMatches(messageEl, activeQuery);
      const chosenInMessage =
        inMessageRanges[
          Math.min(target.matchIndexInMessage, Math.max(inMessageRanges.length - 1, 0))
        ];
      let activeIndex = -1;
      if (chosenInMessage) {
        activeIndex = domRanges.findIndex(
          (range) =>
            range.startContainer === chosenInMessage.startContainer &&
            range.startOffset === chosenInMessage.startOffset &&
            range.endOffset === chosenInMessage.endOffset,
        );
      }
      paintChatMatches(domRanges, activeIndex);
      if (reveal) {
        if (activeIndex >= 0) {
          revealMatch(domRanges[activeIndex], scrollportOf(transcript));
        } else if (typeof messageEl.scrollIntoView === "function") {
          messageEl.scrollIntoView({ block: "center" });
        }
      }
      return true;
    },
    [],
  );

  const navigateToRemoteMatch = React.useCallback(
    async (target: ChatSearchMatch | undefined, activeQuery: string) => {
      if (!target) {
        pendingJumpRef.current = null;
        clearChatMatches();
        return;
      }
      pendingJumpRef.current = target;
      const transcript = transcriptOf(barRef.current);
      const alreadyRendered = transcript
        ? Boolean(findMessageElement(transcript, target.messageId))
        : false;
      if (!alreadyRendered && localSearchRef.current) {
        await localSearchRef.current.onJumpToMessage(target.messageId);
      }
      // Re-run after React renders the jumped window.
      if (pendingJumpRef.current === target) {
        const revealed = highlightLocalMatchInDom(target, activeQuery, true);
        if (revealed) pendingJumpRef.current = null;
      }
    },
    [highlightLocalMatchInDom],
  );

  // Search now, and again whenever the transcript changes under the query.
  React.useEffect(() => {
    const transcript = transcriptOf(barRef.current);
    if (!transcript) return;
    if (hasLocalSearch) {
      const seq = ++searchSeqRef.current;
      if (!query.trim()) {
        pendingJumpRef.current = null;
        rawRemoteMatchesRef.current = [];
        setRemoteMatches([]);
        setRemoteTruncated(false);
        setMatches([]);
        setCurrent(0);
        clearChatMatches();
        return;
      }
      const boundedQuery =
        query.length > MAX_LOCAL_SEARCH_QUERY_CHARS
          ? query.slice(0, MAX_LOCAL_SEARCH_QUERY_CHARS)
          : query;
      let cancelled = false;
      const debounceTimer = setTimeout(() => {
        void Promise.resolve(localSearchRef.current?.search(boundedQuery))
          .then((result) => {
            if (cancelled || seq !== searchSeqRef.current || !result) return;
            rawRemoteMatchesRef.current = result.matches;
            const currentTranscript = transcriptOf(barRef.current);
            const reconciled = currentTranscript
              ? reconcileRemoteMatchesWithDom(currentTranscript, result.matches, boundedQuery)
              : result.matches;
            setRemoteMatches(reconciled);
            setRemoteTruncated(Boolean(result.truncated));
            setCurrent(0);
            if (reconciled.length > 0) {
              void navigateToRemoteMatch(reconciled[0], boundedQuery);
            } else {
              pendingJumpRef.current = null;
              setMatches([]);
              clearChatMatches();
            }
          })
          .catch(() => {
            if (cancelled || seq !== searchSeqRef.current) return;
            pendingJumpRef.current = null;
            rawRemoteMatchesRef.current = [];
            setRemoteMatches([]);
            setRemoteTruncated(false);
            setMatches([]);
            clearChatMatches();
          });
      }, LOCAL_SEARCH_DEBOUNCE_MS);
      let timer: ReturnType<typeof setTimeout> | undefined;
      const observer = new MutationObserver(() => {
        if (timer !== undefined) return;
        timer = setTimeout(() => {
          timer = undefined;
          const currentTranscript = transcriptOf(barRef.current);
          if (currentTranscript && rawRemoteMatchesRef.current.length > 0) {
            const reconciled = reconcileRemoteMatchesWithDom(
              currentTranscript,
              rawRemoteMatchesRef.current,
              boundedQuery,
            );
            setRemoteMatches(reconciled);
            setCurrent((index) => Math.min(index, Math.max(reconciled.length - 1, 0)));
          }
          const target = pendingJumpRef.current;
          if (target) {
            const revealed = highlightLocalMatchInDom(target, boundedQuery, true);
            if (revealed) pendingJumpRef.current = null;
          } else {
            highlightLocalMatchInDom(null, boundedQuery, false);
          }
        }, REFRESH_DELAY_MS);
      });
      observer.observe(transcript, { childList: true, subtree: true, characterData: true });
      return () => {
        cancelled = true;
        clearTimeout(debounceTimer);
        clearTimeout(timer);
        observer.disconnect();
      };
    }

    const search = (reveal: boolean) => {
      const found = findChatMatches(transcript, query);
      setMatches(found);
      if (reveal) {
        setCurrent(0);
        revealMatch(found[0], scrollportOf(transcript));
      } else {
        setCurrent((index) => Math.min(index, Math.max(found.length - 1, 0)));
      }
    };
    search(true);
    // At most one refresh pending: a reply streaming faster than the delay
    // still refreshes every REFRESH_DELAY_MS rather than only when it pauses.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const observer = new MutationObserver(() => {
      if (timer !== undefined) return;
      timer = setTimeout(() => {
        timer = undefined;
        search(false);
      }, REFRESH_DELAY_MS);
    });
    observer.observe(transcript, { childList: true, subtree: true, characterData: true });
    return () => {
      clearTimeout(timer);
      observer.disconnect();
    };
  }, [hasLocalSearch, highlightLocalMatchInDom, navigateToRemoteMatch, query]);

  React.useEffect(() => {
    if (!hasLocalSearch) paintChatMatches(matches, current);
  }, [current, hasLocalSearch, matches]);
  React.useEffect(() => clearChatMatches, []);

  const matchCount = hasLocalSearch ? remoteMatches.length : matches.length;

  const step = (direction: 1 | -1) => {
    if (matchCount === 0) return;
    const next = (current + direction + matchCount) % matchCount;
    setCurrent(next);
    if (hasLocalSearch) {
      void navigateToRemoteMatch(remoteMatches[next], query);
    } else {
      revealMatch(matches[next], scrollportOf(transcriptOf(barRef.current)));
    }
  };
  const close = () => {
    const target = returnFocusRef.current;
    onClose();
    returnFocus([target], { preventScroll: true });
  };

  return (
    <div
      ref={barRef}
      role="search"
      aria-label="Find in chat"
      data-chat-find-skip
      className="flex items-center gap-1 rounded-card bg-popover p-1 shadow-popover"
      // Esc closes from any control in the bar, not only the search field.
      onKeyDown={(event) => {
        if (!isEscapeKey(event)) return;
        event.preventDefault();
        event.stopPropagation();
        close();
      }}
    >
      <Input
        ref={inputRef}
        type="text"
        role="searchbox"
        aria-label="Find in chat"
        placeholder="Find in chat"
        className="h-7 w-48"
        value={query}
        onChange={(event) => setQuery(event.target.value)}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return;
          if (event.key === "Enter") {
            event.preventDefault();
            step(event.shiftKey ? -1 : 1);
          } else if (
            event.key.toLowerCase() === "g" &&
            (event.metaKey || event.ctrlKey) &&
            !event.altKey
          ) {
            event.preventDefault();
            step(event.shiftKey ? -1 : 1);
          }
        }}
      />
      <span
        role="status"
        aria-live="polite"
        className="min-w-16 px-1 text-center text-small tabular-nums text-secondary"
      >
        {query.trim()
          ? chatFindStatus(matchCount, current, undefined, hasLocalSearch && remoteTruncated)
          : ""}
      </span>
      <Button
        iconOnly
        variant="transparent"
        size="small"
        aria-label="Previous match"
        aria-keyshortcuts="Shift+Enter"
        disabled={matchCount === 0}
        onClick={() => step(-1)}
      >
        <ChevronUp />
      </Button>
      <Button
        iconOnly
        variant="transparent"
        size="small"
        aria-label="Next match"
        aria-keyshortcuts="Enter"
        disabled={matchCount === 0}
        onClick={() => step(1)}
      >
        <ChevronDown />
      </Button>
      <Button
        iconOnly
        variant="transparent"
        size="small"
        aria-label="Close find"
        aria-keyshortcuts="Escape"
        onClick={close}
      >
        <X />
      </Button>
    </div>
  );
}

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
    <ChatFindBar request={state.request} onClose={() => setState(null)} localSearch={localSearch} />
  );
}

// ⌘F in a conversation: a small bar over the transcript's top right. ↩ (or
// ⌘G) goes to the next match and ⇧↩ (or ⇧⌘G) to the previous one, Esc closes
// it and puts focus back where it was. Matches follow the transcript as
// replies stream in.

import * as React from "react";
import { ChevronDown, ChevronUp, X } from "lucide-react";
import { Button, Input } from "./ui-core";
import {
  CHAT_FIND_MATCH_LIMIT,
  chatFindStatus,
  clearChatMatches,
  findChatMatches,
  paintChatMatches,
} from "../lib/chat-find";
import { isEscapeKey } from "../lib/dismiss-key";
import { returnFocus } from "../lib/focus-return";
import { findTurnCardMatches, type TurnCardMatch } from "../lib/turn-deck";
import { useStableCallback } from "../lib/use-stable-callback";
import {
  CHAT_TRANSCRIPT_FLUSH_EVENT,
  useChatFind,
  type ChatFindLocalSearch,
  type TurnDeckFindAdapter,
} from "./use-chat-find";

import type { ChatSearchMatch } from "../lib/types";

export {
  CHAT_TRANSCRIPT_FLUSH_EVENT,
  useChatFind,
  type ChatFindLocalSearch,
  type TurnDeckFindAdapter,
};

const REFRESH_DELAY_MS = 120;
const LOCAL_SEARCH_DEBOUNCE_MS = 120;
const MAX_LOCAL_SEARCH_QUERY_CHARS = 512;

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

export interface ReconciledRemoteMatches {
  reconciled: ChatSearchMatch[];
  mountedById: Map<string, HTMLElement>;
  rangesByMessageId: Map<string, Range[]>;
}

/**
 * Reconciles main-process match entries for messages currently mounted in the
 * DOM against actual DOM `Range` matches so the displayed match count always
 * matches what can be highlighted and stepped through.
 */
export function reconcileRemoteMatchesWithDom(
  transcript: HTMLElement,
  rawMatches: readonly ChatSearchMatch[],
  activeQuery: string,
): ReconciledRemoteMatches {
  const mountedById = new Map<string, HTMLElement>();
  const rangesByMessageId = new Map<string, Range[]>();
  if (rawMatches.length === 0 || !activeQuery.trim()) {
    return { reconciled: [], mountedById, rangesByMessageId };
  }
  const nodes = transcript.querySelectorAll<HTMLElement>("[data-message-id]");
  for (let i = 0; i < nodes.length; i += 1) {
    const node = nodes[i]!;
    const id = node.dataset.messageId;
    if (id !== undefined && !mountedById.has(id)) {
      mountedById.set(id, node);
    }
  }
  const reconciled: ChatSearchMatch[] = [];
  const emittedMounted = new Set<string>();

  for (let i = 0; i < rawMatches.length; i += 1) {
    const entry = rawMatches[i]!;
    if (emittedMounted.has(entry.messageId)) continue;
    const el = mountedById.get(entry.messageId);
    if (el) {
      let ranges = rangesByMessageId.get(entry.messageId);
      if (ranges === undefined) {
        ranges = findChatMatches(el, activeQuery);
        rangesByMessageId.set(entry.messageId, ranges);
      }
      emittedMounted.add(entry.messageId);
      for (let matchIdx = 0; matchIdx < ranges.length; matchIdx += 1) {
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
  return { reconciled, mountedById, rangesByMessageId };
}

function reconcileTurnCardMatchesWithDom(
  rawMatches: readonly TurnCardMatch[],
  domCountsByCard: Readonly<Record<number, number>>,
): TurnCardMatch[] {
  if (rawMatches.length === 0) return [];
  if (Object.keys(domCountsByCard).length === 0) return rawMatches as TurnCardMatch[];
  const reconciled: TurnCardMatch[] = [];
  const emittedMounted = new Set<number>();
  for (let i = 0; i < rawMatches.length; i += 1) {
    const entry = rawMatches[i]!;
    if (emittedMounted.has(entry.cardIndex)) continue;
    if (Object.prototype.hasOwnProperty.call(domCountsByCard, entry.cardIndex)) {
      emittedMounted.add(entry.cardIndex);
      const count = domCountsByCard[entry.cardIndex]!;
      for (let localIndex = 0; localIndex < count; localIndex += 1) {
        reconciled.push({ cardIndex: entry.cardIndex, localIndex });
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
  turnDeck,
}: {
  request: number;
  onClose(): void;
  localSearch?: ChatFindLocalSearch;
  turnDeck?: TurnDeckFindAdapter;
}) {
  const barRef = React.useRef<HTMLDivElement>(null);
  const inputRef = React.useRef<HTMLInputElement>(null);
  // Esc gives focus back to whatever had it when ⌘F opened the bar.
  const returnFocusRef = React.useRef<HTMLElement | null>(null);
  const [query, setQuery] = React.useState("");
  const [matches, setMatches] = React.useState<Range[]>([]);
  const [remoteState, setRemoteState] = React.useState<{
    query: string;
    matches: ChatSearchMatch[];
    truncated: boolean;
  }>({ query: "", matches: [], truncated: false });
  const [current, setCurrent] = React.useState(0);
  const remoteMatches = remoteState.query === query ? remoteState.matches : [];
  const remoteTruncated = remoteState.query === query && remoteState.truncated;
  const [turnSelection, setTurnSelection] = React.useState<{ query: string; index: number }>({
    query: "",
    index: 0,
  });
  const [turnDomCounts, setTurnDomCounts] = React.useState<{
    query: string;
    counts: Record<number, number>;
  }>({ query: "", counts: {} });
  const [turnRefreshVersion, setTurnRefreshVersion] = React.useState(0);
  const getLocalSearch = useStableCallback(() => localSearch);
  const getTurnDeck = useStableCallback(() => turnDeck);
  const rawRemoteMatchesRef = React.useRef<ChatSearchMatch[]>([]);
  const pendingJumpRef = React.useRef<ChatSearchMatch | null>(null);
  const searchSeqRef = React.useRef(0);
  const isTurnDeck = Boolean(turnDeck);
  const hasLocalSearch = !isTurnDeck && Boolean(localSearch);

  const rawTurnMatches = React.useMemo(() => {
    void turnRefreshVersion;
    return turnDeck && query.trim() ? findTurnCardMatches(turnDeck.getCards(), query) : [];
  }, [query, turnDeck, turnRefreshVersion]);
  const turnMatches = React.useMemo(
    () =>
      reconcileTurnCardMatchesWithDom(
        rawTurnMatches,
        turnDomCounts.query === query ? turnDomCounts.counts : {},
      ),
    [query, rawTurnMatches, turnDomCounts],
  );
  const turnCurrent = turnSelection.query === query ? turnSelection.index : 0;
  const clampedTurnCurrent =
    turnMatches.length > 0 ? Math.min(turnCurrent, turnMatches.length - 1) : 0;
  const activeTurnMatch = turnMatches[clampedTurnCurrent];

  React.useLayoutEffect(() => {
    const active = document.activeElement;
    if (active instanceof HTMLElement && !barRef.current?.contains(active))
      returnFocusRef.current = active;
    inputRef.current?.focus();
    inputRef.current?.select();
    if (!getLocalSearch() && !getTurnDeck()) {
      transcriptOf(barRef.current)?.dispatchEvent(new CustomEvent(CHAT_TRANSCRIPT_FLUSH_EVENT));
    }
  }, [getLocalSearch, getTurnDeck, request]);

  const highlightLocalMatchInDom = React.useCallback(
    (
      target: ChatSearchMatch | null,
      activeQuery: string,
      reveal: boolean,
      precomputed?: Pick<ReconciledRemoteMatches, "mountedById" | "rangesByMessageId">,
    ) => {
      const transcript = transcriptOf(barRef.current);
      if (!transcript || !activeQuery.trim()) {
        setMatches([]);
        clearChatMatches();
        return false;
      }
      let domRanges: Range[];
      let activeIndex = -1;
      let messageEl: HTMLElement | null = null;
      if (precomputed) {
        domRanges = [];
        for (const [id] of precomputed.mountedById) {
          const ranges = precomputed.rangesByMessageId.get(id);
          if (!ranges || ranges.length === 0) continue;
          const remaining = CHAT_FIND_MATCH_LIMIT - domRanges.length;
          if (remaining <= 0) break;
          if (target && id === target.messageId) {
            const chosenIdx = Math.min(target.matchIndexInMessage, ranges.length - 1);
            if (chosenIdx < remaining) {
              activeIndex = domRanges.length + chosenIdx;
            }
          }
          const count = Math.min(ranges.length, remaining);
          for (let i = 0; i < count; i += 1) {
            domRanges.push(ranges[i]!);
          }
        }
        // Include mounted live streaming rows not yet present in main-process
        // persisted search results so streaming matches still highlight.
        if (domRanges.length < CHAT_FIND_MATCH_LIMIT) {
          const streamingRows = transcript.querySelectorAll<HTMLElement>(
            "[data-streaming-reply='true']",
          );
          for (let i = 0; i < streamingRows.length; i += 1) {
            const row = streamingRows[i]!;
            const sid = row.dataset.messageId;
            if (
              sid !== undefined &&
              precomputed.mountedById.get(sid) === row &&
              precomputed.rangesByMessageId.has(sid)
            ) {
              continue;
            }
            const remaining = CHAT_FIND_MATCH_LIMIT - domRanges.length;
            if (remaining <= 0) break;
            const liveRanges = findChatMatches(row, activeQuery, remaining);
            for (let j = 0; j < liveRanges.length; j += 1) {
              domRanges.push(liveRanges[j]!);
            }
          }
        }
        setMatches(domRanges);
        if (!target) {
          paintChatMatches(domRanges, 0);
          return false;
        }
        messageEl = precomputed.mountedById.get(target.messageId) ?? null;
        if (!messageEl) {
          paintChatMatches(domRanges, -1);
          return false;
        }
        if (activeIndex < 0 && !precomputed.rangesByMessageId.has(target.messageId)) {
          const inMessageRanges = findChatMatches(messageEl, activeQuery);
          const chosenInMessage =
            inMessageRanges[
              Math.min(target.matchIndexInMessage, Math.max(inMessageRanges.length - 1, 0))
            ];
          if (chosenInMessage) {
            activeIndex = domRanges.findIndex(
              (range) =>
                range.startContainer === chosenInMessage.startContainer &&
                range.startOffset === chosenInMessage.startOffset &&
                range.endOffset === chosenInMessage.endOffset,
            );
          }
        }
      } else {
        domRanges = findChatMatches(transcript, activeQuery);
        setMatches(domRanges);
        if (!target) {
          paintChatMatches(domRanges, 0);
          return false;
        }
        messageEl = findMessageElement(transcript, target.messageId);
        if (!messageEl) {
          paintChatMatches(domRanges, -1);
          return false;
        }
        const inMessageRanges = findChatMatches(messageEl, activeQuery);
        const chosenInMessage =
          inMessageRanges[
            Math.min(target.matchIndexInMessage, Math.max(inMessageRanges.length - 1, 0))
          ];
        if (chosenInMessage) {
          activeIndex = domRanges.findIndex(
            (range) =>
              range.startContainer === chosenInMessage.startContainer &&
              range.startOffset === chosenInMessage.startOffset &&
              range.endOffset === chosenInMessage.endOffset,
          );
        }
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
    async (
      target: ChatSearchMatch | undefined,
      activeQuery: string,
      expectedSeq: number,
      precomputed?: Pick<ReconciledRemoteMatches, "mountedById" | "rangesByMessageId">,
    ) => {
      if (!target || searchSeqRef.current !== expectedSeq) {
        if (searchSeqRef.current === expectedSeq) {
          pendingJumpRef.current = null;
          clearChatMatches();
        }
        return;
      }
      pendingJumpRef.current = target;
      const transcript = transcriptOf(barRef.current);
      const alreadyRendered = precomputed
        ? precomputed.mountedById.has(target.messageId)
        : transcript
          ? Boolean(findMessageElement(transcript, target.messageId))
          : false;
      const localSearch = getLocalSearch();
      if (!alreadyRendered && localSearch) {
        await localSearch.onJumpToMessage(target.messageId);
      }
      // Re-run after React renders the jumped window, only if this search is still active.
      if (searchSeqRef.current === expectedSeq && pendingJumpRef.current === target) {
        const revealed = highlightLocalMatchInDom(
          target,
          activeQuery,
          true,
          alreadyRendered ? precomputed : undefined,
        );
        if (revealed) pendingJumpRef.current = null;
      }
    },
    [getLocalSearch, highlightLocalMatchInDom],
  );

  // Tracks the card index awaiting DOM mount before revealing/clearing so a
  // search effect firing against the outgoing card never clears the pending reveal.
  const pendingRevealCardRef = React.useRef<number | null>(null);
  const lastSelectedTurnRef = React.useRef<{ query: string; cardIndex: number } | null>(null);

  // In TurnDeck mode, jump to the active matching turn card when the query changes
  // or DOM reconciliation discards a phantom match and advances to the next card.
  React.useEffect(() => {
    if (!isTurnDeck || !query.trim()) {
      pendingRevealCardRef.current = null;
      lastSelectedTurnRef.current = null;
      return;
    }
    if (!activeTurnMatch) {
      pendingRevealCardRef.current = null;
      lastSelectedTurnRef.current = null;
      return;
    }
    if (
      lastSelectedTurnRef.current?.query === query &&
      lastSelectedTurnRef.current.cardIndex === activeTurnMatch.cardIndex
    ) {
      return;
    }
    lastSelectedTurnRef.current = { query, cardIndex: activeTurnMatch.cardIndex };
    pendingRevealCardRef.current = activeTurnMatch.cardIndex;
    getTurnDeck()?.onSelectTurnIndex(activeTurnMatch.cardIndex);
  }, [activeTurnMatch, getTurnDeck, isTurnDeck, query]);

  // Search now, and again whenever the transcript changes under the query.
  // check-aiden-rules: allow no-unreasoned-state-sync clears DOM find highlights and resets remote search results when the query empties
  React.useEffect(() => {
    const transcript = transcriptOf(barRef.current);
    if (!transcript) return;
    if (hasLocalSearch) {
      const seq = ++searchSeqRef.current;
      pendingJumpRef.current = null;
      rawRemoteMatchesRef.current = [];
      if (!query.trim()) {
        setRemoteState({ query: "", matches: [], truncated: false });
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
        void Promise.resolve(getLocalSearch()?.search(boundedQuery))
          .then((result) => {
            if (cancelled || seq !== searchSeqRef.current || !result) return;
            rawRemoteMatchesRef.current = result.matches;
            const currentTranscript = transcriptOf(barRef.current);
            const reconciledResult = currentTranscript
              ? reconcileRemoteMatchesWithDom(currentTranscript, result.matches, boundedQuery)
              : null;
            const reconciled = reconciledResult ? reconciledResult.reconciled : result.matches;
            setRemoteState({
              query,
              matches: reconciled,
              truncated: Boolean(result.truncated),
            });
            setCurrent(0);
            if (reconciled.length > 0) {
              void navigateToRemoteMatch(
                reconciled[0],
                boundedQuery,
                seq,
                reconciledResult ?? undefined,
              );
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
            setRemoteState({ query, matches: [], truncated: false });
            setMatches([]);
            clearChatMatches();
          });
      }, LOCAL_SEARCH_DEBOUNCE_MS);
      let timer: ReturnType<typeof setTimeout> | undefined;
      const observer = new MutationObserver(() => {
        if (timer !== undefined) return;
        timer = setTimeout(() => {
          timer = undefined;
          if (cancelled || seq !== searchSeqRef.current) return;
          const currentTranscript = transcriptOf(barRef.current);
          let precomputed:
            | Pick<ReconciledRemoteMatches, "mountedById" | "rangesByMessageId">
            | undefined;
          if (currentTranscript && rawRemoteMatchesRef.current.length > 0) {
            const reconciledResult = reconcileRemoteMatchesWithDom(
              currentTranscript,
              rawRemoteMatchesRef.current,
              boundedQuery,
            );
            precomputed = reconciledResult;
            setRemoteState((prev) =>
              prev.query === query ? { ...prev, matches: reconciledResult.reconciled } : prev,
            );
            setCurrent((index) =>
              Math.min(index, Math.max(reconciledResult.reconciled.length - 1, 0)),
            );
          }
          const target = pendingJumpRef.current;
          if (target) {
            const revealed = highlightLocalMatchInDom(target, boundedQuery, true, precomputed);
            if (revealed) pendingJumpRef.current = null;
          } else {
            highlightLocalMatchInDom(null, boundedQuery, false, precomputed);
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

    if (isTurnDeck && activeTurnMatch) {
      pendingRevealCardRef.current = activeTurnMatch.cardIndex;
    }
    const mountedTurnIndex = (): number | null => {
      const raw =
        transcript.querySelector<HTMLElement>("[data-turn-deck]")?.dataset.activeTurnIndex;
      if (raw === undefined) return null;
      const parsed = Number.parseInt(raw, 10);
      return Number.isNaN(parsed) ? null : parsed;
    };
    const search = (reveal: boolean) => {
      if (isTurnDeck) {
        const mounted = mountedTurnIndex();
        if (activeTurnMatch) {
          // Target card has not mounted yet: keep pendingRevealCardRef intact
          // and avoid painting or revealing matches on the outgoing card.
          if (mounted !== null && mounted !== activeTurnMatch.cardIndex) {
            setMatches([]);
            return;
          }
        }
        const found = findChatMatches(transcript, query);
        if (mounted !== null && query.trim()) {
          setTurnDomCounts((prev) => {
            const base = prev.query === query ? prev.counts : {};
            if (base[mounted] === found.length) return prev;
            return { query, counts: { ...base, [mounted]: found.length } };
          });
        }
        setMatches(found);
        const localIdx = activeTurnMatch
          ? Math.min(activeTurnMatch.localIndex, Math.max(found.length - 1, 0))
          : 0;
        setCurrent(localIdx);
        const waitingForThisCard =
          activeTurnMatch !== undefined &&
          pendingRevealCardRef.current === activeTurnMatch.cardIndex;
        if ((reveal || waitingForThisCard) && found[localIdx]) {
          pendingRevealCardRef.current = null;
          revealMatch(found[localIdx], scrollportOf(transcript));
        }
        return;
      }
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
      if (isTurnDeck && pendingRevealCardRef.current !== null) {
        const mounted = mountedTurnIndex();
        if (mounted === pendingRevealCardRef.current) {
          search(true);
          return;
        }
      }
      if (timer !== undefined) return;
      timer = setTimeout(() => {
        timer = undefined;
        search(false);
        if (isTurnDeck && query.trim()) {
          setTurnRefreshVersion((v) => v + 1);
        }
      }, REFRESH_DELAY_MS);
    });
    observer.observe(transcript, {
      childList: true,
      subtree: true,
      characterData: true,
      ...(isTurnDeck ? { attributes: true, attributeFilter: ["data-active-turn-index"] } : {}),
    });
    return () => {
      clearTimeout(timer);
      observer.disconnect();
    };
  }, [
    activeTurnMatch,
    getLocalSearch,
    hasLocalSearch,
    highlightLocalMatchInDom,
    isTurnDeck,
    navigateToRemoteMatch,
    query,
  ]);

  React.useEffect(() => {
    if (!hasLocalSearch) paintChatMatches(matches, current);
  }, [current, hasLocalSearch, matches]);
  React.useEffect(() => clearChatMatches, []);

  const usingTurnMatches = isTurnDeck && turnMatches.length > 0;
  const totalMatches = usingTurnMatches
    ? turnMatches.length
    : hasLocalSearch
      ? remoteMatches.length
      : matches.length;
  const activeMatchIndex = usingTurnMatches ? clampedTurnCurrent : current;

  const step = (direction: 1 | -1) => {
    if (usingTurnMatches) {
      const next = (clampedTurnCurrent + direction + turnMatches.length) % turnMatches.length;
      const target = turnMatches[next]!;
      lastSelectedTurnRef.current = { query, cardIndex: target.cardIndex };
      pendingRevealCardRef.current = target.cardIndex;
      setTurnSelection({ query, index: next });
      getTurnDeck()?.onSelectTurnIndex(target.cardIndex);
      return;
    }
    if (totalMatches === 0) return;
    const next = (current + direction + totalMatches) % totalMatches;
    setCurrent(next);
    if (hasLocalSearch) {
      const boundedQuery =
        query.length > MAX_LOCAL_SEARCH_QUERY_CHARS
          ? query.slice(0, MAX_LOCAL_SEARCH_QUERY_CHARS)
          : query;
      void navigateToRemoteMatch(remoteMatches[next], boundedQuery, searchSeqRef.current);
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
          ? chatFindStatus(
              totalMatches,
              activeMatchIndex,
              undefined,
              hasLocalSearch && remoteTruncated,
            )
          : ""}
      </span>
      <Button
        iconOnly
        variant="transparent"
        size="small"
        aria-label="Previous match"
        aria-keyshortcuts="Shift+Enter"
        disabled={totalMatches === 0}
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
        disabled={totalMatches === 0}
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

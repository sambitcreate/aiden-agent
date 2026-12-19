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
import type { ChatSearchResponse } from "../lib/types";
import { VIRTUALIZE_MESSAGE_THRESHOLD } from "../lib/virtual-message-list";

const REFRESH_DELAY_MS = 120;

export interface ChatFindTranscriptOptions {
  /** Loaded messages in transcript order (used for virtualized search without DOM flushing). */
  messages?: readonly { id: string; role: string; content: string }[];
  /** True when older pages exist on main beyond `messages`. */
  hasOlder?: boolean;
  /** Main-process search across unloaded history. */
  searchChat?: (query: string) => Promise<ChatSearchResponse>;
  /** Loads (if needed) and scrolls the virtualized transcript to reveal `messageId`. */
  onRevealMessage?: (messageId: string) => Promise<void> | void;
}

interface IndexedMatchTarget {
  messageId: string;
  occurrenceInMessage: number;
}

function foldAsciiOrUnicode(text: string): string {
  let ascii = true;
  for (let i = 0; i < text.length; i += 1) {
    if (text.charCodeAt(i) > 0x7f) {
      ascii = false;
      break;
    }
  }
  if (ascii) return text.toLowerCase();
  let out = "";
  for (let i = 0; i < text.length; ) {
    const ch = String.fromCodePoint(text.codePointAt(i)!);
    i += ch.length;
    const lower = ch.toLocaleLowerCase();
    out += lower === "ς" ? "σ" : lower;
  }
  return out;
}

function expandMessageMatches(
  entries: readonly { messageId: string; count: number }[],
): IndexedMatchTarget[] {
  const targets: IndexedMatchTarget[] = [];
  for (const entry of entries) {
    for (let occurrence = 0; occurrence < entry.count; occurrence += 1) {
      targets.push({
        messageId: entry.messageId,
        occurrenceInMessage: occurrence,
      });
    }
  }
  return targets;
}

function searchLoadedMessages(
  messages: readonly { id: string; role: string; content: string }[],
  query: string,
  limit = 1000,
): IndexedMatchTarget[] {
  const needle = foldAsciiOrUnicode(query);
  if (!needle.trim()) return [];
  const targets: IndexedMatchTarget[] = [];
  for (const message of messages) {
    if (message.role !== "user" && message.role !== "assistant") continue;
    if (!message.content) continue;
    const haystack = foldAsciiOrUnicode(message.content);
    let occurrence = 0;
    for (
      let at = haystack.indexOf(needle);
      at >= 0;
      at = haystack.indexOf(needle, at + needle.length)
    ) {
      targets.push({ messageId: message.id, occurrenceInMessage: occurrence });
      occurrence += 1;
      if (targets.length >= limit) return targets;
    }
  }
  return targets;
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

export function ChatFindBar({
  request,
  onClose,
  transcriptOptions,
}: {
  request: number;
  onClose(): void;
  transcriptOptions?: ChatFindTranscriptOptions;
}) {
  const barRef = React.useRef<HTMLDivElement>(null);
  const inputRef = React.useRef<HTMLInputElement>(null);
  // Esc gives focus back to whatever had it when ⌘F opened the bar.
  const returnFocusRef = React.useRef<HTMLElement | null>(null);
  const [query, setQuery] = React.useState("");
  const [matches, setMatches] = React.useState<Range[]>([]);
  const [indexedMatches, setIndexedMatches] = React.useState<IndexedMatchTarget[] | null>(null);
  const [current, setCurrent] = React.useState(0);
  const optionsRef = React.useRef(transcriptOptions);
  React.useInsertionEffect(() => {
    optionsRef.current = transcriptOptions;
  }, [transcriptOptions]);

  const useIndexedSearch = Boolean(
    transcriptOptions &&
    (transcriptOptions.hasOlder ||
      (transcriptOptions.messages?.length ?? 0) > VIRTUALIZE_MESSAGE_THRESHOLD),
  );

  React.useLayoutEffect(() => {
    const active = document.activeElement;
    if (active instanceof HTMLElement && !barRef.current?.contains(active))
      returnFocusRef.current = active;
    inputRef.current?.focus();
    inputRef.current?.select();
  }, [request]);

  // Indexed search across loaded + unloaded messages without flushing the DOM.
  // check-aiden-rules: allow no-unreasoned-state-sync resets indexed search matches when mode or query clears before async IPC search
  React.useEffect(() => {
    if (!useIndexedSearch) {
      setIndexedMatches(null);
      return;
    }
    const trimmed = query.trim();
    if (!trimmed) {
      setIndexedMatches([]);
      setCurrent(0);
      return;
    }
    let cancelled = false;
    const run = async () => {
      const opts = optionsRef.current;
      let targets: IndexedMatchTarget[];
      if (opts?.hasOlder && opts.searchChat) {
        try {
          const result = await opts.searchChat(query);
          targets = expandMessageMatches(result.matches);
        } catch {
          targets = opts.messages ? searchLoadedMessages(opts.messages, query) : [];
        }
      } else {
        targets = opts?.messages ? searchLoadedMessages(opts.messages, query) : [];
      }
      if (cancelled) return;
      setIndexedMatches(targets);
      setCurrent(0);
      if (targets[0]) {
        void Promise.resolve(optionsRef.current?.onRevealMessage?.(targets[0].messageId));
      }
    };
    void run();
    return () => {
      cancelled = true;
    };
  }, [query, useIndexedSearch, transcriptOptions?.messages, transcriptOptions?.hasOlder]);

  // Search mounted DOM now, and again whenever the transcript changes under the query.
  React.useEffect(() => {
    const transcript = transcriptOf(barRef.current);
    if (!transcript) return;
    const search = (reveal: boolean) => {
      const found = findChatMatches(transcript, query);
      setMatches(found);
      if (!useIndexedSearch) {
        if (reveal) {
          setCurrent(0);
          revealMatch(found[0], scrollportOf(transcript));
        } else {
          setCurrent((index) => Math.min(index, Math.max(found.length - 1, 0)));
        }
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
    observer.observe(transcript, {
      childList: true,
      subtree: true,
      characterData: true,
    });
    return () => {
      clearTimeout(timer);
      observer.disconnect();
    };
  }, [query, useIndexedSearch]);

  const activeTotalCount = useIndexedSearch ? (indexedMatches?.length ?? 0) : matches.length;

  React.useEffect(() => {
    if (!useIndexedSearch) {
      paintChatMatches(matches, current);
      return;
    }
    const target = indexedMatches?.[current];
    const transcript = transcriptOf(barRef.current);
    if (!target || !transcript) {
      paintChatMatches(matches, 0);
      return;
    }
    const escapedId =
      typeof CSS !== "undefined" && typeof CSS.escape === "function"
        ? CSS.escape(target.messageId)
        : target.messageId.replace(/["\\]/gu, "\\$&");
    const row = transcript.querySelector<HTMLElement>(`[data-virtual-message-id="${escapedId}"]`);
    if (!row) {
      paintChatMatches(matches, -1);
      return;
    }
    const rowMatches = findChatMatches(row, query);
    const activeRange = rowMatches[target.occurrenceInMessage] ?? rowMatches[0];
    const activeIndex = activeRange ? matches.indexOf(activeRange) : -1;
    paintChatMatches(matches, activeIndex >= 0 ? activeIndex : 0);
    if (activeRange) {
      revealMatch(activeRange, scrollportOf(transcript));
    }
  }, [current, indexedMatches, matches, query, useIndexedSearch]);
  React.useEffect(() => clearChatMatches, []);

  const step = (direction: 1 | -1) => {
    if (activeTotalCount === 0) return;
    const next = (current + direction + activeTotalCount) % activeTotalCount;
    setCurrent(next);
    if (useIndexedSearch) {
      const target = indexedMatches?.[next];
      if (target) {
        void Promise.resolve(optionsRef.current?.onRevealMessage?.(target.messageId));
      }
      return;
    }
    revealMatch(matches[next], scrollportOf(transcriptOf(barRef.current)));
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
        {query.trim() ? chatFindStatus(activeTotalCount, current) : ""}
      </span>
      <Button
        iconOnly
        variant="transparent"
        size="small"
        aria-label="Previous match"
        aria-keyshortcuts="Shift+Enter"
        disabled={activeTotalCount === 0}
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
        disabled={activeTotalCount === 0}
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
  transcriptOptions?: ChatFindTranscriptOptions,
): React.ReactNode {
  const [state, setState] = React.useState<{
    scope: string;
    request: number;
  } | null>(null);
  useCommandHandler(
    "chat.find",
    () =>
      setState((open) => ({
        scope: scopeKey,
        request: (open?.request ?? 0) + 1,
      })),
    enabled,
  );
  // Leaving the chat forgets the bar, so coming back doesn't reopen it.
  if (state && state.scope !== scopeKey) setState(null);
  if (!enabled || state?.scope !== scopeKey) return null;
  return (
    <ChatFindBar
      request={state.request}
      onClose={() => setState(null)}
      transcriptOptions={transcriptOptions}
    />
  );
}

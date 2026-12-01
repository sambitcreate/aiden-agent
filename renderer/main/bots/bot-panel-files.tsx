// Library (formerly Files, spec §8): the files and media in the Bot's own folder,
// read-only, with filter pills (All / Media / Files), live search, chronological
// grouping (Today / This week / Older), Show more pagination, and a text viewer.
// A file chip in the chat opens this tab on that file through the panel's file request.

import * as React from "react";
import {
  ChevronLeft,
  File,
  FileArchive,
  FileCode2,
  FileSpreadsheet,
  FileText,
  Image,
  RotateCcw,
  X,
} from "lucide-react";
import { MatchText } from "../../components/match-text";
import { Button, Callout, EmptyState, Input, Text } from "../../components/ui";
import { isEscapeKey } from "../../lib/dismiss-key";
import { returnFocus } from "../../lib/focus-return";
import { botsApi, onNotification } from "../../lib/ipc";
import { userFacingErrorMessage } from "../../lib/ipc-error";
import type { WorkspaceFileDocument, WorkspaceFileEntry, WorkspaceFileIndex } from "../../lib/types";
import { cn } from "../../lib/ui-utils";
import { resultCountMessage, useDebouncedAnnouncement } from "../../lib/use-debounced-announcement";
import type { BotPanelFileRequest } from "./bot-panel-context";
import {
  buildLibrarySections,
  type BotLibraryBucketId,
  type BotLibraryFileKind,
  type BotLibraryFilter,
} from "./bot-panel-library";

/** A read that has shown something keeps it on screen through a refresh, and a refresh that fails says so above it. */
type Load<T> =
  | { status: "loading" }
  | { status: "ready"; value: T; refreshError?: string }
  | { status: "failed"; message: string };

const FILTER_OPTIONS: readonly { id: BotLibraryFilter; label: string }[] = [
  { id: "all", label: "All" },
  { id: "media", label: "Media" },
  { id: "files", label: "Files" },
];

/** Initial rows shown inside each chronological card before "Show more". */
const INITIAL_ROWS_PER_GROUP = 5;
/** Initial matching rows shown per section while searching, avoiding huge synchronous commits on large folders. */
const INITIAL_SEARCH_ROWS_PER_GROUP = 25;
const EMPTY_ENTRIES: readonly WorkspaceFileEntry[] = [];

/**
 * The last file request each Bot's Library tab applied. It outlives the tab, so a
 * remount (leaving the chat and coming back) never reopens an old request.
 */
const handledRequestKeys = new Map<string, number>();

function unhandledRequest(botId: string, request: BotPanelFileRequest | null): BotPanelFileRequest | null {
  return request && request.botId === botId && handledRequestKeys.get(botId) !== request.key ? request : null;
}

function LibraryFileBadge({ kind }: { kind: BotLibraryFileKind }) {
  switch (kind) {
    case "media":
      return (
        <span aria-hidden="true" className="grid size-7 shrink-0 place-items-center rounded-menu bg-status-accent-surface text-status-accent">
          <Image className="size-4" />
        </span>
      );
    case "archive":
      return (
        <span aria-hidden="true" className="grid size-7 shrink-0 place-items-center rounded-menu bg-control text-secondary">
          <FileArchive className="size-4" />
        </span>
      );
    case "spreadsheet":
      return (
        <span aria-hidden="true" className="grid size-7 shrink-0 place-items-center rounded-menu bg-status-green-surface text-status-green">
          <FileSpreadsheet className="size-4" />
        </span>
      );
    case "code":
      return (
        <span aria-hidden="true" className="grid size-7 shrink-0 place-items-center rounded-menu bg-status-warning-surface text-status-warning">
          <FileCode2 className="size-4" />
        </span>
      );
    case "document":
      return (
        <span aria-hidden="true" className="grid size-7 shrink-0 place-items-center rounded-menu bg-control text-primary">
          <FileText className="size-4" />
        </span>
      );
    case "file":
      return (
        <span aria-hidden="true" className="grid size-7 shrink-0 place-items-center rounded-menu bg-control text-secondary">
          <File className="size-4" />
        </span>
      );
  }
}

export function BotPanelFiles({
  botId,
  botName,
  active,
  request,
  searchOpen = false,
  searchRequest = 0,
  searchButtonRef,
  onSearchOpenChange,
  onFileOpenChange,
}: {
  botId: string;
  botName: string;
  /** The tab is visible: the list is read each time it comes into view. */
  active: boolean;
  /** Applied once, and only when it is for this Bot. */
  request: BotPanelFileRequest | null;
  /** Whether the inline Library search input is open (toggled from the panel header). */
  searchOpen?: boolean;
  /** Incremented by the panel header to return from an open file straight to search. */
  searchRequest?: number;
  searchButtonRef?: React.RefObject<HTMLButtonElement | null>;
  onSearchOpenChange?(open: boolean): void;
  onFileOpenChange?(open: boolean): void;
}) {
  const pending = unhandledRequest(botId, request);
  const pendingKey = pending?.key ?? null;
  const pendingPath = pending?.path ?? null;
  const [index, setIndex] = React.useState<Load<WorkspaceFileIndex>>({ status: "loading" });
  const [path, setPath] = React.useState<string | null>(() => pendingPath);
  const [document, setDocument] = React.useState<Load<WorkspaceFileDocument> | null>(null);
  const [filter, setFilter] = React.useState<BotLibraryFilter>("all");
  const [query, setQuery] = React.useState("");
  const [expandedBuckets, setExpandedBuckets] = React.useState<ReadonlySet<BotLibraryBucketId>>(() => new Set());
  // Try again re-reads only what failed: the list or the open file.
  const [listAttempt, setListAttempt] = React.useState(0);
  const [documentAttempt, setDocumentAttempt] = React.useState(0);
  // Opening a file or going back to All files unmounts the focused button; the
  // view that replaces it takes focus, so it never falls to the page (where
  // Escape no longer closes the panel). Only a person's choice here moves it.
  const focusAfterSwap = React.useRef<{ to: "heading" } | { to: "row"; path: string } | null>(null);
  const headingRef = React.useRef<HTMLHeadingElement>(null);
  const listContainerRef = React.useRef<HTMLDivElement>(null);
  const searchInputRef = React.useRef<HTMLInputElement>(null);
  const prevSearchOpenRef = React.useRef(searchOpen);
  const prevSearchRequestRef = React.useRef(searchRequest);

  React.useEffect(() => {
    onFileOpenChange?.(path !== null);
  }, [onFileOpenChange, path]);

  React.useEffect(() => () => onFileOpenChange?.(false), [onFileOpenChange]);

  const openFile = (next: string) => {
    focusAfterSwap.current = { to: "heading" };
    setPath(next);
  };
  const showAllFiles = () => {
    if (path !== null) focusAfterSwap.current = { to: "row", path };
    setPath(null);
  };

  // Opening Search (or pressing Search while viewing an open file) returns to the list and focuses the search box.
  React.useEffect(() => {
    const opening = searchOpen && !prevSearchOpenRef.current;
    const requested = searchRequest !== prevSearchRequestRef.current;
    prevSearchOpenRef.current = searchOpen;
    prevSearchRequestRef.current = searchRequest;
    if (opening || (requested && searchOpen)) {
      if (path !== null) setPath(null);
      requestAnimationFrame(() => searchInputRef.current?.focus());
    } else if (!searchOpen) {
      setQuery("");
    }
  }, [path, searchOpen, searchRequest]);

  React.useLayoutEffect(() => {
    const target = focusAfterSwap.current;
    focusAfterSwap.current = null;
    if (!target) return;
    if (target.to === "heading") {
      headingRef.current?.focus();
      return;
    }
    const row = Array.from(listContainerRef.current?.querySelectorAll<HTMLElement>("[data-file-path]") ?? []).find(
      (element) => element.dataset.filePath === target.path,
    );
    (row ?? listContainerRef.current)?.focus();
  }, [path]);

  React.useLayoutEffect(() => {
    if (pendingKey === null || pendingPath === null) return;
    handledRequestKeys.set(botId, pendingKey);
    setPath(pendingPath);
  }, [botId, pendingKey, pendingPath]);

  // The Bot's session state changes as each turn starts and ends; re-read then
  // so a file it just wrote shows without pressing Refresh.
  React.useEffect(() => {
    if (!active) return;
    return onNotification<{ botId?: unknown; session?: unknown }>("bots:changed", (payload) => {
      if (payload?.botId !== botId || !("session" in payload)) return;
      setListAttempt((value) => value + 1);
      setDocumentAttempt((value) => value + 1);
    });
  }, [active, botId]);

  React.useEffect(() => {
    if (!active) return;
    let current = true;
    // Coming back into view re-reads the list behind the one on screen.
    setIndex((value) => (value.status === "ready" ? value : { status: "loading" }));
    botsApi.files.list(botId).then(
      (value) => {
        if (current) setIndex({ status: "ready", value });
      },
      (error: unknown) => {
        if (!current) return;
        const message = userFacingErrorMessage(error, `Aiden couldn’t load ${botName}’s files.`);
        setIndex((value) =>
          value.status === "ready" ? { status: "ready", value: value.value, refreshError: message } : { status: "failed", message },
        );
      },
    );
    return () => {
      current = false;
    };
  }, [active, botId, botName, listAttempt]);

  React.useEffect(() => {
    if (path === null) {
      setDocument(null);
      return;
    }
    if (!active) return;
    let current = true;
    const showing = (value: Load<WorkspaceFileDocument> | null): value is Extract<Load<WorkspaceFileDocument>, { status: "ready" }> =>
      value?.status === "ready" && value.value.path === path;
    // The open file stays on screen while it is re-read; only another file shows the skeleton.
    setDocument((value) => (showing(value) ? value : { status: "loading" }));
    botsApi.files.read(botId, path).then(
      (value) => {
        if (current) setDocument({ status: "ready", value });
      },
      (error: unknown) => {
        if (!current) return;
        const message = userFacingErrorMessage(error, "Aiden couldn’t open that file.");
        setDocument((value) =>
          showing(value) ? { status: "ready", value: value.value, refreshError: message } : { status: "failed", message },
        );
      },
    );
    return () => {
      current = false;
    };
  }, [active, botId, path, documentAttempt]);

  const retry = (message: string, onRetry: () => void) => (
    <Callout color="red" role="alert" className="flex-row items-center justify-between gap-3">
      <Text variant="small" color="red">
        {message}
      </Text>
      <Button size="small" variant="filled" onClick={onRetry}>
        <RotateCcw /> Try again
      </Button>
    </Callout>
  );
  const retryList = () => {
    setListAttempt((value) => value + 1);
    returnFocus([() => listContainerRef.current], { region: null });
  };
  const retryDocument = () => {
    setDocumentAttempt((value) => value + 1);
    returnFocus([() => headingRef.current], { region: null });
  };
  const loading = (label: string) => (
    <div role="status" aria-label={label} className="flex flex-col gap-2 rounded-card bg-well p-3.5">
      {[0, 1, 2].map((row) => (
        <div key={row} className="flex items-center gap-3 py-1">
          <span className="size-7 shrink-0 rounded-menu bg-control motion-safe:animate-pulse" />
          <span className="h-3 flex-1 rounded-full bg-control motion-safe:animate-pulse" />
        </div>
      ))}
    </div>
  );

  const allEntries = index.status === "ready" ? index.value.entries : EMPTY_ENTRIES;
  const totalFiles = React.useMemo(
    () => allEntries.filter((entry) => entry.kind === "file").length,
    [allEntries],
  );
  const deferredQuery = React.useDeferredValue(query);
  const sections = React.useMemo(
    () => buildLibrarySections(allEntries, { filter, query: deferredQuery }),
    [allEntries, filter, deferredQuery],
  );
  const matchedCount = sections.reduce((sum, section) => sum + section.items.length, 0);
  const [searchAnnouncement] = useDebouncedAnnouncement(
    path === null && index.status === "ready" ? resultCountMessage(matchedCount, deferredQuery) : "",
    500,
  );
  const toggleBucket = (bucketId: BotLibraryBucketId) => {
    setExpandedBuckets((current) => {
      const next = new Set(current);
      if (next.has(bucketId)) next.delete(bucketId);
      else next.add(bucketId);
      return next;
    });
  };

  if (path !== null) {
    return (
      <div className="flex min-h-0 flex-col gap-2.5">
        <div>
          <Button variant="transparent" size="small" className="-ml-1.5" onClick={showAllFiles}>
            <ChevronLeft aria-hidden="true" />
            All files
          </Button>
        </div>
        <h2
          ref={headingRef}
          tabIndex={-1}
          className="truncate rounded-control px-1 text-strong font-medium text-primary outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-focus-ring"
          title={path}
        >
          {path.split("/").pop() || path}
        </h2>
        {document === null || document.status === "loading" ? (
          loading("Opening file")
        ) : document.status === "failed" ? (
          retry(document.message, retryDocument)
        ) : (
          <>
            {document.refreshError ? retry(document.refreshError, retryDocument) : null}
            <pre
              aria-label={`Contents of ${document.value.path}`}
              className="select-text whitespace-pre-wrap break-words rounded-card bg-well p-3.5 font-mono text-small text-primary"
            >
              {document.value.content}
            </pre>
          </>
        )}
      </div>
    );
  }

  return (
    <div ref={listContainerRef} tabIndex={-1} className="flex min-h-0 flex-col gap-4 outline-none">
      {searchOpen ? (
        <div className="relative">
          <Input
            ref={searchInputRef}
            type="text"
            role="searchbox"
            aria-label="Search library"
            placeholder="Search library…"
            className="pr-9"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (!isEscapeKey(event)) return;
              event.preventDefault();
              event.stopPropagation();
              if (query) {
                setQuery("");
              } else {
                onSearchOpenChange?.(false);
                requestAnimationFrame(() =>
                  returnFocus([() => searchButtonRef?.current, () => listContainerRef.current], { region: null }),
                );
              }
            }}
          />
          {query ? (
            <Button
              iconOnly
              variant="transparent"
              size="small"
              aria-label="Clear search"
              className="absolute right-1 top-1/2 -translate-y-1/2"
              onClick={() => {
                setQuery("");
                searchInputRef.current?.focus();
              }}
            >
              <X />
            </Button>
          ) : null}
        </div>
      ) : null}

      <div role="group" aria-label="Filter library" className="flex items-center gap-1.5">
        {FILTER_OPTIONS.map((option) => {
          const selected = filter === option.id;
          return (
            <button
              key={option.id}
              type="button"
              aria-pressed={selected}
              onClick={() => setFilter(option.id)}
              className={cn(
                "px-3 py-1 text-small font-medium outline-none transition-colors duration-(--motion-duration) ease-standard focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring motion-reduce:transition-none",
                selected
                  ? "bg-primary text-popover hover:bg-primary/90 active:bg-primary/85"
                  : "bg-control text-secondary hover:bg-control-hover hover:text-primary",
              )}
            >
              {option.label}
            </button>
          );
        })}
      </div>

      <span className="sr-only" role="status" aria-live="polite" aria-atomic="true">
        {searchAnnouncement}
      </span>

      {index.status === "ready" && index.refreshError ? retry(index.refreshError, retryList) : null}

      {index.status === "loading" ? (
        loading("Loading files")
      ) : index.status === "failed" ? (
        retry(index.message, retryList)
      ) : totalFiles === 0 ? (
        <div className="rounded-card bg-well px-4 py-6">
          <EmptyState
            placement="inline"
            title="No files yet"
            description={`When ${botName} writes a list, a note, or saves media, it shows up here.`}
          />
        </div>
      ) : sections.length === 0 ? (
        <div className="rounded-card bg-well px-4 py-6">
          <EmptyState
            role="status"
            placement="inline"
            title={query.trim() ? "No matching files" : filter === "media" ? "No media yet" : "No files yet"}
            description={
              query.trim()
                ? `Nothing matches “${query.trim()}”.`
                : filter === "media"
                  ? `Images and videos ${botName} saves will show up here.`
                  : `Documents and code ${botName} writes will show up here.`
            }
          />
        </div>
      ) : (
        <div className="flex flex-col gap-4">
          {sections.map((section) => {
            const limit = deferredQuery.trim().length > 0 ? INITIAL_SEARCH_ROWS_PER_GROUP : INITIAL_ROWS_PER_GROUP;
            const expanded = expandedBuckets.has(section.id);
            const visibleItems = expanded ? section.items : section.items.slice(0, limit);
            const hasMore = section.items.length > limit;
            const listLabel = sections.length === 1 ? "Files" : `${section.label} files`;
            return (
              <section key={section.id} aria-labelledby={`bot-library-${botId}-${section.id}`}>
                <h2
                  id={`bot-library-${botId}-${section.id}`}
                  className="mb-2 px-1 text-small font-medium text-secondary"
                >
                  {section.label}
                </h2>
                <div className="overflow-hidden rounded-card bg-well">
                  <ul aria-label={listLabel} className="flex flex-col">
                    {visibleItems.map(({ entry, displayName, kind, ranges, showParentPath }) => (
                      <li
                        key={entry.path}
                        className="relative after:absolute after:inset-x-3.5 after:bottom-0 after:h-px after:bg-separator last:after:hidden"
                      >
                        <button
                          type="button"
                          data-file-path={entry.path}
                          aria-label={showParentPath ? `${displayName}, ${entry.parentPath}` : displayName}
                          title={entry.path}
                          onClick={() => openFile(entry.path)}
                          className="bot-panel-row flex w-full min-w-0 items-center gap-3 px-3.5 py-2.5 text-left outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover focus-visible:bg-list-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-focus-ring motion-reduce:transition-none"
                        >
                          <LibraryFileBadge kind={kind} />
                          <span className="min-w-0 flex-1">
                            <span className="block truncate text-regular text-primary">
                              <MatchText text={displayName} ranges={ranges} />
                            </span>
                            {showParentPath ? (
                              <span className="mt-0.5 block truncate text-small text-tertiary">{entry.parentPath}</span>
                            ) : null}
                          </span>
                        </button>
                      </li>
                    ))}
                  </ul>
                  {hasMore ? (
                    <div className="relative before:absolute before:inset-x-3.5 before:top-0 before:h-px before:bg-separator">
                      <button
                        type="button"
                        onClick={() => toggleBucket(section.id)}
                        className="bot-panel-row flex w-full items-center justify-center py-2.5 text-small font-medium text-secondary outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover hover:text-primary focus-visible:bg-list-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-focus-ring motion-reduce:transition-none"
                      >
                        {expanded ? "Show less" : "Show more"}
                      </button>
                    </div>
                  ) : null}
                </div>
              </section>
            );
          })}
        </div>
      )}
    </div>
  );
}

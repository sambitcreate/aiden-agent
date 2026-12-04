// Add ▸ Component cards… (design mode v2 Phase 6a, S398): the person picks
// either all cards in a *.canvas.{tsx,jsx} file or one named export, and main
// places them as live component cards on the page on screen. Untrusted text
// from the app's files (meta.title, exportName, file path, setup path) is
// rendered strictly as plain text (m9).

import * as React from "react";
import { MatchText } from "../components/match-text";
import {
  Button,
  Dialog,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "../components/ui";
import { rankMatches, type MatchRange } from "../lib/text-match";
import { cn } from "../lib/ui-utils";
import type {
  DesignComponentCardEntry,
  DesignComponentDiscovery,
  DesignComponentFileEntry,
} from "../shared/design-app";

export type ComponentCardsLoadAnswer =
  | { apps: { appRoot: string; label: string }[]; discovery: DesignComponentDiscovery }
  | { error: "unavailable" | "no-app" };

export type ComponentCardsPlaceError =
  | "unavailable"
  | "no-app"
  | "bad-component"
  | "not-found"
  | "full"
  | "unsaved";

export type ComponentCardsPlaceAnswer =
  | { placed: string[]; already: string[]; pageId: string; truncated?: boolean }
  | { error: ComponentCardsPlaceError };

export type ComponentCardSource = {
  load(appRoot?: string): Promise<ComponentCardsLoadAnswer>;
  place(request: {
    appRoot: string;
    componentFile: string;
    exportName?: string;
  }): Promise<ComponentCardsPlaceAnswer>;
  /** Empty state: adds a `components` chip to the chat composer without sending (S398). */
  askAiden?: (appRoot: string) => void;
};

/** The rows shown at most; past it, the person refines the filter. */
export const COMPONENT_CARD_PICKER_ROWS = 200;

const PLACE_ERRORS: Record<ComponentCardsPlaceError, string> = {
  unavailable: "Component cards can't be added right now.",
  "no-app": "That app doesn't support live component cards.",
  "bad-component": "That file isn't a valid component card file.",
  "not-found": "That component card file or export wasn't found.",
  full: "This page is full. Remove a frame or use another page.",
  unsaved:
    "The canvas couldn't be saved, so the component cards weren't added. Try again in a moment.",
};

/**
 * The person's explicit Add: flushes any pending canvas save first, then asks
 * main to place the chosen card(s) with `evenIfRemoved: true` (M7, S410).
 */
export function componentCardPlacer(deps: {
  flush(): Promise<boolean>;
  place(request: {
    appRoot: string;
    componentFile: string;
    exportName?: string;
    pageId: string;
    viewSize?: { w: number; h: number };
    evenIfRemoved: true;
  }): Promise<ComponentCardsPlaceAnswer>;
  pageId(): string;
  viewSize(): { w: number; h: number } | undefined;
}): ComponentCardSource["place"] {
  return async ({ appRoot, componentFile, exportName }) => {
    const saved = await deps.flush().catch(() => false);
    if (saved !== true) return { error: "unsaved" };
    const viewSize = deps.viewSize();
    return deps.place({
      appRoot,
      componentFile,
      ...(exportName !== undefined ? { exportName } : {}),
      pageId: deps.pageId(),
      ...(viewSize ? { viewSize } : {}),
      evenIfRemoved: true,
    });
  };
}

export type PickerRow =
  | {
      kind: "file-all";
      key: string;
      file: string;
      title: string;
      count: number;
      detail: string;
      keywords: string[];
    }
  | {
      kind: "card";
      key: string;
      file: string;
      exportName: string;
      title: string;
      detail: string;
      keywords: string[];
    };

export type RankedPickerRow = {
  row: PickerRow;
  ranges: MatchRange[];
};

function cardDisplayTitle(card: DesignComponentCardEntry): string {
  const custom = card.title?.trim();
  return custom && custom.length > 0 ? custom : card.exportName;
}

function buildRows(
  files: readonly DesignComponentFileEntry[],
  filtered: boolean,
): {
  selectable: PickerRow[];
  unreadable: DesignComponentFileEntry[];
} {
  const selectable: PickerRow[] = [];
  const unreadable: DesignComponentFileEntry[] = [];
  for (const entry of files) {
    if (entry.problem === "unreadable") {
      unreadable.push(entry);
      continue;
    }
    if (entry.cards.length === 0) continue;
    const count = entry.cards.length;
    selectable.push({
      kind: "file-all",
      key: `all:${entry.file}`,
      file: entry.file,
      title: `Add all ${count} ${count === 1 ? "card" : "cards"} · ${entry.title}`,
      count,
      detail: entry.file,
      keywords: [
        entry.title,
        entry.file,
        ...entry.cards.map((c) => c.exportName),
        ...entry.cards.flatMap((c) => (c.title ? [c.title] : [])),
      ],
    });
    for (const card of entry.cards) {
      const displayTitle = cardDisplayTitle(card);
      // UI n7: omit repeating the file path on export rows when unfiltered directly under the file's "Add all" row.
      const detail = filtered
        ? displayTitle === card.exportName
          ? entry.file
          : `${card.exportName} · ${entry.file}`
        : displayTitle === card.exportName
          ? ""
          : card.exportName;
      selectable.push({
        kind: "card",
        key: `card:${entry.file}:${card.exportName}`,
        file: entry.file,
        exportName: card.exportName,
        title: displayTitle,
        detail,
        keywords: [card.exportName, entry.title, entry.file, ...(card.title ? [card.title] : [])],
      });
    }
  }
  return { selectable, unreadable };
}

export function rankComponentPickerRows(
  files: readonly DesignComponentFileEntry[],
  query: string,
): { rows: RankedPickerRow[]; unreadable: DesignComponentFileEntry[]; hidden: number } {
  const needle = query.trim();
  const { selectable, unreadable } = buildRows(files, needle !== "");
  const ranked = rankMatches(selectable, needle, (row) => ({
    title: row.title,
    keywords: row.keywords,
  }));
  const shown = ranked
    .slice(0, COMPONENT_CARD_PICKER_ROWS)
    .map(({ item, ranges }) => ({ row: item, ranges }));
  const filteredUnreadable =
    needle === ""
      ? unreadable
      : unreadable.filter(
          (entry) =>
            entry.file.toLowerCase().includes(needle.toLowerCase()) ||
            entry.title.toLowerCase().includes(needle.toLowerCase()),
        );
  return {
    rows: shown,
    unreadable: filteredUnreadable,
    hidden: Math.max(0, ranked.length - COMPONENT_CARD_PICKER_ROWS),
  };
}

export function ComponentCardPicker({
  open,
  onOpenChange,
  source,
  returnFocus,
}: {
  open: boolean;
  onOpenChange(open: boolean): void;
  source: ComponentCardSource;
  /**
   * Where focus goes when the dialog closes: the Add trigger (or a newly raised
   * board consent card's `Not now` button when Add triggers consent).
   */
  returnFocus?: () => HTMLElement | null;
}) {
  const [answer, setAnswer] = React.useState<ComponentCardsLoadAnswer | null>(null);
  const [loading, setLoading] = React.useState(false);
  const [requestedAppRoot, setRequestedAppRoot] = React.useState<string | undefined>(undefined);
  const [filter, setFilter] = React.useState("");
  const [active, setActive] = React.useState(0);
  const [problem, setProblem] = React.useState<string | null>(null);
  const [busy, setBusy] = React.useState(false);
  const listId = React.useId();
  const loadSeq = React.useRef(0);
  const keyedMove = React.useRef(false);
  const placedOnClose = React.useRef(false);

  const load = React.useCallback(
    (appRoot?: string, options?: { keepApps?: boolean }) => {
      const seq = ++loadSeq.current;
      const live = () => seq === loadSeq.current;
      setLoading(true);
      setRequestedAppRoot(appRoot);
      // UI m3: keep the app list mounted while switching apps so the Select keeps keyboard focus.
      if (!options?.keepApps) setAnswer(null);
      setProblem(null);
      source.load(appRoot).then(
        (next) => {
          if (!live()) return;
          setAnswer(next);
          setLoading(false);
          setActive(0);
        },
        () => {
          if (live()) {
            setAnswer({ error: "unavailable" });
            setLoading(false);
          }
        },
      );
      return () => {
        loadSeq.current += 1;
      };
    },
    [source],
  );

  React.useEffect(() => {
    if (!open) return;
    placedOnClose.current = false;
    setFilter("");
    setRequestedAppRoot(undefined);
    return load();
  }, [open, load]);

  const loaded = answer && !("error" in answer) ? answer : null;
  const discovery = !loading ? (loaded?.discovery ?? null) : null;
  const okDiscovery = discovery && discovery.status === "ok" ? discovery : null;
  const { rows, unreadable, hidden } = okDiscovery
    ? rankComponentPickerRows(okDiscovery.files, filter)
    : { rows: [], unreadable: [], hidden: 0 };
  const index = Math.min(active, Math.max(0, rows.length - 1));
  const current = rows[index]?.row;
  const optionId = (at: number) => `${listId}-option-${at}`;

  React.useEffect(() => {
    if (!keyedMove.current) return;
    keyedMove.current = false;
    document.getElementById(`${listId}-option-${index}`)?.scrollIntoView({ block: "nearest" });
  }, [index, listId]);

  const add = async (row: PickerRow | undefined = current) => {
    if (!okDiscovery || !row || busy) return;
    setBusy(true);
    setProblem(null);
    try {
      const result = await source.place({
        appRoot: okDiscovery.appRoot,
        componentFile: row.file,
        ...(row.kind === "card" ? { exportName: row.exportName } : {}),
      });
      if ("error" in result) {
        setProblem(PLACE_ERRORS[result.error]);
      } else {
        placedOnClose.current = true;
        onOpenChange(false);
      }
    } catch {
      setProblem(PLACE_ERRORS.unavailable);
    } finally {
      setBusy(false);
    }
  };

  const onFilterKey = (event: React.KeyboardEvent<HTMLInputElement>) => {
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (rows.length === 0) return;
      keyedMove.current = true;
      setActive((index + (event.key === "ArrowDown" ? 1 : rows.length - 1)) % rows.length);
    } else if (event.key === "Enter") {
      event.preventDefault();
      void add();
    }
  };

  const confirmLabel =
    current?.kind === "file-all"
      ? `Add ${current.count} ${current.count === 1 ? "card" : "cards"}`
      : "Add";
  const selectedAppRoot =
    requestedAppRoot ?? loaded?.discovery.appRoot ?? loaded?.apps[0]?.appRoot ?? ".";

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title="Add component cards"
      confirmLabel={confirmLabel}
      confirmDisabled={!current}
      busy={busy}
      onConfirm={() => add()}
      returnFocus={() => {
        if (placedOnClose.current) {
          placedOnClose.current = false;
          const boardNotNow = document.querySelector<HTMLElement>(
            '[data-consent-kind="board"] [data-consent-default-focus]',
          );
          if (boardNotNow) return boardNotNow;
        }
        return returnFocus?.() ?? null;
      }}
    >
      <div className="flex flex-col gap-3">
        {loaded && loaded.apps.length >= 2 ? (
          <Select
            value={selectedAppRoot}
            onValueChange={(appRoot) => {
              setFilter("");
              setActive(0);
              load(appRoot, { keepApps: true });
            }}
          >
            <SelectTrigger aria-label="App">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {loaded.apps.map((app) => (
                <SelectItem key={app.appRoot} value={app.appRoot}>
                  {app.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null}

        {okDiscovery && okDiscovery.files.length > 0 ? (
          <Input
            aria-label="Filter component cards"
            placeholder="Filter component cards or files"
            value={filter}
            role="combobox"
            aria-expanded={rows.length > 0}
            aria-controls={rows.length > 0 ? listId : undefined}
            aria-activedescendant={current ? optionId(index) : undefined}
            onChange={(event) => {
              setFilter(event.target.value);
              setActive(0);
            }}
            onKeyDown={onFilterKey}
            autoFocus
          />
        ) : null}

        {loading || answer === null ? (
          <p role="status" className="text-small text-secondary">
            Reading component cards…
          </p>
        ) : "error" in answer ? (
          <p role="status" className="text-small text-secondary">
            {answer.error === "no-app"
              ? "No Vite or Next.js React app in this workspace"
              : PLACE_ERRORS.unavailable}
          </p>
        ) : discovery && discovery.status !== "ok" ? (
          <p role="status" className="text-small text-secondary">
            {discovery.message}
          </p>
        ) : okDiscovery && okDiscovery.files.length === 0 ? (
          <div className="flex flex-col items-start gap-2.5 rounded-control bg-control px-3 py-3">
            <p className="text-small text-secondary">
              No <span className="font-mono">*.canvas.tsx</span> files found in this app yet.
            </p>
            {source.askAiden ? (
              <Button
                variant="muted"
                size="small"
                onClick={() => {
                  source.askAiden?.(okDiscovery.appRoot);
                  onOpenChange(false);
                }}
              >
                Ask Aiden to create cards
              </Button>
            ) : null}
          </div>
        ) : okDiscovery ? (
          <>
            {rows.length > 0 ? (
              <div
                id={listId}
                role="listbox"
                aria-label="Component cards"
                className="max-h-[min(20rem,48vh)] overflow-y-auto overscroll-contain"
              >
                {rows.map(({ row, ranges }, at) => {
                  const selected = at === index;
                  return (
                    <div
                      key={row.key}
                      id={optionId(at)}
                      role="option"
                      aria-selected={selected}
                      data-selected={selected || undefined}
                      data-row-kind={row.kind}
                      onPointerMove={() => setActive(at)}
                      onClick={() => setActive(at)}
                      onDoubleClick={() => void add(row)}
                      className={cn(
                        "flex min-h-9 cursor-default flex-col justify-center gap-0.5 rounded-menu px-2.5 py-1.5 transition-colors",
                        selected ? "bg-control" : "hover:bg-list-hover",
                      )}
                    >
                      <span
                        className={cn(
                          "min-w-0 truncate text-regular text-primary",
                          row.kind === "file-all" && "font-medium",
                        )}
                      >
                        <MatchText text={row.title} ranges={ranges} />
                      </span>
                      {row.detail ? (
                        <span className="min-w-0 truncate font-mono text-small text-secondary">
                          {row.detail}
                        </span>
                      ) : null}
                    </div>
                  );
                })}
              </div>
            ) : unreadable.length === 0 ? (
              <p role="status" className="px-2.5 py-3 text-small text-secondary">
                No matching component cards.
              </p>
            ) : null}
            {unreadable.length > 0 ? (
              <div className="flex flex-col gap-1">
                {unreadable.map((entry) => (
                  <div
                    key={`unreadable:${entry.file}`}
                    data-problem="unreadable"
                    className="flex flex-col gap-0.5 rounded-menu bg-status-warning-surface px-2.5 py-1.5"
                  >
                    <span className="truncate font-mono text-small font-medium text-primary">
                      {entry.file}
                    </span>
                    <span className="text-small text-secondary">
                      Couldn't read exports in this file. Check for a syntax error.
                    </span>
                  </div>
                ))}
              </div>
            ) : null}
            {hidden > 0 ? (
              <p className="text-small text-secondary">{`${hidden} more: refine the filter`}</p>
            ) : null}
            {okDiscovery.truncated ? (
              <p className="text-small text-secondary">
                Not every file is listed: refine your canvas files or ask Aiden.
              </p>
            ) : null}
            {okDiscovery.setupFile ? (
              <p className="truncate text-small text-tertiary">
                Setup wrapper: <span className="font-mono">{okDiscovery.setupFile}</span>
              </p>
            ) : null}
            {okDiscovery.setupError === "board-setup-duplicate-react" ? (
              <p role="note" className="text-small text-status-warning">
                Skipped workspace-root .aiden/canvas/setup.* because it resolves a different React
                copy than this app.
              </p>
            ) : null}
          </>
        ) : null}

        {problem ? (
          <p role="alert" className="text-small text-status-red">
            {problem}
          </p>
        ) : null}
      </div>
    </Dialog>
  );
}

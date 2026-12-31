// Running a consistency check (design mode v2 Phase 5a, S224, S227, N2): the
// page's live app frames are scanned, their token sets built per app root,
// and the merged results kept in memory per chat and page.
//
// The ticket is taken synchronously at the gesture, before any await (S168):
// a newer check, a page or workspace change, design mode confirmed off, the
// chat's deletion or the canvas unmounting makes it stale, and a stale run
// resolves null with no result, event or announcement.
//
// Which frames are checked, their app root, route and title come from the
// canvas document; a page only answers `tokens-read` and `scan`, through the
// bridge parsers, for the frame the canvas asked (S223). Nothing is saved to
// the canvas document.

import * as React from "react";
import { registerDesignChatCacheClearer } from "./design-cache-reset";
import type { DesignSystemReply, designCanvasApi } from "../lib/ipc-design";
import { codeDrifts, mergeDrifts, type CodeDrift } from "../shared/design-canvas/code-drift";
import {
  CONSISTENCY_LIMITS,
  consistencyResults,
  driftCount,
  type CheckedFrame,
  type ConsistencyResults,
  type SkippedFrame,
  type SkippedReason,
} from "../shared/design-canvas/consistency";
import {
  buildTokenSet,
  type AppCssVar,
  type ScanGroup,
  type TokenSet,
} from "../shared/design-canvas/design-tokens";
import type { DesignCanvas, DesignFrame } from "../shared/design-canvas/schema";
import { clearFrameTokenCache, designMdTokensOf, readPageTokens, scanPage } from "./app-tokens";
import { requestFromFrame } from "./frame-probe";
import { designItemName } from "./item-names";

export type ConsistencyTicket = {
  readonly chatId: string;
  readonly workspaceId: string;
  readonly pageId: string;
  readonly generation: number;
};
export type ConsistencyApi = Pick<typeof designCanvasApi, "designSystem" | "driftChecked">;

let generation = 0;
/** Each chat's latest ticket generation; anything older is stale. */
const latest = new Map<string, number>();
/** Results by chat, with the workspace they were checked in, then by page. */
const results = new Map<string, { workspaceId: string; pages: Map<string, ConsistencyResults> }>();
/** The workspace each chat's canvas last showed. */
const seenWorkspaces = new Map<string, string>();
const listeners = new Set<() => void>();

function notify(): void {
  for (const listener of [...listeners]) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** A check's ticket, taken synchronously at the gesture (S224); it makes every earlier ticket of the chat stale. */
export function consistencyTicket(
  chatId: string,
  workspaceId: string,
  pageId: string,
): ConsistencyTicket {
  generation += 1;
  latest.set(chatId, generation);
  return Object.freeze({ chatId, workspaceId, pageId, generation });
}

export function consistencyTicketCurrent(ticket: ConsistencyTicket): boolean {
  return latest.get(ticket.chatId) === ticket.generation;
}

/** A page or workspace change, or the canvas unmounting: the chat's running check is dropped. */
export function invalidateConsistencyChecks(chatId: string): void {
  generation += 1;
  latest.set(chatId, generation);
}

/** Design mode confirmed off, the chat deleted or its workspace moved (N2): its results and any running check go. */
export function clearConsistencyResults(chatId: string): void {
  invalidateConsistencyChecks(chatId);
  if (results.delete(chatId)) notify();
}
registerDesignChatCacheClearer(clearConsistencyResults);

/**
 * A chat's canvas showing `workspaceId` (N2). The canvas remounts for each
 * workspace, and a moved chat's first page has the same id in the new one, so
 * a change of workspace forgets the chat's results, its running check and the
 * frames' cached token sets.
 */
export function noteConsistencyWorkspace(chatId: string, workspaceId: string): void {
  const seen = seenWorkspaces.get(chatId);
  seenWorkspaces.set(chatId, workspaceId);
  if (seen === undefined || seen === workspaceId) return;
  clearConsistencyResults(chatId);
  clearFrameTokenCache();
}

/** A chat's results for a page; with `workspaceId`, only results checked in that workspace. */
export function consistencyResultsFor(
  chatId: string,
  pageId: string,
  workspaceId?: string,
): ConsistencyResults | null {
  const entry = results.get(chatId);
  if (!entry || (workspaceId !== undefined && entry.workspaceId !== workspaceId)) return null;
  return entry.pages.get(pageId) ?? null;
}

function keep(ticket: ConsistencyTicket, value: ConsistencyResults): void {
  let entry = results.get(ticket.chatId);
  if (!entry || entry.workspaceId !== ticket.workspaceId) {
    entry = { workspaceId: ticket.workspaceId, pages: new Map() };
    results.set(ticket.chatId, entry);
  }
  entry.pages.set(ticket.pageId, value);
  notify();
}

/** The latest results for a chat's page in a workspace, or null before any check. */
export function useConsistencyResults(
  chatId: string,
  workspaceId: string,
  pageId: string,
): ConsistencyResults | null {
  return React.useSyncExternalStore(
    subscribe,
    () => consistencyResultsFor(chatId, pageId, workspaceId),
    () => null,
  );
}

/** Reading order: top to bottom, then left to right. */
function readingOrder(a: DesignFrame, b: DesignFrame): number {
  return a.y - b.y || a.x - b.x;
}

/** Runs `work` over `items`, at most `limit` at a time, keeping their order. */
async function pooled<T, R>(
  items: readonly T[],
  limit: number,
  work: (item: T) => Promise<R>,
): Promise<R[]> {
  const out = new Array<R>(items.length);
  let next = 0;
  const runners = Array.from({ length: Math.min(limit, items.length) }, async () => {
    while (next < items.length) {
      const index = next;
      next += 1;
      out[index] = await work(items[index]!);
    }
  });
  await Promise.all(runners);
  return out;
}

type FrameRead = {
  frame: DesignFrame & { appRoot: string };
  vars?: AppCssVar[];
  rootFontSize: number;
  groups: ScanGroup[] | null;
  truncated: boolean;
};

/**
 * One check of `frameIds` (or every app frame on the ticket's page). `person`
 * marks a check the person started, the only kind that reports
 * `design_drift_checked` (S227). Resolves null when the ticket went stale.
 */
export async function runConsistencyCheck(input: {
  ticket: ConsistencyTicket;
  doc: DesignCanvas;
  frameIds: readonly string[] | "page";
  /** Why a frame can't be scanned now, or null when it's live and showing a page. */
  skippedReason(frame: DesignFrame): SkippedReason | null;
  api: ConsistencyApi;
  request?: typeof requestFromFrame;
  person?: boolean;
  now?: () => number;
}): Promise<ConsistencyResults | null> {
  const { ticket, api } = input;
  const request = input.request ?? requestFromFrame;
  const wanted = input.frameIds === "page" ? null : new Set(input.frameIds);
  const frames = input.doc.frames
    .filter(
      (frame) =>
        (frame.kind === "app" || frame.kind === "component") &&
        frame.pageId === ticket.pageId &&
        frame.hidden !== true &&
        (!wanted || wanted.has(frame.id)),
    )
    .sort(readingOrder);
  const skipped: SkippedFrame[] = [];
  const scannable: Array<DesignFrame & { appRoot: string }> = [];
  for (const frame of frames) {
    const title = designItemName(frame);
    const reason = typeof frame.appRoot !== "string" ? "not-app" : input.skippedReason(frame);
    if (reason) skipped.push({ frameId: frame.id, title, reason });
    else if (scannable.length >= CONSISTENCY_LIMITS.frames)
      skipped.push({ frameId: frame.id, title, reason: "over-limit" });
    else scannable.push(frame as DesignFrame & { appRoot: string });
  }

  // DESIGN.md once per app root, at once, beside the frames' reads.
  const roots = [...new Set(scannable.map((frame) => frame.appRoot))];
  const designMd = new Map<string, Promise<DesignSystemReply>>(
    roots.map((root) => [
      root,
      Promise.resolve()
        .then(() => api.designSystem(ticket.chatId, root))
        .catch((): DesignSystemReply => ({ error: "unavailable" })),
    ]),
  );
  const reads = await pooled(
    scannable,
    CONSISTENCY_LIMITS.concurrent,
    async (frame): Promise<FrameRead> => {
      if (!consistencyTicketCurrent(ticket))
        return { frame, rootFontSize: 16, groups: null, truncated: false };
      const [tokens, scanned] = await Promise.all([
        readPageTokens(frame.id, request),
        scanPage(frame.id, request),
      ]);
      return {
        frame,
        ...(tokens ? { vars: tokens.vars } : {}),
        rootFontSize: tokens?.rootFontSize ?? 16,
        groups: scanned ? scanned.groups : null,
        truncated: scanned?.truncated === true || tokens?.truncated === true,
      };
    },
  );
  const designReplies = new Map<string, DesignSystemReply>();
  for (const [root, reply] of designMd) designReplies.set(root, await reply);
  if (!consistencyTicketCurrent(ticket)) return null;

  const answered = reads.filter((read) => {
    if (read.groups !== null) return true;
    skipped.push({ frameId: read.frame.id, title: designItemName(read.frame), reason: "no-reply" });
    return false;
  });
  const byRoot = new Map<string, FrameRead[]>();
  for (const read of answered)
    byRoot.set(read.frame.appRoot, [...(byRoot.get(read.frame.appRoot) ?? []), read]);

  // Each frame is judged against its own set: its page's variables, else those
  // of another frame of the app in the same scheme, else any frame of the app;
  // the frequency scale comes from the frames of its scheme.
  const schemeOf = (read: FrameRead) => (read.frame.colorScheme === "dark" ? "dark" : "light");
  const hasVars = (read: FrameRead) => (read.vars?.length ?? 0) > 0;
  const frameSets = new Map<string, TokenSet>();
  const tokenSets = new Map<string, TokenSet>();
  for (const [root, rootReads] of byRoot) {
    const tokens = designMdTokensOf(designReplies.get(root));
    for (const read of rootReads) {
      const scheme = schemeOf(read);
      const sameScheme = rootReads.filter((other) => schemeOf(other) === scheme);
      const varsFrom = hasVars(read) ? read : (sameScheme.find(hasVars) ?? rootReads.find(hasVars));
      const set = buildTokenSet({
        designMd: tokens,
        ...(varsFrom?.vars ? { cssVars: varsFrom.vars } : {}),
        groups: sameScheme.flatMap((other) => other.groups ?? []),
        rootFontSize: (varsFrom ?? read).rootFontSize,
      });
      frameSets.set(read.frame.id, set);
      // The sources line names the app root's first frame's set.
      if (!tokenSets.has(root)) tokenSets.set(root, set);
    }
  }
  const checked: CheckedFrame[] = answered.map((read) => ({
    frameId: read.frame.id,
    appRoot: read.frame.appRoot,
    route: read.frame.route ?? "/",
    title: designItemName(read.frame),
    groups: read.groups ?? [],
    truncated: read.truncated,
    tokenSet: frameSets.get(read.frame.id)!,
  }));

  const drifts = new Map<string, { path: string; drifts: CodeDrift[]; notAsVariables: number }>();
  for (const [root, rootReads] of byRoot) {
    const reply = designReplies.get(root);
    const tokens = designMdTokensOf(reply);
    // Drift needs an ok DESIGN.md and a page that answered tokens-read (S222).
    const path = reply && !("error" in reply) && reply.status === "ok" ? reply.path : undefined;
    if (!path || tokens.length === 0) continue;
    const lists: CodeDrift[][] = [];
    const unusedOn: string[][] = [];
    // A page with no variables at all (a route without the app's token CSS)
    // says nothing about which tokens the app uses as variables.
    const withVars = rootReads.some(hasVars) ? rootReads.filter(hasVars) : rootReads;
    for (const read of withVars) {
      if (!read.vars) continue;
      const found = codeDrifts({
        tokens,
        vars: read.vars,
        scheme: read.frame.colorScheme === "dark" ? "dark" : "light",
        rootFontSize: read.rootFontSize,
        frameId: read.frame.id,
      });
      lists.push(found.drifts);
      // A token used as a variable on any checked page counts as used (S282):
      // unused is what no page defines, the intersection of each page's.
      unusedOn.push(found.unused);
    }
    if (lists.length > 0)
      drifts.set(root, {
        path,
        drifts: mergeDrifts(lists),
        notAsVariables: unusedOnEvery(unusedOn),
      });
  }

  const found = consistencyResults({
    frames: checked,
    skipped,
    tokenSets,
    drifts,
    now: (input.now ?? Date.now)(),
  });
  keep(ticket, found);
  if (input.person)
    void Promise.resolve()
      .then(() => api.driftChecked(ticket.chatId, driftCount(found)))
      .catch(() => undefined);
  return found;
}

/** How many token paths every page lists as unused. */
function unusedOnEvery(pages: readonly string[][]): number {
  const [first, ...rest] = pages;
  if (!first) return 0;
  return new Set(first.filter((path) => rest.every((page) => page.includes(path)))).size;
}

/** Test-only: forgets every ticket and result. */
export function resetConsistencyForTests(): void {
  latest.clear();
  results.clear();
  seenWorkspaces.clear();
  notify();
}

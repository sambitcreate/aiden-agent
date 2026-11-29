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
import type { DesignSystemReply, designCanvasApi } from "../lib/ipc";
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
import { buildTokenSet, type AppCssVar, type ScanGroup, type TokenSet } from "../shared/design-canvas/design-tokens";
import type { DesignCanvas, DesignFrame } from "../shared/design-canvas/schema";
import { designMdTokensOf, readPageTokens, scanPage } from "./app-tokens";
import { requestFromFrame } from "./frame-probe";
import { designItemName } from "./item-names";

export type ConsistencyTicket = { readonly chatId: string; readonly workspaceId: string; readonly pageId: string; readonly generation: number };
export type ConsistencyApi = Pick<typeof designCanvasApi, "designSystem" | "driftChecked">;

let generation = 0;
/** Each chat's latest ticket generation; anything older is stale. */
const latest = new Map<string, number>();
/** Results by chat, then page. */
const results = new Map<string, Map<string, ConsistencyResults>>();
const listeners = new Set<() => void>();

function notify(): void {
  for (const listener of [...listeners]) listener();
}

/** A check's ticket, taken synchronously at the gesture (S224); it makes every earlier ticket of the chat stale. */
export function consistencyTicket(chatId: string, workspaceId: string, pageId: string): ConsistencyTicket {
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

export function consistencyResultsFor(chatId: string, pageId: string): ConsistencyResults | null {
  return results.get(chatId)?.get(pageId) ?? null;
}

function keep(chatId: string, pageId: string, value: ConsistencyResults): void {
  let pages = results.get(chatId);
  if (!pages) {
    pages = new Map();
    results.set(chatId, pages);
  }
  pages.set(pageId, value);
  notify();
}

/** The latest results for a chat's page, or null before any check. */
export function useConsistencyResults(chatId: string, pageId: string): ConsistencyResults | null {
  return React.useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    () => consistencyResultsFor(chatId, pageId),
    () => null,
  );
}

/** Reading order: top to bottom, then left to right. */
function readingOrder(a: DesignFrame, b: DesignFrame): number {
  return a.y - b.y || a.x - b.x;
}

/** Runs `work` over `items`, at most `limit` at a time, keeping their order. */
async function pooled<T, R>(items: readonly T[], limit: number, work: (item: T) => Promise<R>): Promise<R[]> {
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

type FrameRead = { frame: DesignFrame & { appRoot: string }; vars?: AppCssVar[]; rootFontSize: number; groups: ScanGroup[] | null; truncated: boolean };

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
    .filter((frame) => frame.kind === "app" && frame.pageId === ticket.pageId && frame.hidden !== true && (!wanted || wanted.has(frame.id)))
    .sort(readingOrder);
  const skipped: SkippedFrame[] = [];
  const scannable: Array<DesignFrame & { appRoot: string }> = [];
  for (const frame of frames) {
    const title = designItemName(frame);
    const reason = typeof frame.appRoot !== "string" ? "not-app" : input.skippedReason(frame);
    if (reason) skipped.push({ frameId: frame.id, title, reason });
    else if (scannable.length >= CONSISTENCY_LIMITS.frames) skipped.push({ frameId: frame.id, title, reason: "over-limit" });
    else scannable.push(frame as DesignFrame & { appRoot: string });
  }

  // DESIGN.md once per app root, at once, beside the frames' reads.
  const roots = [...new Set(scannable.map((frame) => frame.appRoot))];
  const designMd = new Map<string, Promise<DesignSystemReply>>(
    roots.map((root) => [root, Promise.resolve().then(() => api.designSystem(ticket.chatId, root)).catch((): DesignSystemReply => ({ error: "unavailable" }))]),
  );
  const reads = await pooled(scannable, CONSISTENCY_LIMITS.concurrent, async (frame): Promise<FrameRead> => {
    if (!consistencyTicketCurrent(ticket)) return { frame, rootFontSize: 16, groups: null, truncated: false };
    const [tokens, scanned] = await Promise.all([readPageTokens(frame.id, request), scanPage(frame.id, request)]);
    return {
      frame,
      ...(tokens ? { vars: tokens.vars } : {}),
      rootFontSize: tokens?.rootFontSize ?? 16,
      groups: scanned ? scanned.groups : null,
      truncated: scanned?.truncated === true || tokens?.truncated === true,
    };
  });
  const designReplies = new Map<string, DesignSystemReply>();
  for (const [root, reply] of designMd) designReplies.set(root, await reply);
  if (!consistencyTicketCurrent(ticket)) return null;

  const checked: CheckedFrame[] = [];
  const byRoot = new Map<string, FrameRead[]>();
  for (const read of reads) {
    if (read.groups === null) {
      skipped.push({ frameId: read.frame.id, title: designItemName(read.frame), reason: "no-reply" });
      continue;
    }
    checked.push({
      frameId: read.frame.id,
      appRoot: read.frame.appRoot,
      route: read.frame.route ?? "/",
      title: designItemName(read.frame),
      groups: read.groups,
      truncated: read.truncated,
    });
    byRoot.set(read.frame.appRoot, [...(byRoot.get(read.frame.appRoot) ?? []), read]);
  }

  const tokenSets = new Map<string, TokenSet>();
  const drifts = new Map<string, { path: string; drifts: CodeDrift[]; notAsVariables: number }>();
  for (const [root, rootReads] of byRoot) {
    const reply = designReplies.get(root);
    const tokens = designMdTokensOf(reply);
    const withVars = rootReads.find((read) => read.vars);
    tokenSets.set(
      root,
      buildTokenSet({
        designMd: tokens,
        ...(withVars?.vars ? { cssVars: withVars.vars } : {}),
        groups: rootReads.flatMap((read) => read.groups ?? []),
        rootFontSize: withVars?.rootFontSize ?? 16,
      }),
    );
    // Drift needs an ok DESIGN.md and a page that answered tokens-read (S222).
    const path = reply && !("error" in reply) && reply.status === "ok" ? reply.path : undefined;
    if (!path || tokens.length === 0) continue;
    const lists: CodeDrift[][] = [];
    let notAsVariables = 0;
    for (const read of rootReads) {
      if (!read.vars) continue;
      const found = codeDrifts({
        tokens,
        vars: read.vars,
        scheme: read.frame.colorScheme === "dark" ? "dark" : "light",
        rootFontSize: read.rootFontSize,
        frameId: read.frame.id,
      });
      lists.push(found.drifts);
      notAsVariables = Math.max(notAsVariables, found.notAsVariables);
    }
    if (lists.length > 0) drifts.set(root, { path, drifts: mergeDrifts(lists), notAsVariables });
  }

  const found = consistencyResults({ frames: checked, skipped, tokenSets, drifts, now: (input.now ?? Date.now)() });
  keep(ticket.chatId, ticket.pageId, found);
  if (input.person) void Promise.resolve().then(() => api.driftChecked(ticket.chatId, driftCount(found))).catch(() => undefined);
  return found;
}

/** Test-only: forgets every ticket and result. */
export function resetConsistencyForTests(): void {
  latest.clear();
  results.clear();
  notify();
}

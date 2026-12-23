// Token sets per live app frame (design mode v2 Phase 5a, S215, S217, S228,
// S233, S264): what the inspector names values with and judges them against.
//
// A set is built from three reads: the app's DESIGN.md through
// `designCanvas:designSystem` (asked again on each activation, so an edit is
// seen the next time the inspector opens, S233), the page's root CSS
// variables through the bridge's `tokens-read`, and, for the inspector only,
// one lazy `scan` per page load for the frequency scale (S219). Nothing runs
// in the background: reads start when a hook activates for a live app frame,
// and again on that frame's `ready` (at once), `hmr` (250 ms later) and
// `scheme` (S264) events, until it deactivates.
//
// Everything the page answers went through the bridge parsers already
// (`parseAppTokensReply`, `parseScanReply`); a reply for an older page load is
// dropped by the probe, and one that lands after the hook moved on is
// dropped here. Results are cached by (frame, page load, colour scheme), and
// never stored in the canvas document.
//
// 5b (S238, D1): a saved DESIGN.md reaches the sets through
// `invalidateDesignSystemReads(appRoot)`, which the canvas calls for main's
// `designCanvas:designSystemChanged`. It drops that app root's cached sets and
// has every active hook for it ask `designSystem` again and re-read.

import * as React from "react";
import { registerDesignGlobalCacheClearer } from "./design-cache-reset";
import { type DesignSystemReply } from "../lib/ipc";
import { designCanvasApi } from "../lib/ipc-design";
import type { AppScanReply, AppTokensReply } from "../shared/design-canvas/app-scan-messages";
import {
  buildTokenSet,
  type AppCssVar,
  type DesignMdTokenWire,
  type ScanGroup,
  type TokenSet,
} from "../shared/design-canvas/design-tokens";
import type { DesignFrame } from "../shared/design-canvas/schema";
import { frameProbe, onFrameEvent, requestFromFrame } from "./frame-probe";

export const APP_TOKENS_TIMING = {
  /** `tokens-read` answers within this, or the set has no CSS-variable scale (S228). */
  tokensMs: 2000,
  /** `scan` answers within this (S223). */
  scanMs: 3000,
  /** A hot update re-reads this long after it, so the page has applied its styles. */
  hmrDelayMs: 250,
} as const;

export type TokenScheme = "light" | "dark";

export type FrameTokenRead = {
  designMd: DesignSystemReply;
  /** Absent when the page didn't answer `tokens-read` in time. */
  vars?: AppCssVar[];
  rootFontSize: number;
  pageKey: string;
};

export type FrameTokenState =
  | { status: "loading" }
  | ({
      status: "ready";
      frameId: string;
      appRoot: string;
      set: TokenSet;
      scheme: TokenScheme;
    } & FrameTokenRead)
  | { status: "unavailable" };

export type TokenApi = Pick<typeof designCanvasApi, "designSystem">;
type Request = typeof requestFromFrame;

const LOADING: FrameTokenState = Object.freeze({ status: "loading" });
const UNAVAILABLE: FrameTokenState = Object.freeze({ status: "unavailable" });

/** Ready sets by `frameId|appRoot|pageKey|scheme`, and frequency scans by `frameId|pageKey|scheme` (dark mode draws other colours). */
const sets = new Map<string, Extract<FrameTokenState, { status: "ready" }>>();
const scans = new Map<string, ScanGroup[]>();
const CACHE_MAX = 64;

function remember<T>(map: Map<string, T>, key: string, value: T): void {
  map.delete(key);
  map.set(key, value);
  while (map.size > CACHE_MAX) map.delete(map.keys().next().value as string);
}

/** Active hooks, each told to ask `designSystem` again when its app root's DESIGN.md changed (5b, D1). */
const designMdListeners = new Set<{ appRoot: string; refresh(): void }>();

/**
 * 5b (S238, D1): `appRoot`'s DESIGN.md changed. Drops every cached set for it,
 * an `unavailable` reply's too (the set records its own app root), and has
 * each active hook for it ask `designSystem` again and re-read.
 */
export function invalidateDesignSystemReads(appRoot: string): void {
  for (const [key, set] of sets) if (set.appRoot === appRoot) sets.delete(key);
  for (const listener of [...designMdListeners])
    if (listener.appRoot === appRoot) listener.refresh();
}

/** Forgets every cached set and scan (tests; design mode off; a chat's workspace move, through `noteConsistencyWorkspace`). */
export function clearFrameTokenCache(): void {
  sets.clear();
  scans.clear();
}
registerDesignGlobalCacheClearer(clearFrameTokenCache);

/** The DESIGN.md tokens that count: only an `ok` file's (S216). */
export function designMdTokensOf(reply: DesignSystemReply | null | undefined): DesignMdTokenWire[] {
  return reply && !("error" in reply) && reply.status === "ok" && Array.isArray(reply.tokens)
    ? reply.tokens
    : [];
}

function liveAppFrame(
  frame: DesignFrame | undefined,
): frame is DesignFrame & { kind: "app" | "component"; appRoot: string } {
  return (
    (frame?.kind === "app" || frame?.kind === "component") && typeof frame.appRoot === "string"
  );
}

/** Reads one live app frame's root variables, or null when the page didn't answer. */
export async function readPageTokens(
  frameId: string,
  request: Request = requestFromFrame,
): Promise<AppTokensReply | null> {
  const reply = await request<AppTokensReply>(
    frameId,
    { type: "tokens-read", requestId: crypto.randomUUID() },
    APP_TOKENS_TIMING.tokensMs,
  );
  return reply && reply.type === "tokens" ? reply : null;
}

/** Scans one live app frame's visible elements, or null when the page didn't answer. */
export async function scanPage(
  frameId: string,
  request: Request = requestFromFrame,
): Promise<AppScanReply | null> {
  const reply = await request<AppScanReply>(
    frameId,
    { type: "scan", requestId: crypto.randomUUID() },
    APP_TOKENS_TIMING.scanMs,
  );
  return reply && reply.type === "scanned" ? reply : null;
}

/**
 * DESIGN.md and the page's root variables for one live app frame, read at
 * once. Null when the frame has no page on the canvas, its page loaded again
 * while reading, or `signal` aborted.
 */
export async function readFrameTokens(
  chatId: string,
  frame: DesignFrame,
  options: {
    signal?: AbortSignal;
    api?: TokenApi;
    request?: Request;
    designMd?: Promise<DesignSystemReply>;
  } = {},
): Promise<FrameTokenRead | null> {
  if (!liveAppFrame(frame)) return null;
  const pageKey = frameProbe(frame.id)?.pageKey;
  if (pageKey === undefined) return null;
  const api = options.api ?? designCanvasApi;
  const designMd =
    options.designMd ??
    api
      .designSystem(chatId, frame.appRoot)
      .catch((): DesignSystemReply => ({ error: "unavailable" }));
  const [reply, tokens] = await Promise.all([designMd, readPageTokens(frame.id, options.request)]);
  if (options.signal?.aborted || frameProbe(frame.id)?.pageKey !== pageKey) return null;
  return {
    designMd: reply,
    ...(tokens ? { vars: tokens.vars } : {}),
    rootFontSize: tokens?.rootFontSize ?? 16,
    pageKey,
  };
}

/**
 * The token set for one frame while `enabled` (the live design flag), `live`
 * (in the live set with a page) and an app frame; unavailable otherwise, with
 * nothing asked. `withFrequency` adds one lazy scan per page load (S219).
 */
export function useFrameTokenSet(input: {
  chatId: string;
  frame: DesignFrame | undefined;
  enabled: boolean;
  live: boolean;
  withFrequency: boolean;
  api?: TokenApi;
  request?: Request;
}): FrameTokenState {
  const { chatId, frame, enabled, live, withFrequency, api, request } = input;
  const frameId = liveAppFrame(frame) ? frame.id : null;
  const appRoot = liveAppFrame(frame) ? frame.appRoot : null;
  const available = enabled && live && frameId !== null && appRoot !== null;
  const startScheme: TokenScheme = frame?.colorScheme === "dark" ? "dark" : "light";
  const frameRef = React.useRef(frame);
  const startSchemeRef = React.useRef(startScheme);
  React.useInsertionEffect(() => {
    frameRef.current = frame;
    startSchemeRef.current = startScheme;
  }, [frame, startScheme]);
  const schemeRef = React.useRef(startScheme);
  const [state, setState] = React.useState<FrameTokenState>(available ? LOADING : UNAVAILABLE);
  /** Set by the reading effect while it runs: asks DESIGN.md again and re-reads. */
  const refresh = React.useRef<(() => void) | null>(null);

  // The invalidation listener is bound to the mount, so it is subscribed in a layout effect (5b, D1).
  React.useLayoutEffect(() => {
    if (!available || appRoot === null) return;
    const listener = { appRoot, refresh: () => refresh.current?.() };
    designMdListeners.add(listener);
    return () => {
      designMdListeners.delete(listener);
    };
  }, [available, appRoot]);

  // A layout effect, so a frame event a child sends in the same commit (its
  // first scheme) isn't missed before the subscription exists.
  React.useLayoutEffect(() => {
    if (!available || frameId === null || appRoot === null) {
      setState(UNAVAILABLE);
      return;
    }
    let active = true;
    let generation = 0;
    let hmrTimer: ReturnType<typeof setTimeout> | null = null;
    schemeRef.current = startSchemeRef.current;
    const cachedKey = () => {
      const pageKey = frameProbe(frameId)?.pageKey;
      return pageKey === undefined ? null : `${frameId}|${appRoot}|${pageKey}|${schemeRef.current}`;
    };
    const cached = cachedKey();
    setState((cached ? sets.get(cached) : undefined) ?? LOADING);
    // Asked once per activation (S228, S233), and again when main says the file
    // changed (5b, D1); the page's reads repeat on its events.
    const askDesignMd = () =>
      Promise.resolve()
        .then(() => (api ?? designCanvasApi).designSystem(chatId, appRoot))
        .catch((): DesignSystemReply => ({ error: "unavailable" }));
    let designMd = askDesignMd();

    const read = async () => {
      const mine = (generation += 1);
      const scheme = schemeRef.current;
      const pageKey = frameProbe(frameId)?.pageKey;
      if (pageKey === undefined) return;
      const scanKey = `${frameId}|${pageKey}|${scheme}`;
      const wantsScan = withFrequency && !scans.has(scanKey);
      const [tokens, scanned] = await Promise.all([
        readFrameTokens(
          chatId,
          { ...(frameRef.current as DesignFrame), id: frameId, kind: "app", appRoot },
          { designMd, ...(request ? { request } : {}) },
        ),
        wantsScan ? scanPage(frameId, request) : Promise.resolve(null),
      ]);
      if (!active || mine !== generation || !tokens || tokens.pageKey !== pageKey) return;
      if (scanned) remember(scans, scanKey, scanned.groups);
      const groups = withFrequency ? scans.get(scanKey) : undefined;
      const set = buildTokenSet({
        designMd: designMdTokensOf(tokens.designMd),
        ...(tokens.vars ? { cssVars: tokens.vars } : {}),
        ...(groups ? { groups } : {}),
        rootFontSize: tokens.rootFontSize,
      });
      const ready = { status: "ready" as const, frameId, appRoot, set, scheme, ...tokens };
      remember(sets, `${frameId}|${appRoot}|${pageKey}|${scheme}`, ready);
      setState(ready);
    };
    void read();
    refresh.current = () => {
      designMd = askDesignMd();
      void read();
    };
    const stop = onFrameEvent(frameId, (event) => {
      if (event.type === "ready") {
        if (hmrTimer !== null) clearTimeout(hmrTimer);
        hmrTimer = null;
        void read();
      } else if (event.type === "hmr") {
        if (hmrTimer !== null) clearTimeout(hmrTimer);
        hmrTimer = setTimeout(() => {
          hmrTimer = null;
          // A hot update can change the page's values: its scan is read again.
          const pageKey = frameProbe(frameId)?.pageKey;
          if (pageKey !== undefined)
            for (const scheme of ["light", "dark"]) scans.delete(`${frameId}|${pageKey}|${scheme}`);
          void read();
        }, APP_TOKENS_TIMING.hmrDelayMs);
      } else if (event.type === "scheme") {
        schemeRef.current = event.dark ? "dark" : "light";
        const key = cachedKey();
        const hit = key ? sets.get(key) : undefined;
        if (hit) setState(hit);
        void read();
      }
    });
    return () => {
      active = false;
      refresh.current = null;
      stop();
      if (hmrTimer !== null) clearTimeout(hmrTimer);
    };
    // The scheme is followed through its event (S264), not as a dependency.
  }, [available, chatId, frameId, appRoot, withFrequency, api, request]);

  if (!available) return UNAVAILABLE;
  // A set from the frame this hook showed before is never this frame's.
  return state.status === "ready" && state.frameId !== frameId ? LOADING : state;
}

/** Why DESIGN.md gave no tokens, in DM's words, or null when it did (S221). */
export function designMdNote(reply: DesignSystemReply | null | undefined): string | null {
  if (!reply || "error" in reply) return "DESIGN.md isn't available here.";
  switch (reply.status) {
    case "ok":
      return null;
    case "missing":
      return "This app has no DESIGN.md.";
    case "too-large":
      return "DESIGN.md is too large to read.";
    case "unreadable":
      return "DESIGN.md can't be read.";
    case "invalid":
      return "DESIGN.md is outside the app's folder.";
    default:
      return "DESIGN.md couldn't be checked.";
  }
}

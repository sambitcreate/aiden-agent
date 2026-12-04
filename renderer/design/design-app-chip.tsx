// The live app status chip (design mode v2, Phase 2c, D2–D3). It sits before
// the canvas view toolbar and says, in a few words, whether the workspace's
// app runs: "Vite · :5173", "Starting…", "Crashed", "Connect". Its menu
// starts, stops, restarts, retries, disconnects and connects, shows logs, and
// opens the Choose and Connect sheets. Reads are cache-first; actions are
// instant and settle on the invoke's own answer (the instant rule, B-M1).
// 3d (S112): with no web app, its menu offers Add design app…, which raises
// main's scaffold card, or says why it can't (a refusal, or a missing Node
// with Retry).

import * as React from "react";
import {
  Button,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
  toast,
} from "../components/ui";
import { useAppCapabilities } from "../lib/app-capabilities";
import { designAppApi } from "../lib/ipc-design";
import { cn } from "../lib/ui-utils";
import {
  designAppRootClass,
  designAppRootText,
  designAppAnnouncement,
  designAppChip,
  designAppProblemMessage,
  designAppRetryable,
  mockRefusalMessage,
  toolchainProblemMessage,
  type DesignAppChip as ChipModel,
  type DesignAppProblem,
  type DesignAppScaffoldResult,
  type DesignAppsSnapshot,
  type DesignAppStatus,
  type DesignBoardStatus,
} from "../shared/design-app";
import { serverStoppedSentence } from "../shared/design-canvas/app-frame-errors";
import { addErrorChip } from "./app-error-chips";
import { DesignAppChooseSheet, DesignAppConnectSheet } from "./design-app-sheets";
import { resetDesignBoardClientForTests, useDesignBoardSnapshot } from "./design-board-client";

const ACTION_FAILED = "Aiden couldn't do that.";
const CANVAS_UNSAVED = "The canvas couldn't be saved, so the design app can't be added yet.";

/** A scaffold's answers the person already saw: their own Not now, a card with no window, or an interrupted wait. */
const QUIET_SCAFFOLD: ReadonlySet<DesignAppProblem["problem"]> = new Set([
  "consent-declined",
  "consent-unanswered",
  "consent-unavailable",
  "interrupted",
]);

const TOOLCHAIN: ReadonlySet<DesignAppProblem["problem"]> = new Set([
  "node-missing",
  "manager-missing",
]);

/** What the menu says when no design app can be added yet: the refusal's or the toolchain problem's fixed text. */
function mockMenuLine(
  snapshot: DesignAppsSnapshot,
  local: DesignAppProblem | null,
): { message: string; retry: boolean } | null {
  if (local) {
    if (local.problem === "scaffold-refused")
      return { message: mockRefusalMessage(local.why, local.folder), retry: false };
    if (TOOLCHAIN.has(local.problem))
      return { message: designAppProblemMessage(local), retry: true };
    return { message: designAppProblemMessage(local), retry: false };
  }
  const mock = snapshot.mock;
  if (!mock) return null;
  if (mock.problem) return { message: toolchainProblemMessage(mock.problem), retry: true };
  if (mock.offer === "refused")
    return { message: mockRefusalMessage(mock.why, mock.folder), retry: false };
  return null;
}
const CRASHED = "The app's dev server stopped.";

// ── The snapshot, cache-first ──

/** The last snapshot of each workspace, and each chat's workspace, for the whole window. */
const snapshots = new Map<string, DesignAppsSnapshot>();
const chatWorkspaces = new Map<string, string>();
/** Counts broadcasts; `broadcastAt` is each workspace's last one, so a read can tell whether one overtook it. */
let broadcasts = 0;
const broadcastAt = new Map<string, number>();

/** For tests: forget every cached snapshot. */
export function resetDesignAppChipForTests(): void {
  snapshots.clear();
  chatWorkspaces.clear();
  broadcastAt.clear();
  broadcasts = 0;
  resetDesignBoardClientForTests();
}

function cachedFor(chatId: string): DesignAppsSnapshot | undefined {
  const workspaceId = chatWorkspaces.get(chatId);
  return workspaceId === undefined ? undefined : snapshots.get(workspaceId);
}

/**
 * What a status read leaves in the cache. `asked` is the broadcast count when
 * the read was sent. With no broadcast for the workspace since, the read is
 * the newest state and replaces the cache whole, removals included. When one
 * arrived meanwhile, main may have answered before or after it, so the
 * broadcast keeps the workspace's apps, target and candidates, and each app
 * keeps whichever is newer by `revision` (B7): an app the read lacks was added
 * after it, and an app only the read has was removed or will come in a later
 * broadcast. Broadcasts arrive in order and replace as they are.
 */
function settledRead(read: DesignAppsSnapshot, asked: number): DesignAppsSnapshot {
  const known = snapshots.get(read.workspaceId);
  if (!known || (broadcastAt.get(read.workspaceId) ?? 0) <= asked) return read;
  const readByRoot = new Map(read.apps.map((app) => [app.appRoot, app]));
  return {
    ...known,
    apps: known.apps.map((app) => {
      const other = readByRoot.get(app.appRoot);
      return other && other.revision > app.revision ? other : app;
    }),
  };
}

/**
 * The chat's workspace snapshot: the last one known at once, then a fresh read
 * once per mount, then every broadcast for that workspace. `undefined` until
 * the first read answers with nothing cached; `null` when live apps are off.
 */
export function useDesignAppsSnapshot(
  chatId: string,
  enabled: boolean,
): DesignAppsSnapshot | null | undefined {
  const [snapshot, setSnapshot] = React.useState<DesignAppsSnapshot | null | undefined>(() =>
    enabled ? cachedFor(chatId) : null,
  );
  React.useEffect(() => {
    if (!enabled) {
      setSnapshot(null);
      return;
    }
    setSnapshot(cachedFor(chatId));
    let live = true;
    const unsubscribe = designAppApi.onStatus((next) => {
      if (!next || typeof next.workspaceId !== "string" || !Array.isArray(next.apps)) return;
      snapshots.set(next.workspaceId, next);
      broadcastAt.set(next.workspaceId, (broadcasts += 1));
      if (live && chatWorkspaces.get(chatId) === next.workspaceId) setSnapshot(next);
    });
    const asked = broadcasts;
    designAppApi.status(chatId).then(
      (answer) => {
        if (!live) return;
        const read = settledRead(answer, asked);
        chatWorkspaces.set(chatId, read.workspaceId);
        snapshots.set(read.workspaceId, read);
        setSnapshot(read);
      },
      () => {
        // A chat that can't run apps (a Bot's, no folder, or AIDEN_DESIGN_LIVE=0) shows no chip.
        if (live) setSnapshot(null);
      },
    );
    return () => {
      live = false;
      unsubscribe();
    };
  }, [chatId, enabled]);
  return snapshot;
}

// ── The optimistic layer (B-M1) ──

interface Pending {
  /** What the chip shows until the answer or a newer broadcast. */
  status: DesignAppStatus;
  /** The app's revision when the action began: only a broadcast above it replaces the pending state. */
  revision: number;
  /** The phase before the action: an answer with a problem and this phase is a refusal. */
  phase: DesignAppStatus["phase"];
}

type Action = "start" | "stop" | "restart" | "retry" | "connect" | "disconnect";

const OPTIMISTIC_PHASE: Record<Action, DesignAppStatus["phase"]> = {
  start: "starting",
  stop: "stopped",
  restart: "starting",
  retry: "starting",
  connect: "starting",
  disconnect: "stopped",
};

function stateWords(app: DesignAppStatus): string {
  switch (app.phase) {
    case "running":
      return app.source === "attached"
        ? `connected to your server${app.port !== undefined ? ` at port ${app.port}` : ""}`
        : `running${app.port !== undefined ? ` at port ${app.port}` : ""}`;
    case "starting":
      return "starting";
    case "installing":
      return "installing";
    case "consent":
      return "waiting for approval";
    case "crashed":
      return "crashed";
    case "stopped":
      return app.problem ? "not running" : "stopped";
  }
}

type RenderedChipModel = ChipModel & { board?: true; ariaLabel?: string };

function triggerLabel(chip: RenderedChipModel, mockProblem?: string): string {
  if (chip.board) return chip.ariaLabel ?? `Live app: ${chip.label}`;
  if (chip.connectOnly) {
    if (mockProblem) return `Live app: can't add a design app. ${mockProblem}`;
    return chip.label === "Connect"
      ? "Live app: connect a running server"
      : `Live app: ${chip.label}`;
  }
  if (chip.apps.length === 1)
    return `Live app: ${chip.apps[0]!.frameworkLabel}, ${stateWords(chip.apps[0]!)}`;
  return `Live app: ${chip.label}`;
}

/** One app's line in the menu and the logs drawer's header: its state, or its problem's fixed message. */
export function designAppStatusLine(app: DesignAppStatus, problem?: DesignAppProblem): string {
  const shown = problem ?? app.problem;
  // 3d (S112): a design app's failed install adds its fixed hint.
  if (shown) return designAppProblemMessage(shown, { mock: app.mock === true });
  const address = app.origin?.replace(/^http:\/\//u, "");
  switch (app.phase) {
    case "running":
      return app.source === "attached"
        ? `Connected to your server at ${address ?? `:${app.port}`}`
        : `Running at ${address ?? `:${app.port}`}`;
    case "starting":
      return app.source === "attached" ? "Connecting…" : "Starting…";
    case "installing":
      return "Installing dependencies…";
    case "consent":
      return "Waiting for your approval";
    case "crashed":
      return CRASHED;
    case "stopped":
      return app.source === "attached" ? "Not connected" : "Not running";
  }
}

/** One board's line in the Component cards menu section and logs drawer header. */
export function designBoardStatusLine(
  board: DesignBoardStatus,
  problem?: DesignAppProblem,
): string {
  const shown = problem ?? board.problem;
  if (shown) return designAppProblemMessage(shown);
  const address = board.origin?.replace(/^http:\/\//u, "");
  switch (board.phase) {
    case "running":
      return `Running at ${address ?? `:${board.port}`}`;
    case "starting":
      return "Starting…";
    case "installing":
      return "Installing component board runtime…";
    case "consent":
      return "Waiting for your approval";
    case "crashed":
      return "The component board stopped.";
    case "stopped":
      return "Not running";
  }
}

function boardFallbackChip(
  model: ChipModel,
  apps: readonly DesignAppStatus[],
  boards: readonly DesignBoardStatus[],
): RenderedChipModel {
  if (boards.length === 0) return model;
  const appActive =
    !model.connectOnly &&
    apps.some(
      (app) =>
        app.phase === "running" ||
        app.phase === "starting" ||
        app.phase === "installing" ||
        app.phase === "consent" ||
        app.phase === "crashed",
    );
  if (appActive) return model;
  const crashed = boards.find((board) => board.phase === "crashed");
  if (crashed) {
    return {
      ...model,
      board: true,
      label: "Board · Crashed",
      ariaLabel: "Live app: Components, crashed",
      tone: "problem",
    };
  }
  const stoppedProblem = boards.find(
    (board) => board.phase === "stopped" && board.problem !== undefined,
  );
  if (stoppedProblem) {
    return {
      ...model,
      board: true,
      label: "Board · Not running",
      ariaLabel: "Live app: Components, not running",
      tone: "problem",
    };
  }
  const running = boards.find((board) => board.phase === "running");
  if (running) {
    const label = running.port !== undefined ? `Board · :${running.port}` : "Board";
    return {
      ...model,
      board: true,
      label,
      ariaLabel:
        running.port !== undefined
          ? `Live app: Components, running at port ${running.port}`
          : "Live app: Components, running",
      tone: "running",
    };
  }
  const consent = boards.find((board) => board.phase === "consent");
  if (consent) {
    return {
      ...model,
      board: true,
      label: "Board · Approval",
      ariaLabel: "Live app: Components, waiting for approval",
      tone: "busy",
    };
  }
  const installing = boards.find((board) => board.phase === "installing");
  if (installing) {
    return {
      ...model,
      board: true,
      label: "Board · Installing…",
      ariaLabel: "Live app: Components, installing runtime",
      tone: "busy",
    };
  }
  const starting = boards.find((board) => board.phase === "starting");
  if (starting) {
    return {
      ...model,
      board: true,
      label: "Board · Starting…",
      ariaLabel: "Live app: Components, starting",
      tone: "busy",
    };
  }
  return model;
}

const TONE_DOT: Record<ChipModel["tone"], string> = {
  running: "bg-status-green",
  busy: "bg-tertiary",
  neutral: "bg-tertiary",
  problem: "bg-status-red",
};

export function DesignAppStatusChip({
  chatId,
  onShowLogs,
  onShowBoardLogs,
  pageId,
  flush,
}: {
  chatId: string;
  onShowLogs?: (appRoot: string) => void;
  onShowBoardLogs?: (appRoot: string) => void;
  /** 3d: the page on screen, where a new design app's `/` goes. */
  pageId?: string;
  /** 3d: saves the canvas first, so main sees the page on screen. */
  flush?: () => Promise<boolean>;
}) {
  const { designLive } = useAppCapabilities();
  const snapshot = useDesignAppsSnapshot(chatId, designLive);
  const boardSnapshot = useDesignBoardSnapshot(chatId, designLive);
  const [pending, setPending] = React.useState<ReadonlyMap<string, Pending>>(new Map());
  const [problems, setProblems] = React.useState<ReadonlyMap<string, DesignAppProblem>>(new Map());
  const [boardProblems, setBoardProblems] = React.useState<ReadonlyMap<string, DesignAppProblem>>(
    new Map(),
  );
  const [announcement, setAnnouncement] = React.useState("");
  /** 3d: a scaffold the service refused, shown in the menu; and whether one is on its way. */
  const [mockProblem, setMockProblem] = React.useState<DesignAppProblem | null>(null);
  const [scaffolding, setScaffolding] = React.useState(false);
  const [sheet, setSheet] = React.useState<
    { kind: "choose" } | { kind: "connect"; filterRoot?: string } | null
  >(null);
  const triggerRef = React.useRef<HTMLButtonElement>(null);
  const previous = React.useRef<Map<string, DesignAppStatus>>(new Map());
  /** The app or board Show logs picked: the drawer opens once the menu has closed, so its focus trap can't take focus back. */
  const logsFor = React.useRef<{ kind: "app" | "board"; appRoot: string } | null>(null);

  // A broadcast with a newer revision for an app replaces its pending state and its inline problem;
  // an app no longer in the snapshot drops its pending state.
  // 3d: what main says now replaces a scaffold problem the chip was told about. A
  // refusal the person's own Add design app… met stays on the closed chip while main
  // still says the offer is refused (main broadcasts that refusal as it answers, in
  // either order), with main's newest reason; any other snapshot clears it. Main's
  // snapshot carries a missing toolchain itself.
  React.useEffect(() => {
    setMockProblem((current) => {
      const mock = snapshot?.mock;
      if (current?.problem !== "scaffold-refused" || mock?.offer !== "refused") return null;
      if (current.why === mock.why && current.folder === mock.folder) return current;
      return {
        problem: "scaffold-refused",
        why: mock.why,
        ...(mock.folder ? { folder: mock.folder } : {}),
      };
    });
  }, [snapshot]);

  React.useEffect(() => {
    if (!snapshot) return;
    const newer = (root: string, revision: number) =>
      (snapshot.apps.find((app) => app.appRoot === root)?.revision ?? Number.POSITIVE_INFINITY) >
      revision;
    setPending((current) => {
      const kept = new Map([...current].filter(([root, entry]) => !newer(root, entry.revision)));
      return kept.size === current.size ? current : kept;
    });
    // Announce a crash or a disconnect, from what main says, never from the chip's guesses.
    const said: string[] = [];
    for (const app of snapshot.apps) {
      const before = previous.current.get(app.appRoot);
      if (before && app.revision > before.revision) {
        const line = designAppAnnouncement(before, app);
        if (line) said.push(line);
        setProblems((current) => {
          if (!current.has(app.appRoot)) return current;
          const next = new Map(current);
          next.delete(app.appRoot);
          return next;
        });
      }
      if (!before || app.revision >= before.revision) previous.current.set(app.appRoot, app);
    }
    if (said.length) setAnnouncement(said.join(" "));
  }, [snapshot]);

  if (!designLive || snapshot === null) return null;
  if (snapshot === undefined) {
    return (
      <div
        role="group"
        aria-label="Live app"
        className="glass-surface flex items-center rounded-button p-1 shadow-control"
      >
        <span
          role="status"
          aria-label="Reading the live app"
          className="flex h-7 w-24 items-center px-3"
        >
          <span className="block h-2.5 w-full animate-pulse rounded-pill bg-control" />
        </span>
      </div>
    );
  }

  const apps = snapshot.apps.map((app) => pending.get(app.appRoot)?.status ?? app);
  const boards = boardSnapshot?.boards ?? [];
  const model = designAppChip({ ...snapshot, apps });
  if (!model) return null;
  const mockLine = model.connectOnly && !scaffolding ? mockMenuLine(snapshot, mockProblem) : null;
  // A missing toolchain, or a refusal the person's own Add design app… met, shows on the closed chip too.
  const mockTrouble =
    mockLine !== null && (mockLine.retry || mockProblem !== null) ? mockLine.message : undefined;
  const baseChip: ChipModel =
    scaffolding && model.connectOnly
      ? { ...model, label: "Adding design app…", tone: "busy" }
      : mockTrouble
        ? { ...model, tone: "problem" }
        : model;
  const chip: ChipModel =
    scaffolding || mockTrouble ? baseChip : boardFallbackChip(baseChip, apps, boards);
  const canAdd =
    chip.connectOnly &&
    !scaffolding &&
    mockLine === null &&
    pageId !== undefined &&
    (snapshot.mock?.offer === "react-nonweb" || snapshot.mock?.offer === "starter");

  /** Add design app… and its Retry: save the canvas, then ask main, which raises the card in this window. */
  const scaffold = async () => {
    if (pageId === undefined || scaffolding) return;
    setMockProblem(null);
    // Emptied first, so the same words after a Retry are a change the polite region speaks.
    setAnnouncement("");
    setScaffolding(true);
    try {
      const saved = flush ? await flush().catch(() => false) : true;
      if (!saved) {
        toast.error(CANVAS_UNSAVED);
        return;
      }
      const result: DesignAppScaffoldResult = await designAppApi.scaffold(chatId, pageId);
      if (result.status !== "problem" || QUIET_SCAFFOLD.has(result.problem.problem)) return;
      const problem = result.problem;
      if (problem.problem === "scaffold-refused" || TOOLCHAIN.has(problem.problem)) {
        // In the menu and on the closed chip, and said once for a screen reader.
        setMockProblem(problem);
        setAnnouncement(
          `Can't add a design app. ${mockMenuLine(snapshot, problem)?.message ?? ""}`.trim(),
        );
      } else toast.error(designAppProblemMessage(problem));
    } catch (error) {
      toast.error(error instanceof Error && error.message ? error.message : ACTION_FAILED);
    } finally {
      setScaffolding(false);
    }
  };

  const act = async (app: DesignAppStatus, action: Action) => {
    const base = snapshot.apps.find((candidate) => candidate.appRoot === app.appRoot) ?? app;
    const root = app.appRoot;
    setProblems((current) => {
      if (!current.has(root)) return current;
      const next = new Map(current);
      next.delete(root);
      return next;
    });
    setPending((current) =>
      new Map(current).set(root, {
        status: { ...base, phase: OPTIMISTIC_PHASE[action], problem: undefined },
        revision: base.revision,
        phase: base.phase,
      }),
    );
    const settle = (next: DesignAppStatus | null) =>
      setPending((current) => {
        const entry = current.get(root);
        if (!entry) return current;
        const kept = new Map(current);
        if (next)
          kept.set(root, {
            ...entry,
            status: next,
            revision: Math.max(entry.revision, next.revision - 1),
          });
        else kept.delete(root);
        return kept;
      });
    try {
      const result =
        action === "start" || action === "connect"
          ? await designAppApi.start(chatId, root)
          : action === "stop" || action === "disconnect"
            ? await designAppApi.stop(chatId, root)
            : action === "restart"
              ? await designAppApi.restart(chatId, root)
              : await designAppApi.retry(chatId, root);
      if (result.problem && result.phase === base.phase) {
        // A refusal: nothing changed. Roll back and say why in the menu, without a toast.
        settle(null);
        const problem = result.problem;
        setProblems((current) => new Map(current).set(root, problem));
        return;
      }
      settle(result);
    } catch (error) {
      settle(null);
      toast.error(error instanceof Error && error.message ? error.message : ACTION_FAILED);
    }
  };

  const returnFocus = () => triggerRef.current;
  /** 4b (S161): a crashed app's server chip, with no frame or look; its last lines unless Aiden can't see them. */
  const fixWithAiden = (app: DesignAppStatus) => {
    const workspaceId = snapshot?.workspaceId;
    if (!workspaceId) return;
    void addErrorChip({
      chatId,
      workspaceId,
      chip: { origin: "server", appRoot: app.appRoot, message: serverStoppedSentence(app) },
      ...(app.source === "attached" ? {} : { logs: { appRoot: app.appRoot } }),
      // The same words twice still change the live region, so each press is heard.
      announce: (text) =>
        setAnnouncement((previous) => (previous === text ? `${text}\u00a0` : text)),
    });
  };
  const items = (app: DesignAppStatus) => {
    const list: Array<{ label: string; run: () => void }> = [];
    if (designLive && app.phase === "crashed")
      list.push({ label: "Fix with Aiden", run: () => fixWithAiden(app) });
    if (app.source === "attached") {
      if (app.phase === "running" || app.phase === "starting" || app.phase === "consent")
        list.push({ label: "Disconnect", run: () => void act(app, "disconnect") });
      else if (app.url !== undefined && !(app.problem?.problem === "attach-url-invalid"))
        list.push({ label: "Connect", run: () => void act(app, "connect") });
      else if (app.url === undefined)
        list.push({
          label: "Connect again",
          run: () => setSheet({ kind: "connect", filterRoot: app.appRoot }),
        });
      return list;
    }
    if (app.phase === "stopped") list.push({ label: "Start", run: () => void act(app, "start") });
    if (
      app.phase === "running" ||
      app.phase === "starting" ||
      app.phase === "installing" ||
      app.phase === "consent"
    ) {
      list.push({ label: "Stop", run: () => void act(app, "stop") });
    }
    if (app.phase === "running" || app.phase === "crashed")
      list.push({ label: "Restart", run: () => void act(app, "restart") });
    if (designAppRetryable(app)) list.push({ label: "Retry", run: () => void act(app, "retry") });
    if (onShowLogs && app.revision > 0 && app.phase !== "consent") {
      list.push({
        label: "Show logs",
        run: () => {
          logsFor.current = { kind: "app", appRoot: app.appRoot };
        },
      });
    }
    return list;
  };

  const actBoard = async (
    board: DesignBoardStatus,
    action: "start" | "stop" | "restart" | "retry",
  ) => {
    const root = board.appRoot;
    setBoardProblems((current) => {
      if (!current.has(root)) return current;
      const next = new Map(current);
      next.delete(root);
      return next;
    });
    try {
      const result =
        action === "start"
          ? await designAppApi.boardStart(chatId, root)
          : action === "stop"
            ? await designAppApi.boardStop(chatId, root)
            : action === "restart"
              ? await designAppApi.boardRestart(chatId, root)
              : await designAppApi.boardRetry(chatId, root);
      if (result.problem && result.phase === board.phase) {
        const problem = result.problem;
        setBoardProblems((current) => new Map(current).set(root, problem));
      }
    } catch (error) {
      toast.error(error instanceof Error && error.message ? error.message : ACTION_FAILED);
    }
  };

  const fixBoardWithAiden = (board: DesignBoardStatus) => {
    const workspaceId = snapshot?.workspaceId;
    if (!workspaceId) return;
    void addErrorChip({
      chatId,
      workspaceId,
      chip: {
        origin: "server",
        appRoot: board.appRoot,
        message:
          board.exitCode != null
            ? `The component board stopped (exit code ${board.exitCode}).`
            : "The component board stopped.",
      },
      announce: (text) =>
        setAnnouncement((previous) => (previous === text ? `${text}\u00a0` : text)),
    });
  };

  const boardItems = (board: DesignBoardStatus) => {
    const list: Array<{ label: string; run: () => void }> = [];
    if (designLive && board.phase === "crashed")
      list.push({ label: "Fix with Aiden", run: () => fixBoardWithAiden(board) });
    if (board.phase === "stopped")
      list.push({ label: "Start", run: () => void actBoard(board, "start") });
    if (
      board.phase === "running" ||
      board.phase === "starting" ||
      board.phase === "installing" ||
      board.phase === "consent"
    ) {
      list.push({ label: "Stop", run: () => void actBoard(board, "stop") });
    }
    if (board.phase === "running")
      list.push({ label: "Restart", run: () => void actBoard(board, "restart") });
    if (board.phase === "crashed" || (board.phase === "stopped" && board.problem !== undefined)) {
      list.push({ label: "Retry", run: () => void actBoard(board, "retry") });
    }
    if (onShowBoardLogs && board.revision > 0 && board.phase !== "consent") {
      list.push({
        label: "Show logs",
        run: () => {
          logsFor.current = { kind: "board", appRoot: board.appRoot };
        },
      });
    }
    return list;
  };

  return (
    <div
      role="group"
      aria-label="Live app"
      className="glass-surface flex items-center rounded-button p-1 shadow-control"
    >
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button
            ref={triggerRef}
            variant="bar"
            size="small"
            aria-label={triggerLabel(chip, mockTrouble)}
            data-design-app-chip=""
          >
            <span
              aria-hidden="true"
              className={cn("size-1.5 shrink-0 rounded-full", TONE_DOT[chip.tone])}
            />
            <span key={chip.label} className="design-app-chip-label max-w-[144px] truncate">
              {chip.label}
            </span>
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent
          align="end"
          className="w-72"
          onCloseAutoFocus={(event) => {
            // Show logs hands focus to the drawer's output; anything else returns it to the chip.
            const target = logsFor.current;
            logsFor.current = null;
            if (target === null) return;
            const openLogs = target.kind === "board" ? onShowBoardLogs : onShowLogs;
            if (!openLogs) return;
            event.preventDefault();
            openLogs(target.appRoot);
          }}
        >
          {chip.connectOnly
            ? null
            : chip.apps.map((app, index) => (
                <React.Fragment key={app.appRoot}>
                  {index > 0 ? <DropdownMenuSeparator /> : null}
                  <DropdownMenuLabel className="flex flex-col gap-0.5 py-1.5 font-normal">
                    <span className="text-small font-medium text-primary">
                      {app.frameworkLabel} ·{" "}
                      <span className={designAppRootClass(app.appRoot)}>
                        {designAppRootText(app.appRoot)}
                      </span>
                    </span>
                    <span className="text-small whitespace-normal break-words text-secondary">
                      {designAppStatusLine(app, problems.get(app.appRoot))}
                    </span>
                  </DropdownMenuLabel>
                  {items(app).map((item) => (
                    <DropdownMenuItem key={item.label} onSelect={item.run}>
                      {item.label}
                    </DropdownMenuItem>
                  ))}
                </React.Fragment>
              ))}
          {boards.length > 0 ? (
            <div role="group" aria-label="Component cards">
              {chip.connectOnly ? null : <DropdownMenuSeparator />}
              <DropdownMenuLabel className="py-1 text-small font-medium text-secondary">
                Component cards
              </DropdownMenuLabel>
              {boards.map((board, index) => (
                <React.Fragment key={`board:${board.appRoot}`}>
                  {index > 0 ? <DropdownMenuSeparator /> : null}
                  <DropdownMenuLabel className="flex flex-col gap-0.5 py-1 font-normal">
                    <span className="text-small font-medium text-primary">
                      {board.frameworkLabel ?? "Vite"} ·{" "}
                      <span className={designAppRootClass(board.appRoot)}>
                        {designAppRootText(board.appRoot)}
                      </span>
                    </span>
                    <span className="text-small whitespace-normal break-words text-secondary">
                      {designBoardStatusLine(board, boardProblems.get(board.appRoot))}
                    </span>
                  </DropdownMenuLabel>
                  {boardItems(board).map((item) => (
                    <DropdownMenuItem
                      key={`board:${board.appRoot}:${item.label}`}
                      onSelect={item.run}
                    >
                      {item.label}
                    </DropdownMenuItem>
                  ))}
                </React.Fragment>
              ))}
            </div>
          ) : null}
          {mockLine ? (
            <DropdownMenuLabel className="py-1.5 font-normal">
              <span className="text-small whitespace-normal break-words text-secondary">
                {mockLine.message}
              </span>
            </DropdownMenuLabel>
          ) : null}
          {mockLine?.retry && pageId !== undefined ? (
            <DropdownMenuItem onSelect={() => void scaffold()}>Retry</DropdownMenuItem>
          ) : null}
          {canAdd ? (
            <DropdownMenuItem onSelect={() => void scaffold()}>Add design app…</DropdownMenuItem>
          ) : null}
          {chip.connectOnly && !(mockLine || canAdd || boards.length > 0) ? null : (
            <DropdownMenuSeparator />
          )}
          {chip.choose ? (
            <DropdownMenuItem onSelect={() => setSheet({ kind: "choose" })}>
              Choose apps…
            </DropdownMenuItem>
          ) : null}
          <DropdownMenuItem onSelect={() => setSheet({ kind: "connect" })}>
            Connect running server…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <span role="status" aria-live="polite" className="sr-only">
        {announcement}
      </span>
      <DesignAppChooseSheet
        open={sheet?.kind === "choose"}
        onOpenChange={(open) => setSheet(open ? { kind: "choose" } : null)}
        chatId={chatId}
        snapshot={snapshot}
        onOutcome={(outcome) => {
          // As for the menu's own actions: a refusal goes on the app's menu line, a failed call is a toast.
          // A refusal for an app the menu doesn't list has no line, so it's a toast too.
          if (
            "problem" in outcome &&
            snapshot.apps.some((app) => app.appRoot === outcome.appRoot)
          ) {
            setProblems((current) => new Map(current).set(outcome.appRoot, outcome.problem));
          } else {
            toast.error(
              "problem" in outcome ? designAppProblemMessage(outcome.problem) : outcome.message,
            );
          }
        }}
        returnFocus={returnFocus}
      />
      <DesignAppConnectSheet
        open={sheet?.kind === "connect"}
        onOpenChange={(open) => setSheet((current) => (open ? current : null))}
        chatId={chatId}
        {...(sheet?.kind === "connect" && sheet.filterRoot !== undefined
          ? { filterRoot: sheet.filterRoot }
          : {})}
        returnFocus={returnFocus}
      />
    </div>
  );
}

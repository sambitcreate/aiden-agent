// Which origin a live app frame may show and design_inspect may load (design
// mode v2 Phase 3a, D2, D16; moved here in Phase 4a, S147, so both use one
// check): the chat's own workspace's running app root, on a loopback origin
// the app servers tie back to that same workspace and app root. A port whose
// holder died during a re-bind isn't running.

import type {
  DesignAppsSnapshot,
  DesignBoardSnapshot,
} from "../../../../renderer/shared/design-app.js";

export const LOOPBACK_APP_ORIGIN = /^http:\/\/(?:127\.0\.0\.1|\[::1\]):\d{1,5}$/u;

export type RunningAppServers = {
  apps: {
    snapshot(workspaceId: string): Promise<DesignAppsSnapshot>;
    /** 2b/2c's exact-address lookup; undefined while a holder is lost. */
    appForOrigin(origin: string): { workspaceId: string; appRoot: string } | undefined;
  };
  /** 6a (S408, M5): kind-strict board server lookup, distinct from app servers. */
  boards?: {
    snapshot(workspaceId: string): Promise<DesignBoardSnapshot>;
    boardForOrigin(
      origin: string,
    ): { workspaceId: string; appRoot: string; server: "board" } | undefined;
  };
};

/** The app's origin when that app root is running in the workspace and main can tie the origin back to it; null otherwise. */
export async function runningAppOrigin(
  live: RunningAppServers,
  workspaceId: string,
  appRoot: string,
): Promise<string | null> {
  const snapshot = await live.apps.snapshot(workspaceId);
  const running = snapshot.apps.find(
    (app) =>
      app.workspaceId === workspaceId &&
      app.appRoot === appRoot &&
      app.phase === "running" &&
      typeof app.origin === "string",
  );
  const origin = running?.origin;
  if (!origin || !LOOPBACK_APP_ORIGIN.test(origin)) return null;
  const owner = live.apps.appForOrigin(origin);
  return owner && owner.workspaceId === workspaceId && owner.appRoot === appRoot ? origin : null;
}

/** 6a (S408, M5): The component board's origin when that app root's board is running in the workspace and main ties the origin back to it; null otherwise. */
export async function runningBoardOrigin(
  live: Pick<RunningAppServers, "boards">,
  workspaceId: string,
  appRoot: string,
): Promise<string | null> {
  if (!live.boards) return null;
  const snapshot = await live.boards.snapshot(workspaceId);
  const running = snapshot.boards.find(
    (board) =>
      board.workspaceId === workspaceId &&
      board.appRoot === appRoot &&
      board.phase === "running" &&
      typeof board.origin === "string",
  );
  const origin = running?.origin;
  if (!origin || !LOOPBACK_APP_ORIGIN.test(origin)) return null;
  const owner = live.boards.boardForOrigin(origin);
  return owner &&
    owner.server === "board" &&
    owner.workspaceId === workspaceId &&
    owner.appRoot === appRoot
    ? origin
    : null;
}

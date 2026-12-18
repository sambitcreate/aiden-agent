import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, mock, test } from "node:test";
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { createBotTestQueryClient } from "../main/bots/test-providers";
import { WorkspaceProvider, useActiveWorkspace } from "../lib/workspace-context";
import {
  WorkspaceTerminalProvider,
  useWorkspaceTerminal,
  type TerminalContextValue,
} from "./workspace-terminal-provider";
import { toast } from "./ui";
import type { TerminalSession } from "../lib/ipc";
import type { Workspace } from "../lib/types";

afterEach(() => {
  cleanup();
  window.localStorage.clear();
});

const WORKSPACE_A: Workspace = {
  id: "ws-a",
  name: "Workspace A",
  folderPath: "/tmp/ws-a",
  permission: "full",
  createdAt: 1,
  updatedAt: 1,
};

const WORKSPACE_B: Workspace = {
  id: "ws-b",
  name: "Workspace B",
  folderPath: "/tmp/ws-b",
  permission: "full",
  createdAt: 2,
  updatedAt: 2,
};

function Harness({
  onReady,
}: {
  onReady: (api: { terminal: TerminalContextValue; selectWorkspace: (id: string) => void }) => void;
}) {
  const terminal = useWorkspaceTerminal();
  const { select } = useActiveWorkspace();
  onReady({ terminal, selectWorkspace: select });
  return null;
}

async function mountProvider(handlers: Record<string, (...args: unknown[]) => unknown>) {
  installBotTestIpc({
    "workspaces:list": () => [WORKSPACE_A, WORKSPACE_B],
    "terminal:list": () => [],
    "terminal:detach": () => undefined,
    "terminal:close": () => undefined,
    ...handlers,
  });
  let state!: { terminal: TerminalContextValue; selectWorkspace: (id: string) => void };
  let view!: ReturnType<typeof render>;
  await act(async () => {
    view = render(
      <QueryClientProvider client={createBotTestQueryClient()}>
        <WorkspaceProvider>
          <WorkspaceTerminalProvider>
            <Harness onReady={(value) => (state = value)} />
          </WorkspaceTerminalProvider>
        </WorkspaceProvider>
      </QueryClientProvider>,
    );
  });
  await waitFor(() => assert.equal(state.terminal.canOpen, true));
  return { current: () => state, unmount: () => view.unmount() };
}

test("switching workspaces detaches active sessions so fallback PTYs close and daemon PTYs release cap slots", async () => {
  const detached: string[] = [];
  let createdCount = 0;
  const { current, unmount } = await mountProvider({
    "terminal:create": (workspaceId: unknown): TerminalSession => {
      createdCount += 1;
      return {
        id: createdCount === 1 ? "term-fallback-1" : `pty-inst:${createdCount}`,
        workspaceId: String(workspaceId),
        cwd: "/tmp/ws-a",
        resolvedShell: "/bin/sh",
        preferredShellSkipped: false,
      };
    },
    "terminal:detach": (sessionId: unknown) => {
      detached.push(String(sessionId));
    },
  });

  await act(async () => {
    await current().terminal.newTerminal();
  });
  assert.equal(current().terminal.sessions.length, 1);
  assert.equal(current().terminal.sessions[0]?.id, "term-fallback-1");

  // Switching to workspace B detaches the workspace A session immediately.
  await act(async () => {
    current().selectWorkspace(WORKSPACE_B.id);
  });
  assert.deepEqual(detached, ["term-fallback-1"]);
  assert.equal(current().terminal.sessions.length, 0);

  // Creating a session in workspace B and unmounting also detaches it.
  await act(async () => {
    await current().terminal.newTerminal();
  });
  assert.equal(current().terminal.sessions[0]?.id, "pty-inst:2");
  act(() => {
    unmount();
  });
  assert.deepEqual(detached, ["term-fallback-1", "pty-inst:2"]);
});

test("reattach surfaces real attach errors (e.g. 8-session cap) while skipping benign unavailable races and detaching cancelled attaches", async () => {
  const toastError = mock.method(toast, "error", () => "toast-id");
  try {
    const detached: string[] = [];
    let resolveLateAttach:
      | ((value: {
          session: TerminalSession;
          snapshot: { buffer: string; sequence: number };
        }) => void)
      | undefined;

    const { current } = await mountProvider({
      "terminal:list": (workspaceId: unknown): TerminalSession[] => {
        if (workspaceId === WORKSPACE_A.id) {
          return [
            {
              id: "pty-inst:1",
              workspaceId: WORKSPACE_A.id,
              cwd: WORKSPACE_A.folderPath!,
              resolvedShell: "/bin/sh",
              preferredShellSkipped: false,
            },
            {
              id: "pty-inst:2",
              workspaceId: WORKSPACE_A.id,
              cwd: WORKSPACE_A.folderPath!,
              resolvedShell: "/bin/sh",
              preferredShellSkipped: false,
            },
          ];
        }
        if (workspaceId === WORKSPACE_B.id) {
          return [
            {
              id: "pty-inst:3",
              workspaceId: WORKSPACE_B.id,
              cwd: WORKSPACE_B.folderPath!,
              resolvedShell: "/bin/sh",
              preferredShellSkipped: false,
            },
          ];
        }
        return [];
      },
      "terminal:attach": (_workspaceId: unknown, sessionId: unknown) => {
        if (sessionId === "pty-inst:1") {
          return Promise.reject(new Error("Terminal session is unavailable."));
        }
        if (sessionId === "pty-inst:2") {
          return Promise.reject(new Error("A maximum of 8 terminal sessions can be open at once."));
        }
        return new Promise((resolve) => {
          resolveLateAttach = resolve;
        });
      },
      "terminal:detach": (sessionId: unknown) => {
        detached.push(String(sessionId));
      },
    });

    // Real attach error is surfaced once via toast; benign "unavailable" error is skipped.
    await waitFor(() => assert.equal(toastError.mock.callCount(), 1));
    assert.deepEqual(toastError.mock.calls[0]?.arguments, [
      "A maximum of 8 terminal sessions can be open at once.",
    ]);

    // Switch to workspace B (starts pending attach for pty-inst:3), then switch back to A before it resolves.
    await act(async () => {
      current().selectWorkspace(WORKSPACE_B.id);
    });
    await waitFor(() => assert.ok(resolveLateAttach));
    await act(async () => {
      current().selectWorkspace(WORKSPACE_A.id);
    });
    await act(async () => {
      resolveLateAttach?.({
        session: {
          id: "pty-inst:3",
          workspaceId: WORKSPACE_B.id,
          cwd: WORKSPACE_B.folderPath!,
          resolvedShell: "/bin/sh",
          preferredShellSkipped: false,
        },
        snapshot: { buffer: "", sequence: 0 },
      });
    });
    await waitFor(() => assert.ok(detached.includes("pty-inst:3")));
  } finally {
    toastError.mock.restore();
  }
});

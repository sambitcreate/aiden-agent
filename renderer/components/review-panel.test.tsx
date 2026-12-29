// Installs happy-dom for Testing Library cases; must stay the first import.
import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { createBotTestQueryClient } from "../main/bots/test-providers";
import { queryKeys } from "../lib/queries";
import { HighlightEngine } from "../lib/syntax-highlight-engine";
import {
  HighlightWorkerPool,
  setHighlightWorkerPoolForTests,
  type HighlightWorkerLike,
} from "../lib/syntax-highlight";
import type { GitFileDiff, GitReview, Workspace } from "../lib/types";
import { chunkDiffLines, ReviewPanel } from "./review-panel";
import { TurnFooter } from "./turn-footer";
import { TooltipProvider } from "./ui";

afterEach(() => {
  cleanup();
  setHighlightWorkerPoolForTests(null);
});

const WORKSPACE: Workspace = {
  id: "ws-review",
  name: "review-lab",
  folderPath: "/Users/me/review-lab",
  permission: "full",
  createdAt: 0,
  updatedAt: 0,
};

function makePatch(lineCount: number): string {
  const header = "@@ -1,0 +1," + lineCount + " @@";
  const added = Array.from({ length: lineCount }, (_, index) => `+line ${index + 1}`);
  return [header, ...added].join("\n");
}

test("chunkDiffLines splits lines into 50-line chunks and DiffViewer renders chunk wrappers", async () => {
  const numbers = Array.from({ length: 120 }, (_, index) => index);
  const chunks = chunkDiffLines(numbers, 50);
  assert.deepEqual(
    chunks.map((c) => c.length),
    [50, 50, 20],
  );

  const review: GitReview = {
    isRepo: true,
    branch: "main",
    summary: {
      fileCount: 1,
      additions: 119,
      deletions: 0,
      unavailableStats: 0,
      stagedFiles: 0,
      unstagedFiles: 1,
      conflictedFiles: 0,
    },
    commit: {
      allowed: true,
      snapshot: "snap-1",
      snapshotComplete: true,
      repositoryRoot: true,
    },
    files: [{ path: "big.ts", status: "modified", staged: false, unstaged: true, binary: false }],
  };
  const diff: GitFileDiff = {
    path: "big.ts",
    binary: false,
    truncated: false,
    patch: makePatch(119),
  };

  installBotTestIpc({
    "git:diff": () => diff,
  });

  const qc = createBotTestQueryClient();
  qc.setQueryData(queryKeys.gitReview(WORKSPACE.id), review);

  const { container } = render(
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <ReviewPanel
          workspace={WORKSPACE}
          active
          mode="changes"
          onModeChange={() => {}}
          onOpenFile={() => {}}
        />
      </TooltipProvider>
    </QueryClientProvider>,
  );

  await screen.findByText("line 1");
  const chunkElements = container.querySelectorAll<HTMLElement>("[data-diff-chunk]");
  assert.equal(chunkElements.length, 3);
  assert.ok(chunkElements[0]?.classList.contains("diff-viewer-chunk"));
  assert.equal(chunkElements[0]?.querySelectorAll("[data-diff-line-kind]").length, 50);
  assert.equal(chunkElements[2]?.querySelectorAll("[data-diff-line-kind]").length, 20);
});

test("ReviewPanel caches file diffs in React Query across file switches and inactive tab toggles", async () => {
  let diffCalls = 0;
  const review: GitReview = {
    isRepo: true,
    branch: "main",
    summary: {
      fileCount: 2,
      additions: 2,
      deletions: 0,
      unavailableStats: 0,
      stagedFiles: 0,
      unstagedFiles: 2,
      conflictedFiles: 0,
    },
    commit: {
      allowed: true,
      snapshot: "snap-cache",
      snapshotComplete: true,
      repositoryRoot: true,
    },
    files: [
      { path: "a.ts", status: "modified", staged: false, unstaged: true, binary: false },
      { path: "b.ts", status: "modified", staged: false, unstaged: true, binary: false },
    ],
  };

  installBotTestIpc({
    "git:diff": (_workspaceId, args) => {
      diffCalls += 1;
      const path = (args as { path: string }).path;
      return {
        path,
        binary: false,
        truncated: false,
        patch: `@@ -1 +1 @@\n+${path} content`,
      } satisfies GitFileDiff;
    },
  });

  const qc = createBotTestQueryClient();
  qc.setQueryData(queryKeys.gitReview(WORKSPACE.id), review);

  const panelFor = (active: boolean) => (
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <ReviewPanel
          workspace={WORKSPACE}
          active={active}
          mode="changes"
          onModeChange={() => {}}
          onOpenFile={() => {}}
        />
      </TooltipProvider>
    </QueryClientProvider>
  );

  const view = render(panelFor(true));
  await screen.findByText("a.ts content");
  assert.equal(diffCalls, 1);

  fireEvent.click(screen.getByRole("button", { name: /^b\.ts,/u }));
  await screen.findByText("b.ts content");
  assert.equal(diffCalls, 2);

  // Switching back to a.ts hits the React Query cache without another IPC call.
  fireEvent.click(screen.getByRole("button", { name: /^a\.ts,/u }));
  await screen.findByText("a.ts content");
  await waitFor(() => assert.equal(diffCalls, 2));

  // Deactivating and re-activating ReviewPanel also reuses cached diffs.
  view.rerender(panelFor(false));
  view.rerender(panelFor(true));
  await screen.findByText("a.ts content");
  assert.equal(diffCalls, 2);
});

test("ReviewPanel supports single-line click, shift-click range selection, and delivers review comment to composer", async () => {
  const { reviewCommentDelivery } = await import("../lib/review-comment-context");
  const received: Array<{
    filePath: string;
    rangeLabel: string;
    comment: string;
    excerpt: string;
  }> = [];
  const unregister = reviewCommentDelivery.register({
    workspaceId: WORKSPACE.id,
    chatId: "chat-1",
    available: () => true,
    receive: (payload) => {
      received.push(payload);
      return true;
    },
  });

  try {
    const review: GitReview = {
      isRepo: true,
      branch: "main",
      summary: {
        fileCount: 1,
        additions: 3,
        deletions: 1,
        unavailableStats: 0,
        stagedFiles: 0,
        unstagedFiles: 1,
        conflictedFiles: 0,
      },
      commit: {
        allowed: true,
        snapshot: "snap-inline",
        snapshotComplete: true,
        repositoryRoot: true,
      },
      files: [
        {
          path: "renderer/components/review-panel.tsx",
          status: "modified",
          staged: false,
          unstaged: true,
          binary: false,
        },
      ],
    };
    const diff: GitFileDiff = {
      path: "renderer/components/review-panel.tsx",
      binary: false,
      truncated: false,
      patch: [
        "@@ -10,3 +10,5 @@",
        " const start = 1;",
        "-const oldVal = 2;",
        "+const newVal = 3;",
        "+const extra = 4;",
        " const end = 5;",
      ].join("\n"),
    };

    installBotTestIpc({ "git:diff": () => diff });
    const qc = createBotTestQueryClient();
    qc.setQueryData(queryKeys.gitReview(WORKSPACE.id), review);

    const { container } = render(
      <QueryClientProvider client={qc}>
        <TooltipProvider>
          <ReviewPanel
            workspace={WORKSPACE}
            active
            mode="changes"
            onModeChange={() => {}}
            onOpenFile={() => {}}
          />
        </TooltipProvider>
      </QueryClientProvider>,
    );

    await screen.findByText("const newVal = 3;");
    const line10Btn = screen.getByRole("button", { name: "Select diff line 10" });
    const line12Btn = screen.getByRole("button", { name: "Select diff line 12" });

    fireEvent.click(line10Btn);
    assert.ok(screen.getByText("L10"));
    assert.ok(container.querySelector("[data-review-comment-inline-popover]"));

    fireEvent.click(line12Btn, { shiftKey: true });
    assert.ok(screen.getByText("L10-L12"));

    const input = screen.getByRole("textbox", { name: "Review comment for L10-L12" });
    fireEvent.change(input, { target: { value: "Handle truncated diffs" } });
    fireEvent.click(screen.getByRole("button", { name: "Add to chat" }));

    assert.equal(received.length, 1);
    assert.equal(received[0]?.filePath, "renderer/components/review-panel.tsx");
    assert.equal(received[0]?.rangeLabel, "L10-L12");
    assert.equal(received[0]?.comment, "Handle truncated diffs");
    assert.ok(received[0]?.excerpt.includes("+const newVal = 3;"));
    assert.ok(received[0]?.excerpt.includes("+const extra = 4;"));
    assert.equal(container.querySelector("[data-review-comment-inline-popover]"), null);
    assert.ok(container.querySelector("[data-diff-line-commented='true']"));
  } finally {
    unregister();
  }
});

test("ReviewPanel disables line selection for binary diffs", async () => {
  const review: GitReview = {
    isRepo: true,
    branch: "main",
    summary: {
      fileCount: 1,
      additions: 0,
      deletions: 0,
      unavailableStats: 0,
      stagedFiles: 0,
      unstagedFiles: 1,
      conflictedFiles: 0,
    },
    commit: {
      allowed: true,
      snapshot: "snap-bin",
      snapshotComplete: true,
      repositoryRoot: true,
    },
    files: [{ path: "logo.png", status: "modified", staged: false, unstaged: true, binary: true }],
  };
  installBotTestIpc({
    "git:diff": () => ({ path: "logo.png", binary: true, truncated: false, patch: "" }),
  });

  const qc = createBotTestQueryClient();
  qc.setQueryData(queryKeys.gitReview(WORKSPACE.id), review);

  const { container } = render(
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <ReviewPanel
          workspace={WORKSPACE}
          active
          mode="changes"
          onModeChange={() => {}}
          onOpenFile={() => {}}
        />
      </TooltipProvider>
    </QueryClientProvider>,
  );

  await screen.findByText("Binary change");
  assert.equal(container.querySelector("[data-diff-gutter-new]"), null);
});

test("DiffViewer asynchronously highlights diff chunks while preserving markers and screen-reader labels", async () => {
  const engine = new HighlightEngine();
  setHighlightWorkerPoolForTests(
    new HighlightWorkerPool({
      hardwareConcurrency: 4,
      workerFactory: () => {
        const worker: HighlightWorkerLike = {
          onmessage: null,
          onerror: null,
          postMessage(request) {
            void engine.handleRequest(request).then((response) => {
              worker.onmessage?.({ data: response });
            });
          },
          terminate() {},
        };
        return worker;
      },
    }),
  );

  const review: GitReview = {
    isRepo: true,
    branch: "main",
    summary: {
      fileCount: 1,
      additions: 1,
      deletions: 1,
      unavailableStats: 0,
      stagedFiles: 0,
      unstagedFiles: 1,
      conflictedFiles: 0,
    },
    commit: {
      allowed: true,
      snapshot: "snap-hl",
      snapshotComplete: true,
      repositoryRoot: true,
    },
    files: [
      { path: "src/app.ts", status: "modified", staged: false, unstaged: true, binary: false },
    ],
  };
  const diff: GitFileDiff = {
    path: "src/app.ts",
    binary: false,
    truncated: false,
    patch: [
      "@@ -1,2 +1,2 @@",
      "-const oldVal = 1;",
      "+const newVal = 42;",
      " export default newVal;",
    ].join("\n"),
  };

  installBotTestIpc({
    "git:diff": () => diff,
  });

  const qc = createBotTestQueryClient();
  qc.setQueryData(queryKeys.gitReview(WORKSPACE.id), review);

  const { container } = render(
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <ReviewPanel
          workspace={WORKSPACE}
          active
          mode="changes"
          onModeChange={() => {}}
          onOpenFile={() => {}}
        />
      </TooltipProvider>
    </QueryClientProvider>,
  );

  await waitFor(() => {
    const keywords = [...container.querySelectorAll(".hljs-keyword")].map((el) => el.textContent);
    assert.ok(keywords.includes("const"));
    assert.ok(keywords.includes("export"));
  });

  // Preserve markers and screen-reader labels on addition/deletion lines.
  const addedRow = container.querySelector('[data-diff-line-kind="addition"]');
  const deletedRow = container.querySelector('[data-diff-line-kind="deletion"]');
  assert.ok(addedRow?.textContent?.includes("Added line: "));
  assert.ok(addedRow?.querySelector(".diff-line-marker")?.textContent === "+");
  assert.ok(deletedRow?.textContent?.includes("Deleted line: "));
  assert.ok(deletedRow?.querySelector(".diff-line-marker")?.textContent === "−");
});

test("ReviewPanel turn mode renders turn-scoped file changes and shows blocked rollback notice", async () => {
  installBotTestIpc({
    "git:turnCheckpoints": () => ({
      isRepo: true,
      chatId: "chat-turn",
      checkpoints: [
        {
          messageId: "msg-1",
          createdAt: 1_700_000_000_000,
          checkpoint: {
            version: 1,
            turnId: "turn-1",
            preRef: "refs/aiden/checkpoints/chat-turn/turn-1/pre",
            postRef: "refs/aiden/checkpoints/chat-turn/turn-1/post",
            preCommit: "a".repeat(40),
            postCommit: "b".repeat(40),
            fileCount: 1,
            additions: 2,
            deletions: 1,
            hasChanges: true,
            capturedAt: 1_700_000_000_000,
          },
        },
      ],
    }),
    "git:turnDiff": () => ({
      chatId: "chat-turn",
      turnId: "turn-1",
      preRef: "refs/aiden/checkpoints/chat-turn/turn-1/pre",
      postRef: "refs/aiden/checkpoints/chat-turn/turn-1/post",
      files: [
        {
          path: "src/module.ts",
          status: "modified",
          staged: false,
          unstaged: true,
          additions: 2,
          deletions: 1,
        },
      ],
      summary: {
        fileCount: 1,
        additions: 2,
        deletions: 1,
        unavailableStats: 0,
        stagedFiles: 0,
        unstagedFiles: 1,
        conflictedFiles: 0,
      },
      patch: "@@ -1,1 +1,2 @@\n-old line\n+new line 1\n+new line 2",
      binary: false,
      truncated: false,
      headChanged: false,
      excludedImportFileCount: 0,
    }),
    "git:rollbackTurn": () => ({
      ok: false,
      chatId: "chat-turn",
      turnId: "turn-1",
      blocked: {
        allowed: false,
        reason: "shared_active_chat",
        message: "Rollback is blocked because another active chat shares this worktree checkout.",
        alternatives: ["view_diff", "copy_reverse_patch"],
      },
    }),
  });

  const qc = createBotTestQueryClient();
  render(
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <ReviewPanel
          workspace={WORKSPACE}
          chatId="chat-turn"
          active
          mode="turn"
          selectedTurnId="turn-1"
          onModeChange={() => {}}
          onOpenFile={() => {}}
        />
      </TooltipProvider>
    </QueryClientProvider>,
  );

  await screen.findByText("new line 1");
  fireEvent.click(screen.getByRole("button", { name: /Rollback turn/u }));
  fireEvent.click(screen.getByRole("button", { name: /Confirm rollback/u }));
  await screen.findByText(/another active chat shares this worktree checkout/u);
});

test("TurnFooter opens turn diff in one click and surfaces blocked rollback alternatives", async () => {
  const opened: string[] = [];
  let copied = false;
  render(
    <TurnFooter
      items={[{ kind: "duration", text: "1.2s", description: "1.2 seconds" }]}
      checkpoint={{
        version: 1,
        turnId: "turn-42",
        preRef: "refs/aiden/checkpoints/chat-1/turn-42/pre",
        postRef: "refs/aiden/checkpoints/chat-1/turn-42/post",
        preCommit: "a".repeat(40),
        postCommit: "b".repeat(40),
        fileCount: 2,
        additions: 5,
        deletions: 1,
        hasChanges: true,
        capturedAt: 1_700_000_000_000,
      }}
      onOpenTurnDiff={(turnId) => opened.push(turnId)}
      onRollbackTurn={async () => ({
        ok: false,
        chatId: "chat-1",
        turnId: "turn-42",
        blocked: {
          allowed: false,
          reason: "not_managed_worktree",
          message: "Rollback is only allowed in an isolated managed worktree.",
          alternatives: ["view_diff", "copy_reverse_patch"],
        },
      })}
      onCopyReversePatch={async () => {
        copied = true;
        return true;
      }}
    />,
  );

  fireEvent.click(await screen.findByRole("button", { name: /2 files/u }));
  assert.deepEqual(opened, ["turn-42"]);

  fireEvent.click(screen.getByRole("button", { name: /^Rollback$/u }));
  fireEvent.click(screen.getByRole("button", { name: /^Confirm$/u }));
  await screen.findByText(/isolated managed worktree/u);

  fireEvent.click(screen.getByRole("button", { name: /Copy reverse patch/u }));
  await waitFor(() => assert.equal(copied, true));
});

test("reviewRequest focuses the requested file and filters to the reply until Show all is clicked", async () => {
  const review: GitReview = {
    isRepo: true,
    branch: "main",
    summary: {
      fileCount: 2,
      additions: 2,
      deletions: 0,
      unavailableStats: 0,
      stagedFiles: 0,
      unstagedFiles: 2,
      conflictedFiles: 0,
    },
    commit: {
      allowed: true,
      snapshot: "snap-reply",
      snapshotComplete: true,
      repositoryRoot: true,
    },
    files: [
      { path: "a.ts", status: "modified", staged: false, unstaged: true, binary: false },
      { path: "b.ts", status: "modified", staged: false, unstaged: true, binary: false },
    ],
  };

  installBotTestIpc({
    "git:diff": (_workspaceId, args) => {
      const path = (args as { path: string }).path;
      return {
        path,
        binary: false,
        truncated: false,
        patch: `@@ -1 +1 @@\n+${path} diff`,
      } satisfies GitFileDiff;
    },
  });

  const qc = createBotTestQueryClient();
  qc.setQueryData(queryKeys.gitReview(WORKSPACE.id), review);

  render(
    <QueryClientProvider client={qc}>
      <TooltipProvider>
        <ReviewPanel
          workspace={WORKSPACE}
          active
          mode="changes"
          reviewRequest={{ id: 1, focusPath: "b.ts", highlightPaths: ["a.ts", "b.ts"] }}
          onModeChange={() => {}}
          onOpenFile={() => {}}
        />
      </TooltipProvider>
    </QueryClientProvider>,
  );

  // Focusing a non-first file in the highlighted set must not be clobbered to files[0].
  await screen.findByText("b.ts diff");
  assert.ok(screen.getByText("From this reply (2)"));
  assert.ok(screen.getByRole("button", { name: /^a\.ts,/u }));

  fireEvent.click(screen.getByRole("button", { name: "Show all" }));
  assert.equal(screen.queryByText("From this reply (2)"), null);
});

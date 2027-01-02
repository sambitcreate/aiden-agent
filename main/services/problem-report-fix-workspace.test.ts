import assert from "node:assert/strict";
import test from "node:test";
import { ASSISTANT_WORKSPACE_ID } from "../../renderer/shared/assistant.js";
import type { LocalRepositoryResult } from "./github/github-local-repository.js";
import {
  AIDEN_AGENT_CLONE_URL,
  buildFixWorkspaceDraftPrompt,
  findLocalAidenWorkspace,
  openProblemReportFixWorkspace,
  type FixWorkspaceCandidate,
  type ProblemReportFixWorkspaceDeps,
} from "./problem-report-fix-workspace.js";
import {
  findLocalAidenWorkspaceMain,
  openProblemReportFixWorkspaceMain,
} from "./problem-report-fix-workspace-main.js";
import type { Workspace } from "./types.js";

function aidenRepoResult(): LocalRepositoryResult {
  return {
    ok: true,
    repository: {
      host: "github.com",
      owner: "sambitcreate",
      name: "aiden-agent",
      branch: "main",
    },
  };
}

function otherRepoResult(owner = "acme", name = "widget"): LocalRepositoryResult {
  return {
    ok: true,
    repository: {
      host: "github.com",
      owner,
      name,
      branch: "main",
    },
  };
}

function workspaceRecord(overrides: Partial<Workspace> = {}): Workspace {
  return {
    id: "ws-aiden",
    name: "aiden-agent",
    folderPath: "/tmp/projects/aiden-agent",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
    ...overrides,
  };
}

function createHarness(overrides: Partial<ProblemReportFixWorkspaceDeps> = {}) {
  const tickets = new Map<string, { workspaceId: string; text: string; attachments: unknown[] }>();
  const navigatedPaths: string[] = [];
  let workspaceChangeBroadcasts = 0;
  let ticketSeq = 0;

  const deps: ProblemReportFixWorkspaceDeps = {
    listWorkspaces: async () => [],
    resolveRepository: async () => ({
      ok: false,
      availability: "not-repo",
      message: "Not a git repository.",
    }),
    previewClone: async (url) => ({
      ok: true,
      url,
      repoName: "aiden-agent",
      destination: "/tmp/projects/aiden-agent",
    }),
    openFolder: async () => ({
      ok: false,
      code: "missing",
      reason: "Folder does not exist.",
    }),
    cloneRepository: async () => ({
      ok: true,
      workspace: workspaceRecord({ id: "ws-cloned", folderPath: "/tmp/projects/aiden-agent" }),
      destination: "/tmp/projects/aiden-agent",
    }),
    notifyWorkspacesChanged: () => {
      workspaceChangeBroadcasts += 1;
    },
    putDraftTicket: (input) => {
      const id = `ticket-${++ticketSeq}`;
      tickets.set(id, input);
      return id;
    },
    claimDraftTicket: (id) => {
      const existing = tickets.get(id) ?? null;
      tickets.delete(id);
      return existing;
    },
    requestAppPath: async (targetPath) => {
      navigatedPaths.push(targetPath);
      return true;
    },
    newCloneId: () => "fix-clone-1",
    ...overrides,
  };

  return {
    deps,
    tickets,
    navigatedPaths,
    get workspaceChangeBroadcasts() {
      return workspaceChangeBroadcasts;
    },
  };
}

test("findLocalAidenWorkspace ignores noWorkspace/assistant, tolerates errors, and prefers primary checkout over managed worktree", async () => {
  const workspaces: FixWorkspaceCandidate[] = [
    { id: ASSISTANT_WORKSPACE_ID, name: "Assistant", folderPath: "/tmp/assistant" },
    { id: "ws-scratch", name: "No workspace", folderPath: "/tmp/scratch", noWorkspace: true },
    { id: "ws-other", name: "Other", folderPath: "/tmp/other" },
    {
      id: "ws-wt",
      name: "aiden-agent-wt",
      folderPath: "/tmp/aiden-wt",
      managedWorktree: { branch: "feat/x" },
    },
    { id: "ws-broken", name: "Broken", folderPath: "/tmp/broken" },
    { id: "ws-main", name: "aiden-agent", folderPath: "/tmp/aiden-main" },
  ];

  const inspected: string[] = [];
  const found = await findLocalAidenWorkspace({
    listWorkspaces: async () => workspaces,
    resolveRepository: async (folderPath) => {
      inspected.push(folderPath);
      if (folderPath === "/tmp/broken") throw new Error("EACCES");
      if (folderPath === "/tmp/aiden-main" || folderPath === "/tmp/aiden-wt") {
        return aidenRepoResult();
      }
      return otherRepoResult();
    },
  });

  assert.deepEqual(found, {
    id: "ws-main",
    name: "aiden-agent",
    folderPath: "/tmp/aiden-main",
    isManagedWorktree: false,
  });
  assert.deepEqual(inspected, ["/tmp/other", "/tmp/broken", "/tmp/aiden-main"]);
});

test("buildFixWorkspaceDraftPrompt validates issue URL, strips bidi/control characters, and bounds content", () => {
  const prompt = buildFixWorkspaceDraftPrompt({
    title: "Broken tool\u202e\u0007 in desktop chat",
    summary: "Calling aiden_open fails\u0000 when settings are closed.",
    redactedBody: "Steps:\n1. Open chat\n2. Run tool",
    issueUrl: "https://github.com/sambitcreate/aiden-agent/issues/42",
  });

  assert.match(
    prompt,
    /Help investigate and fix Aiden Agent issue https:\/\/github\.com\/sambitcreate\/aiden-agent\/issues\/42: Broken tool in desktop chat/u,
  );
  assert.equal(prompt.includes("\u0000"), false);
  assert.equal(prompt.includes("\u0007"), false);
  assert.equal(prompt.includes("\u202e"), false);
  assert.match(prompt, /Calling aiden_open fails when settings are closed\./u);
  assert.match(prompt, /Redacted report details:/u);

  const untrustedUrlPrompt = buildFixWorkspaceDraftPrompt({
    title: "Untrusted URL test",
    summary: "Summary text",
    issueUrl: "https://evil.example/sambitcreate/aiden-agent/issues/99",
  });
  assert.doesNotMatch(untrustedUrlPrompt, /evil\.example/u);
  assert.match(
    untrustedUrlPrompt,
    /Help investigate and fix this Aiden Agent problem: Untrusted URL test/u,
  );
});

test("openProblemReportFixWorkspace reuses existing sambitcreate/aiden-agent workspace and seeds draft handoff without cloning", async () => {
  let cloned = false;
  const h = createHarness({
    listWorkspaces: async () => [
      { id: "ws-existing", name: "Aiden Local", folderPath: "/tmp/aiden-local" },
    ],
    resolveRepository: async (folderPath) =>
      folderPath === "/tmp/aiden-local" ? aidenRepoResult() : otherRepoResult(),
    cloneRepository: async () => {
      cloned = true;
      throw new Error("should not clone");
    },
  });

  const result = await openProblemReportFixWorkspace(h.deps, {
    title: "Tool fails",
    summary: "Details here",
    issueUrl: "https://github.com/sambitcreate/aiden-agent/issues/77",
  });

  assert.equal(cloned, false);
  assert.equal(result.source, "existing");
  assert.equal(result.workspaceId, "ws-existing");
  assert.equal(result.navigated, true);
  assert.equal(h.workspaceChangeBroadcasts, 0);
  assert.deepEqual(h.navigatedPaths, ["/quick-chat-handoff/draft/ticket-1"]);
  const ticket = h.tickets.get("ticket-1");
  assert.ok(ticket);
  assert.equal(ticket.workspaceId, "ws-existing");
  assert.match(ticket.text, /issues\/77/u);
  assert.deepEqual(ticket.attachments, []);
});

test("openProblemReportFixWorkspace registers an already-cloned local repo at default destination without re-cloning", async () => {
  let cloned = false;
  const h = createHarness({
    listWorkspaces: async () => [],
    resolveRepository: async (folderPath) =>
      folderPath === "/tmp/projects/aiden-agent" ? aidenRepoResult() : otherRepoResult(),
    openFolder: async (folderPath) => ({
      ok: true,
      workspace: workspaceRecord({ id: "ws-reg", name: "aiden-agent", folderPath }),
      created: false,
      existing: false,
    }),
    cloneRepository: async () => {
      cloned = true;
      throw new Error("should not clone when default destination already has aiden-agent");
    },
  });

  const result = await openProblemReportFixWorkspace(h.deps, {
    title: "Bundled resource missing",
    summary: "Resource failed to load",
  });

  assert.equal(cloned, false);
  assert.equal(result.source, "registered");
  assert.equal(result.workspaceId, "ws-reg");
  assert.equal(h.workspaceChangeBroadcasts, 1);
  assert.deepEqual(h.navigatedPaths, ["/quick-chat-handoff/draft/ticket-1"]);
});

test("openProblemReportFixWorkspace clones fixed repo URL when absent and cleans up ticket if navigation fails", async () => {
  const cloneCalls: Array<{ url: string; cloneId: string }> = [];
  const h = createHarness({
    listWorkspaces: async () => [],
    cloneRepository: async (input, options) => {
      cloneCalls.push({ url: input.url, cloneId: options.cloneId });
      return {
        ok: true,
        workspace: workspaceRecord({ id: "ws-cloned", name: "aiden-agent" }),
        destination: "/tmp/projects/aiden-agent",
      };
    },
    requestAppPath: async () => false,
  });

  const result = await openProblemReportFixWorkspace(h.deps, {
    title: "Crash on launch",
    summary: "Renderer crashed",
  });

  assert.deepEqual(cloneCalls, [{ url: AIDEN_AGENT_CLONE_URL, cloneId: "fix-clone-1" }]);
  assert.equal(result.source, "cloned");
  assert.equal(result.workspaceId, "ws-cloned");
  assert.equal(result.navigated, false);
  assert.equal(h.workspaceChangeBroadcasts, 1);
  // Unclaimed draft ticket is cleaned up when navigation returns false.
  assert.equal(h.tickets.size, 0);
});

test("openProblemReportFixWorkspace respects allowClone: false and never clones implicitly", async () => {
  let cloned = false;
  const h = createHarness({
    listWorkspaces: async () => [],
    cloneRepository: async () => {
      cloned = true;
      throw new Error("should not run");
    },
  });

  await assert.rejects(
    openProblemReportFixWorkspace(h.deps, {
      title: "Bug",
      summary: "Summary",
      allowClone: false,
    }),
    /No local sambitcreate\/aiden-agent workspace is registered yet/u,
  );
  assert.equal(cloned, false);
});

test("main binding helpers delegate cleanly through injectable overrides", async () => {
  const h = createHarness({
    listWorkspaces: async () => [
      { id: "ws-main-binding", name: "aiden-agent", folderPath: "/tmp/aiden-main-binding" },
    ],
    resolveRepository: async (folderPath) =>
      folderPath === "/tmp/aiden-main-binding" ? aidenRepoResult() : otherRepoResult(),
  });

  const found = await findLocalAidenWorkspaceMain(undefined, {
    listWorkspaces: h.deps.listWorkspaces,
    resolveRepository: h.deps.resolveRepository,
  });
  assert.equal(found?.id, "ws-main-binding");

  const opened = await openProblemReportFixWorkspaceMain(
    {
      title: "IPC timeout",
      summary: "Handler timed out",
      issueUrl: "https://github.com/sambitcreate/aiden-agent/issues/105",
    },
    h.deps,
  );
  assert.equal(opened.workspaceId, "ws-main-binding");
  assert.equal(opened.source, "existing");
  assert.equal(opened.navigated, true);
  assert.equal(h.navigatedPaths.length, 1);
});

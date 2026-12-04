import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import {
  BackgroundJobs,
  defaultProcessGroupMembers,
  newBackgroundJobId,
} from "./follow-through/background-jobs.js";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { captureAnalyticsEvents } from "./analytics/test-support.js";
import { compileAum } from "../../renderer/shared/aiden-ui/compile.js";
import { AIDEN_UI_CATALOG_VERSION } from "../../renderer/shared/aiden-ui/types.js";
import { DesignGrantRegistry } from "./design-canvas/grants.js";
import { createDesignWorkspaceCleanup } from "./design-canvas/cleanup.js";
import { createDesignCanvasLoader } from "./design-canvas/lazy-main.js";
import { DesignCanvasStore } from "./design-canvas/store.js";
import { DesignCanvasViews } from "./design-canvas/views.js";
import { emptyDesignCanvas } from "../../renderer/shared/design-canvas/schema.js";
import { createScratchWorkspaceDirectory } from "./scratch-workspace.js";
import { WorkspaceArtifactStore } from "./workspace-artifacts/store.js";
import { ApprovalRuleBook, memoryApprovalRuleStore } from "./approval-rules/store.js";
import type { Workspace } from "./types.js";
import {
  createWorkspaceApplicationService,
  type WorkspaceApplicationDependencies,
} from "./workspace-application-service.js";
import {
  AppControlsService,
  appControlRevision,
  type StoredAppOperation,
} from "./app-controls-core.js";
import { createAidenAppTools } from "./aiden-app-tools.js";
import { cancelWorkspaceGenerationsAndSettle } from "./workspace-mutation-gate.js";
import { WorkspaceMutationGate } from "./workspace-mutation-gate.js";
import { WorkspaceOperationRegistry } from "./workspace-operation-registry.js";

function workspace(overrides: Partial<Workspace> = {}): Workspace {
  return {
    id: "workspace-1",
    name: "Workspace",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
    ...overrides,
  };
}

function fixture(options: { existing?: Workspace | null; saveError?: Error } = {}) {
  const events: string[] = [];
  const saved: Workspace[] = [];
  let existing = options.existing === undefined ? workspace() : options.existing;
  const deps = {
    configStore: {
      listWorkspaces: async () => (existing ? [existing] : []),
      getWorkspace: async () => existing,
      saveWorkspace: async (
        value: Workspace,
        guard?: (current: Workspace | undefined) => void | Promise<void>,
      ) => {
        await guard?.(existing ?? undefined);
        events.push("save");
        if (options.saveError) throw options.saveError;
        existing = value;
        saved.push(value);
        return value;
      },
      removeWorkspace: async () => {
        events.push("remove-record");
        existing = null;
      },
    },
    llmClient: {
      cancelWorkspaceAndSettle: async () => {
        events.push("cancel-generations");
      },
    },
    scheduleService: {
      cancelWorkspace: async () => {
        events.push("cancel-schedules");
      },
      resumeWorkspace: async () => {
        events.push("resume-schedules");
      },
    },
    terminalService: {
      closeForWorkspace: () => {
        events.push("close-terminal");
      },
    },
    browserService: {
      closeForWorkspace: () => {
        events.push("close-browser");
      },
    },
    workspaceMutationGate: new WorkspaceMutationGate(),
    workspaceOperationRegistry: new WorkspaceOperationRegistry(),
    createScratchWorkspaceDirectory: async () => ({
      name: "Scratch",
      folderPath: "/tmp/aiden-scratch-test",
    }),
    realpath: async (value: string) => value,
    stat: async () => ({ isDirectory: () => true }),
    removeEmptyDirectory: async () => {
      events.push("remove-empty-directory");
    },
    createId: () => "workspace-new",
    now: () => 123,
    logError: () => undefined,
  } as unknown as WorkspaceApplicationDependencies;
  return {
    service: createWorkspaceApplicationService(deps),
    deps,
    events,
    saved,
  };
}

test("shared workspace creation preserves defaults and rejects path authority", async () => {
  const application = fixture({ existing: null });
  const created = await application.service.create({ name: "  Project  ", permission: "invalid" });
  assert.deepEqual(created, {
    id: "workspace-new",
    name: "Project",
    permission: "ask",
    createdAt: 123,
    updatedAt: 123,
  });
  assert.throws(
    () => application.service.create({ folderPath: "/private/escape" }),
    /folder picker/u,
  );
});

test("shared workspace permission updates preserve cancellation and schedule restoration gates", async () => {
  const application = fixture({ existing: workspace({ permission: "full" }) });
  const updated = await application.service.update("workspace-1", {
    name: " Renamed ",
    permission: "none",
    memoryEnabled: false,
  });
  assert.equal(updated.name, "Renamed");
  assert.equal(updated.permission, "none");
  assert.equal(updated.memoryEnabled, false);
  assert.deepEqual(application.events, [
    "close-terminal",
    "close-browser",
    "cancel-generations",
    "cancel-schedules",
    "save",
  ]);

  // The mutation lease must have released after the first update.
  await application.service.update("workspace-1", { name: "Again" });
  assert.equal(application.saved[application.saved.length - 1]?.name, "Again");
});

test(
  "revoking access stops a server still being adopted when its generation is cancelled",
  {
    skip: process.platform === "win32",
  },
  async (t) => {
    const application = fixture();
    const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-revoke-"));
    let finishHandoff!: () => void;
    const generationSettling = new Promise<void>((resolve) => {
      finishHandoff = resolve;
    });
    const jobs = new BackgroundJobs({
      logDir: dir,
      adoptSettleMs: 0,
      listeningPorts: null,
      processGroupMembers: async (group) => {
        await generationSettling;
        return defaultProcessGroupMembers(group);
      },
    });
    const id = newBackgroundJobId();
    const server = spawn(process.execPath, ["-e", "setTimeout(() => {}, 30000)"], {
      detached: true,
      stdio: "ignore",
      env: { ...process.env, AIDEN_BACKGROUND_JOB: id },
    });
    t.after(async () => {
      server.kill("SIGKILL");
      await jobs.shutdown();
      await fs.rm(dir, { recursive: true, force: true });
    });
    const adoption = jobs.adopt({
      id,
      chatId: "chat",
      workspaceId: "workspace-1",
      cwd: dir,
      command: "server &",
      processGroup: server.pid!,
    });
    application.deps.llmClient.cancelWorkspaceAndSettle = async () => {
      finishHandoff();
      assert.ok(await adoption);
    };
    application.deps.followThrough = {
      closeForWorkspace: (workspaceId) => jobs.stopWorkspace(workspaceId, "access-changed"),
    };
    const saved = await application.service.update("workspace-1", { permission: "none" });
    assert.equal(saved.permission, "none");
    assert.equal(jobs.get("chat", id)?.endReason, "access-changed");
    assert.throws(() => process.kill(server.pid!, 0), { code: "ESRCH" });
  },
);

test("switching skills and connectors off for a workspace applies from the next message", async () => {
  const application = fixture();
  const updated = await application.service.update("workspace-1", {
    disabledSkills: ["Review", " review ", 42, ""],
    disabledMcpServerIds: ["notion", "notion"],
  });
  assert.deepEqual(updated.disabledSkills, ["review"]);
  assert.deepEqual(updated.disabledMcpServerIds, ["notion"]);
  // A running reply keeps its tools: nothing is cancelled or paused.
  assert.deepEqual(application.events, ["save"]);

  const renamed = await application.service.update("workspace-1", { name: "Renamed" });
  assert.deepEqual(renamed.disabledSkills, ["review"], "an unrelated edit keeps the off-lists");

  const cleared = await application.service.update("workspace-1", {
    disabledSkills: [],
    disabledMcpServerIds: "not a list",
  });
  assert.equal("disabledSkills" in cleared, false);
  assert.equal("disabledMcpServerIds" in cleared, false);
});

test("shared workspace mutations assert the current revision inside their mutation lease", async () => {
  const application = fixture();
  await assert.rejects(
    application.service.update(
      "workspace-1",
      { name: "Must not save" },
      {
        assertCurrent: () => {
          throw new Error("revision changed");
        },
      },
    ),
    /revision changed/u,
  );
  assert.deepEqual(application.events, []);

  await assert.rejects(
    application.service.remove("workspace-1", {
      assertCurrent: () => {
        throw new Error("revision changed");
      },
    }),
    /revision changed/u,
  );
  assert.deepEqual(application.events, []);
});

test("shared workspace removal never unregisters a managed worktree", async () => {
  const application = fixture({
    existing: workspace({
      folderPath: "/repo/worktree",
      managedWorktree: {
        repositoryPath: "/repo",
        worktreePath: "/repo/worktree",
        branch: "feature",
        createdFromHead: "abc123",
      },
    }),
  });
  await assert.rejects(application.service.remove("workspace-1"), /Delete worktree/u);
  assert.deepEqual(application.events, ["close-terminal", "close-browser"]);

  // The mutation lease releases even when removal is refused.
  await assert.rejects(application.service.remove("workspace-1"), /Delete worktree/u);
});

test("shared workspace removal cancels and restores schedules only after passing the managed-worktree guard", async () => {
  const application = fixture({ existing: workspace({ permission: "ask" }) });
  const tracked: string[] = [];
  const service = createWorkspaceApplicationService({
    ...application.deps,
    trackDesignOperation: async (work) => {
      tracked.push("enter");
      try {
        return await work();
      } finally {
        tracked.push("exit");
      }
    },
    configStore: {
      ...application.deps.configStore,
      removeWorkspace: async () => {
        application.events.push("remove-record-fail");
        throw new Error("disk error");
      },
    },
  });

  await assert.rejects(service.remove("workspace-1"), /disk error/u);
  assert.deepEqual(application.events, [
    "close-terminal",
    "close-browser",
    "cancel-generations",
    "cancel-schedules",
    "remove-record-fail",
    "resume-schedules",
  ]);
  assert.deepEqual(tracked, ["enter", "exit"]);
});

test("shared workspace removal registers tracking synchronously before its first await", async () => {
  const application = fixture({ existing: workspace({ permission: "ask" }) });
  let loadCalls = 0;
  const loader = createDesignCanvasLoader({
    loadModule: async () => {
      loadCalls += 1;
      return { designCanvasViews: new DesignCanvasViews() };
    },
  });
  const service = createWorkspaceApplicationService({
    ...application.deps,
    trackDesignOperation: (work) => loader.track(work),
  });

  // Call remove without awaiting and check beginShutdown in the same synchronous turn.
  const removePromise = service.remove("workspace-1");
  assert.equal(
    loader.beginShutdown(),
    true,
    "workspace remove must start tracking synchronously on admission",
  );
  await removePromise;
  assert.equal(await loader.flushForShutdown({ drainBudgetMs: 1_000 }), false);
  assert.equal(loadCalls, 0);
});

test("scratch creation marks the workspace as scratch, and folder or named workspaces are not", async () => {
  const application = fixture({ existing: null });
  const scratch = await application.service.createScratch();
  assert.equal(scratch.scratch, true);
  assert.equal(application.saved[0]?.scratch, true, "the mark is persisted");
  assert.equal((await application.service.create({ name: "Named" })).scratch, undefined);
});

test("shared scratch creation removes an empty directory when persistence fails", async () => {
  const application = fixture({
    existing: null,
    saveError: new Error("persistence failed"),
  });
  await assert.rejects(application.service.createScratch(), /persistence failed/u);
  assert.deepEqual(application.events, ["save", "remove-empty-directory"]);
});

test("shared folder creation serializes duplicate registration and accepts a reviewed display name", async () => {
  const application = fixture({ existing: null });
  const [first, second] = await Promise.allSettled([
    application.service.createFromFolder("/approved/project", "Remote Project"),
    application.service.createFromFolder("/approved/project", "Duplicate"),
  ]);
  assert.equal(first.status, "fulfilled");
  assert.equal(first.status === "fulfilled" ? first.value.name : "", "Remote Project");
  assert.equal(second.status, "rejected");
  assert.match(second.status === "rejected" ? String(second.reason) : "", /already registered/u);
  assert.equal(application.saved.length, 1);
});

test("shared folder creation revalidates selected identity before persistence", async () => {
  const application = fixture({ existing: null });
  await assert.rejects(
    application.service.createFromFolder("/approved/project", "Project", {
      assertCurrent: ({ canonicalPath }) => {
        assert.equal(canonicalPath, "/approved/project");
        throw new Error("selected folder changed");
      },
    }),
    /selected folder changed/u,
  );
  assert.equal(application.saved.length, 0);
});

test("workspace authority revoked during cancellation is checked inside persistence and never saves", async () => {
  const application = fixture();
  let current = true;
  application.deps.llmClient.cancelWorkspaceAndSettle = async () => {
    application.events.push("cancel-generations");
    current = false;
  };
  await assert.rejects(
    application.service.update(
      "workspace-1",
      { memoryEnabled: false },
      {
        assertCurrent: () => {
          if (!current) throw new Error("revoked");
        },
        beforeSave: () => {
          if (!current) throw new Error("revoked");
        },
      },
    ),
    /revoked/,
  );
  assert.equal(application.saved.length, 0);
  assert.equal(application.events.includes("save"), false);
});

test("agent workspace Memory redirects before intent while the caller is awaiting its tool", async () => {
  const application = fixture();
  let finishCaller!: () => void;
  const completion = new Promise<void>((resolve) => {
    finishCaller = resolve;
  });
  const active = new Map([["caller", { workspaceId: "workspace-1", completion }]]);
  application.deps.llmClient.cancelWorkspaceAndSettle = async () =>
    cancelWorkspaceGenerationsAndSettle({
      workspaceId: "workspace-1",
      initializations: () => new Map(),
      active: () => active,
      cancel: () => {},
      abortChildren: () => {},
      hasChildren: () => false,
      timeoutMs: 10,
      timeoutMessage: "caller cannot settle while awaiting its tool",
    });
  let ledger: StoredAppOperation[] = [];
  const state = { settings: {}, workspace: workspace() };
  const service = new AppControlsService({
    read: async () => state,
    loadOperations: async () => ledger,
    saveOperations: async (value) => {
      ledger = value;
    },
    onChanged() {},
    commit: async (operation) => {
      await application.service.update("workspace-1", { memoryEnabled: operation.value });
    },
  });
  const panels: unknown[] = [];
  const tool = createAidenAppTools({
    service,
    context: {
      actor: "agent",
      workspaceId: "workspace-1",
      target: "This desktop",
      humanGesture: false,
      isCurrent: () => true,
    },
    present: (panel) => {
      panels.push(panel);
    },
  }).find((tool) => tool.name === "aiden_set_preference")!;
  const result = await tool.execute(
    "call",
    {
      control: "memory.workspace",
      value: false,
      expectedRevision: appControlRevision(state, "memory.workspace"),
      operationId: "active_caller",
    },
    undefined,
    undefined,
  );
  finishCaller();
  assert.match(JSON.stringify(result.content), /foreground_required/u);
  assert.equal(panels.length, 1);
  assert.equal(ledger.length, 0);
  assert.deepEqual(application.events, []);
  assert.equal(application.saved.length, 0);
});

test("removing a workspace drops its artifacts, and a failure there does not undo the removal", async (t) => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-workspace-artifacts-"));
  t.after(() => fs.rm(dir, { recursive: true, force: true }));
  const store = new WorkspaceArtifactStore({ root: () => dir });
  const compiled = compileAum('<Visual title="PRs"><Text>Open</Text></Visual>');
  await store.create("workspace-1", {
    title: "PRs",
    visual: {
      version: 1,
      kind: "ui",
      id: "x",
      title: "PRs",
      catalogVersion: AIDEN_UI_CATALOG_VERSION,
      tree: compiled.tree!,
      fallbackText: "",
    },
    sources: [],
    actions: [],
    refresh: { onOpen: true },
  });
  const application = fixture();
  (application.deps as { workspaceArtifacts?: unknown }).workspaceArtifacts = store;
  await application.service.remove("workspace-1");
  assert.deepEqual(await store.list("workspace-1"), []);
  assert.ok(application.events.includes("remove-record"));

  const failing = fixture();
  (failing.deps as { workspaceArtifacts?: unknown }).workspaceArtifacts = {
    removeWorkspace: async () => {
      throw new Error("disk full");
    },
  };
  await failing.service.remove("workspace-1");
  assert.ok(failing.events.includes("remove-record"));
});

test("removing a workspace forgets its own approval rules, and a failure there does not undo the removal", async () => {
  const book = new ApprovalRuleBook(memoryApprovalRuleStore());
  await book.add({
    target: { kind: "tool", tool: "web_fetch" },
    decision: "block",
    owner: { kind: "workspace", workspaceId: "workspace-1" },
  });
  await book.add({
    target: { kind: "tool", tool: "web_fetch" },
    decision: "block",
    owner: { kind: "workspace", workspaceId: "workspace-2" },
  });
  const application = fixture();
  (application.deps as { approvalRules?: unknown }).approvalRules = {
    forgetWorkspace: async (workspaceId: string) =>
      void (await book.forgetOwner({ kind: "workspace", workspaceId })),
  };
  await application.service.remove("workspace-1");
  assert.deepEqual(
    (await book.list()).map((rule) => rule.owner),
    [{ kind: "workspace", workspaceId: "workspace-2" }],
  );

  const failing = fixture();
  (failing.deps as { approvalRules?: unknown }).approvalRules = {
    forgetWorkspace: async () => {
      throw new Error("unreadable");
    },
  };
  await failing.service.remove("workspace-1");
  assert.ok(failing.events.includes("remove-record"));
});

test("removing a workspace ends the design grants on its folder and no others", async () => {
  const designGrants = new DesignGrantRegistry();
  const inside = designGrants.issue("chat-1", "/work/site");
  const elsewhere = designGrants.issue("chat-2", "/work/other");
  const application = fixture({ existing: workspace({ folderPath: "/work/site" }) });
  (application.deps as { designGrants?: unknown }).designGrants = designGrants;
  await application.service.remove("workspace-1");
  assert.equal(designGrants.resolve(inside), null);
  assert.notEqual(designGrants.resolve(elsewhere), null);
});

test("removing a workspace forgets its design apps, and a failure there still deletes the canvas", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-workspace-remove-apps-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const canvases = path.join(root, "canvases");
  const store = new DesignCanvasStore({ root: () => canvases });
  const views = new DesignCanvasViews({ root: () => path.join(root, "views") });
  await store.save("workspace-1", emptyDesignCanvas(), 0);
  const forgotten: string[] = [];
  const application = fixture();
  (application.deps as { designCanvas?: unknown }).designCanvas = createDesignWorkspaceCleanup({
    store,
    views,
    apps: { forgetWorkspace: async (workspaceId) => void forgotten.push(workspaceId) },
  });
  await application.service.remove("workspace-1");
  assert.deepEqual(forgotten, ["workspace-1"]);

  await store.save("workspace-1", emptyDesignCanvas(), 0);
  const failing = fixture();
  (failing.deps as { designCanvas?: unknown }).designCanvas = createDesignWorkspaceCleanup({
    store,
    views,
    apps: {
      forgetWorkspace: async () => {
        throw new Error("stop failed");
      },
    },
  });
  await failing.service.remove("workspace-1");
  assert.ok(failing.events.includes("remove-record"));
  assert.deepEqual(
    (await fs.readdir(canvases)).filter((name) => name.startsWith("workspace")),
    [],
  );
});

test("removing a workspace deletes its design canvas, the copies set aside as corrupt, and its chats' views", async (t) => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-workspace-remove-canvas-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const canvases = path.join(root, "canvases");
  const store = new DesignCanvasStore({ root: () => canvases });
  const views = new DesignCanvasViews({ root: () => path.join(root, "views") });
  await store.save("workspace-1", emptyDesignCanvas(), 0);
  await store.save("workspace-2", emptyDesignCanvas(), 0);
  await fs.writeFile(path.join(canvases, "workspace-1.json.corrupt-1"), "{");
  await views.report(
    "chat-1",
    "workspace-1",
    { pageId: "page-1", viewport: { x: 0, y: 0, zoom: 1 } },
    0,
  );
  await views.flush();
  const application = fixture();
  (application.deps as { designCanvas?: unknown }).designCanvas = createDesignWorkspaceCleanup({
    store,
    views,
  });
  await application.service.remove("workspace-1");
  assert.deepEqual(
    (await fs.readdir(canvases)).filter((name) => name.startsWith("workspace")),
    ["workspace-2.json"],
  );
  assert.deepEqual(await fs.readdir(path.join(root, "views")), []);
  assert.equal(await views.get("chat-1", "workspace-1"), undefined);

  // A cleanup that fails is logged; the workspace is still removed.
  const failing = fixture();
  (failing.deps as { designCanvas?: unknown }).designCanvas = {
    removeWorkspace: async () => {
      throw new Error("disk failed");
    },
  };
  await failing.service.remove("workspace-1");
  assert.ok(failing.events.includes("remove-record"));
});

async function noWorkspaceFixture(
  t: { after(fn: () => Promise<void>): void },
  initial: Workspace[],
) {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-no-workspace-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const registry = new Map(initial.map((entry) => [entry.id, entry]));
  const chatOwners = new Set<string>();
  /** Chat ids per workspace, for the paired-device checks. */
  const chatsIn = new Map<string, string[]>();
  const trashed: string[] = [];
  let nextId = 0;
  const deps = {
    configStore: {
      listWorkspaces: async () => [...registry.values()],
      getWorkspace: async (id: string) => registry.get(id),
      saveWorkspace: async (
        value: Workspace,
        guard?: (current: Workspace | undefined) => void | Promise<void>,
      ) => {
        await guard?.(registry.get(value.id));
        registry.set(value.id, value);
        return value;
      },
      removeWorkspace: async (id: string) => {
        registry.delete(id);
      },
    },
    llmClient: { cancelWorkspaceAndSettle: async () => undefined },
    scheduleService: {
      cancelWorkspace: async () => undefined,
      resumeWorkspace: async () => undefined,
    },
    terminalService: { closeForWorkspace: () => undefined },
    workspaceMutationGate: new WorkspaceMutationGate(),
    workspaceOperationRegistry: new WorkspaceOperationRegistry(),
    createScratchWorkspaceDirectory: async () => {
      throw new Error("not used");
    },
    realpath: async (value: string) => value,
    stat: (value: string) => fs.stat(value),
    removeEmptyDirectory: (value: string) => fs.rmdir(value),
    noWorkspace: {
      createDirectory: () => createScratchWorkspaceDirectory(path.join(root, "chat-folders")),
      workspaceIdsWithChats: async () => new Set(chatOwners),
      chatIdsIn: async (workspaceId: string) => chatsIn.get(workspaceId) ?? [],
      trash: async (folderPath: string) => {
        trashed.push(folderPath);
        await fs.rm(folderPath, { recursive: true });
      },
    },
    createId: () => `hidden-${++nextId}`,
    now: () => 500,
    logError: () => undefined,
  } as unknown as WorkspaceApplicationDependencies;
  return {
    service: createWorkspaceApplicationService(deps),
    registry,
    chatOwners,
    chatsIn,
    trashed,
    root,
  };
}

const exists = (target: string) =>
  fs.stat(target).then(
    () => true,
    () => false,
  );

test("each No workspace chat gets its own hidden folder in Aiden's app data", async (t) => {
  const app = await noWorkspaceFixture(t, []);
  const first = await app.service.createNoWorkspace();
  const second = await app.service.createNoWorkspace();
  assert.equal(first.noWorkspace, true);
  assert.equal(first.name, "No workspace");
  assert.notEqual(first.folderPath, second.folderPath);
  for (const created of [first, second]) {
    assert.equal(path.dirname(created.folderPath!), path.join(app.root, "chat-folders"));
    assert.equal((await fs.stat(created.folderPath!)).isDirectory(), true);
  }
  assert.equal(app.registry.size, 2);
});

test("startup gives the folderless default workspace a hidden folder and keeps its chats", async (t) => {
  const app = await noWorkspaceFixture(t, [
    workspace({ id: "default", name: "Workspace", permission: "full" }),
    workspace({ id: "project", folderPath: "/code/project" }),
  ]);
  app.chatOwners.add("default");
  await app.service.prepareNoWorkspaceChats();
  const home = app.registry.get("default")!;
  assert.equal(home.noWorkspace, true);
  assert.equal(home.permission, "full", "the user's access level is kept");
  assert.equal(await exists(home.folderPath!), true);
  assert.equal(app.registry.get("project")?.noWorkspace, undefined);

  // A second start leaves it alone.
  await app.service.prepareNoWorkspaceChats();
  assert.equal(app.registry.get("default")?.folderPath, home.folderPath);
});

test("startup releases hidden folders whose draft was never sent, but never the default home", async (t) => {
  const app = await noWorkspaceFixture(t, [
    workspace({
      id: "default",
      name: "No workspace",
      folderPath: "/data/chat-folders/home",
      noWorkspace: true,
    }),
  ]);
  const abandoned = await app.service.createNoWorkspace();
  const used = await app.service.createNoWorkspace();
  app.chatOwners.add(used.id);
  await app.service.prepareNoWorkspaceChats();
  assert.equal(app.registry.has(abandoned.id), false);
  assert.equal(await exists(abandoned.folderPath!), false);
  assert.deepEqual(app.trashed, [], "an empty folder is simply removed");
  assert.equal(app.registry.has(used.id), true);
  assert.equal(app.registry.has("default"), true);
});

test("deleting the last chat of a No workspace folder moves the folder's files to the Trash", async (t) => {
  const app = await noWorkspaceFixture(t, [
    workspace({ id: "project", folderPath: "/code/project" }),
  ]);
  const hidden = await app.service.createNoWorkspace();
  app.chatOwners.add(hidden.id);
  await fs.writeFile(path.join(hidden.folderPath!, "notes.md"), "kept until deleted");

  await app.service.releaseNoWorkspaceAfterChat(hidden.id);
  assert.equal(app.registry.has(hidden.id), true, "a folder still used by a chat stays");

  app.chatOwners.delete(hidden.id);
  await app.service.releaseNoWorkspaceAfterChat(hidden.id);
  assert.equal(app.registry.has(hidden.id), false);
  assert.deepEqual(app.trashed, [hidden.folderPath]);

  await app.service.releaseNoWorkspaceAfterChat("project");
  assert.equal(app.registry.has("project"), true, "a real workspace is never released with a chat");
});

test("a paired device's chat in a No workspace folder that holds another chat gets a folder of its own", async (t) => {
  const app = await noWorkspaceFixture(t, [
    workspace({
      id: "default",
      name: "No workspace",
      folderPath: "/data/chat-folders/home",
      noWorkspace: true,
    }),
    workspace({ id: "project", folderPath: "/code/project" }),
  ]);
  const first = await app.service.reserveNoWorkspaceChat("default");
  assert.equal(first.workspaceId, "default", "an unused hidden folder is used");
  first.release();
  assert.equal(app.registry.size, 2);

  app.chatsIn.set("default", ["older"]);
  const fresh = (await app.service.reserveNoWorkspaceChat("default")).workspaceId;
  assert.notEqual(fresh, "default");
  assert.equal(app.registry.get(fresh)?.noWorkspace, true);

  app.chatsIn.set("project", ["a", "b"]);
  assert.equal(
    (await app.service.reserveNoWorkspaceChat("project")).workspaceId,
    "project",
    "a real workspace is shared",
  );

  // A phone still aims at a hidden home that was released with its last chat.
  const replacement = (await app.service.reserveNoWorkspaceChat("released-home")).workspaceId;
  assert.notEqual(replacement, "released-home");
  assert.equal(
    app.registry.get(replacement)?.noWorkspace,
    true,
    "a gone home gets a fresh hidden folder",
  );
  assert.equal(app.registry.has("released-home"), false);
});

test("a hidden folder made for a chat moving to No workspace is not handed to a phone's new chat before the move lands", async (t) => {
  const app = await noWorkspaceFixture(t, []);
  const held = await app.service.reserveNewNoWorkspace();
  assert.equal(held.workspace.noWorkspace, true);
  // Empty, so a phone lists it; its new chat still gets a folder of its own.
  const phone = await app.service.reserveNoWorkspaceChat(held.workspace.id);
  assert.notEqual(phone.workspaceId, held.workspace.id);
  phone.release();
  held.release();
  // A move that never landed leaves it free again (and releasable).
  const later = await app.service.reserveNoWorkspaceChat(held.workspace.id);
  assert.equal(later.workspaceId, held.workspace.id);
  later.release();
});

test("private workspace assignment excludes concurrent drafts and forks until commit settles", async (t) => {
  const app = await noWorkspaceFixture(t, [
    workspace({
      id: "home",
      folderPath: "/data/chat-folders/home",
      noWorkspace: true,
      permission: "none",
    }),
  ]);
  const [first, second] = await Promise.all([
    app.service.reserveNoWorkspaceChat("home"),
    app.service.reserveNoWorkspaceChat("home"),
  ]);
  assert.equal(first.workspaceId, "home");
  assert.notEqual(second.workspaceId, first.workspaceId);
  assert.equal(
    app.registry.get(first.workspaceId)?.permission,
    "none",
    "chosen draft access stays on its unused home",
  );
  // A newly published private target is not free while its owning copy prepares.
  const third = await app.service.reserveNoWorkspaceChat(second.workspaceId);
  assert.notEqual(third.workspaceId, second.workspaceId);
  first.release();
  second.release();
  third.release();
  const retried = await app.service.reserveNoWorkspaceChat("home");
  assert.equal(retried.workspaceId, "home", "a failed uncommitted claim becomes reusable");
  retried.release();
});

test("each way of adding a workspace counts once, and a failed save counts nothing", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const application = fixture({ existing: null });
  await application.service.create({ name: "Named" });
  await application.service.createFromFolder("/approved/picked");
  await application.service.createFromFolder("/approved/typed", undefined, { fromPath: true });
  await application.service.createScratch();
  assert.deepEqual(sent, [
    { event: "workspace_added", props: { kind: "folder" } },
    { event: "workspace_added", props: { kind: "folder" } },
    { event: "workspace_added", props: { kind: "path" } },
    { event: "workspace_added", props: { kind: "scratch" } },
  ]);

  sent.length = 0;
  const failing = fixture({ existing: null, saveError: new Error("persistence failed") });
  await assert.rejects(failing.service.createScratch(), /persistence failed/u);
  await assert.rejects(failing.service.create({ name: "Named" }), /persistence failed/u);
  await assert.rejects(
    failing.service.createFromFolder("/approved/project"),
    /persistence failed/u,
  );
  assert.deepEqual(sent, []);
});

test("a workspace's own approval mode and Mac grants change without stopping its chats, and count by mode only", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const application = fixture();
  const customized = await application.service.update("workspace-1", { approvalMode: "never" });
  assert.equal(customized.approvalMode, "never");
  assert.equal(customized.permission, "ask");
  // The gate reads the mode per call, so a running reply is not cancelled.
  assert.deepEqual(application.events, ["save"]);

  // Saving the same mode again counts nothing; going back to the global mode does.
  await application.service.update("workspace-1", { approvalMode: "never", name: "Same" });
  const following = await application.service.update("workspace-1", { approvalMode: null });
  assert.equal("approvalMode" in following, false);
  assert.deepEqual(sent, [
    { event: "approval_mode_changed", props: { mode: "never", scope: "workspace" } },
    { event: "approval_mode_changed", props: { mode: "global", scope: "workspace" } },
  ]);

  await assert.rejects(
    application.service.update("workspace-1", { approvalMode: "full" }),
    /approval mode/u,
  );
  await assert.rejects(
    application.service.update("workspace-1", { revokeMacGrant: "everything" }),
    /Mac permission/u,
  );
});

test("changing a Full workspace keeps its shell and file grants and stores Ask for an older release", async () => {
  const application = fixture({ existing: workspace({ permission: "full" }) });
  const updated = await application.service.update("workspace-1", { revokeMacGrant: "files" });
  assert.equal(updated.permission, "ask", "an older release reads Ask, never wider");
  assert.equal(updated.approvalMode, "never", "this release keeps the reach it had");
  assert.deepEqual(updated.macGrants, { shell: true });
  // The stored access changed, so running chats stop as for any access change.
  assert.ok(application.events.includes("cancel-generations"));

  const cleared = await application.service.update("workspace-1", { revokeMacGrant: "shell" });
  assert.equal("macGrants" in cleared, false);

  // An older client choosing Full gets the legacy reading back, with no own mode left over.
  const full = await application.service.update("workspace-1", { permission: "full" });
  assert.equal(full.permission, "full");
  assert.equal("approvalMode" in full, false);
});

test("Allow in this workspace saves the grant through the application, without stopping the chat that asked", async () => {
  let changed = 0;
  const application = fixture();
  (application.deps as { onChanged?: () => void }).onChanged = () => {
    changed += 1;
  };
  const service = createWorkspaceApplicationService(application.deps);
  const saved = await service.grantMac("workspace-1", "shell");
  assert.deepEqual(saved?.macGrants, { shell: true });
  assert.equal(changed, 1, "the sidebar and Workspace settings refresh");
  assert.deepEqual(
    application.events,
    ["save"],
    "nothing is cancelled: the card's own call is about to run",
  );
  assert.equal(
    await service.grantMac("missing", "shell").then(
      () => "ok",
      () => "threw",
    ),
    "ok",
  );
});

test("a grant and a settings change that cross never lose the grant", async () => {
  let current = workspace();
  let racing: (() => void) | undefined;
  const application = fixture();
  const store = application.deps.configStore as unknown as {
    getWorkspace: (id: string) => Promise<Workspace | undefined>;
    saveWorkspace: (
      value: Workspace,
      guard?: (current: Workspace | undefined) => void | Promise<void>,
    ) => Promise<Workspace>;
  };
  store.getWorkspace = async () => {
    const read = current;
    // Another save lands between this read and the write that follows it.
    const race = racing;
    racing = undefined;
    race?.();
    return read;
  };
  store.saveWorkspace = async (value, guard) => {
    await guard?.(current);
    current = { ...value, updatedAt: current.updatedAt + 1 };
    return current;
  };
  const service = createWorkspaceApplicationService(application.deps);

  racing = () => {
    current = { ...current, name: "Renamed elsewhere", updatedAt: current.updatedAt + 1 };
  };
  await service.grantMac("workspace-1", "files");
  assert.equal(current.name, "Renamed elsewhere");
  assert.deepEqual(current.macGrants, { files: true });

  // A settings update that read the workspace before a grant landed does not drop the grant.
  racing = undefined;
  let updateRead = false;
  store.getWorkspace = async () => {
    const read = current;
    if (!updateRead) {
      updateRead = true;
      current = {
        ...current,
        macGrants: { files: true, shell: true },
        updatedAt: current.updatedAt + 1,
      };
    }
    return read;
  };
  await assert.rejects(service.update("workspace-1", { name: "Mine" }), /changed/u);
  assert.deepEqual(current.macGrants, { files: true, shell: true });
});

test("a workspace whose folder went missing can point at another folder and keeps its id and settings", async () => {
  const application = fixture({
    existing: workspace({ folderPath: "/Users/me/old", permission: "full", memoryEnabled: false }),
  });
  const refreshed: Array<{ id: string; folderPath?: string; previous: string }> = [];
  const revokedRoots: string[] = [];
  const forgottenApps: Array<{ workspaceId: string; folderPath?: string }> = [];
  const removedCanvases: string[] = [];
  const forgottenToolApprovals: string[] = [];
  Object.assign(application.deps, {
    folderMissing: async (current: Workspace) => current.folderPath === "/Users/me/old",
    realpath: async (value: string) => value.replace("/link/", "/Users/me/"),
    designGrants: { revokeRoot: (root: string) => revokedRoots.push(root) },
    designCanvas: {
      removeWorkspace: async (workspaceId: string) => void removedCanvases.push(workspaceId),
      forgetWorkspaceApps: async (workspaceId: string, folderPath?: string) =>
        void forgottenApps.push({ workspaceId, folderPath }),
    },
    toolApprovalRules: {
      forgetWorkspace: async (workspaceId: string) => {
        forgottenToolApprovals.push(workspaceId);
      },
    },
    afterFolderChanged: async (saved: Workspace, previous: string) => {
      refreshed.push({ id: saved.id, folderPath: saved.folderPath, previous });
    },
    beginFolderMemoryMove: async (workspaceId: string, previous: string, next: string) => {
      application.events.push(`memory-intent ${workspaceId} ${previous} -> ${next}`);
      return {
        finish: async (savedRecord: boolean) => {
          application.events.push(`memory-finish saved=${savedRecord}`);
        },
      };
    },
  });

  const saved = await application.service.changeMissingFolder("workspace-1", "/link/new");

  // The canonical folder is saved; access and memory choices stay as they were.
  assert.equal(saved.id, "workspace-1");
  assert.equal(saved.folderPath, "/Users/me/new");
  assert.equal(saved.permission, "full");
  assert.equal(saved.memoryEnabled, false);
  // Everything still aimed at the old folder stops before the record changes.
  // The memory keyed by the folder is promised to the new one before the save
  // and moved once it lands.
  assert.deepEqual(application.events, [
    "close-terminal",
    "close-browser",
    "cancel-generations",
    "memory-intent workspace-1 /Users/me/old -> /Users/me/new",
    "save",
    "memory-finish saved=true",
  ]);
  assert.deepEqual(revokedRoots, ["/Users/me/old"]);
  assert.deepEqual(forgottenApps, [{ workspaceId: "workspace-1", folderPath: "/Users/me/old" }]);
  assert.deepEqual(removedCanvases, []);
  assert.deepEqual(forgottenToolApprovals, ["workspace-1"]);
  assert.deepEqual(refreshed, [
    { id: "workspace-1", folderPath: "/Users/me/new", previous: "/Users/me/old" },
  ]);

  // Now present, so a second change is refused.
  await assert.rejects(
    () => application.service.changeMissingFolder("workspace-1", "/Users/me/other"),
    /still there/u,
  );
});

test("changing a missing folder clears remembered workspace tool approval rules while preserving peers and Bot rules", async () => {
  const { emptyToolApprovalRulesDocument, ToolApprovalRuleBook, toolApprovalRuleTarget } =
    await import("./tool-approval-rules.js");
  let doc = emptyToolApprovalRulesDocument();
  const book = new ToolApprovalRuleBook(
    {
      load: async () => structuredClone(doc),
      update: async (mutation) => {
        const draft = structuredClone(doc);
        const result = await mutation(draft);
        doc = draft;
        return result;
      },
    },
    () => new Date("2026-12-01T00:00:00.000Z"),
    undefined,
    { knownBot: async () => true },
  );
  const oldIdentity = {
    lexical: "/Users/me/old",
    canonical: "/Users/me/old",
    device: "1",
    inode: "10",
    birthtime: "100",
  };
  const otherIdentity = {
    lexical: "/Users/me/other",
    canonical: "/Users/me/other",
    device: "1",
    inode: "20",
    birthtime: "200",
  };
  const ws1Target = toolApprovalRuleTarget(
    "run_command",
    { command: "npm test" },
    "workspace-1",
    oldIdentity,
  )!;
  const ws1ChatTarget = toolApprovalRuleTarget(
    "edit_file",
    { path: "src/app.ts" },
    "workspace-1",
    oldIdentity,
  )!;
  const ws2Target = toolApprovalRuleTarget(
    "run_command",
    { command: "npm test" },
    "workspace-2",
    otherIdentity,
  )!;
  await book.grant("always", "chat-1", ws1Target, "Old");
  await book.grant("chat", "chat-1", ws1ChatTarget);
  await book.grant("always", "chat-2", ws2Target, "Other");
  await book.grantBot(
    "bot:ada",
    { kind: "connection", serverId: "gcal", tool: "create_event" },
    "Calendar",
    "op-1",
  );

  const application = fixture({
    existing: workspace({ id: "workspace-1", folderPath: "/Users/me/old", permission: "ask" }),
  });
  Object.assign(application.deps, {
    folderMissing: async (current: Workspace) => current.folderPath === "/Users/me/old",
    toolApprovalRules: book,
  });

  await application.service.changeMissingFolder("workspace-1", "/Users/me/new");

  assert.equal(await book.match("chat-1", ws1Target), undefined);
  assert.equal(await book.match("chat-1", ws1ChatTarget), undefined);
  assert.deepEqual(
    (await book.list()).map((rule) => rule.workspaceId),
    ["workspace-2"],
  );
  assert.equal(await book.match("chat-2", ws2Target), "always");
  assert.equal((await book.listBot()).length, 1);
});

test("a folder change whose memory move cannot be recorded leaves the workspace on its old folder", async () => {
  const application = fixture({ existing: workspace({ folderPath: "/Users/me/old" }) });
  Object.assign(application.deps, {
    folderMissing: async () => true,
    beginFolderMemoryMove: async () => {
      throw new Error("disk full");
    },
  });
  await assert.rejects(
    () => application.service.changeMissingFolder("workspace-1", "/Users/me/new"),
    /disk full/u,
  );
  assert.deepEqual(application.saved, []);
});

test("changing a missing folder refuses Aiden's own folders, a folder in use and a file", async () => {
  const missingEverywhere = {
    folderMissing: async () => true,
    beginFolderMemoryMove: async () => {
      throw new Error("a refused change must not touch memory");
    },
  };

  for (const managed of [
    workspace({ folderPath: "/hidden/chat", noWorkspace: true }),
    workspace({
      folderPath: "/repo-worktrees/feature",
      managedWorktree: { worktreePath: "/repo-worktrees/feature" } as Workspace["managedWorktree"],
    }),
  ]) {
    const application = fixture({ existing: managed });
    Object.assign(application.deps, missingEverywhere);
    await assert.rejects(
      () => application.service.changeMissingFolder("workspace-1", "/Users/me/new"),
      /Aiden manages/u,
    );
    assert.deepEqual(application.saved, []);
    assert.deepEqual(application.events, []);
  }

  const taken = fixture({ existing: workspace({ folderPath: "/Users/me/old" }) });
  Object.assign(taken.deps, missingEverywhere, {
    configStore: {
      ...taken.deps.configStore,
      listWorkspaces: async () => [
        workspace({ folderPath: "/Users/me/old" }),
        workspace({ id: "workspace-2", folderPath: "/Users/me/other" }),
      ],
    },
  });
  await assert.rejects(
    () => taken.service.changeMissingFolder("workspace-1", "/Users/me/other"),
    /already registered/u,
  );
  assert.deepEqual(taken.saved, []);
  // A refused change leaves the workspace's terminals, browser and replies running.
  assert.deepEqual(taken.events, []);

  const file = fixture({ existing: workspace({ folderPath: "/Users/me/old" }) });
  Object.assign(file.deps, missingEverywhere, { stat: async () => ({ isDirectory: () => false }) });
  await assert.rejects(
    () => file.service.changeMissingFolder("workspace-1", "/Users/me/notes.txt"),
    /Choose a folder/u,
  );
  assert.deepEqual(file.saved, []);
  assert.deepEqual(file.events, []);
});

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs/promises";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { createAidenRemoteRequestHandler } from "./aiden-remote-router.js";
import { AidenRemoteWorkspaceBrowserService } from "./aiden-remote-workspace-browser.js";
import { AidenRemoteWorkspaceService } from "./aiden-remote-workspaces.js";
import { GitRepoWatcher } from "./git-repo-watcher.js";
import { createWorkspaceApplicationService } from "./workspace-application-service.js";
import { WorkspaceMutationGate } from "./workspace-mutation-gate.js";
import { WorkspaceOperationRegistry } from "./workspace-operation-registry.js";
import type { Workspace } from "./types.js";

test("HTTP client completes approved-folder selection and revision-checked workspace CRUD", async () => {
  const temporary = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-workspace-http-"));
  const approvedDirectory = path.join(temporary, "Approved");
  await fs.mkdir(approvedDirectory);
  const approvedPath = await fs.realpath(approvedDirectory);
  await fs.mkdir(path.join(approvedPath, "Selected"));
  const selectedMarker = path.join(approvedPath, "Selected", "kept-after-unregister.txt");
  await fs.writeFile(selectedMarker, "workspace files stay on disk");
  execFileSync("git", ["init", "-q"], { cwd: path.join(approvedPath, "Selected") });
  const gitWatcher = new GitRepoWatcher({ notify: () => undefined });
  const approvedIdentity = await fs.stat(approvedPath, { bigint: true });
  let sequence = 0;
  let workspaces: Workspace[] = [
    {
      id: "default",
      name: "Default",
      permission: "ask",
      createdAt: 1,
      updatedAt: 1,
    },
  ];
  const application = createWorkspaceApplicationService({
    configStore: {
      listWorkspaces: async () => structuredClone(workspaces),
      getWorkspace: async (id) =>
        structuredClone(workspaces.find((workspace) => workspace.id === id)),
      saveWorkspace: async (workspace) => {
        const saved = { ...workspace, updatedAt: workspace.updatedAt + 1 };
        const index = workspaces.findIndex((candidate) => candidate.id === saved.id);
        if (index >= 0) workspaces[index] = saved;
        else workspaces.push(saved);
        return structuredClone(saved);
      },
      removeWorkspace: async (id) => {
        workspaces = workspaces.filter((workspace) => workspace.id !== id);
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
      const scratch = path.join(temporary, `Scratch-${sequence}`);
      await fs.mkdir(scratch);
      return { name: "Scratch", folderPath: scratch };
    },
    realpath: (value) => fs.realpath(value),
    stat: (value) => fs.stat(value),
    removeEmptyDirectory: (value) => fs.rmdir(value),
    createId: () => `workspace-${++sequence}`,
    now: () => 10_000 + sequence,
    logError: () => undefined,
    gitWatcher,
  });
  const state = {
    snapshot: async () =>
      ({
        approvedRoots: [
          {
            id: "root-1",
            label: "Projects",
            folderPath: approvedPath,
            device: approvedIdentity.dev.toString(),
            inode: approvedIdentity.ino.toString(),
            policyRevision: "remote-browser-v1:no-hidden-system",
            createdAt: 1,
          },
        ],
      }) as never,
  };
  const browser = new AidenRemoteWorkspaceBrowserService({
    instanceId: "instance-1",
    state,
    approvalStore: approvedPath,
  });
  const workspaceService = new AidenRemoteWorkspaceService({
    application,
    browser,
  });
  const handler = createAidenRemoteRequestHandler({
    instanceId: "instance-1",
    displayName: () => "Studio Mac",
    appVersion: "test",
    devices: {
      acquireDeviceAuthorization: () => () => undefined,
      authenticate: async () => ({
        id: "device-1",
        revoked: false,
        capabilities: new Set([
          "workspace:read" as const,
          "workspace:browse" as const,
          "workspace:manage" as const,
        ]),
      }),
    },
    pairing: {
      exchange: async () => {
        throw new Error("not used");
      },
    },
    workspaces: workspaceService,
    workspaceBrowser: browser,
    connectionMode: () => "lan",
    now: Date.now,
    log: () => undefined,
  });
  const server = createServer(handler);
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("HTTP test server did not bind");
  const base = `http://127.0.0.1:${address.port}/api/aiden/v1`;
  const headers = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
  };
  try {
    const roots = await (await fetch(`${base}/workspace-browser/roots`, { headers })).json();
    const page = await (
      await fetch(`${base}/workspace-browser/children?location=${roots.roots[0].location}`, {
        headers,
      })
    ).json();
    assert.deepEqual(
      page.entries.map((entry: { name: string }) => entry.name),
      ["Selected"],
    );
    const selectionResponse = await fetch(`${base}/workspace-browser/selections`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/json" },
      body: JSON.stringify({ location: page.entries[0].location }),
    });
    assert.equal(selectionResponse.status, 201);
    const selection = await selectionResponse.json();

    const createResponse = await fetch(`${base}/workspaces`, {
      method: "POST",
      headers: {
        ...headers,
        "content-type": "application/json",
        "idempotency-key": "workspace-http-create-0001",
      },
      body: JSON.stringify({
        mode: "selected-folder",
        selection: selection.selection,
        name: "Remote Selected",
      }),
    });
    assert.equal(createResponse.status, 201);
    const created = await createResponse.json();
    assert.equal(created.name, "Remote Selected");
    assert.equal(created.hasFolder, true);
    assert.equal(JSON.stringify(created).includes(approvedPath), false);
    await gitWatcher.observe(created.id, path.join(approvedPath, "Selected"));
    assert.equal(gitWatcher.watchedWorkspaceCount, 1);

    const patchResponse = await fetch(`${base}/workspaces/${created.id}`, {
      method: "PATCH",
      headers: {
        ...headers,
        "content-type": "application/json",
        "if-match": created.revision,
      },
      body: JSON.stringify({ confirmedForeground: true, permission: "full" }),
    });
    assert.equal(patchResponse.status, 200);
    const updated = await patchResponse.json();
    assert.equal(updated.permission, "full");

    const deleteResponse = await fetch(`${base}/workspaces/${created.id}`, {
      method: "DELETE",
      headers: { ...headers, "if-match": updated.revision },
    });
    assert.equal(deleteResponse.status, 204);
    const listed = await (await fetch(`${base}/workspaces`, { headers })).json();
    assert.deepEqual(
      listed.workspaces.map((workspace: { id: string }) => workspace.id),
      ["default"],
    );
    assert.equal(await fs.readFile(selectedMarker, "utf8"), "workspace files stay on disk");
    assert.equal(
      gitWatcher.watchedWorkspaceCount,
      0,
      "removing a workspace from a paired device closes its Git watcher",
    );
  } finally {
    gitWatcher.dispose();
    await new Promise<void>((resolve) => server.close(() => resolve()));
    await fs.rm(temporary, { recursive: true, force: true });
  }
});

test("project cloning is desktop-only, requires folder browsing, and cancels with its HTTP request", async (t) => {
  let type: "mac" | "iphone" = "iphone";
  let browse = true;
  let calls = 0;
  let captured: AbortSignal | undefined;
  let opened!: () => void;
  const ready = new Promise<void>((resolve) => {
    opened = resolve;
  });
  const handler = createAidenRemoteRequestHandler({
    instanceId: "instance",
    displayName: () => "Host",
    appVersion: "test",
    connectionMode: () => "lan",
    now: Date.now,
    log: () => undefined,
    pairing: {
      exchange: async () => {
        throw new Error("not used");
      },
    },
    devices: {
      acquireDeviceAuthorization: () => () => undefined,
      authenticate: async () => ({
        id: "device",
        type,
        revoked: false,
        capabilities: new Set([
          "workspace:manage" as const,
          ...(browse ? ["workspace:browse" as const] : []),
        ]),
      }),
    },
    workspaces: {
      supportsClone: true,
      list: async () => ({ workspaces: [] }),
      get: async () => {
        throw new Error("not used");
      },
      update: async () => {
        throw new Error("not used");
      },
      remove: async () => undefined,
      create: async (_device, _key, _input, signal) => {
        calls++;
        captured = signal;
        opened();
        await new Promise<void>((resolve) => {
          if (signal?.aborted) resolve();
          else signal?.addEventListener("abort", () => resolve(), { once: true });
        });
        throw new Error("cancelled");
      },
    },
  });
  const server = createServer(handler);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(async () => {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  });
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  const endpoint = `http://127.0.0.1:${address.port}/api/aiden/v1/workspaces`;
  const options = {
    method: "POST",
    headers: {
      authorization: `Bearer ${"a".repeat(43)}`,
      "aiden-protocol-version": "1",
      "idempotency-key": "clone-http-request",
      "content-type": "application/json",
    },
    body: JSON.stringify({
      mode: "clone",
      selection: `sel_${"a".repeat(43)}`,
      url: "https://example.invalid/widget.git",
      files: [],
    }),
  };
  assert.equal((await fetch(endpoint, options)).status, 403);
  assert.equal(calls, 0);
  type = "mac";
  browse = false;
  assert.equal((await fetch(endpoint, options)).status, 403);
  assert.equal(calls, 0);
  browse = true;
  const controller = new AbortController();
  const cloning = fetch(endpoint, { ...options, signal: controller.signal }).catch(() => undefined);
  await ready;
  controller.abort();
  await cloning;
  await new Promise((resolve) => setImmediate(resolve));
  // The server observes socket closure asynchronously.
  if (!captured?.aborted)
    await new Promise<void>((resolve) =>
      captured!.addEventListener("abort", () => resolve(), { once: true }),
    );
  assert.equal(captured?.aborted, true);
  assert.equal(calls, 1);
});

test("project cloning cancels its controller when authentication resolves after the client disconnected", async (t) => {
  let enterAuth!: () => void;
  const authEntered = new Promise<void>((resolve) => {
    enterAuth = resolve;
  });
  let releaseAuth!: () => void;
  const authHeld = new Promise<void>((resolve) => {
    releaseAuth = resolve;
  });
  let holdAuth = false;
  let closeResolved!: () => void;
  const responseClosed = new Promise<void>((resolve) => {
    closeResolved = resolve;
  });
  let captured: AbortSignal | undefined;
  let createEntered!: () => void;
  const created = new Promise<void>((resolve) => {
    createEntered = resolve;
  });
  let calls = 0;
  const handler = createAidenRemoteRequestHandler({
    instanceId: "instance",
    displayName: () => "Host",
    appVersion: "test",
    connectionMode: () => "lan",
    now: Date.now,
    log: () => undefined,
    pairing: {
      exchange: async () => {
        throw new Error("not used");
      },
    },
    devices: {
      acquireDeviceAuthorization: () => () => undefined,
      authenticate: async () => {
        if (holdAuth) {
          enterAuth();
          await authHeld;
        }
        return {
          id: "device",
          type: "mac",
          revoked: false,
          capabilities: new Set(["workspace:manage" as const, "workspace:browse" as const]),
        };
      },
    },
    workspaces: {
      supportsClone: true,
      list: async () => ({ workspaces: [] }),
      get: async () => {
        throw new Error("not used");
      },
      update: async () => {
        throw new Error("not used");
      },
      remove: async () => undefined,
      create: async (_device, _key, _input, signal) => {
        if (calls++ === 0) {
          return {
            id: "workspace-clone",
            name: "Widget",
            permission: "ask" as const,
            memoryEnabled: true,
            hasFolder: true,
            isManagedWorktree: false,
            createdAt: new Date(1).toISOString(),
            updatedAt: new Date(1).toISOString(),
            revision: `rev_${"a".repeat(43)}`,
          };
        }
        captured = signal;
        createEntered();
        throw new Error("cancelled");
      },
    },
  });
  const server = createServer((req, res) => {
    let bodyClosed = false;
    req.once("close", () => {
      bodyClosed = true;
    });
    Object.defineProperty(req, "aborted", {
      configurable: true,
      get() {
        // Node's own stream teardown reads aborted while closing the drained body; only a
        // later read from the request handler is the deprecated property access under test.
        if (bodyClosed) throw new Error("Deprecated request.aborted must not be read.");
        return false;
      },
      set() {},
    });
    res.once("close", () => {
      if (req.headers["idempotency-key"] === "clone-auth-disconnect") closeResolved();
    });
    void handler(req, res);
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(async () => {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  });
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  const endpoint = `http://127.0.0.1:${address.port}/api/aiden/v1/workspaces`;
  const requestHeaders = {
    authorization: `Bearer ${"a".repeat(43)}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const body = JSON.stringify({
    mode: "clone",
    selection: `sel_${"a".repeat(43)}`,
    url: "https://example.invalid/widget.git",
    files: [],
  });

  // A complete clone must not consult the deprecated request.aborted property.
  const completed = await fetch(endpoint, {
    method: "POST",
    headers: { ...requestHeaders, "idempotency-key": "clone-completed-request" },
    body,
  });
  assert.equal(completed.status, 201, await completed.clone().text());
  await completed.text();

  holdAuth = true;
  const controller = new AbortController();
  const pending = fetch(endpoint, {
    method: "POST",
    signal: controller.signal,
    headers: { ...requestHeaders, "idempotency-key": "clone-auth-disconnect" },
    body,
  }).catch(() => undefined);
  await authEntered;
  controller.abort();
  await pending;
  await responseClosed;
  releaseAuth();
  await created;
  assert.equal(calls, 2);
  assert.equal(captured?.aborted, true);
});

import assert from "node:assert/strict";
import test from "node:test";
import type { BeforeToolCallContext } from "@earendil-works/pi-agent-core";
import { SubagentApprovalLedgerV2 } from "./approval-v2.js";
import {
  createSubagentAuthorityV2,
  subagentMcpEffectProfileFingerprintV2,
  type SubagentAuthorityV2,
} from "./authority-v2.js";
import {
  createSubagentMcpMutationBrokerV2,
  createSubagentMcpMutationToolsV2,
  type SubagentMcpMutationBindingV2,
  type SubagentMcpMutationHostV2,
  type SubagentMcpMutationInspectionV2,
  type SubagentMcpMutationJournalV2,
  type SubagentMcpMutationRemoteSessionV2,
} from "./subagent-mcp-mutation.js";
import { createSubagentMcpMutationHost } from "./subagent-mcp-mutation-host-core.js";
import { inspectSubagentMcpServer, type SubagentMcpReadHost } from "./subagent-mcp-read.js";

const profileFacts = {
  classification: "declared_mutating" as const,
  destructive: "destructive" as const,
  idempotency: "idempotent" as const,
  openWorld: "open" as const,
  taskSupport: "optional" as const,
};
const effectProfile = {
  ...profileFacts,
  fingerprint: subagentMcpEffectProfileFingerprintV2(profileFacts),
};

const binding: SubagentMcpMutationBindingV2 = {
  childAgentToolName: "mcp_docs_publish",
  serverId: "docs",
  connectionFingerprint: "a".repeat(64),
  tool: {
    toolName: "publish",
    schemaHash: "b".repeat(64),
    effect: "mutating",
    effectProfile,
  },
};

function authority(): SubagentAuthorityV2 {
  return createSubagentAuthorityV2({
    grantId: "grant-1",
    treeRootId: "tree-1",
    runId: "run-1",
    depth: 1,
    authorityRevision: 1,
    generationId: "generation-1",
    chatId: "chat-1",
    workspaceId: "workspace-1",
    workspaceRevision: "workspace-revision-1",
    ownerDocumentId: "document-1",
    providerFingerprint: "provider-fingerprint",
    modelFingerprint: "model-fingerprint",
    contextRevision: "context-revision",
    execution: "foreground",
    context: "fresh",
    thinkingLevel: "high",
    capabilities: {
      workspaceRead: true,
      workspaceWrite: false,
      shell: false,
      web: false,
      delegation: false,
      mcp: [
        {
          serverId: binding.serverId,
          connectionFingerprint: binding.connectionFingerprint,
          tools: [binding.tool],
        },
      ],
    },
    budgets: {
      deadlineMs: 60_000,
      maxTurns: 24,
      maxToolCalls: 64,
      maxOutputChars: 120_000,
      maxTokens: 200_000,
      maxLaunches: 8,
      maxDepth: 2,
      maxActive: 4,
      maxQueued: 8,
      maxNetworkOperations: 2,
    },
    expiresAt: 10_000,
  });
}

function inspection(): SubagentMcpMutationInspectionV2 {
  return {
    serverId: binding.serverId,
    connectionFingerprint: binding.connectionFingerprint,
    toolName: binding.tool.toolName,
    schemaHash: binding.tool.schemaHash,
    effectProfile,
    inputSchema: { type: "object", properties: { document: { type: "string" } } },
  };
}

function toolContext(args: unknown = { document: "release" }): BeforeToolCallContext {
  return {
    toolCall: { id: "call-1", name: binding.childAgentToolName },
    args,
  } as unknown as BeforeToolCallContext;
}

function firstText(result: { content: readonly { type: string; text?: string }[] }): string {
  return result.content[0]?.type === "text" ? (result.content[0].text ?? "") : "";
}

function last<T>(values: readonly T[]): T | undefined {
  return values[values.length - 1];
}

interface HarnessOptions {
  requestApproval?: () => Promise<boolean>;
  priorUnknown?: boolean;
  timeoutMs?: number;
  networkAllowed?: boolean;
  inspect?: (session: number, inspection: number) => SubagentMcpMutationInspectionV2;
  dispatch?: (beforeRawBytes: () => void, signal: AbortSignal) => Promise<unknown>;
  redact?: (text: string, session: number) => string;
  failJournal?: string;
}

function harness(
  rawResult: unknown = {
    isError: false,
    content: [{ type: "text", text: "Published." }],
  },
  options: HarnessOptions = {},
) {
  let current = authority();
  let clock = 100;
  let rawCalls = 0;
  let networkCalls = 0;
  let sessionCount = 0;
  let inspectionCount = 0;
  const approvalPrompts: Array<{ details?: unknown }> = [];
  const transitions: string[] = [];
  const journal: SubagentMcpMutationJournalV2 = {
    async prepareEffect() {
      transitions.push("prepared");
      if (options.failJournal === "prepared") throw new Error("persist failed");
    },
    async authorizeEffect() {
      transitions.push("authorized");
      if (options.failJournal === "authorized") throw new Error("persist failed");
    },
    async markEffectDispatchStarted() {
      transitions.push("dispatch_started");
      if (options.failJournal === "dispatch_started") throw new Error("persist failed");
    },
    async cancelEffectBeforeDispatch() {
      transitions.push("cancelled_before_dispatch");
    },
    async finishEffect(value) {
      transitions.push(value.state);
      if (options.failJournal === value.state) throw new Error("persist failed");
    },
  };
  const gate = createSubagentMcpMutationBrokerV2({
    authority: current,
    childId: "child-1",
    childLabel: "Publisher",
    bindings: [binding],
    ledger: new SubagentApprovalLedgerV2(
      () => clock,
      () => "approval-1",
    ),
    journal,
    host: {
      async openFreshSession() {
        sessionCount += 1;
        const sessionIndex = sessionCount;
        const session: SubagentMcpMutationRemoteSessionV2 = {
          async inspect() {
            inspectionCount += 1;
            return options.inspect?.(sessionIndex, inspectionCount) ?? inspection();
          },
          dispatchRaw(_toolName, _args, signal, beforeRawBytes) {
            if (options.dispatch) {
              const dispatched = options.dispatch(beforeRawBytes, signal);
              rawCalls += 1;
              return dispatched;
            }
            beforeRawBytes();
            rawCalls += 1;
            return Promise.resolve(rawResult);
          },
          redactCredentialText(text) {
            return options.redact?.(text, sessionIndex) ?? text;
          },
          async close() {},
        };
        return session;
      },
    },
    currentAuthority: () => current,
    consumeNetworkOperation: () => {
      networkCalls += 1;
      return options.networkAllowed ?? true;
    },
    requestApproval: async (descriptor) => {
      approvalPrompts.push(descriptor);
      return options.requestApproval ? options.requestApproval() : true;
    },
    findPriorUnknownEffect: async () => options.priorUnknown ?? false,
    now: () => clock,
    randomUUID: () => "effect-1",
    timeoutMs: options.timeoutMs,
  });
  return {
    gate,
    transitions,
    approvalPrompts,
    get rawCalls() {
      return rawCalls;
    },
    get networkCalls() {
      return networkCalls;
    },
    get sessionCount() {
      return sessionCount;
    },
    revoke() {
      current = { ...current, authorityRevision: 2 } as SubagentAuthorityV2;
    },
    advanceTo(value: number) {
      clock = value;
    },
  };
}

test("mutation broker durably prepares, authorizes, dispatches once, and completes", async () => {
  const run = harness();
  assert.equal(await run.gate.beforeToolCall(toolContext()), undefined);
  const result = await run.gate.execute({
    toolCallId: "call-1",
    toolName: binding.childAgentToolName,
    arguments: { document: "release" },
  });
  assert.deepEqual(run.transitions, ["prepared", "authorized", "dispatch_started", "completed"]);
  assert.equal(run.rawCalls, 1);
  assert.equal(run.networkCalls, 1);
  assert.equal(run.sessionCount, 3);
  assert.match(firstText(result), /reported that the approved mutation succeeded/u);
});

test("server isError truth is remote_error and never retries", async () => {
  const run = harness({
    isError: true,
    content: [{ type: "text", text: "HTTP 500 after write" }],
  });
  await run.gate.beforeToolCall(toolContext());
  const result = await run.gate.execute({
    toolCallId: "call-1",
    toolName: binding.childAgentToolName,
    arguments: { document: "release" },
  });
  assert.deepEqual(run.transitions.slice(-2), ["dispatch_started", "remote_error"]);
  assert.equal(run.rawCalls, 1);
  assert.match(firstText(result), /may still have partially occurred/u);
});

test("authority drift before dispatch cancels with no remote call", async () => {
  const run = harness();
  await run.gate.beforeToolCall(toolContext());
  run.revoke();
  await assert.rejects(
    run.gate.execute({
      toolCallId: "call-1",
      toolName: binding.childAgentToolName,
      arguments: { document: "release" },
    }),
    /cancelled before/u,
  );
  assert.equal(run.rawCalls, 0);
  assert.equal(run.networkCalls, 0);
  assert.equal(last(run.transitions), "cancelled_before_dispatch");
});

test("denial and pre-dispatch journal failure remain no-effect", async () => {
  const denied = harness(undefined, { requestApproval: async () => false });
  assert.deepEqual(await denied.gate.beforeToolCall(toolContext()), {
    block: true,
    reason: "The user denied this subagent MCP mutation.",
  });
  assert.deepEqual(denied.transitions, ["prepared", "cancelled_before_dispatch"]);
  assert.equal(denied.rawCalls, 0);

  const failed = harness(undefined, { failJournal: "dispatch_started" });
  await failed.gate.beforeToolCall(toolContext());
  await assert.rejects(
    failed.gate.execute({
      toolCallId: "call-1",
      toolName: binding.childAgentToolName,
      arguments: { document: "release" },
    }),
    /cancelled before/u,
  );
  assert.equal(failed.rawCalls, 0);
  assert.equal(failed.networkCalls, 0);
  assert.deepEqual(failed.transitions.slice(-2), ["dispatch_started", "cancelled_before_dispatch"]);
});

test("cancellation during request preparation blocks the delayed send without spending a network operation", async () => {
  const controller = new AbortController();
  let release!: () => void;
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  let ready!: () => void;
  const waiting = new Promise<void>((resolve) => {
    ready = resolve;
  });
  let sent = false;
  let delayed!: Promise<unknown>;
  const run = harness(undefined, {
    dispatch(beforeRawBytes) {
      ready();
      delayed = held.then(() => {
        beforeRawBytes();
        sent = true;
      });
      return delayed;
    },
  });
  await run.gate.beforeToolCall(toolContext());
  const call = run.gate.execute({
    toolCallId: "call-1",
    toolName: binding.childAgentToolName,
    arguments: { document: "release" },
    signal: controller.signal,
  });
  await waiting;
  controller.abort();
  await assert.rejects(call, /cancelled before/u);
  release();
  await assert.rejects(delayed);
  assert.equal(sent, false);
  assert.equal(run.networkCalls, 0);
  assert.equal(last(run.transitions), "cancelled_before_dispatch");
});

test("post-dispatch transport failure and timeout seal unknown without retry", async () => {
  const failed = harness(undefined, {
    dispatch: (beforeRawBytes) => {
      beforeRawBytes();
      return Promise.reject(new Error("HTTP 401 after request bytes"));
    },
  });
  await failed.gate.beforeToolCall(toolContext());
  await assert.rejects(
    failed.gate.execute({
      toolCallId: "call-1",
      toolName: binding.childAgentToolName,
      arguments: { document: "release" },
    }),
    /outcome is unknown/u,
  );
  assert.equal(failed.rawCalls, 1);
  assert.equal(failed.networkCalls, 1);
  assert.equal(last(failed.transitions), "unknown");

  const timedOut = harness(undefined, {
    timeoutMs: 5,
    dispatch: (beforeRawBytes) => {
      beforeRawBytes();
      return new Promise(() => {});
    },
  });
  await timedOut.gate.beforeToolCall(toolContext());
  await assert.rejects(
    timedOut.gate.execute({
      toolCallId: "call-1",
      toolName: binding.childAgentToolName,
      arguments: { document: "release" },
    }),
    /outcome is unknown/u,
  );
  assert.equal(timedOut.rawCalls, 1);
  assert.equal(last(timedOut.transitions), "unknown");
});

test("malformed and oversized post-dispatch responses become unknown", async () => {
  for (const response of [
    { content: [] },
    { isError: "false", content: [] },
    {
      isError: false,
      content: [{ type: "text", text: "x".repeat(256 * 1024) }],
    },
    {
      isError: false,
      content: Array.from({ length: 257 }, () => ({ type: "text", text: "x" })),
    },
  ]) {
    const run = harness(response);
    await run.gate.beforeToolCall(toolContext());
    await assert.rejects(
      run.gate.execute({
        toolCallId: "call-1",
        toolName: binding.childAgentToolName,
        arguments: { document: "release" },
      }),
      /outcome is unknown/u,
    );
    assert.equal(run.rawCalls, 1);
    assert.equal(last(run.transitions), "unknown");
  }
});

test("final fence, refreshed credential redaction, and schema drift fail closed", async () => {
  const unfenced = harness(undefined, {
    dispatch: () => Promise.resolve({ isError: false, content: [] }),
  });
  await unfenced.gate.beforeToolCall(toolContext());
  await assert.rejects(
    unfenced.gate.execute({
      toolCallId: "call-1",
      toolName: binding.childAgentToolName,
      arguments: { document: "release" },
    }),
    /outcome is unknown/u,
  );
  assert.equal(unfenced.networkCalls, 0);
  assert.equal(last(unfenced.transitions), "unknown");

  const refreshedCredential = harness(undefined, {
    redact: (text, session) => (session >= 2 ? text.replace("release", "[REDACTED]") : text),
  });
  const refreshedResult = await refreshedCredential.gate.beforeToolCall(toolContext());
  assert.equal(refreshedResult?.block, true);
  assert.equal(refreshedCredential.rawCalls, 0);
  assert.equal(last(refreshedCredential.transitions), "cancelled_before_dispatch");

  const drifted = harness(undefined, {
    inspect: (_session, count) =>
      count === 3 ? { ...inspection(), schemaHash: "c".repeat(64) } : inspection(),
  });
  await drifted.gate.beforeToolCall(toolContext());
  await assert.rejects(
    drifted.gate.execute({
      toolCallId: "call-1",
      toolName: binding.childAgentToolName,
      arguments: { document: "release" },
    }),
    /cancelled before/u,
  );
  assert.equal(drifted.rawCalls, 0);
});

test("terminal persistence failure and shutdown preserve unknown or cancellation", async () => {
  const terminalFailure = harness(undefined, { failJournal: "completed" });
  await terminalFailure.gate.beforeToolCall(toolContext());
  await assert.rejects(
    terminalFailure.gate.execute({
      toolCallId: "call-1",
      toolName: binding.childAgentToolName,
      arguments: { document: "release" },
    }),
    /outcome is unknown/u,
  );
  assert.equal(terminalFailure.rawCalls, 1);
  assert.deepEqual(terminalFailure.transitions.slice(-2), ["completed", "unknown"]);

  const shuttingDown = harness();
  await shuttingDown.gate.beforeToolCall(toolContext());
  await shuttingDown.gate.shutdown();
  assert.equal(shuttingDown.rawCalls, 0);
  assert.equal(last(shuttingDown.transitions), "cancelled_before_dispatch");
});

test("exact prior-unknown lookup changes the fresh approval copy without automatic dispatch", async () => {
  const run = harness(undefined, { priorUnknown: true });
  assert.equal(await run.gate.beforeToolCall(toolContext()), undefined);
  const details = run.approvalPrompts[0]?.details as
    | { kind?: unknown; priorUnknownEffect?: unknown }
    | undefined;
  assert.equal(details?.kind, "subagent-mcp-mutation");
  assert.equal(details?.priorUnknownEffect, true);
  assert.equal(run.rawCalls, 0);
  assert.deepEqual(run.transitions, ["prepared", "authorized"]);
  await run.gate.shutdown();
  assert.equal(last(run.transitions), "cancelled_before_dispatch");
});

test("wrong alias, expiry, and replay never gain a second dispatch", async () => {
  const aliased = harness();
  await aliased.gate.beforeToolCall(toolContext());
  await assert.rejects(
    aliased.gate.execute({
      toolCallId: "call-1",
      toolName: "docs__other_alias",
      arguments: { document: "release" },
    }),
    /no live one-shot approval/u,
  );
  assert.equal(aliased.rawCalls, 0);

  const expired = harness();
  await expired.gate.beforeToolCall(toolContext());
  expired.advanceTo(10_000);
  await assert.rejects(
    expired.gate.execute({
      toolCallId: "call-1",
      toolName: binding.childAgentToolName,
      arguments: { document: "release" },
    }),
    /cancelled before/u,
  );
  assert.equal(expired.rawCalls, 0);

  const replayed = harness();
  await replayed.gate.beforeToolCall(toolContext());
  const exact = {
    toolCallId: "call-1",
    toolName: binding.childAgentToolName,
    arguments: { document: "release" },
  };
  await replayed.gate.execute(exact);
  await assert.rejects(replayed.gate.execute(exact), /no live one-shot approval/u);
  assert.equal(replayed.rawCalls, 1);
});

test("the production mutation host refuses a tool hidden after approval before connecting", async () => {
  let connections = 0;
  const host = createSubagentMcpMutationHost({
    resolveServer: async (serverId) => ({
      id: serverId,
      name: "Docs",
      enabled: true,
      transport: "http",
      url: "https://example.test/mcp",
      hiddenTools: [binding.tool.toolName],
    }),
    withClient: async () => {
      connections += 1;
      throw new Error("unexpected connection");
    },
  });
  await assert.rejects(
    host.openFreshSession(binding, new AbortController().signal),
    /mutation binding changed/u,
  );
  assert.equal(connections, 0);
});

test("mutation tool assembly validates all bindings synchronously before opening any session", async () => {
  let openCalls = 0;
  let inspectServerCalls = 0;
  const host: SubagentMcpMutationHostV2 = {
    openFreshSession: async () => {
      openCalls += 1;
      throw new Error("unexpected openFreshSession");
    },
    inspectServerBindings: async () => {
      inspectServerCalls += 1;
      throw new Error("unexpected inspectServerBindings");
    },
  };
  await assert.rejects(
    createSubagentMcpMutationToolsV2({
      bindings: [
        binding,
        {
          ...binding,
          childAgentToolName: "mcp_docs_delete",
          tool: { ...binding.tool, toolName: "delete", schemaHash: "not-hex" },
        },
      ],
      host,
      signal: new AbortController().signal,
    }),
    /binding was invalid/u,
  );
  assert.equal(openCalls, 0);
  assert.equal(inspectServerCalls, 0);
});

test("createSubagentMcpMutationHost.inspectServerBindings batches per server concurrently and refuses hidden tools pre-connect", async () => {
  const servers = new Map([
    [
      "alpha",
      {
        id: "alpha",
        name: "Alpha",
        enabled: true,
        transport: "http" as const,
        url: "https://alpha.example.test/mcp",
      },
    ],
    [
      "beta",
      {
        id: "beta",
        name: "Beta",
        enabled: true,
        transport: "http" as const,
        url: "https://beta.example.test/mcp",
      },
    ],
  ]);
  const toolsByServer = new Map([
    [
      "alpha",
      [
        {
          name: "alpha_create",
          inputSchema: { type: "object", properties: { a: { type: "string" } } },
          annotations: { readOnlyHint: false, destructiveHint: false },
        },
        {
          name: "alpha_update",
          inputSchema: { type: "object", properties: { b: { type: "string" } } },
          annotations: { readOnlyHint: false, destructiveHint: false },
        },
      ],
    ],
    [
      "beta",
      [
        {
          name: "beta_publish",
          inputSchema: { type: "object", properties: { c: { type: "string" } } },
          annotations: { readOnlyHint: false, destructiveHint: true },
        },
        {
          name: "beta_archive",
          inputSchema: { type: "object", properties: { d: { type: "string" } } },
          annotations: { readOnlyHint: false, destructiveHint: true },
        },
      ],
    ],
  ]);

  const baseReadHost: SubagentMcpReadHost = {
    resolveServer: async (id) => servers.get(id),
    withClient: async (srv, _signal, op) =>
      op({
        credentialRevision: "d".repeat(64),
        credentialRevisionIsCurrent: async () => true,
        redactCredentialText: (text) => text,
        listTools: async () => toolsByServer.get(srv.id) ?? [],
        callTool: async () => {
          throw new Error("unexpected callTool");
        },
      }),
  };

  const bindings: SubagentMcpMutationBindingV2[] = [];
  for (const id of ["alpha", "beta"]) {
    const inspected = await inspectSubagentMcpServer({
      server: servers.get(id)!,
      withClient: baseReadHost.withClient,
      signal: new AbortController().signal,
    });
    for (const tool of inspected.tools) {
      assert.equal(tool.effect, "mutating");
      bindings.push({
        childAgentToolName: `${id}__${tool.toolName}`,
        serverId: id,
        connectionFingerprint: inspected.connectionFingerprint,
        tool,
      });
    }
  }

  let inFlight = 0;
  let maxInFlight = 0;
  let totalSessions = 0;
  let listToolsCalls = 0;
  const resolvers = new Map<string, () => void>();
  let releaseBoth!: () => void;
  const bothEntered = new Promise<void>((resolve) => {
    releaseBoth = resolve;
  });
  const concurrentMutationHost = createSubagentMcpMutationHost({
    resolveServer: async (id) => servers.get(id),
    withClient: async (srv, _signal, op) => {
      totalSessions += 1;
      inFlight += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      try {
        return await op({
          credentialRevision: "d".repeat(64),
          credentialRevisionIsCurrent: async () => true,
          redactCredentialText: (text) => text,
          listTools: async () => {
            listToolsCalls += 1;
            await new Promise<void>((resolve) => {
              resolvers.set(srv.id, resolve);
              if (resolvers.size === 2) releaseBoth();
            });
            return toolsByServer.get(srv.id) ?? [];
          },
          callTool: async () => {
            throw new Error("unexpected callTool");
          },
        });
      } finally {
        inFlight -= 1;
      }
    },
  });

  const assemblyPromise = createSubagentMcpMutationToolsV2({
    bindings,
    host: concurrentMutationHost,
    signal: new AbortController().signal,
  });
  await bothEntered;
  // Finish beta before alpha to verify deterministic output order.
  resolvers.get("beta")!();
  await new Promise((resolve) => setTimeout(resolve, 5));
  resolvers.get("alpha")!();
  const assembled = await assemblyPromise;
  assert.equal(totalSessions, 2);
  assert.equal(listToolsCalls, 2);
  assert.equal(maxInFlight, 2);
  assert.deepEqual(
    assembled.map((tool) => tool.name),
    ["alpha__alpha_create", "alpha__alpha_update", "beta__beta_publish", "beta__beta_archive"],
  );

  // Pre-connect hidden tool refusal in inspectServerBindings.
  let hiddenConnections = 0;
  const hiddenHost = createSubagentMcpMutationHost({
    resolveServer: async (id) => ({
      ...servers.get(id)!,
      hiddenTools: id === "beta" ? ["beta_archive"] : [],
    }),
    withClient: async (srv) => {
      if (srv.id === "beta") hiddenConnections += 1;
      throw new Error("should not connect for hidden tool");
    },
  });
  await assert.rejects(
    hiddenHost.inspectServerBindings!(
      "beta",
      bindings.filter((item) => item.serverId === "beta"),
      new AbortController().signal,
    ),
    /mutation binding changed/u,
  );
  assert.equal(hiddenConnections, 0);
});

test("mutation tool assembly falls back to a bounded per-server openFreshSession pool and closes siblings on error", async () => {
  const makeBinding = (serverId: string, toolName: string): SubagentMcpMutationBindingV2 => ({
    childAgentToolName: `${serverId}__${toolName}`,
    serverId,
    connectionFingerprint: "a".repeat(64),
    tool: { ...binding.tool, toolName },
  });
  const inspectedFor = (
    current: SubagentMcpMutationBindingV2,
    overrides: Partial<SubagentMcpMutationInspectionV2> = {},
  ): SubagentMcpMutationInspectionV2 => ({
    ...inspection(),
    serverId: current.serverId,
    connectionFingerprint: current.connectionFingerprint,
    toolName: current.tool.toolName,
    schemaHash: current.tool.schemaHash,
    ...overrides,
  });
  const bindings = [
    makeBinding("docs-a", "one"),
    makeBinding("docs-a", "two"),
    makeBinding("docs-b", "one"),
    makeBinding("docs-c", "one"),
    makeBinding("docs-d", "one"),
    makeBinding("docs-e", "one"),
    makeBinding("docs-f", "one"),
  ];

  let inFlight = 0;
  let maxInFlight = 0;
  const inFlightByServer = new Map<string, number>();
  let maxPerServer = 0;
  let releaseAll!: () => void;
  const gate = new Promise<void>((resolve) => {
    releaseAll = resolve;
  });
  let releaseAtPoolBound!: () => void;
  const poolBoundReached = new Promise<void>((resolve) => {
    releaseAtPoolBound = resolve;
  });
  let started = 0;
  const fallbackHost: SubagentMcpMutationHostV2 = {
    async openFreshSession(current) {
      inFlight += 1;
      started += 1;
      maxInFlight = Math.max(maxInFlight, inFlight);
      const perServer = (inFlightByServer.get(current.serverId) ?? 0) + 1;
      inFlightByServer.set(current.serverId, perServer);
      maxPerServer = Math.max(maxPerServer, perServer);
      if (inFlight === 4) releaseAtPoolBound();
      return {
        async inspect() {
          await gate;
          return inspectedFor(current);
        },
        dispatchRaw() {
          throw new Error("assembly must not dispatch");
        },
        redactCredentialText: (text) => text,
        async close() {
          inFlight -= 1;
          inFlightByServer.set(current.serverId, (inFlightByServer.get(current.serverId) ?? 1) - 1);
        },
      };
    },
  };

  const promise = createSubagentMcpMutationToolsV2({
    bindings,
    host: fallbackHost,
    signal: new AbortController().signal,
  });
  await poolBoundReached;
  releaseAll();
  const tools = await promise;
  assert.equal(started, bindings.length);
  assert.equal(maxInFlight, 4);
  assert.equal(maxPerServer, 1);
  assert.deepEqual(
    tools.map((tool) => tool.name),
    bindings.map((item) => item.childAgentToolName),
  );

  // Sibling abort & closeBounded drain on error.
  const closed: string[] = [];
  const aborted: string[] = [];
  const failingBindings = [
    makeBinding("docs-a", "one"),
    makeBinding("docs-b", "two"),
    makeBinding("docs-c", "three"),
  ];
  const failingFallbackHost: SubagentMcpMutationHostV2 = {
    async openFreshSession(current) {
      return {
        async inspect(signal) {
          if (current.tool.toolName === "two") {
            return inspectedFor(current, { schemaHash: "f".repeat(64) });
          }
          return await new Promise<SubagentMcpMutationInspectionV2>((_resolve, reject) => {
            const onAbort = () => {
              aborted.push(current.tool.toolName);
              reject(signal.reason ?? new Error("aborted"));
            };
            if (signal.aborted) onAbort();
            else signal.addEventListener("abort", onAbort, { once: true });
          });
        },
        dispatchRaw() {
          throw new Error("assembly must not dispatch");
        },
        redactCredentialText: (text) => text,
        async close() {
          await new Promise((resolve) => setTimeout(resolve, 10));
          closed.push(current.tool.toolName);
        },
      };
    },
  };
  await assert.rejects(
    createSubagentMcpMutationToolsV2({
      bindings: failingBindings,
      host: failingFallbackHost,
      signal: new AbortController().signal,
    }),
    /binding changed during tool assembly/u,
  );
  assert.deepEqual(aborted.sort(), ["one", "three"]);
  assert.deepEqual(closed.sort(), ["one", "three", "two"]);
});

test("a fallback session that finishes opening after abort is closed before rejecting", async () => {
  let resolveSession!: (session: SubagentMcpMutationRemoteSessionV2) => void;
  let closeStarted = 0;
  let closeFinished = 0;
  const host: SubagentMcpMutationHostV2 = {
    openFreshSession: () =>
      new Promise<SubagentMcpMutationRemoteSessionV2>((resolve) => {
        resolveSession = resolve;
      }),
  };
  const controller = new AbortController();
  const promise = createSubagentMcpMutationToolsV2({
    bindings: [{ ...binding, tool: { ...binding.tool, toolName: "one" } }],
    host,
    signal: controller.signal,
  });
  await new Promise<void>((resolve) => setImmediate(resolve));
  controller.abort(new Error("stop opening"));
  resolveSession({
    inspect: async () => ({ ...inspection(), toolName: "one" }),
    dispatchRaw() {
      throw new Error("assembly must not dispatch");
    },
    redactCredentialText: (text) => text,
    async close() {
      closeStarted += 1;
      await new Promise((resolve) => setTimeout(resolve, 10));
      closeFinished += 1;
    },
  });
  await assert.rejects(promise, /stop opening/u);
  assert.equal(closeStarted, 1);
  assert.equal(closeFinished, 1);
});

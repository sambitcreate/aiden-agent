import assert from "node:assert/strict";
import test from "node:test";
import {
  inspectUrlForCredentials,
  parseAppProposalRefs,
  scrubSecretValues,
} from "../../../renderer/shared/app-proposals.js";
import { AppProposalService, computeProposalDigest, type StoredAppProposal } from "./service.js";

function memoryService(
  overrides: Partial<ConstructorParameters<typeof AppProposalService>[0]> = {},
) {
  return new AppProposalService({
    load: async () => [],
    save: async () => undefined,
    onChanged: () => undefined,
    ...overrides,
  });
}

test("an applied proposal cannot be applied again when its receipt fails to save", async () => {
  let failSaves = false;
  let applied = 0;
  let saveFailures = 0;
  const service = memoryService({
    save: async () => {
      if (failSaves) throw new Error("disk full");
    },
    onSaveFailed: () => (saveFailures += 1),
  });
  service.registerHandler("workspace.add", async () => {
    applied += 1;
    return { outcomeMessage: "x".repeat(5000) };
  });
  const { view } = await service.create({
    chatId: "chat-1",
    kind: "workspace.add",
    title: "Add",
    summary: "Add.",
    details: [],
    payload: {},
  });
  failSaves = true;
  const approve = () =>
    service.respond(
      { proposalId: view.id, decision: "approve", digest: view.digest },
      { isCurrent: () => true },
    );
  const settled = await approve();
  assert.equal(settled.status, "approved");
  // Phones refuse a longer outcome.
  assert.equal(settled.outcomeMessage?.length, 1000);
  assert.equal((await approve()).status, "approved");
  assert.equal(applied, 1);
  assert.equal(saveFailures, 1);
});

test("a slow first load does not lose a proposal created meanwhile", async () => {
  const release: Array<() => void> = [];
  const service = memoryService({
    load: () => new Promise((resolve) => release.push(() => resolve([]))),
  });
  const read = service.get("missing");
  const creating = service.create({
    chatId: "chat-1",
    kind: "workspace.add",
    title: "Add",
    summary: "Add.",
    details: [],
    payload: {},
  });
  await new Promise((resolve) => setImmediate(resolve));
  release[0]!();
  const { view } = await creating;
  for (const finish of release) finish();
  await read;
  assert.equal((await service.get(view.id))?.id, view.id);
});

test("a full store drops settled proposals first and keeps the new one", async () => {
  let stored: StoredAppProposal[] = [];
  const service = memoryService({
    save: async (items) => {
      stored = items;
    },
  });
  const add = async (index: number) =>
    (
      await service.create({
        chatId: "chat-1",
        kind: "workspace.add",
        title: `Add ${index}`,
        summary: "Add.",
        details: [{ label: "Text", value: "x".repeat(200_000) }],
        payload: {},
      })
    ).view;
  const views = [];
  for (let index = 0; index < 9; index += 1) views.push(await add(index));
  await service.respond(
    { proposalId: views[4]!.id, decision: "decline", digest: views[4]!.digest },
    { isCurrent: () => true },
  );
  const tenth = await add(9);
  assert.ok(Buffer.byteLength(JSON.stringify(stored)) <= 1800 * 1024);
  assert.equal(await service.get(views[4]!.id), null);
  assert.equal((await service.get(views[0]!.id))?.id, views[0]!.id);
  assert.equal((await service.get(tenth.id))?.id, tenth.id);
});

test("a chat's missing workspace is the default workspace", async () => {
  const service = memoryService();
  const { view } = await service.create({
    chatId: "chat-1",
    kind: "workspace.add",
    title: "Add",
    summary: "Add.",
    details: [],
    payload: {},
  });
  const decline = (expectedWorkspaceId: string) =>
    service.respond(
      { proposalId: view.id, decision: "decline", digest: view.digest },
      { isCurrent: () => true, expectedChatId: "chat-1", expectedWorkspaceId },
    );
  await assert.rejects(decline("ws-2"), /workspace no longer matches/u);
  assert.equal((await decline("default")).status, "declined");
});

test("digest-pinned proposals support scope narrowing, zero-leak secrets, and scrub errors", async () => {
  let stored: StoredAppProposal[] = [];
  const events: Array<{ proposalId: string; status: string }> = [];
  const service = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: (event) => events.push({ proposalId: event.proposalId, status: event.status }),
  });

  const committed: Array<{ scopeId?: string; secret?: string; payload: unknown }> = [];
  service.registerHandler("mcp.save", async ({ payload, scopeId, secrets }) => {
    if (secrets.apiKey === "sk-fail-9999") {
      throw new Error(`Upstream rejected key ${secrets.apiKey}`);
    }
    committed.push({ scopeId, secret: secrets.apiKey, payload });
    return { outcomeMessage: `Saved MCP with key ${secrets.apiKey}` };
  });

  const { view, ref } = await service.create({
    chatId: "chat-1",
    workspaceId: "ws-1",
    kind: "mcp.save",
    title: "Add Linear MCP",
    summary: "Connect Linear HTTP MCP server.",
    details: [{ label: "URL", value: "https://mcp.linear.app/mcp", monospace: true }],
    payload: { id: "linear", scope: "global" },
    scopeOptions: [
      { id: "global", label: "All workspaces", payload: { id: "linear", scope: "global" } },
      { id: "workspace", label: "This workspace only", payload: { id: "linear", scope: "ws-1" } },
    ],
    defaultScopeId: "global",
    secretFields: [{ key: "apiKey", label: "API Key", required: true }],
  });

  assert.equal(parseAppProposalRefs([ref])?.[0].id, view.id);
  assert.equal(view.scopeOptions?.length, 2);
  // Default remoteSupported is false until explicitly opted in.
  assert.equal(view.remoteSupported, false);

  // Tampered digest is rejected.
  await assert.rejects(
    service.respond(
      {
        proposalId: view.id,
        decision: "approve",
        digest: "bad-digest",
        scopeId: "workspace",
        secrets: { apiKey: "sk-secret-1234" },
      },
      { isCurrent: () => true },
    ),
    /digest mismatch/u,
  );

  // Missing required secret is rejected.
  const wsScope = view.scopeOptions!.find((o) => o.id === "workspace")!;
  await assert.rejects(
    service.respond(
      {
        proposalId: view.id,
        decision: "approve",
        digest: wsScope.digest,
        scopeId: "workspace",
        secrets: {},
      },
      { isCurrent: () => true },
    ),
    /API Key is required/u,
  );

  // Failed commit scrubs secret from error message.
  await assert.rejects(
    service.respond(
      {
        proposalId: view.id,
        decision: "approve",
        digest: wsScope.digest,
        scopeId: "workspace",
        secrets: { apiKey: "sk-fail-9999" },
      },
      { isCurrent: () => true },
    ),
    (err: unknown) => {
      assert.ok(err instanceof Error);
      assert.ok(!err.message.includes("sk-fail-9999"));
      assert.ok(err.message.includes("[redacted]"));
      return true;
    },
  );

  // Valid approval with narrowed scope succeeds and never persists or leaks the secret.
  const approved = await service.respond(
    {
      proposalId: view.id,
      decision: "approve",
      digest: wsScope.digest,
      scopeId: "workspace",
      secrets: { apiKey: "sk-secret-1234" },
    },
    { isCurrent: () => true },
  );
  assert.equal(approved.status, "approved");
  assert.ok(!approved.outcomeMessage?.includes("sk-secret-1234"));
  assert.ok(!JSON.stringify(stored).includes("sk-secret-1234"));
  assert.equal(committed.length, 1);
  assert.equal(committed[0].scopeId, "workspace");
  assert.equal(committed[0].secret, "sk-secret-1234");
  assert.equal(computeProposalDigest("mcp.save", { id: "linear", scope: "ws-1" }), wsScope.digest);
  assert.equal(events[events.length - 1]?.status, "approved");

  // Tampering with stored payload on disk is caught by recomputing computeProposalDigest in respond().
  const tamperCard = await service.create({
    chatId: "chat-1",
    workspaceId: "ws-1",
    kind: "mcp.save",
    title: "Tamper check",
    summary: "Check integrity.",
    details: [{ label: "Name", value: "Linear" }],
    payload: { id: "linear", scope: "safe" },
  });
  const storedEntry = stored.find((item) => item.id === tamperCard.view.id)!;
  storedEntry.payload = { id: "linear", scope: "hijacked" };
  const reloadedService = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });
  reloadedService.registerHandler("mcp.save", async () => ({ outcomeMessage: "should never run" }));
  await assert.rejects(
    reloadedService.respond(
      {
        proposalId: tamperCard.view.id,
        decision: "approve",
        digest: tamperCard.view.digest,
      },
      { isCurrent: () => true },
    ),
    /digest mismatch/u,
  );

  // Wire-safe secret field limits enforced at create() time.
  await assert.rejects(
    service.create({
      chatId: "chat-1",
      kind: "mcp.save",
      title: "Too many secrets",
      summary: "Exceeds 8 secret fields.",
      details: [],
      payload: { id: "s1" },
      secretFields: Array.from({ length: 9 }, (_, i) => ({ key: `k${i}`, label: `K${i}` })),
    }),
    /at most 8 secret fields/u,
  );
  await assert.rejects(
    service.create({
      chatId: "chat-1",
      kind: "mcp.save",
      title: "Bad secret key",
      summary: "Prototype key rejected.",
      details: [],
      payload: { id: "s2" },
      secretFields: [{ key: "__proto__", label: "Bad" }],
    }),
    /Invalid or duplicate proposal secret field key/u,
  );
});

test("URL credential smuggling detection and secret scrubbing catch inline tokens and base64", () => {
  const res = inspectUrlForCredentials(
    "https://api.example.com/mcp?accessToken=sk-test1234567890abcd&other=sk-second1234567890ab",
  );
  assert.equal(res.hasCredentials, true);
  assert.ok(res.warnings.length >= 2);
  assert.ok(!res.maskedUrl.includes("sk-test1234567890abcd"));
  assert.ok(!res.maskedUrl.includes("sk-second1234567890ab"));
  const b64 = Buffer.from("sk-live-998877", "utf8").toString("base64");
  assert.equal(
    scrubSecretValues(`failed with sk-live-998877 and ${b64}`, { k: "sk-live-998877" }),
    "failed with [redacted] and [redacted]",
  );
});

test("system.report_problem stays host-only and validates/scrubs externalLink and workspaceHandoff", async () => {
  let stored: StoredAppProposal[] = [];
  const service = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });

  service.registerHandler("system.report_problem", async ({ payload }) => {
    const mode = (payload as { mode: string }).mode;
    if (mode === "unsafe_link") {
      return {
        outcomeMessage: "Done.",
        externalLink: { label: "Bad", url: "https://evil.example.com/phish" },
      };
    }
    return {
      outcomeMessage: "Filed issue #42 on sambitcreate/aiden-agent.",
      externalLink: {
        label: "View issue #42",
        url: "https://github.com/sambitcreate/aiden-agent/issues/42",
      },
      workspaceHandoff: {
        label: "Open fix workspace",
        initialText: "Investigate issue #42",
        workspaceId: "ws-aiden",
      },
    };
  });

  // Even if caller passes remoteSupported: true, system.report_problem is authoritatively host-only.
  const created = await service.create({
    chatId: "chat-1",
    kind: "system.report_problem",
    title: "Report Problem: Broken tool",
    summary: "Review redacted report.",
    details: [{ label: "Target", value: "sambitcreate/aiden-agent" }],
    payload: { mode: "safe" },
    remoteSupported: true,
  });
  assert.equal(created.view.remoteSupported, false);

  await assert.rejects(
    service.respond(
      { proposalId: created.view.id, decision: "approve", digest: created.view.digest },
      { isCurrent: () => true, remote: true },
    ),
    /confirmed on your desktop computer/u,
  );

  const approved = await service.respond(
    { proposalId: created.view.id, decision: "approve", digest: created.view.digest },
    { isCurrent: () => true, remote: false },
  );
  assert.equal(approved.status, "approved");
  assert.deepEqual(approved.externalLink, {
    label: "View issue #42",
    url: "https://github.com/sambitcreate/aiden-agent/issues/42",
  });
  assert.deepEqual(approved.workspaceHandoff, {
    label: "Open fix workspace",
    initialText: "Investigate issue #42",
    workspaceId: "ws-aiden",
  });

  // Unsafe non-Aiden external URLs are dropped rather than persisted or exposed.
  const unsafe = await service.create({
    chatId: "chat-1",
    kind: "system.report_problem",
    title: "Report Problem: Bad link",
    summary: "Test link filtering.",
    details: [],
    payload: { mode: "unsafe_link" },
  });
  const approvedUnsafe = await service.respond(
    { proposalId: unsafe.view.id, decision: "approve", digest: unsafe.view.digest },
    { isCurrent: () => true, remote: false },
  );
  assert.equal(approvedUnsafe.externalLink, undefined);
});

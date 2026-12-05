// Byte goldens for the approvals shard: a deterministic tool-approval-rules.json
// scenario (fixed clock and ids), the normalizer's migration and quarantine
// reads, and canonical_json / effect-hash vectors from tool-approval.ts.
// Local only: no network, no app windows.

import { fileURLToPath } from "node:url";
import { preflight } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

preflight();

const { ToolApprovalRuleBook, normalizeToolApprovalRulesDocument, emptyToolApprovalRulesDocument } = await import(
  "../../../../main/services/tool-approval-rules.ts"
);
const { canonicalJson, toolCallApprovalEffect } = await import("../../../../main/services/tool-approval.ts");

const script = fileURLToPath(import.meta.url);
const fileText = (document) => `${JSON.stringify(document, null, 2)}\n`;

class MemoryStore {
  constructor(document) {
    this.document = document;
  }
  async load() {
    return structuredClone(this.document);
  }
  async update(mutation) {
    const draft = structuredClone(this.document);
    const result = await mutation(draft);
    this.document = draft;
    return result;
  }
}

const START = Date.parse("2026-11-20T00:00:00.000Z");
let tick = 0;
const now = () => new Date(START + 1000 * tick++);
let serial = 0;
const newId = () => `rule${String(++serial).padStart(4, "0")}`;
const identity = { lexical: "/workspace", canonical: "/workspace", device: "1", inode: "2", birthtime: "3" };

const store = new MemoryStore(emptyToolApprovalRulesDocument());
const book = new ToolApprovalRuleBook(store, now, newId, { knownBot: async (botId) => botId === "bot-1" });
const steps = [];
const snap = (label) => steps.push({ label, file: fileText(store.document) });

await book.grant("always", "chat-1", { toolName: "run_command", pattern: "npm test", workspaceId: "w1", workspaceIdentity: identity }, "app");
snap("grant always run_command");
await book.grant("chat", "chat-1", { toolName: "edit_file", pattern: "src/a.ts", workspaceId: "w1", workspaceIdentity: identity });
snap("grant chat edit_file (memory only)");
await book.grant("always", "chat-2", { toolName: "write_file", pattern: "src/b.ts", workspaceId: "w1", workspaceIdentity: identity });
snap("grant always write_file");
const mail = await book.grantBot("bot-1", { kind: "connection", serverId: "gmail", tool: "send_email" }, "Gmail · Send email", "op-1");
snap("grantBot connection");
const site = await book.grantBot("bot-1", { kind: "site", host: "example.com", action: "click" }, "  Click on example.com  ", "op-2");
snap("grantBot site");
await book.recordBotUse("bot-1", mail.rule.id);
snap("recordBotUse");
await book.revokeBot("bot-1", site.rule.id);
snap("revokeBot site");
const listed = await book.list();
await book.revoke(listed.find((rule) => rule.toolName === "run_command").id);
snap("revoke run_command");

const v = (value) => value;
const normalizeInputs = {
  "empty object": {},
  "not an object": [1, 2],
  "v1 rules only": { rules: [{ id: "a1", toolName: "run_command", pattern: " npm test ", workspaceId: "w1", workspaceIdentity: identity, createdAt: "2026-11-01T00:00:00Z" }] },
  "unknown tool dropped": { rules: [{ id: "a1", toolName: "rm", pattern: "x", workspaceId: "w1", workspaceIdentity: identity, createdAt: "2026-11-01T00:00:00.000Z" }] },
  "missing identity dropped": { rules: [{ id: "a1", toolName: "run_command", pattern: "ls", workspaceId: "w1", createdAt: "2026-11-01T00:00:00.000Z" }] },
  "bot rules kept": {
    rules: [],
    botRules: [{ id: "b1", botId: "bot-1", target: { kind: "connection", serverId: "gmail", tool: "send_email" }, label: "Send", createdAt: "2026-11-02T00:00:00.000Z", uses: 2, lastUsedAt: "2026-11-03T00:00:00.000Z" }],
  },
  "receipts not an array quarantine": { rules: [], botRules: [], botGrantOperations: "nope" },
  "receipts malformed entry quarantine": { rules: [], botGrantOperations: [{ operationId: "op-1" }] },
};
const normalized = Object.fromEntries(
  Object.entries(normalizeInputs).map(([name, input]) => [name, { input: v(input), file: fileText(normalizeToolApprovalRulesDocument(input)) }]),
);

const canonicalInputs = [
  null, true, "a b", 0, -0, 1.5, 1e21, [1, "two", null], { b: 1, a: { d: [], c: {} } }, { "é": 1, "z": 2, "A": 3, "😀": 4, "！": 5 },
];
const canonical = canonicalInputs.map((input) => ({ input, canonical: canonicalJson(input) }));
const effects = [
  { toolName: "run_command", args: { command: "npm test", cwd: "." } },
  { toolName: "run_command", args: { cwd: ".", command: "npm test" } },
  { toolName: "write_file", args: { path: "a.txt", content: "x" }, target: { workspaceId: "w1" } },
  { toolName: "read_file" },
].map((call) => ({ ...call, effect: toolCallApprovalEffect(call.toolName, call.args, call.target) }));

console.log(writeFixture("approvals-tools", "rules/scenario.json", script, { start: START, steps }));
console.log(writeFixture("approvals-tools", "rules/normalize.json", script, { cases: normalized }));
console.log(writeFixture("approvals-tools", "rules/canonical-json.json", script, { canonical, effects }));

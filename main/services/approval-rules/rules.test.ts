// The rules page's resolution, store and gate steps (plan §3.5): Block wins,
// then the most specific rule (site > tool > connector); a rule a Bot or a
// workspace owns answers only for that owner; an Always-allow rule never
// reaches the person's Mac; in Never ask only Block rules apply.

import assert from "node:assert/strict";
import { mkdir, readdir, readFile, symlink, writeFile } from "node:fs/promises";
import path from "node:path";
import test, { type TestContext } from "node:test";

import {
  normalizeApprovalRulesDocument,
  resolveApprovalRule,
  approvalTextRulesFor,
  parseApprovalRuleAddInput,
  parseApprovalRuleChangeInput,
  type ApprovalRule,
  type ApprovalRuleDecision,
  type ApprovalRuleOwner,
  type ApprovalRuleTarget,
} from "../../../renderer/shared/approval-rules.js";
import type { ApprovalMode } from "../../../renderer/shared/approval-mode.js";
import { planActionGate, type GateAction } from "../approval-gate/gate.js";
import {
  ApprovalRuleBook,
  ApprovalRuleLimitError,
  ApprovalRulesUnreadableError,
  memoryApprovalRuleStore,
} from "./store.js";
import { fileApprovalRuleStore } from "./file-store.js";
import { resolvePageRuleWithSource } from "./resolve-core.js";
import {
  resolveWorktreeSourceWorkspace,
  resolveWorktreeSourceWorkspaceId,
} from "./source-workspace.js";
import type { Workspace } from "../types.js";
import { temporaryDirectory } from "../../shared/temp-dir-test-support.js";

const MAC: ApprovalRuleOwner = { kind: "mac" };
let next = 0;
function rule(
  target: ApprovalRuleTarget,
  decision: ApprovalRuleDecision,
  owner: ApprovalRuleOwner = MAC,
): ApprovalRule {
  next += 1;
  return { id: `r${next}`, target, decision, owner, createdAt: "2026-11-12T00:00:00.000Z" };
}

const GMAIL_SEND = { serverId: "gmail", tool: "send_email" };

test("Block wins over a more specific Allow, and over an Allow owned by the Bot", () => {
  const rules = [
    rule({ kind: "site", host: "shop.example" }, "allow"),
    rule({ kind: "connector", serverId: "gmail" }, "block"),
    rule({ kind: "connector-tool", ...GMAIL_SEND }, "allow", { kind: "bot", botId: "ada" }),
  ];
  assert.equal(
    resolveApprovalRule(rules, { connector: GMAIL_SEND, botId: "ada" })?.decision,
    "block",
  );
  const siteBlock = [
    rule({ kind: "site", host: "shop.example" }, "allow"),
    rule({ kind: "tool", tool: "browser_click" }, "block"),
  ];
  assert.equal(
    resolveApprovalRule(siteBlock, { tool: "browser_click", host: "shop.example" })?.decision,
    "block",
  );
});

test("without a Block, the most specific rule decides: site, then tool, then connector", () => {
  const connector = rule({ kind: "connector", serverId: "gmail" }, "allow");
  const tool = rule({ kind: "connector-tool", ...GMAIL_SEND }, "ask");
  assert.deepEqual(
    resolveApprovalRule([connector, tool], { connector: GMAIL_SEND })?.rule.id,
    tool.id,
  );
  assert.equal(
    resolveApprovalRule([connector, tool], {
      connector: { serverId: "gmail", tool: "list_threads" },
    })?.decision,
    "allow",
  );

  const site = rule({ kind: "site", host: "example.com" }, "allow");
  const click = rule({ kind: "tool", tool: "browser_click" }, "ask");
  assert.equal(
    resolveApprovalRule([click, site], { tool: "browser_click", host: "www.shop.example.com" })
      ?.decision,
    "allow",
  );
  assert.equal(
    resolveApprovalRule([click, site], { tool: "browser_click", host: "example.org" })?.decision,
    "ask",
  );
  assert.equal(
    resolveApprovalRule([click, site], { tool: "browser_type", host: "notexample.com" }),
    undefined,
  );
});

test("a rule a Bot or a workspace owns answers only for that owner, and beats the Mac's at equal specificity", () => {
  const legacy = rule({ kind: "connector-tool", ...GMAIL_SEND }, "allow", {
    kind: "bot",
    botId: "ada",
  });
  const own = rule({ kind: "connector-tool", ...GMAIL_SEND }, "allow", {
    kind: "workspace",
    workspaceId: "w1",
  });
  const mac = rule({ kind: "connector-tool", ...GMAIL_SEND }, "ask");
  const rules = [mac, legacy, own];
  assert.equal(
    resolveApprovalRule(rules, { connector: GMAIL_SEND, botId: "ada" })?.rule.id,
    legacy.id,
  );
  assert.equal(
    resolveApprovalRule(rules, { connector: GMAIL_SEND, botId: "jo" })?.rule.id,
    mac.id,
    "another Bot",
  );
  assert.equal(
    resolveApprovalRule(rules, { connector: GMAIL_SEND, workspaceId: "w1" })?.rule.id,
    own.id,
  );
  assert.equal(
    resolveApprovalRule(rules, { connector: GMAIL_SEND, workspaceId: "w2" })?.rule.id,
    mac.id,
    "another workspace",
  );
  assert.equal(
    resolveApprovalRule([legacy], { connector: GMAIL_SEND, workspaceId: "ada" }),
    undefined,
    "a Bot id is never a workspace id",
  );
  assert.equal(resolveApprovalRule([legacy], { connector: GMAIL_SEND }), undefined);
});

test("natural-language rules are for Bots, matched by their owner only", () => {
  const mine = rule({ kind: "text", text: "book a flight" }, "ask", { kind: "bot", botId: "ada" });
  const all = rule({ kind: "text", text: "post on social media" }, "block");
  assert.equal(resolveApprovalRule([mine, all], { tool: "book a flight" }), undefined);
  assert.deepEqual(
    approvalTextRulesFor([mine, all], "ada").map((entry) => entry.id),
    [mine.id, all.id],
  );
  assert.deepEqual(
    approvalTextRulesFor([mine, all], "jo").map((entry) => entry.id),
    [all.id],
  );
});

test("a stored document never widens: words cannot allow, Do it myself needs an Ask rule in words, duplicates keep the stricter rule", () => {
  const document = normalizeApprovalRulesDocument({
    version: 1,
    rules: [
      {
        id: "a",
        target: { kind: "text", text: "book a flight" },
        decision: "allow",
        owner: MAC,
        createdAt: "2026-11-12T00:00:00Z",
      },
      {
        id: "b",
        target: { kind: "tool", tool: "browser_click" },
        decision: "ask",
        owner: MAC,
        handOff: true,
        createdAt: "2026-11-12T00:00:00Z",
      },
      {
        id: "c",
        target: { kind: "site", host: "WWW.Shop.Example" },
        decision: "allow",
        owner: MAC,
        createdAt: "2026-11-12T00:00:00Z",
      },
      {
        id: "d",
        target: { kind: "site", host: "shop.example" },
        decision: "block",
        owner: MAC,
        createdAt: "2026-11-12T00:00:00Z",
      },
      {
        id: "e",
        target: { kind: "tool", tool: "x" },
        decision: "allow",
        owner: { kind: "team" },
        createdAt: "2026-11-12T00:00:00Z",
      },
      {
        id: "f",
        target: { kind: "text", text: "pay‮a bill" },
        decision: "ask",
        owner: MAC,
        createdAt: "2026-11-12T00:00:00Z",
      },
    ],
  });
  assert.deepEqual(
    document.rules.map((entry) => [entry.id, entry.decision, entry.handOff ?? false]),
    [
      ["b", "ask", false],
      ["c", "block", false],
    ],
  );
  assert.deepEqual(document.rules[1]!.target, { kind: "site", host: "shop.example" });
  assert.deepEqual(normalizeApprovalRulesDocument({ version: 2, rules: [] }).rules, []);
});

test("the book adds one rule per owner and target, changes and removes it, and keeps its cap", async () => {
  let id = 0;
  const book = new ApprovalRuleBook(
    memoryApprovalRuleStore(),
    () => new Date("2026-11-12T10:00:00Z"),
    () => `id${++id}`,
  );
  let changes = 0;
  book.onChange(() => (changes += 1));
  const first = await book.add({
    target: { kind: "site", host: "shop.example" },
    decision: "allow",
    owner: MAC,
  });
  const again = await book.add({
    target: { kind: "site", host: "shop.example" },
    decision: "block",
    owner: MAC,
  });
  assert.equal(again.id, first.id);
  assert.equal((await book.list()).length, 1);
  assert.equal((await book.list())[0]!.decision, "block");
  const words = await book.add({
    target: { kind: "text", text: "book a flight" },
    decision: "ask",
    owner: MAC,
    handOff: true,
  });
  assert.equal(words.handOff, true);
  assert.equal(await book.change(words.id, { decision: "block" }), true);
  assert.equal(
    (await book.list()).find((entry) => entry.id === words.id)?.handOff,
    undefined,
    "Block clears Do it myself",
  );
  await assert.rejects(book.change(words.id, { decision: "allow" }));
  await assert.rejects(
    book.change(first.id, { handOff: true }),
    /Always ask rule in your own words/u,
  );
  assert.equal(await book.remove(first.id), true);
  assert.equal(await book.remove(first.id), false);
  assert.equal(changes, 5, "three adds, one change, one removal");

  const full = new ApprovalRuleBook(memoryApprovalRuleStore(), undefined, () => `x${++id}`);
  for (let index = 0; index < 500; index += 1)
    await full.add({ target: { kind: "tool", tool: `t${index}` }, decision: "ask", owner: MAC });
  await assert.rejects(
    full.add({ target: { kind: "tool", tool: "one-more" }, decision: "ask", owner: MAC }),
    ApprovalRuleLimitError,
  );
});

test("the book forgets a deleted owner's rules and nobody else's", async () => {
  const book = new ApprovalRuleBook(memoryApprovalRuleStore());
  await book.add({
    target: { kind: "tool", tool: "browser_click" },
    decision: "block",
    owner: { kind: "bot", botId: "ada" },
  });
  await book.add({
    target: { kind: "tool", tool: "browser_click" },
    decision: "block",
    owner: { kind: "bot", botId: "jo" },
  });
  await book.add({
    target: { kind: "tool", tool: "browser_click" },
    decision: "allow",
    owner: MAC,
  });
  assert.equal(await book.forgetOwner({ kind: "bot", botId: "ada" }), 1);
  assert.deepEqual(
    (await book.list()).map((entry) => entry.owner),
    [{ kind: "bot", botId: "jo" }, MAC],
  );
});

test("Add and Change inputs are strict: no Bot owner from the page, no allow in words, no unknown fields", () => {
  assert.deepEqual(
    parseApprovalRuleAddInput({
      target: { kind: "site", host: "https://www.Shop.example/cart" },
      decision: "block",
    }),
    {
      target: { kind: "site", host: "shop.example" },
      decision: "block",
    },
  );
  for (const input of [
    { target: { kind: "text", text: "book a flight" }, decision: "allow" },
    {
      target: { kind: "tool", tool: "browser_click" },
      decision: "allow",
      owner: { kind: "bot", botId: "ada" },
    },
    { target: { kind: "tool", tool: "browser_click" }, decision: "allow", scope: "everything" },
    { target: { kind: "site", host: "localhost" }, decision: "allow" },
    { target: { kind: "tool", tool: "a b" }, decision: "allow" },
    // Disclosure tools ask in every mode: no rule may allow them.
    { target: { kind: "tool", tool: "share_image" }, decision: "allow" },
    { target: { kind: "tool", tool: "generate_image" }, decision: "allow" },
  ]) {
    assert.throws(() => parseApprovalRuleAddInput(input), Error, JSON.stringify(input));
  }
  assert.throws(() => parseApprovalRuleChangeInput({ ref: { source: "rule", id: "r1" } }));
  assert.throws(() =>
    parseApprovalRuleChangeInput({
      ref: { source: "bot-allow", botId: "ada", entryId: "e", extra: 1 },
      decision: "ask",
    }),
  );
  assert.deepEqual(
    parseApprovalRuleChangeInput({
      ref: { source: "workspace-mac", workspaceId: "w1", grant: "shell" },
      decision: "ask",
    }),
    {
      ref: { source: "workspace-mac", workspaceId: "w1", grant: "shell" },
      decision: "ask",
    },
  );
});

// The gate's three rule steps, written out from the plan.
const SEND: GateAction = { toolName: "gmail_send_email", consequential: true };
const READ: GateAction = { toolName: "gmail_list_threads" };
const SHELL: GateAction = {
  toolName: "run_command",
  consequential: true,
  mac: true,
  macClass: "shell",
};
const SHARE: GateAction = { toolName: "share_image", explicitOnly: true };
const short = (mode: ApprovalMode, action: GateAction) => {
  const decision = planActionGate({ surface: "workspace", access: "ask", mode }, action);
  return decision.outcome === "block"
    ? `block:${decision.reason}`
    : decision.outcome === "allow"
      ? `allow:${decision.via ?? decision.step}`
      : `${decision.outcome}@${decision.step}`;
};

test("gate: a Block rule refuses in every mode, before explicit-only and the Mac", () => {
  for (const mode of ["ask", "auto", "never"] as const) {
    for (const action of [SEND, READ, SHELL, SHARE, { ...SHELL, macGranted: true }]) {
      assert.equal(
        short(mode, { ...action, pageRule: "block" }),
        "block:rule",
        `${mode} ${action.toolName}`,
      );
    }
  }
});

test("gate: an Ask rule asks in Ask and Auto, even for a read, and does not apply in Never ask", () => {
  assert.equal(short("ask", { ...READ, pageRule: "ask" }), "ask@ask-rule");
  assert.equal(
    short("auto", { ...SEND, pageRule: "ask" }),
    "ask@ask-rule",
    "never judged into running",
  );
  assert.equal(short("never", { ...SEND, pageRule: "ask" }), "allow:never-ask");
  assert.equal(
    short("ask", { ...SHELL, macGranted: true, pageRule: "ask" }),
    "ask@ask-rule",
    "asks even where the workspace allowed the shell",
  );
  assert.equal(short("never", SHARE), "ask@explicit-only");
  assert.equal(
    short("never", { ...SHARE, pageRule: "allow" }),
    "ask@explicit-only",
    "an Allow rule never skips an explicit-only card",
  );
  const routine = planActionGate(
    { surface: "bot", access: "ask", mode: "ask", attendance: "routine" },
    { ...READ, pageRule: "ask" },
  );
  assert.equal(routine.outcome === "block" && routine.reason, "unattended-rule");
});

test("gate: an Allow rule runs a consequential action without a card, but never the person's Mac", () => {
  assert.equal(short("ask", { ...SEND, pageRule: "allow" }), "allow:rule");
  assert.equal(short("auto", { ...SEND, pageRule: "allow" }), "allow:rule");
  assert.equal(short("ask", { ...SHELL, pageRule: "allow" }), "ask@consequential");
  assert.equal(short("auto", { ...SHELL, pageRule: "allow" }), "ask@consequential");
  assert.equal(
    short("ask", { ...SEND, rule: { behavior: "hand_off", locked: true }, pageRule: "allow" }),
    "hand-off@money",
    "money stays with the person",
  );
  assert.equal(
    short("ask", { ...SEND, rule: { behavior: "ask", locked: false }, pageRule: "allow" }),
    "ask@ask-rule",
    "a Bot's own Ask first rule still asks",
  );
});

async function rulesDir(t: TestContext, contents?: string) {
  const dir = await temporaryDirectory(t, "approval-rules-file-");
  if (contents !== undefined) await writeFile(path.join(dir, "approval-rules.json"), contents);
  return dir;
}

const BLOCK_BANK = {
  id: "r1",
  target: { kind: "site", host: "bank.example" },
  decision: "block",
  owner: MAC,
  createdAt: "2026-11-12T00:00:00.000Z",
};

for (const [name, contents] of [
  ["a file that doesn't parse", `{"version":1,"rules":[${JSON.stringify(BLOCK_BANK)}`],
  ["a file from a newer Aiden", JSON.stringify({ version: 2, rules: [BLOCK_BANK], groups: [] })],
  [
    "a file holding a rule this Aiden can't read",
    JSON.stringify({
      version: 1,
      rules: [BLOCK_BANK, { ...BLOCK_BANK, id: "r2", target: { kind: "app", app: "Mail" } }],
    }),
  ],
] as const) {
  test(`${name} is never read around or written over, until the person sets it aside`, async (t) => {
    const dir = await rulesDir(t, contents);
    const book = new ApprovalRuleBook(
      fileApprovalRuleStore(
        () => dir,
        () => new Date("2026-11-12T10:00:00Z"),
      ),
    );
    await assert.rejects(
      book.list(),
      ApprovalRulesUnreadableError,
      "no rule list: its Blocks may be the ones missing",
    );
    assert.equal(await book.readable(), false);
    await assert.rejects(
      book.add({ target: { kind: "tool", tool: "browser_click" }, decision: "allow", owner: MAC }),
    );
    await book.refresh();
    await assert.rejects(
      book.list(),
      ApprovalRulesUnreadableError,
      "Try again reads the same file the same way",
    );
    assert.equal(
      await readFile(path.join(dir, "approval-rules.json"), "utf8"),
      contents,
      "the file is untouched",
    );

    await book.setAside();
    assert.deepEqual(await book.list(), []);
    const aside = (await readdir(dir)).filter((file) =>
      file.startsWith("approval-rules.json.unreadable-"),
    );
    assert.equal(aside.length, 1);
    assert.equal(
      await readFile(path.join(dir, aside[0]!), "utf8"),
      contents,
      "the bytes are kept beside it",
    );
    await book.add({
      target: { kind: "site", host: "bank.example" },
      decision: "block",
      owner: MAC,
    });
    assert.deepEqual(
      (await new ApprovalRuleBook(fileApprovalRuleStore(() => dir)).list()).map(
        (entry) => entry.decision,
      ),
      ["block"],
    );
  });
}

test("a readable file is never set aside, and its rules come back on the next launch", async (t) => {
  const dir = await rulesDir(t, JSON.stringify({ version: 1, rules: [BLOCK_BANK] }));
  const book = new ApprovalRuleBook(fileApprovalRuleStore(() => dir));
  await book.setAside();
  assert.deepEqual(
    (await book.list()).map((entry) => entry.target),
    [{ kind: "site", host: "bank.example" }],
  );
  assert.deepEqual(await readdir(dir), ["approval-rules.json"]);
});

test("the book refuses a rule it couldn't read back, so nothing it saves is lost on the next launch", async () => {
  const book = new ApprovalRuleBook(memoryApprovalRuleStore());
  for (const target of [
    { kind: "text", text: "pay \u202Ea bill" },
    { kind: "text", text: "x".repeat(121) },
    { kind: "site", host: "localhost" },
    { kind: "tool", tool: "create event" },
  ] as ApprovalRuleTarget[]) {
    await assert.rejects(
      book.add({ target, decision: "block", owner: MAC }),
      /can’t be saved/u,
      JSON.stringify(target),
    );
  }
  const family = await book.add({
    target: { kind: "text", text: "message my family 👩‍👧" },
    decision: "block",
    owner: MAC,
  });
  assert.deepEqual(family.target, { kind: "text", text: "message my family 👩‍👧" });
  const long = await book.add({
    target: { kind: "text", text: "🛫".repeat(120) },
    decision: "ask",
    owner: MAC,
  });
  assert.equal(
    [...(long.target as { text: string }).text].length,
    120,
    "counted in characters, as a Bot's editor counts",
  );
});

test("gate: a rules file that can't be read asks once in every mode, and an unattended run refuses", () => {
  for (const mode of ["ask", "auto", "never"] as const) {
    assert.equal(short(mode, { ...READ, pageRule: "unreadable" }), "ask@explicit-only", mode);
    assert.equal(short(mode, { ...SEND, pageRule: "unreadable" }), "ask@explicit-only", mode);
  }
  const routine = planActionGate(
    { surface: "bot", access: "ask", mode: "never", attendance: "routine" },
    { ...READ, pageRule: "unreadable" },
  );
  assert.equal(routine.outcome, "block");
});

function workspaceRecord(
  id: string,
  folderPath: string,
  managedWorktree?: Workspace["managedWorktree"],
): Workspace {
  return {
    id,
    name: id,
    folderPath,
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
    ...(managedWorktree ? { managedWorktree } : {}),
  };
}

function managedRecord(
  repositoryPath: string,
  worktreePath: string,
  sourceWorkspaceId?: string,
): NonNullable<Workspace["managedWorktree"]> {
  return {
    ...(sourceWorkspaceId ? { sourceWorkspaceId } : {}),
    repositoryPath,
    worktreePath,
    branch: "feat/test",
    createdFromHead: "a".repeat(40),
  };
}

test("a managed worktree inherits its source workspace's Block and Ask rules, never its Allow rules", () => {
  const sourceBlock = rule({ kind: "tool", tool: "run_command" }, "block", {
    kind: "workspace",
    workspaceId: "ws-source",
  });
  const sourceAsk = rule({ kind: "tool", tool: "read_file" }, "ask", {
    kind: "workspace",
    workspaceId: "ws-source",
  });
  const worktreeAllowCmd = rule({ kind: "tool", tool: "run_command" }, "allow", {
    kind: "workspace",
    workspaceId: "ws-wt",
  });
  const worktreeAllowRead = rule({ kind: "tool", tool: "read_file" }, "allow", {
    kind: "workspace",
    workspaceId: "ws-wt",
  });
  const worktreeSubject = { workspaceId: "ws-wt", sourceWorkspaceId: "ws-source" };

  // Source Block beats worktree Allow.
  assert.equal(
    resolveApprovalRule([sourceBlock, worktreeAllowCmd], {
      tool: "run_command",
      ...worktreeSubject,
    })?.decision,
    "block",
  );

  // Source Ask beats worktree Allow at equal specificity.
  assert.equal(
    resolveApprovalRule([sourceAsk, worktreeAllowRead], {
      tool: "read_file",
      ...worktreeSubject,
    })?.decision,
    "ask",
  );

  // Source Ask beats a more specific worktree Allow (e.g. site Allow vs tool Ask).
  const sourceBrowserAsk = rule({ kind: "tool", tool: "browser_click" }, "ask", {
    kind: "workspace",
    workspaceId: "ws-source",
  });
  const worktreeSiteAllow = rule({ kind: "site", host: "example.com" }, "allow", {
    kind: "workspace",
    workspaceId: "ws-wt",
  });
  assert.equal(
    resolveApprovalRule([sourceBrowserAsk, worktreeSiteAllow], {
      tool: "browser_click",
      host: "www.example.com",
      ...worktreeSubject,
    })?.decision,
    "ask",
  );

  // Source's own Allow is not inherited, so it does not mask its Ask either.
  const sourceSiteAllow = rule({ kind: "site", host: "example.com" }, "allow", {
    kind: "workspace",
    workspaceId: "ws-source",
  });
  assert.equal(
    resolveApprovalRule([sourceBrowserAsk, sourceSiteAllow], {
      tool: "browser_click",
      host: "www.example.com",
      ...worktreeSubject,
    })?.decision,
    "ask",
  );

  // Worktree Ask still applies over an (uninherited) source Allow.
  const sourceAllowRead = rule({ kind: "tool", tool: "read_file" }, "allow", {
    kind: "workspace",
    workspaceId: "ws-source",
  });
  const worktreeAskRead = rule({ kind: "tool", tool: "read_file" }, "ask", {
    kind: "workspace",
    workspaceId: "ws-wt",
  });
  assert.equal(
    resolveApprovalRule([sourceAllowRead, worktreeAskRead], {
      tool: "read_file",
      ...worktreeSubject,
    })?.decision,
    "ask",
  );

  // A source Allow is never inherited: it neither runs card-free in the
  // worktree nor overrides a Mac Ask or the worktree's own rules.
  const macAskRead = rule({ kind: "tool", tool: "read_file" }, "ask", MAC);
  assert.equal(
    resolveApprovalRule([sourceAllowRead], { tool: "read_file", ...worktreeSubject }),
    undefined,
  );
  assert.equal(
    resolveApprovalRule([macAskRead, sourceAllowRead], {
      tool: "read_file",
      ...worktreeSubject,
    })?.rule.id,
    macAskRead.id,
  );
  assert.equal(
    resolveApprovalRule([worktreeAllowRead], { tool: "read_file", ...worktreeSubject })?.decision,
    "allow",
    "a worktree keeps its own permissive rule",
  );

  // The source workspace still uses its own Allow rule directly.
  assert.equal(
    resolveApprovalRule([sourceAllowRead], {
      tool: "read_file",
      workspaceId: "ws-source",
    })?.decision,
    "allow",
  );

  // A source Allow on a consequential connector call does not auto-run it in
  // a worktree: with no rule answering there, the gate still asks.
  const sourceSendAllow = rule({ kind: "connector-tool", ...GMAIL_SEND }, "allow", {
    kind: "workspace",
    workspaceId: "ws-source",
  });
  const sendPageRule = resolveApprovalRule([sourceSendAllow], {
    connector: GMAIL_SEND,
    ...worktreeSubject,
  })?.decision;
  assert.equal(sendPageRule, undefined);
  assert.equal(
    short("ask", { ...SEND, ...(sendPageRule ? { pageRule: sendPageRule } : {}) }),
    "ask@consequential",
  );
});

test("resolvePageRuleWithSource inherits restrictive source rules and fails closed when a worktree root is unresolved", async () => {
  const sourceBlock = rule({ kind: "tool", tool: "run_command" }, "block", {
    kind: "workspace",
    workspaceId: "ws-source",
  });
  const sourceAllow = rule({ kind: "tool", tool: "read_file" }, "allow", {
    kind: "workspace",
    workspaceId: "ws-source",
  });
  const subject = { workspaceId: "ws-wt" };

  assert.equal(
    await resolvePageRuleWithSource(
      [sourceBlock, sourceAllow],
      { tool: "run_command", ...subject },
      async () => ({
        status: "resolved",
        workspaceId: "ws-source",
      }),
    ),
    "block",
  );
  assert.equal(
    await resolvePageRuleWithSource([sourceAllow], { tool: "read_file", ...subject }, async () => ({
      status: "resolved",
      workspaceId: "ws-source",
    })),
    undefined,
    "source Allow is not inherited",
  );
  assert.equal(
    await resolvePageRuleWithSource(
      [sourceBlock],
      { tool: "run_command", ...subject },
      async () => ({
        status: "unresolved",
      }),
    ),
    "unreadable",
    "a worktree with no resolvable root asks rather than assuming no rules",
  );
  assert.equal(
    await resolvePageRuleWithSource(
      [sourceBlock],
      { tool: "run_command", ...subject },
      async () => ({
        status: "not-worktree",
      }),
    ),
    undefined,
  );
});

test("resolveWorktreeSourceWorkspace validates persisted ids and falls back to canonical repository matching", async () => {
  const source = workspaceRecord("ws-source", "/repos/project");
  const linkedWorktree = workspaceRecord(
    "ws-wt-linked",
    "/worktrees/a",
    managedRecord("/repos/project", "/worktrees/a", "ws-source"),
  );
  const legacyWorktree = workspaceRecord(
    "ws-wt-legacy",
    "/worktrees/legacy",
    managedRecord("/repos/project/", "/worktrees/legacy"),
  );
  const all = [source, linkedWorktree, legacyWorktree];
  let listCalls = 0;
  const lookup = {
    getWorkspace: async (id: string) => all.find((w) => w.id === id),
    listWorkspaces: async () => {
      listCalls += 1;
      return all;
    },
  };

  assert.deepEqual(await resolveWorktreeSourceWorkspace("ws-source", lookup), {
    status: "not-worktree",
  });
  assert.deepEqual(await resolveWorktreeSourceWorkspace("ws-wt-linked", lookup), {
    status: "resolved",
    workspaceId: "ws-source",
  });
  assert.equal(listCalls, 0, "persisted sourceWorkspaceId avoids listing all workspaces");
  assert.deepEqual(await resolveWorktreeSourceWorkspace("ws-wt-legacy", lookup), {
    status: "resolved",
    workspaceId: "ws-source",
  });
  assert.equal(listCalls, 1, "legacy record falls back to repository matching");
  assert.equal(await resolveWorktreeSourceWorkspaceId("ws-wt-legacy", lookup), "ws-source");
});

test("legacy path matching resolves a subdirectory-rooted workspace and never binds to the repository root workspace", async () => {
  const root = workspaceRecord("ws-root", "/repos/project");
  const web = workspaceRecord("ws-web", "/repos/project/packages/web");
  const nestedWorktree = workspaceRecord(
    "ws-wt-web",
    "/worktrees/a/packages/web",
    managedRecord("/repos/project/", "/worktrees/a"),
  );
  const rootWorktree = workspaceRecord(
    "ws-wt-root",
    "/worktrees/a",
    managedRecord("/repos/project", "/worktrees/a"),
  );
  const all = [root, web, nestedWorktree, rootWorktree];
  const lookup = {
    getWorkspace: async (id: string) => all.find((w) => w.id === id),
    listWorkspaces: async () => all,
  };

  assert.deepEqual(await resolveWorktreeSourceWorkspace("ws-wt-web", lookup), {
    status: "resolved",
    workspaceId: "ws-web",
  });
  assert.deepEqual(await resolveWorktreeSourceWorkspace("ws-wt-root", lookup), {
    status: "resolved",
    workspaceId: "ws-root",
  });
});

test("nested legacy worktrees, dangling ids, self ids and cycles resolve to the root or fail closed", async () => {
  const root = workspaceRecord("ws-root", "/repos/project");
  const legacyParent = workspaceRecord(
    "ws-legacy-parent",
    "/worktrees/legacy",
    managedRecord("/repos/project", "/worktrees/legacy"),
  );
  const nestedFromLegacy = workspaceRecord(
    "ws-nested-from-legacy",
    "/worktrees/nested",
    managedRecord("/repos/project", "/worktrees/nested", "ws-legacy-parent"),
  );
  const nestedLegacy = workspaceRecord(
    "ws-nested-legacy",
    "/worktrees/nested-legacy",
    managedRecord("/repos/project", "/worktrees/nested-legacy"),
  );
  const danglingWithRoot = workspaceRecord(
    "ws-dangling-with-root",
    "/worktrees/dangling-root",
    managedRecord("/repos/project", "/worktrees/dangling-root", "ws-gone"),
  );
  const dangling = workspaceRecord(
    "ws-dangling",
    "/worktrees/dangling",
    managedRecord("/repos/other", "/worktrees/dangling", "ws-gone"),
  );
  const selfParent = workspaceRecord(
    "ws-self",
    "/worktrees/self",
    managedRecord("/repos/other", "/worktrees/self", "ws-self"),
  );
  const cycleA = workspaceRecord(
    "ws-cycle-a",
    "/worktrees/cycle-a",
    managedRecord("/repos/cycle", "/worktrees/cycle-a", "ws-cycle-b"),
  );
  const cycleB = workspaceRecord(
    "ws-cycle-b",
    "/worktrees/cycle-b",
    managedRecord("/repos/cycle", "/worktrees/cycle-b", "ws-cycle-a"),
  );
  const all = [
    root,
    legacyParent,
    nestedFromLegacy,
    nestedLegacy,
    danglingWithRoot,
    dangling,
    selfParent,
    cycleA,
    cycleB,
  ];
  const lookup = {
    getWorkspace: async (id: string) => all.find((w) => w.id === id),
    listWorkspaces: async () => all,
  };

  assert.deepEqual(await resolveWorktreeSourceWorkspace("ws-nested-from-legacy", lookup), {
    status: "resolved",
    workspaceId: "ws-root",
  });
  assert.deepEqual(await resolveWorktreeSourceWorkspace("ws-nested-legacy", lookup), {
    status: "resolved",
    workspaceId: "ws-root",
  });
  assert.deepEqual(await resolveWorktreeSourceWorkspace("ws-dangling-with-root", lookup), {
    status: "resolved",
    workspaceId: "ws-root",
  });
  for (const id of ["ws-dangling", "ws-self", "ws-cycle-a", "ws-cycle-b"]) {
    assert.deepEqual(
      await resolveWorktreeSourceWorkspace(id, lookup),
      { status: "unresolved" },
      id,
    );
    assert.equal(await resolveWorktreeSourceWorkspaceId(id, lookup), undefined, id);
  }
});

test(
  "legacy path matching normalizes symlinks and path spelling for subdirectory workspaces",
  { skip: process.platform === "win32" },
  async (t) => {
    const base = await temporaryDirectory(t, "worktree-source-symlink-");
    const repo = path.join(base, "repo");
    const web = path.join(repo, "packages", "web");
    const alias = path.join(base, "alias");
    const worktree = path.join(base, "worktrees", "a");
    const worktreeWeb = path.join(worktree, "packages", "web");
    await mkdir(web, { recursive: true });
    await mkdir(worktreeWeb, { recursive: true });
    await symlink(repo, alias);
    const root = workspaceRecord("ws-root", repo);
    const webSource = workspaceRecord("ws-web", path.join(alias, "packages", "web"));
    const legacyWorktree = workspaceRecord(
      "ws-wt",
      worktreeWeb,
      managedRecord(`${alias}/`, worktree),
    );
    const all = [root, webSource, legacyWorktree];
    const lookup = {
      getWorkspace: async (id: string) => all.find((w) => w.id === id),
      listWorkspaces: async () => all,
    };
    assert.deepEqual(await resolveWorktreeSourceWorkspace("ws-wt", lookup), {
      status: "resolved",
      workspaceId: "ws-web",
    });
  },
);

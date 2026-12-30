import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import {
  hasPendingMcpCredentialCleanupFile,
  hasPendingWorktreeDeletionJournals,
  hasPersistedBotBubblesFile,
  hasPersistedScheduleState,
  hasPiCompactionSessionState,
  hasSubagentStartupState,
  isEmptyChatMigrationCompleted,
} from "./startup-fast-path-checks.js";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

async function makeTempUserData(prefix: string): Promise<string> {
  return fs.mkdtemp(path.join(os.tmpdir(), prefix));
}

test("hasSubagentStartupState skips empty or missing dirs and fails closed on entries or symlinks", async (t) => {
  const userData = await makeTempUserData("aiden-fastpath-subagent-");
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  assert.equal(await hasSubagentStartupState(userData), false);

  await fs.mkdir(path.join(userData, "subagent-runs"), { recursive: true });
  await fs.mkdir(path.join(userData, "subagent-runs-v2"), { recursive: true });
  await fs.mkdir(path.join(userData, "subagent-worktrees-meta"), { recursive: true });
  assert.equal(await hasSubagentStartupState(userData), false);

  const v2File = path.join(userData, "subagent-runs-v2", "runs.json");
  await fs.writeFile(v2File, "{}", "utf8");
  assert.equal(await hasSubagentStartupState(userData), true);
  await fs.unlink(v2File);
  assert.equal(await hasSubagentStartupState(userData), false);

  const metaFile = path.join(userData, "subagent-worktrees-meta", "subagent-worktrees.json");
  await fs.writeFile(metaFile, "{}", "utf8");
  assert.equal(await hasSubagentStartupState(userData), true);
  await fs.unlink(metaFile);

  await fs.rmdir(path.join(userData, "subagent-runs"));
  await fs.symlink(path.join(userData, "nonexistent-target"), path.join(userData, "subagent-runs"));
  assert.equal(await hasSubagentStartupState(userData), true);
});

test("isEmptyChatMigrationCompleted returns true only for safe regular complete receipts without recovery files", async (t) => {
  const userData = await makeTempUserData("aiden-fastpath-empty-chat-");
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  const marker = path.join(userData, "empty-workspace-chats-migration-v1.json");
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);

  await fs.writeFile(marker, "{corrupt", "utf8");
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);

  await fs.writeFile(marker, JSON.stringify({ version: 1, pending: [], complete: false }), "utf8");
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);

  await fs.writeFile(
    marker,
    JSON.stringify({ version: 1, pending: ["chat-1"], complete: true }),
    "utf8",
  );
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);

  await fs.writeFile(marker, JSON.stringify({ version: 1, pending: [], complete: true }), "utf8");
  assert.equal(await isEmptyChatMigrationCompleted(userData), true);

  const held = path.join(
    userData,
    ".empty-workspace-chats-migration-v1.json.absent.11111111-1111-4111-8111-111111111111.held",
  );
  await fs.writeFile(held, "{}", "utf8");
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);
  await fs.unlink(held);
  assert.equal(await isEmptyChatMigrationCompleted(userData), true);

  const externalTarget = path.join(userData, "target.json");
  await fs.writeFile(
    externalTarget,
    JSON.stringify({ version: 1, pending: [], complete: true }),
    "utf8",
  );
  await fs.unlink(marker);
  await fs.symlink(externalTarget, marker);
  assert.equal(await isEmptyChatMigrationCompleted(userData), false);
});

test("hasPendingWorktreeDeletionJournals detects root, managed, and unsafe states fail-closed", async (t) => {
  const userData = await makeTempUserData("aiden-fastpath-worktree-");
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  assert.equal(await hasPendingWorktreeDeletionJournals(userData, []), false);

  const repoDir = path.join(userData, "worktrees", "repo-a");
  await fs.mkdir(repoDir, { recursive: true });
  assert.equal(await hasPendingWorktreeDeletionJournals(userData, []), false);

  const journalFile = path.join(repoDir, ".aiden-removing-deadbeef.json");
  await fs.writeFile(journalFile, "{}", "utf8");
  assert.equal(await hasPendingWorktreeDeletionJournals(userData, []), true);
  await fs.unlink(journalFile);
  assert.equal(await hasPendingWorktreeDeletionJournals(userData, []), false);

  const customWorktreeParent = path.join(userData, "custom-worktrees");
  await fs.mkdir(customWorktreeParent, { recursive: true });
  const workspace = {
    managedWorktree: {
      worktreePath: path.join(customWorktreeParent, "wt-1"),
      worktreeGitDir: path.join(userData, "git-meta", "wt-1"),
      ownershipToken: "tok-1",
    },
  };
  assert.equal(await hasPendingWorktreeDeletionJournals(userData, [workspace]), false);

  await fs.writeFile(path.join(customWorktreeParent, ".aiden-removing-tok-1.json"), "{}", "utf8");
  assert.equal(await hasPendingWorktreeDeletionJournals(userData, [workspace]), true);
});

test("hasPendingMcpCredentialCleanupFile skips only ENOENT and fails closed on files, symlinks, or errors", async (t) => {
  const userData = await makeTempUserData("aiden-fastpath-mcp-cleanup-");
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  assert.equal(await hasPendingMcpCredentialCleanupFile(userData), false);

  const journalPath = path.join(userData, "pending-mcp-credential-cleanup.json");
  await fs.writeFile(journalPath, "{}", "utf8");
  assert.equal(await hasPendingMcpCredentialCleanupFile(userData), true);
  await fs.unlink(journalPath);
  assert.equal(await hasPendingMcpCredentialCleanupFile(userData), false);

  await fs.symlink(path.join(userData, "dangling"), journalPath);
  assert.equal(await hasPendingMcpCredentialCleanupFile(userData), true);

  // Passing a regular file as userDataPath triggers ENOTDIR -> must fail closed.
  const fileAsDir = path.join(userData, "not-a-dir");
  await fs.writeFile(fileAsDir, "x", "utf8");
  assert.equal(await hasPendingMcpCredentialCleanupFile(fileAsDir), true);
});

test("hasPiCompactionSessionState skips missing or empty dirs and fails closed on entries, symlinks, or errors", async (t) => {
  const userData = await makeTempUserData("aiden-fastpath-pi-compaction-");
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  assert.equal(await hasPiCompactionSessionState(userData), false);

  const sessionsDir = path.join(userData, "pi-compaction-sessions");
  await fs.mkdir(sessionsDir, { recursive: true });
  assert.equal(await hasPiCompactionSessionState(userData), false);

  const indexFile = path.join(sessionsDir, "aiden-journal-index.json");
  await fs.writeFile(indexFile, "{}", "utf8");
  assert.equal(await hasPiCompactionSessionState(userData), true);
  await fs.unlink(indexFile);
  assert.equal(await hasPiCompactionSessionState(userData), false);

  await fs.rmdir(sessionsDir);
  await fs.symlink(path.join(userData, "missing-target"), sessionsDir);
  assert.equal(await hasPiCompactionSessionState(userData), true);
  await fs.unlink(sessionsDir);

  await fs.writeFile(sessionsDir, "unexpected-file", "utf8");
  assert.equal(await hasPiCompactionSessionState(userData), true);

  const fileAsDir = path.join(userData, "not-a-dir");
  await fs.writeFile(fileAsDir, "x", "utf8");
  assert.equal(await hasPiCompactionSessionState(fileAsDir), true);
});

test("hasPersistedBotBubblesFile skips only ENOENT and fails closed on files, symlinks, or errors", async (t) => {
  const userData = await makeTempUserData("aiden-fastpath-bot-bubbles-");
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  assert.equal(await hasPersistedBotBubblesFile(userData), false);

  const bubblesPath = path.join(userData, "bot-bubbles.json");
  await fs.writeFile(bubblesPath, "{}", "utf8");
  assert.equal(await hasPersistedBotBubblesFile(userData), true);
  await fs.unlink(bubblesPath);
  assert.equal(await hasPersistedBotBubblesFile(userData), false);

  await fs.symlink(path.join(userData, "dangling"), bubblesPath);
  assert.equal(await hasPersistedBotBubblesFile(userData), true);

  const fileAsDir = path.join(userData, "not-a-dir");
  await fs.writeFile(fileAsDir, "x", "utf8");
  assert.equal(await hasPersistedBotBubblesFile(fileAsDir), true);
});

test("hasPersistedScheduleState skips absent or empty schedules and fails closed on tasks, ledgers, triggers, or errors", async (t) => {
  const userData = await makeTempUserData("aiden-fastpath-schedule-");
  t.after(() => fs.rm(userData, { recursive: true, force: true }));

  assert.equal(await hasPersistedScheduleState(path.join(userData, "missing-dir")), false);
  assert.equal(await hasPersistedScheduleState(userData), false);

  // Empty schedules.json (both v1 envelope and legacy bare array) can skip startup.
  const schedulesPath = path.join(userData, "schedules.json");
  await fs.writeFile(schedulesPath, JSON.stringify({ version: 1, tasks: [] }), "utf8");
  assert.equal(await hasPersistedScheduleState(userData), false);

  await fs.writeFile(schedulesPath, "[]", "utf8");
  assert.equal(await hasPersistedScheduleState(userData), false);

  // Non-empty tasks load schedules.
  await fs.writeFile(schedulesPath, JSON.stringify({ version: 1, tasks: [{ id: "t1" }] }), "utf8");
  assert.equal(await hasPersistedScheduleState(userData), true);

  await fs.writeFile(schedulesPath, JSON.stringify([{ id: "t1" }]), "utf8");
  assert.equal(await hasPersistedScheduleState(userData), true);

  // Corrupt JSON, future schema versions, and symlinks fail closed.
  await fs.writeFile(schedulesPath, "{corrupt", "utf8");
  assert.equal(await hasPersistedScheduleState(userData), true);

  await fs.writeFile(schedulesPath, JSON.stringify({ version: 2, tasks: [] }), "utf8");
  assert.equal(await hasPersistedScheduleState(userData), true);

  const realTarget = path.join(userData, "empty-schedules.json");
  await fs.writeFile(realTarget, JSON.stringify({ version: 1, tasks: [] }), "utf8");
  await fs.unlink(schedulesPath);
  await fs.symlink(realTarget, schedulesPath);
  assert.equal(await hasPersistedScheduleState(userData), true);
  await fs.unlink(schedulesPath);
  await fs.unlink(realTarget);
  assert.equal(await hasPersistedScheduleState(userData), false);

  // Run ledgers, backups, trigger stores, and check-state dirs fail closed.
  for (const artifact of [
    "schedule-runs-v1.sqlite",
    "schedule-runs-v1.sqlite-wal",
    "schedule-runs.json",
    "schedules.json.last-good",
    "schedules.json.v1",
    "scheduled-task-triggers.json",
  ]) {
    const artifactPath = path.join(userData, artifact);
    await fs.writeFile(artifactPath, "{}", "utf8");
    assert.equal(await hasPersistedScheduleState(userData), true, artifact);
    await fs.unlink(artifactPath);
    assert.equal(await hasPersistedScheduleState(userData), false, artifact);
  }

  const checkStateDir = path.join(userData, "scheduled-task-check-state");
  await fs.mkdir(checkStateDir, { recursive: true });
  assert.equal(await hasPersistedScheduleState(userData), false);
  await fs.writeFile(path.join(checkStateDir, "task-1.json"), "{}", "utf8");
  assert.equal(await hasPersistedScheduleState(userData), true);
  await fs.rm(checkStateDir, { recursive: true, force: true });
  assert.equal(await hasPersistedScheduleState(userData), false);

  // ENOTDIR fails closed.
  const fileAsDir = path.join(userData, "not-a-dir");
  await fs.writeFile(fileAsDir, "x", "utf8");
  assert.equal(await hasPersistedScheduleState(fileAsDir), true);
});

test("startup entry and pre-admission modules do not statically pull heavy deferred external packages", async () => {
  const entryPoints = [
    "main/index.ts",
    "main/services/subagents/subagent-agents-service-main.ts",
    "main/services/provider-credential-rotation.ts",
    "main/services/pi-compaction-session-store.ts",
    "main/services/pi-session-repository-port.ts",
    "main/windows/bot-bubbles-window.ts",
  ];
  const forbiddenPrefixes = [
    "remark-parse",
    "remark-gfm",
    "remark-math",
    "unified",
    "mdast-util-",
    "micromark-extension-",
    "parse5",
    "acorn",
    "ajv",
    "yaml",
    "typebox",
    "@earendil-works/pi-durable",
    "@earendil-works/pi-agent-core",
    "@aiden/pi-legacy-harness",
    "@earendil-works/pi-ai",
    "@earendil-works/pi-mcp",
  ];

  const result = await build({
    bundle: true,
    platform: "node",
    target: "node22",
    entryPoints: entryPoints.map((entry) => path.join(REPO_ROOT, entry)),
    format: "esm",
    packages: "external",
    splitting: true,
    outdir: path.join(os.tmpdir(), "aiden-startup-import-graph-check"),
    metafile: true,
    write: false,
  });

  const outputsByFile = new Map(
    Object.entries(result.metafile.outputs).map(([file, meta]) => [path.basename(file), meta]),
  );

  const collectStaticExternals = (startFile: string): string[] => {
    const visited = new Set<string>();
    const externals = new Set<string>();
    const queue = [startFile];
    while (queue.length > 0) {
      const current = queue.shift()!;
      if (visited.has(current)) continue;
      visited.add(current);
      const meta = outputsByFile.get(current);
      if (!meta) continue;
      for (const imp of meta.imports) {
        if (imp.kind === "dynamic-import") continue;
        if (imp.external) {
          if (!imp.path.startsWith("node:")) externals.add(imp.path);
        } else {
          queue.push(path.basename(imp.path));
        }
      }
    }
    return [...externals].sort();
  };

  for (const entry of entryPoints) {
    const outputEntry = [...outputsByFile.entries()].find(([, meta]) =>
      meta.entryPoint?.endsWith(entry),
    );
    assert.ok(outputEntry, `Expected esbuild metafile output for ${entry}`);
    const externals = collectStaticExternals(outputEntry[0]);
    const violations = externals.filter((pkg) =>
      forbiddenPrefixes.some((prefix) => pkg === prefix || pkg.startsWith(prefix)),
    );
    assert.deepEqual(
      violations,
      [],
      `${entry} statically pulled forbidden startup external(s): ${violations.join(", ")}`,
    );
  }
});

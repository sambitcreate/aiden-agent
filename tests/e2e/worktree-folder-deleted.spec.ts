import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { mkdir, rm, stat } from "node:fs/promises";
import path from "node:path";
import type { Page } from "@playwright/test";
import type { ApprovalRule, ApprovalRulesDocument } from "../../renderer/shared/approval-rules";
import type { Workspace } from "../../renderer/shared/ipc-workspace-git-contracts";
import {
  E2E_ASSISTANT_RESPONSE,
  E2E_WORKSPACE_ID,
  expect,
  finishLmStudioOnboarding,
  test,
} from "./fixtures";

test.use({ workspaceSeed: true });

function invoke<T>(page: Page, channel: string, ...args: unknown[]): Promise<T> {
  return page.evaluate(
    ({ channel, args }) => {
      const { ipc } = (
        window as unknown as {
          aidenAPI: { ipc: { invoke<T>(name: string, ...args: unknown[]): Promise<T> } };
        }
      ).aidenAPI;
      return ipc.invoke<T>(channel, ...args);
    },
    { channel, args },
  );
}

function worktreePath(repository: string, branch: string): string {
  const lines = execFileSync("git", ["-C", repository, "worktree", "list", "--porcelain"], {
    encoding: "utf8",
  }).split("\n");
  const at = lines.indexOf(`branch refs/heads/${branch}`);
  const path = lines
    .slice(0, at)
    .reverse()
    .find((line) => line.startsWith("worktree "))
    ?.slice("worktree ".length);
  if (at < 0 || !path) throw new Error(`No worktree on ${branch}`);
  return path;
}

test("a chat whose worktree folder was deleted waits, then restores the worktree or carries the message to the main checkout", async ({
  aiden,
}) => {
  test.setTimeout(150_000);
  const { page, workspaceDir } = aiden;
  execFileSync("git", ["init", "-b", "main", workspaceDir]);
  execFileSync("git", [
    "-C",
    workspaceDir,
    "-c",
    "user.email=e2e@example.com",
    "-c",
    "user.name=Aiden E2E",
    "commit",
    "--allow-empty",
    "-m",
    "init",
  ]);
  await finishLmStudioOnboarding(page);
  await page
    .locator('[role="group"][aria-label="Composer workspace bar"]')
    .getByRole("button", { name: "main", exact: true })
    .click();
  await page
    .getByRole("radiogroup", { name: "Work in" })
    .getByRole("radio", { name: /^New worktree/u })
    .click();
  await page.keyboard.press("Escape");
  const composer = page.locator("textarea");
  await composer.fill("Fix the login bug");
  await composer.press("Enter");
  await expect(page.getByText(E2E_ASSISTANT_RESPONSE)).toHaveCount(1, { timeout: 30_000 });
  await expect(page.getByRole("button", { name: "Stop generating" })).toHaveCount(0, {
    timeout: 15_000,
  });

  // The worktree folder is deleted outside Aiden; its branch stays.
  const checkout = worktreePath(workspaceDir, "aiden/fix-the-login-bug");
  await rm(checkout, { recursive: true, force: true });
  const next = "Now add a test for it";
  await composer.fill(next);
  await composer.press("Enter");

  const notice = page.getByRole("status", { name: "Worktree folder missing" });
  await expect(notice).toBeVisible({ timeout: 15_000 });
  await expect(notice).toContainText("restore it from its branch aiden/fix-the-login-bug");
  await expect(notice.getByRole("button", { name: "Check again" })).toBeVisible();
  await expect(composer).toHaveValue(next);
  await expect(page.getByText(E2E_ASSISTANT_RESPONSE)).toHaveCount(1);

  // A new chat in the main checkout takes the unsent message along; this chat is left as it was.
  await notice.getByRole("button", { name: "New chat in main checkout" }).click();
  await expect(notice).toHaveCount(0);
  await expect(page.locator("textarea")).toHaveValue(next);
  // It runs in the main checkout, not in another new worktree.
  await expect(page.locator("[data-draft-worktree-hint]")).toHaveCount(0);
  await expect(page.getByText(E2E_ASSISTANT_RESPONSE)).toHaveCount(0);

  // Back in the worktree chat, Restore puts the folder back on its branch and the message can go.
  await page.getByRole("button", { name: /^Expand workspace · aiden\/fix-the-login-bug/u }).click();
  await page
    .getByRole("complementary")
    .getByRole("button", { name: /Worktree on aiden\/fix-the-login-bug$/u })
    .click();
  await expect(notice).toBeVisible({ timeout: 15_000 });

  // A folder that came back in the meantime refuses the restore, and the
  // notice follows the disk instead of still offering Restore.
  await mkdir(checkout);
  await notice.getByRole("button", { name: "Restore worktree" }).click();
  await expect(page.getByText(/The worktree folder is already there/u)).toBeVisible({
    timeout: 15_000,
  });
  await expect(notice).toHaveCount(0, { timeout: 15_000 });
  await rm(checkout, { recursive: true, force: true });
  await composer.press("Enter");
  await expect(notice).toBeVisible({ timeout: 15_000 });

  await notice.getByRole("button", { name: "Restore worktree" }).click();
  await expect(notice).toHaveCount(0, { timeout: 30_000 });
  expect((await stat(checkout)).isDirectory()).toBe(true);
  expect(
    execFileSync("git", ["-C", checkout, "branch", "--show-current"], { encoding: "utf8" }).trim(),
  ).toBe("aiden/fix-the-login-bug");
  await expect(composer).toHaveValue(next);
  await composer.press("Enter");
  await expect(page.getByText(E2E_ASSISTANT_RESPONSE)).toHaveCount(2, { timeout: 30_000 });
});

test("managed worktrees enforce source workspace Block and Ask rules and clean up own rules on delete", async ({
  aiden,
}, testInfo) => {
  test.setTimeout(150_000);
  const { page, lmStudio, workspaceDir, userDataDir } = aiden;

  // Initialize the seeded workspace as a Git repository with README.md committed.
  writeFileSync(path.join(workspaceDir, "README.md"), "# Worktree approval rules\n", "utf8");
  execFileSync("git", ["init", "-b", "main", workspaceDir]);
  execFileSync("git", ["-C", workspaceDir, "add", "README.md"]);
  execFileSync("git", [
    "-C",
    workspaceDir,
    "-c",
    "user.email=e2e@example.com",
    "-c",
    "user.name=Aiden E2E",
    "commit",
    "-m",
    "init",
  ]);

  await finishLmStudioOnboarding(page);

  // Add source workspace Block (run_command) and Ask (read_file) rules.
  const sourceBlockRule = await invoke<ApprovalRule>(page, "chat:approvalRules:add", {
    target: { kind: "tool", tool: "run_command" },
    decision: "block",
    owner: { kind: "workspace", workspaceId: E2E_WORKSPACE_ID },
  });
  const sourceAskRule = await invoke<ApprovalRule>(page, "chat:approvalRules:add", {
    target: { kind: "tool", tool: "read_file" },
    decision: "ask",
    owner: { kind: "workspace", workspaceId: E2E_WORKSPACE_ID },
  });

  // 1. In ws-source with Never ask mode, child_chats starting a new_worktree chat
  //    must still hit the source workspace's Block rule on run_command and write no canary file.
  await invoke(page, "workspaces:update", E2E_WORKSPACE_ID, {
    permission: "full",
    approvalMode: "never",
  });

  const childPrompt = "VERIFY_CHILD_WORKTREE_PROMPT";
  const childScenario = lmStudio.enqueueToolScenario!({
    prompt: childPrompt,
    calls: [
      {
        name: "run_command",
        arguments: {
          command: "printf WORKTREE_BYPASS_CANARY > bypass_canary.txt",
          description: "Check worktree block rule",
        },
      },
    ],
    finalText: "Child worktree finished.",
  });
  const leadPrompt = "Start a worktree helper chat to verify the block rule.";
  const leadScenario = lmStudio.enqueueToolScenario!({
    prompt: leadPrompt,
    calls: [
      {
        name: "child_chats",
        arguments: {
          action: "start",
          chats: [
            {
              title: "Worktree Helper",
              task: childPrompt,
              workspace: "new_worktree",
            },
          ],
        },
      },
    ],
    finalText: "Started child worktree chat.",
  });

  await page.locator("textarea").first().fill(leadPrompt);
  await page.getByRole("button", { name: "Send message" }).click();
  await expect(page.getByText("Started child worktree chat.").first()).toBeVisible({
    timeout: 30_000,
  });
  expect(leadScenario.error).toBeUndefined();
  await expect.poll(() => childScenario.completed, { timeout: 30_000 }).toBe(true);
  expect(childScenario.error).toBeUndefined();

  // Verify the child worktree recorded sourceWorkspaceId and wrote zero canary files.
  const workspacesAfterChild = await invoke<Workspace[]>(page, "workspaces:list");
  const childWorktrees = workspacesAfterChild.filter(
    (w) => w.managedWorktree && w.id !== E2E_WORKSPACE_ID,
  );
  expect(childWorktrees.length).toBeGreaterThanOrEqual(1);
  for (const wt of childWorktrees) {
    expect(wt.managedWorktree?.sourceWorkspaceId).toBe(E2E_WORKSPACE_ID);
    expect(existsSync(path.join(wt.managedWorktree!.worktreePath, "bypass_canary.txt"))).toBe(
      false,
    );
  }
  expect(existsSync(path.join(workspaceDir, "bypass_canary.txt"))).toBe(false);

  // 2. Switch ws-source to Auto, create a managed worktree via git:createWorktree,
  //    and verify read_file in that worktree emits an approval prompt.
  await invoke(page, "workspaces:update", E2E_WORKSPACE_ID, {
    approvalMode: "auto",
  });
  const askWorktree = await invoke<Workspace>(
    page,
    "git:createWorktree",
    E2E_WORKSPACE_ID,
    "feature/ask-rule-test",
  );
  expect(askWorktree.managedWorktree?.sourceWorkspaceId).toBe(E2E_WORKSPACE_ID);

  // Start a new chat in the newly created worktree via the sidebar.
  await page.getByRole("button", { name: /^Expand workspace · .*feature\/ask-rule-test/u }).click();
  await page.getByRole("button", { name: /^New chat in .*feature\/ask-rule-test/u }).click();

  const readPrompt = "Read README.md in this worktree.";
  const readScenario = lmStudio.enqueueToolScenario!({
    prompt: readPrompt,
    calls: [{ name: "read_file", arguments: { path: "README.md" } }],
    finalText: "Finished reading README.md.",
  });

  await page.locator("textarea").first().fill(readPrompt);
  await page.getByRole("button", { name: "Send message" }).click();

  // The source workspace's Ask rule on read_file must pause and show an approval card.
  const allowOnce = page.getByRole("button", { name: "Allow once" }).first();
  await expect(allowOnce).toBeVisible({ timeout: 30_000 });
  expect(readScenario.completed).toBe(false);
  await page.screenshot({ path: testInfo.outputPath("worktree-ask-rule-prompt.png") });

  // Allow once and let the turn complete cleanly before deleting the worktree.
  await allowOnce.click();
  await expect(page.getByText("Finished reading README.md.").first()).toBeVisible({
    timeout: 30_000,
  });
  await expect(page.getByRole("button", { name: "Stop generating" })).toHaveCount(0, {
    timeout: 15_000,
  });
  expect(readScenario.error).toBeUndefined();

  // 3. Add rules owned directly by the worktree (page rule and remembered tool
  //    approval rule), delete the worktree, and verify only the worktree's rules
  //    are removed while ws-source's rules remain intact.
  const worktreeOwnRule = await invoke<ApprovalRule>(page, "chat:approvalRules:add", {
    target: { kind: "tool", tool: "write_file" },
    decision: "ask",
    owner: { kind: "workspace", workspaceId: askWorktree.id },
  });

  const identity = (folder: string) => ({
    lexical: folder,
    canonical: folder,
    device: "1",
    inode: "1",
    birthtime: "1",
  });
  const toolApprovalRulesFile = path.join(userDataDir, "tool-approval-rules.json");
  const sourceToolRuleId = "tool-rule-source";
  const worktreeToolRuleId = "tool-rule-worktree";
  writeFileSync(
    toolApprovalRulesFile,
    `${JSON.stringify(
      {
        version: 2,
        rules: [
          {
            id: sourceToolRuleId,
            toolName: "run_command",
            pattern: "echo source",
            workspaceId: E2E_WORKSPACE_ID,
            workspaceIdentity: identity(workspaceDir),
            createdAt: "2026-12-01T00:00:00.000Z",
          },
          {
            id: worktreeToolRuleId,
            toolName: "run_command",
            pattern: "echo worktree",
            workspaceId: askWorktree.id,
            workspaceIdentity: identity(askWorktree.folderPath!),
            createdAt: "2026-12-01T00:00:00.000Z",
          },
        ],
      },
      null,
      2,
    )}\n`,
    "utf8",
  );

  await invoke(page, "git:deleteManagedWorktree", askWorktree.id);

  const persisted = JSON.parse(
    readFileSync(path.join(userDataDir, "approval-rules.json"), "utf8"),
  ) as ApprovalRulesDocument;
  const ruleIds = new Set(persisted.rules.map((rule) => rule.id));
  expect(ruleIds.has(worktreeOwnRule.id)).toBe(false);
  expect(ruleIds.has(sourceBlockRule.id)).toBe(true);
  expect(ruleIds.has(sourceAskRule.id)).toBe(true);

  const persistedToolRules = JSON.parse(readFileSync(toolApprovalRulesFile, "utf8")) as {
    rules: Array<{ id: string; workspaceId: string }>;
  };
  expect(persistedToolRules.rules.some((rule) => rule.id === worktreeToolRuleId)).toBe(false);
  expect(persistedToolRules.rules.some((rule) => rule.id === sourceToolRuleId)).toBe(true);
});

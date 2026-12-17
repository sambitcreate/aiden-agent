import { execFile } from "node:child_process";
import { mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import type { Workspace } from "../types.js";

const execFileAsync = promisify(execFile);

export async function runGit(cwd: string, args: string[]): Promise<string> {
  const { stdout } = await execFileAsync("git", args, {
    cwd,
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Aiden Test",
      GIT_AUTHOR_EMAIL: "test@aiden.local",
      GIT_COMMITTER_NAME: "Aiden Test",
      GIT_COMMITTER_EMAIL: "test@aiden.local",
    },
  });
  return stdout.trim();
}

export async function createTempGitRepo(prefix = "aiden-subagent-wt-"): Promise<{
  root: string;
  repoDir: string;
  registryDir: string;
  worktreesRoot: string;
  workspace: Workspace;
  cleanup: () => Promise<void>;
}> {
  const root = await realpath(await mkdtemp(join(tmpdir(), prefix)));
  const repoDir = join(root, "repo");
  const registryDir = join(root, "registry");
  const worktreesRoot = join(root, "worktrees");
  await execFileAsync("mkdir", ["-p", repoDir, registryDir, worktreesRoot]);
  await runGit(repoDir, ["init", "-b", "main"]);
  await writeFile(join(repoDir, "README.md"), "hello\n", "utf8");
  await writeFile(join(repoDir, ".worktreeinclude"), "local.env\n", "utf8");
  await writeFile(join(repoDir, "local.env"), "SECRET_FIXTURE=1\n", "utf8");
  await writeFile(join(repoDir, ".gitignore"), "local.env\n", "utf8");
  await runGit(repoDir, ["add", "README.md", ".worktreeinclude", ".gitignore"]);
  await runGit(repoDir, ["commit", "-m", "initial commit"]);
  const workspace: Workspace = {
    id: "ws-wt-1",
    name: "Test Repo",
    folderPath: repoDir,
    permission: "full",
    createdAt: 1_000,
    updatedAt: 1_000,
  };
  return {
    root,
    repoDir,
    registryDir,
    worktreesRoot,
    workspace,
    cleanup: async () => {
      await rm(root, { recursive: true, force: true });
    },
  };
}

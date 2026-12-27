// Main-process GitHub port for the `pull_request` tool (Wave 3.3b / pr-babysitting C1 & C2).
// Uses Aiden's shared `githubApi`, `githubPullRequests`, and `githubRepositories` so every
// request flows through Aiden's credential source and rate-limit gate.

import { githubApi, githubPullRequests, githubRepositories } from "./github-runtime-main.js";
import {
  createWorkspacePullRequestPortWithDeps,
  type PullRequestPortDependencies,
} from "./pull-request-port-core.js";
import type { PullRequestToolPort } from "./pull-request-tool.js";

export type { PullRequestPortDependencies };

export function createWorkspacePullRequestPort(
  folderPath: string,
  deps?: PullRequestPortDependencies,
): PullRequestToolPort {
  return createWorkspacePullRequestPortWithDeps(
    folderPath,
    deps ?? { githubApi, githubPullRequests, githubRepositories },
  );
}

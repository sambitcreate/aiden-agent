// Main-process GitHub port for the `pull_request` tool (Wave 3.3b / pr-babysitting C1 & C2).
// Uses Aiden's shared `githubApi`, `githubPullRequests`, and `githubRepositories` so every
// request flows through Aiden's credential source and rate-limit gate.

import { pullRequestIdentityFromSummary } from "../github-pull-request.js";
import { githubApi, githubPullRequests, githubRepositories } from "./github-runtime-main.js";
import type { PullRequestCheckSummary, PullRequestToolPort } from "./pull-request-tool.js";

const INFRA_BOT_LOGINS = new Set([
  "vercel",
  "vercel[bot]",
  "netlify",
  "netlify[bot]",
  "codecov",
  "codecov[bot]",
  "github-actions",
  "github-actions[bot]",
  "dependabot",
  "dependabot[bot]",
]);

function isReviewBotAuthor(
  author: { __typename?: string; login?: string } | null | undefined,
): boolean {
  if (!author) return false;
  const login = (author.login ?? "").toLowerCase();
  if (INFRA_BOT_LOGINS.has(login)) return false;
  return author.__typename === "Bot" || login.endsWith("[bot]");
}

function assertOk<T>(result: import("./github-api.js").GitHubApiResult<T>, action: string): T {
  if (result.kind === "ok") return result.data;
  if (result.kind === "not-modified") throw new Error(`GitHub returned 304 for ${action}.`);
  throw new Error(result.message || `GitHub ${action} failed (${result.kind}).`);
}

/** A mutation GitHub refused still comes back as "ok", with field errors beside null data. */
function assertMutationOk<T>(
  result: import("./github-api.js").GitHubApiResult<T>,
  action: string,
): T {
  const data = assertOk(result, action);
  if (result.kind === "ok" && result.errors?.length) {
    throw new Error(result.errors[0]?.message || `GitHub ${action} failed.`);
  }
  return data;
}

function extractJobAndRunId(detailsUrl?: string): { jobId?: number; runId?: number } {
  if (!detailsUrl) return {};
  const match = detailsUrl.match(/\/actions\/runs\/(\d+)(?:\/job\/(\d+))?/u);
  if (!match) return {};
  const runId = Number(match[1]);
  const jobId = match[2] ? Number(match[2]) : undefined;
  return {
    ...(Number.isSafeInteger(runId) ? { runId } : {}),
    ...(jobId !== undefined && Number.isSafeInteger(jobId) ? { jobId } : {}),
  };
}

function mapChecks(
  checks: readonly { name: string; status: string; url?: string }[] | undefined,
): PullRequestCheckSummary[] {
  return (checks ?? []).map((check) => {
    const ids = extractJobAndRunId(check.url);
    return {
      name: check.name,
      status: check.status,
      ...(ids.jobId !== undefined ? { jobId: ids.jobId } : {}),
      ...(ids.runId !== undefined ? { runId: ids.runId } : {}),
      ...(check.url ? { url: check.url } : {}),
    };
  });
}

interface RepoIdentity {
  host: string;
  owner: string;
  name: string;
}

export function createWorkspacePullRequestPort(folderPath: string): PullRequestToolPort {
  let cachedRepo: RepoIdentity | undefined;
  // Thread IDs verified as belonging to this repository AND containing exclusively review-bot comments.
  const verifiedBotThreadIds = new Set<string>();

  async function resolveRepo(signal?: AbortSignal): Promise<RepoIdentity> {
    if (cachedRepo) return cachedRepo;
    const res = await githubRepositories.resolve(folderPath, signal);
    if (!res.ok) throw new Error(res.message);
    cachedRepo = {
      host: res.repository.host,
      owner: res.repository.owner,
      name: res.repository.name,
    };
    return cachedRepo;
  }

  async function assertThreadBelongsToRepoAndPolicy(
    repo: RepoIdentity,
    threadId: string,
    allowHumanThread: boolean,
    signal?: AbortSignal,
  ): Promise<void> {
    // Even if allowHumanThread is true, verify thread ownership in this repository (blocks cross-repo IDOR).
    if (!allowHumanThread && verifiedBotThreadIds.has(threadId)) return;

    const check = assertOk(
      await githubApi.graphql<{
        node?: {
          __typename?: string;
          pullRequest?: {
            number?: number;
            repository?: { nameWithOwner?: string };
          };
          comments?: {
            pageInfo?: { hasNextPage?: boolean };
            nodes?: Array<{ author?: { __typename?: string; login?: string } }>;
          };
        };
      }>({
        host: repo.host,
        operation: "pr.tool.thread_check",
        interactive: true,
        signal,
        query: `query ($id: ID!) {
          node(id: $id) {
            __typename
            ... on PullRequestReviewThread {
              pullRequest {
                number
                repository { nameWithOwner }
              }
              comments(first: 100) {
                pageInfo { hasNextPage }
                nodes { author { __typename login } }
              }
            }
          }
        }`,
        variables: { id: threadId },
      }),
      "review thread inspection",
    );

    const node = check.node;
    if (!node || node.__typename !== "PullRequestReviewThread") {
      throw new Error(`Review thread "${threadId}" was not found.`);
    }
    const expectedRepo = `${repo.owner}/${repo.name}`.toLowerCase();
    const actualRepo = (node.pullRequest?.repository?.nameWithOwner ?? "").toLowerCase();
    if (actualRepo !== expectedRepo) {
      throw new Error(
        `Review thread "${threadId}" does not belong to repository "${repo.owner}/${repo.name}".`,
      );
    }

    const commentNodes = node.comments?.nodes ?? [];
    const hasMore = node.comments?.pageInfo?.hasNextPage === true;
    const isBotOnlyThread =
      commentNodes.length > 0 && !hasMore && commentNodes.every((c) => isReviewBotAuthor(c.author));

    if (isBotOnlyThread) {
      verifiedBotThreadIds.add(threadId);
      return;
    }
    if (!allowHumanThread) {
      throw new Error(
        "This review thread includes human participation. Re-invoke with isHumanThread: true for explicit human approval.",
      );
    }
  }

  return {
    async readChecks(signal) {
      const status = await githubPullRequests.currentPullRequest(folderPath, signal, {
        interactive: true,
      });
      if (status.availability !== "ready" || !status.pullRequest) {
        throw new Error(status.message ?? "No pull request found for the current branch.");
      }
      const pr = status.pullRequest;
      const ident = pullRequestIdentityFromSummary(pr);
      if (ident) {
        const [owner, name] = ident.repository.split("/");
        if (owner && name) cachedRepo = { host: ident.host, owner, name };
      }
      return {
        number: pr.number,
        headSha: pr.headSha ?? "",
        ...(pr.checksState ? { checksState: pr.checksState } : {}),
        checks: mapChecks(pr.checks),
      };
    },

    async readCurrent(signal) {
      const status = await githubPullRequests.currentPullRequest(folderPath, signal, {
        interactive: true,
      });
      if (status.availability !== "ready" || !status.pullRequest) {
        throw new Error(status.message ?? "No pull request found for the current branch.");
      }
      const pr = status.pullRequest;
      const ident = pullRequestIdentityFromSummary(pr);
      let repo: RepoIdentity;
      if (ident) {
        const [owner, name] = ident.repository.split("/");
        if (owner && name) {
          repo = { host: ident.host, owner, name };
          cachedRepo = repo;
        } else {
          repo = await resolveRepo(signal);
        }
      } else {
        repo = await resolveRepo(signal);
      }

      const gql = assertOk(
        await githubApi.graphql<{
          repository?: {
            pullRequest?: {
              id: string;
              headRefOid: string;
              reviewThreads?: {
                nodes?: Array<{
                  id: string;
                  isResolved: boolean;
                  path?: string;
                  line?: number;
                  comments?: {
                    pageInfo?: { hasNextPage?: boolean };
                    nodes?: Array<{
                      body?: string;
                      author?: { __typename?: string; login?: string };
                    }>;
                  };
                }>;
              };
            };
          };
        }>({
          host: repo.host,
          operation: "pr.tool.read",
          interactive: true,
          signal,
          query: `query ($owner: String!, $name: String!, $number: Int!) {
            repository(owner: $owner, name: $name) {
              pullRequest(number: $number) {
                id
                headRefOid
                reviewThreads(first: 40) {
                  nodes {
                    id
                    isResolved
                    path
                    line
                    comments(first: 50) {
                      pageInfo { hasNextPage }
                      nodes {
                        body
                        author { __typename login }
                      }
                    }
                  }
                }
              }
            }
          }`,
          variables: { owner: repo.owner, name: repo.name, number: pr.number },
        }),
        "pull request details",
      );

      const prNode = gql.repository?.pullRequest;
      const headSha = prNode?.headRefOid ?? pr.headSha ?? "";
      const reviewThreads = (prNode?.reviewThreads?.nodes ?? []).map((thread) => {
        const nodes = thread.comments?.nodes ?? [];
        const hasMore = thread.comments?.pageInfo?.hasNextPage === true;
        const firstComment = nodes[0];
        const isBotOnly =
          nodes.length > 0 && !hasMore && nodes.every((c) => isReviewBotAuthor(c.author));
        if (isBotOnly) verifiedBotThreadIds.add(thread.id);
        return {
          id: thread.id,
          ...(thread.path ? { path: thread.path } : {}),
          ...(typeof thread.line === "number" ? { line: thread.line } : {}),
          isResolved: thread.isResolved,
          ...(firstComment?.author?.login ? { authorLogin: firstComment.author.login } : {}),
          isBotAuthor: isBotOnly,
          bodyExcerpt: (firstComment?.body ?? "").slice(0, 400),
        };
      });

      return {
        number: pr.number,
        title: pr.title,
        url: pr.url,
        state: pr.state,
        isDraft: Boolean(pr.isDraft),
        headRefName: pr.headBranch,
        baseRefName: pr.baseBranch,
        headSha,
        ...(pr.mergeable !== undefined ? { mergeable: pr.mergeable } : {}),
        ...(pr.checksState ? { checksState: pr.checksState } : {}),
        checks: mapChecks(pr.checks),
        reviewThreads,
      };
    },

    async readJobLogs(jobId, signal) {
      const repo = await resolveRepo(signal);
      const logTail = assertOk(
        await githubApi.rest<string>({
          host: repo.host,
          operation: "pr.tool.job_logs",
          interactive: true,
          signal,
          method: "GET",
          path: `/repos/${encodeURIComponent(repo.owner)}/${encodeURIComponent(repo.name)}/actions/jobs/${jobId}/logs`,
          text: true,
        }),
        "job logs",
      );
      return { jobId, logTail };
    },

    async rerunFailedJobs(runId, signal) {
      const repo = await resolveRepo(signal);
      assertOk(
        await githubApi.rest<unknown>({
          host: repo.host,
          operation: "pr.tool.rerun_failed",
          interactive: true,
          signal,
          method: "POST",
          path: `/repos/${encodeURIComponent(repo.owner)}/${encodeURIComponent(repo.name)}/actions/runs/${runId}/rerun-failed-jobs`,
        }),
        "rerun failed jobs",
      );
      return { runId, requested: true };
    },

    async createPullRequest(input, signal) {
      const result = await githubPullRequests.createPullRequest(
        folderPath,
        {
          title: input.title,
          body: input.body ?? "",
          ...(input.base ? { baseBranch: input.base } : {}),
          ...(input.draft !== undefined ? { draft: input.draft } : {}),
        },
        signal,
      );
      if (result.kind !== "created") {
        throw new Error(result.message);
      }
      return {
        number: result.pullRequest.number,
        url: result.pullRequest.url,
        title: result.pullRequest.title,
      };
    },

    async replyToThread(input, signal) {
      const repo = await resolveRepo(signal);
      await assertThreadBelongsToRepoAndPolicy(
        repo,
        input.threadId,
        input.allowHumanThread,
        signal,
      );
      assertMutationOk(
        await githubApi.graphql<unknown>({
          host: repo.host,
          operation: "pr.tool.reply_thread",
          interactive: true,
          signal,
          query: `mutation ($threadId: ID!, $body: String!) {
            addPullRequestReviewThreadReply(input: { pullRequestReviewThreadId: $threadId, body: $body }) {
              comment { id }
            }
          }`,
          variables: { threadId: input.threadId, body: input.body },
        }),
        "reply to review thread",
      );
      return { threadId: input.threadId, replied: true };
    },

    async resolveThread(input, signal) {
      const repo = await resolveRepo(signal);
      await assertThreadBelongsToRepoAndPolicy(
        repo,
        input.threadId,
        input.allowHumanThread,
        signal,
      );
      assertMutationOk(
        await githubApi.graphql<unknown>({
          host: repo.host,
          operation: "pr.tool.resolve_thread",
          interactive: true,
          signal,
          query: `mutation ($threadId: ID!) {
            resolveReviewThread(input: { threadId: $threadId }) {
              thread { id isResolved }
            }
          }`,
          variables: { threadId: input.threadId },
        }),
        "resolve review thread",
      );
      return { threadId: input.threadId, resolved: true };
    },

    async mergePullRequest(input, signal) {
      const repo = await resolveRepo(signal);
      if (input.autoMerge) {
        const prData = assertOk(
          await githubApi.graphql<{
            repository?: { pullRequest?: { id: string; headRefOid: string } };
          }>({
            host: repo.host,
            operation: "pr.tool.auto_merge_check",
            interactive: true,
            signal,
            query: `query ($owner: String!, $name: String!, $number: Int!) {
              repository(owner: $owner, name: $name) {
                pullRequest(number: $number) { id headRefOid }
              }
            }`,
            variables: { owner: repo.owner, name: repo.name, number: input.pullNumber },
          }),
          "pull request head check",
        );
        const node = prData.repository?.pullRequest;
        if (!node) throw new Error(`Pull request #${input.pullNumber} was not found.`);
        if (node.headRefOid.toLowerCase() !== input.expectedHeadSha.toLowerCase()) {
          throw new Error(
            `Head commit changed (${node.headRefOid.slice(0, 12)} !== ${input.expectedHeadSha.slice(0, 12)}). Review the new commit before enabling auto-merge.`,
          );
        }
        const mergeMethod =
          input.method === "rebase" ? "REBASE" : input.method === "merge" ? "MERGE" : "SQUASH";
        assertMutationOk(
          await githubApi.graphql<unknown>({
            host: repo.host,
            operation: "pr.tool.enable_auto_merge",
            interactive: true,
            signal,
            query: `mutation ($prId: ID!, $method: PullRequestMergeMethod!, $sha: GitObjectID!) {
              enablePullRequestAutoMerge(input: { pullRequestId: $prId, mergeMethod: $method, expectedHeadOid: $sha }) {
                pullRequest { number }
              }
            }`,
            variables: { prId: node.id, method: mergeMethod, sha: input.expectedHeadSha },
          }),
          "enable auto-merge",
        );
        return {
          merged: false,
          autoMergeEnabled: true,
          message: `Enabled GitHub auto-merge on PR #${input.pullNumber} pinned to ${input.expectedHeadSha.slice(0, 12)}.`,
        };
      }

      const res = assertOk(
        await githubApi.rest<{ merged?: boolean; message?: string }>({
          host: repo.host,
          operation: "pr.tool.merge",
          interactive: true,
          signal,
          method: "PUT",
          path: `/repos/${encodeURIComponent(repo.owner)}/${encodeURIComponent(repo.name)}/pulls/${input.pullNumber}/merge`,
          body: {
            sha: input.expectedHeadSha,
            merge_method: input.method,
          },
        }),
        "merge pull request",
      );
      return {
        merged: res.merged === true,
        message: res.message ?? `Merged PR #${input.pullNumber}.`,
      };
    },
  };
}

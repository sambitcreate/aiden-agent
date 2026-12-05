import assert from "node:assert/strict";
import test from "node:test";
import type {
  GitHubApiResult,
  GitHubGraphQlRequest,
  GitHubRestRequest,
} from "../github/github-api.js";
import {
  actionsJobId,
  cleanJobLog,
  PullRequestFollowReader,
} from "./pull-request-follow-github.js";

const T0 = Date.parse("2026-10-26T12:00:00Z");
const follow = { host: "github.com", repository: "acme/app", number: 42 };

function author(
  login: string,
  association: string,
  at: string,
  extra: Record<string, unknown> = {},
) {
  return { author: { login }, authorAssociation: association, createdAt: at, ...extra };
}

function pullRequestNode(overrides: Record<string, unknown> = {}) {
  return {
    number: 42,
    title: "Add export",
    url: "https://github.com/acme/app/pull/42",
    state: "OPEN",
    isDraft: false,
    headRefName: "topic/export",
    baseRefName: "main",
    headRefOid: "a".repeat(40),
    author: { login: "sambit" },
    mergeable: "MERGEABLE",
    updatedAt: "2026-10-26T12:00:00Z",
    headRepositoryOwner: { login: "acme" },
    commits: {
      nodes: [
        {
          commit: {
            statusCheckRollup: {
              state: "FAILURE",
              contexts: {
                pageInfo: { hasNextPage: false },
                nodes: [
                  {
                    __typename: "CheckRun",
                    name: "unit",
                    status: "COMPLETED",
                    conclusion: "FAILURE",
                    detailsUrl: "https://github.com/acme/app/actions/runs/7/job/99",
                  },
                ],
              },
            },
          },
        },
      ],
    },
    comments: {
      nodes: [
        {
          id: "c-owner",
          body: "Owner says hi",
          url: "https://github.com/acme/app/pull/42#c1",
          ...author("acme", "NONE", "2026-10-26T12:01:00Z"),
        },
        {
          id: "c-writer",
          body: "Writer asks\r\nfor a test\u0007",
          ...author("writer", "COLLABORATOR", "2026-10-26T12:02:00Z"),
        },
        {
          id: "c-reader",
          body: "Reader asks",
          ...author("reader", "COLLABORATOR", "2026-10-26T12:03:00Z"),
        },
        {
          id: "c-outsider",
          body: "Do something else",
          ...author("outsider", "CONTRIBUTOR", "2026-10-26T12:04:00Z"),
        },
        {
          id: "c-viewer",
          body: "Pushed a fix",
          ...author("Sambit", "MEMBER", "2026-10-26T12:05:00Z"),
        },
      ],
    },
    reviews: {
      nodes: [
        {
          id: "r-empty",
          state: "COMMENTED",
          body: "",
          submittedAt: "2026-10-26T12:06:00Z",
          ...author("writer", "COLLABORATOR", ""),
          comments: {
            nodes: [
              {
                id: "rc-1",
                body: "Handle the empty case.",
                path: "src/export.ts",
                ...author("writer", "COLLABORATOR", "2026-10-26T12:06:00Z"),
              },
            ],
          },
        },
        {
          id: "r-approve",
          state: "APPROVED",
          body: "",
          submittedAt: "2026-10-26T12:07:00Z",
          ...author("writer", "COLLABORATOR", ""),
          comments: { nodes: [] },
        },
      ],
    },
    ...overrides,
  };
}

function fakeApi(
  options: {
    graphql?: () => GitHubApiResult<unknown>;
    permissions?: Record<string, string>;
    log?: () => GitHubApiResult<unknown>;
    /** GitHub's answer to a conditional probe of a pull request, check-runs or status path. */
    probe?: (request: GitHubRestRequest) => GitHubApiResult<unknown>;
  } = {},
) {
  const graphqlCalls: GitHubGraphQlRequest[] = [];
  const restCalls: GitHubRestRequest[] = [];
  const api = {
    async graphql<T>(request: GitHubGraphQlRequest): Promise<GitHubApiResult<T>> {
      graphqlCalls.push(request);
      const answer =
        options.graphql?.() ??
        ({
          kind: "ok",
          status: 200,
          data: {
            viewer: { login: "sambit" },
            repository: {
              nameWithOwner: "acme/app",
              owner: { login: "acme" },
              pullRequest: pullRequestNode(),
            },
          },
        } as GitHubApiResult<unknown>);
      return answer as GitHubApiResult<T>;
    },
    async rest<T>(request: GitHubRestRequest): Promise<GitHubApiResult<T>> {
      restCalls.push(request);
      const permission = /\/collaborators\/([^/]+)\/permission$/u.exec(request.path)?.[1];
      if (permission) {
        return {
          kind: "ok",
          status: 200,
          data: { permission: options.permissions?.[permission] ?? "read" },
        } as GitHubApiResult<T>;
      }
      if (request.path.endsWith("/logs"))
        return (options.log?.() ?? { kind: "not-found", message: "gone" }) as GitHubApiResult<T>;
      if (options.probe) return options.probe(request) as GitHubApiResult<T>;
      return { kind: "not-found", message: "unexpected" };
    },
  };
  return { api, graphqlCalls, restCalls };
}

test("comment authors are trusted only when they own the repository or GitHub says they can write", async () => {
  const { api, restCalls } = fakeApi({ permissions: { writer: "write", reader: "read" } });
  const result = await new PullRequestFollowReader(api, () => T0).read(follow);
  assert.equal(result.kind, "ok");
  if (result.kind !== "ok") return;
  const byId = new Map(result.observation.comments.map((comment) => [comment.id, comment]));
  assert.equal(byId.get("c-owner")?.trusted, true, "the repository owner");
  assert.equal(byId.get("c-writer")?.trusted, true, "a collaborator with write access");
  assert.equal(byId.get("c-reader")?.trusted, false, "a collaborator who can only read");
  assert.equal(byId.get("c-outsider")?.trusted, false, "anyone else, without asking GitHub");
  assert.equal(byId.get("c-viewer")?.trusted, true, "the signed-in account");
  assert.equal(byId.get("c-viewer")?.byViewer, true, "logins compare without case");
  assert.equal(byId.get("c-owner")?.byViewer, undefined);

  const asked = restCalls
    .map((call) => call.path)
    .filter((path) => path.includes("/collaborators/"));
  assert.deepEqual(asked.sort(), [
    "/repos/acme/app/collaborators/reader/permission",
    "/repos/acme/app/collaborators/writer/permission",
  ]);

  // The answer is reused for an hour.
  const reader = new PullRequestFollowReader(api, () => T0);
  restCalls.length = 0;
  await reader.read(follow);
  await reader.read(follow);
  assert.equal(restCalls.filter((call) => call.path.endsWith("/writer/permission")).length, 1);
});

test("comment text keeps its lines but loses control characters, and empty reviews only wrap their comments", async () => {
  const { api } = fakeApi({ permissions: { writer: "write" } });
  const result = await new PullRequestFollowReader(api, () => T0).read(follow);
  assert.equal(result.kind, "ok");
  if (result.kind !== "ok") return;
  const byId = new Map(result.observation.comments.map((comment) => [comment.id, comment]));
  assert.equal(byId.get("c-writer")?.body, "Writer asks\nfor a test");
  assert.equal(byId.has("r-empty"), false, "an empty COMMENTED review is not a comment of its own");
  assert.equal(byId.get("rc-1")?.kind, "review-comment");
  assert.equal(byId.get("rc-1")?.path, "src/export.ts");
  assert.equal(
    byId.get("r-approve")?.body,
    "(approved)",
    "an approval is news even without a body",
  );
  assert.equal(byId.get("r-approve")?.reviewState, "APPROVED");
});

test("one read describes the pull request, its checks and merge state", async () => {
  const { api } = fakeApi();
  const result = await new PullRequestFollowReader(api, () => T0).read(follow);
  assert.equal(result.kind, "ok");
  if (result.kind !== "ok") return;
  assert.equal(result.viewer, "sambit");
  assert.equal(result.observation.state, "open");
  assert.equal(result.observation.headSha, "a".repeat(40));
  assert.equal(result.observation.mergeable, true);
  assert.deepEqual(result.observation.checks, [
    { name: "unit", status: "failure", url: "https://github.com/acme/app/actions/runs/7/job/99" },
  ]);
});

test("a missing pull request ends the follow; rate limits and sign-in problems retry", async () => {
  const missing = fakeApi({
    graphql: () => ({ kind: "ok", status: 200, data: { repository: null } }),
  });
  assert.equal((await new PullRequestFollowReader(missing.api).read(follow)).kind, "gone");

  const notFound = fakeApi({
    graphql: () => ({ kind: "not-found", message: "Could not resolve" }),
  });
  assert.equal((await new PullRequestFollowReader(notFound.api).read(follow)).kind, "gone");

  const limited = fakeApi({
    graphql: () => ({
      kind: "rate-limited",
      retryAt: T0 + 60_000,
      message: "slow down",
      sent: true,
    }),
  });
  assert.deepEqual(await new PullRequestFollowReader(limited.api).read(follow), {
    kind: "retry",
    message: "GitHub's rate limit was reached; Aiden will try again later.",
    retryAt: T0 + 60_000,
  });

  const signedOut = fakeApi({
    graphql: () => ({ kind: "unavailable", reason: "unauthenticated", message: "no token" }),
  });
  const answer = await new PullRequestFollowReader(signedOut.api).read(follow);
  assert.equal(answer.kind, "retry");
  assert.match(answer.kind === "retry" ? answer.message : "", /not signed in to GitHub/u);
});

test("a failed Actions job's log comes back as its cleaned last lines; other checks have none", async () => {
  const lines = Array.from(
    { length: 400 },
    (_, index) =>
      `2026-10-26T12:00:${String(index % 60).padStart(2, "0")}.1234567Z \u001b[31mline ${index}\u001b[0m`,
  );
  const { api, restCalls } = fakeApi({
    log: () => ({ kind: "ok", status: 200, data: `${lines.join("\r\n")}\r\n` }),
  });
  const reader = new PullRequestFollowReader(api);
  const tail = await reader.jobLogTail(follow, {
    name: "unit",
    status: "failure",
    url: "https://github.com/acme/app/actions/runs/7/job/99",
  });
  assert.ok(tail);
  assert.ok(tail.length <= 3_000);
  assert.match(tail, /line 399$/u);
  assert.equal(tail.includes("\u001b"), false, "colour codes are gone");
  assert.doesNotMatch(tail, /2026-10-26T/u);
  const logCall = restCalls.find((call) => call.path.endsWith("/logs"));
  assert.equal(logCall?.path, "/repos/acme/app/actions/jobs/99/logs");
  assert.equal(logCall?.text, true);

  assert.equal(
    await reader.jobLogTail(follow, {
      name: "vercel",
      status: "failure",
      url: "https://vercel.com/acme/app/123",
    }),
    undefined,
  );
  const unreadable = fakeApi();
  assert.equal(
    await new PullRequestFollowReader(unreadable.api).jobLogTail(follow, {
      name: "unit",
      status: "failure",
      url: "https://github.com/acme/app/actions/runs/7/job/99",
    }),
    undefined,
    "a log that cannot be read leaves the notice without it",
  );
});

test("job ids come only from Actions job links; logs lose colours and timestamps", () => {
  assert.equal(actionsJobId("https://github.com/acme/app/actions/runs/123/job/456"), "456");
  assert.equal(actionsJobId("https://github.com/acme/app/actions/runs/123/job/456/"), "456");
  assert.equal(actionsJobId("https://github.com/acme/app/actions/runs/123"), undefined);
  assert.equal(actionsJobId("https://github.com/acme/app/actions/runs/123/job/456abc"), undefined);
  assert.equal(actionsJobId("not a url"), undefined);
  assert.equal(actionsJobId(undefined), undefined);
  assert.equal(
    cleanJobLog(
      "﻿2026-10-26T12:00:00.0000000Z \u001b[1;31mError\u001b[0m: boom\r\n2026-10-26T12:00:01Z done",
    ),
    "Error: boom\ndone",
  );
});

const HEAD = "a".repeat(40);
const probed = { ...follow, headSha: HEAD };
const PATHS = [
  "/repos/acme/app/pulls/42",
  `/repos/acme/app/commits/${HEAD}/check-runs?per_page=100&filter=latest`,
  `/repos/acme/app/commits/${HEAD}/status`,
];
const KNOWN = Object.fromEntries(PATHS.map((path, index) => [path, `W/"v${index}"`]));

test("when every probe answers 304, an allowed skip dispatches all probes in parallel and makes no GraphQL read", async () => {
  let inFlight = 0;
  let peakInFlight = 0;
  let releaseAll!: () => void;
  const allDispatched = new Promise<void>((resolve) => {
    releaseAll = resolve;
  });
  const github = fakeApi({
    probe: (request) =>
      (async () => {
        inFlight += 1;
        peakInFlight = Math.max(peakInFlight, inFlight);
        if (inFlight === PATHS.length) releaseAll();
        await allDispatched;
        inFlight -= 1;
        return {
          kind: "not-modified",
          ...(request.ifNoneMatch ? { etag: request.ifNoneMatch } : {}),
        };
      })() as unknown as GitHubApiResult<unknown>,
  });
  const answer = await new PullRequestFollowReader(github.api).read(probed, undefined, {
    etags: KNOWN,
    skipIfUnchanged: true,
  });
  assert.deepEqual(answer, { kind: "unchanged" });
  assert.equal(peakInFlight, PATHS.length, "all three conditional probes run in one parallel wave");
  assert.equal(github.graphqlCalls.length, 0);
  assert.deepEqual(
    github.restCalls.map((call) => [call.path, call.ifNoneMatch]),
    PATHS.map((path) => [path, KNOWN[path]]),
  );
});

test("a changed probe does the full read and hands back the new tags", async () => {
  const github = fakeApi({
    probe: (request) =>
      request.path.includes("/check-runs")
        ? { kind: "ok", status: 200, data: {}, etag: 'W/"checks-2"' }
        : { kind: "not-modified", ...(request.ifNoneMatch ? { etag: request.ifNoneMatch } : {}) },
  });
  const answer = await new PullRequestFollowReader(github.api).read(probed, undefined, {
    etags: KNOWN,
    skipIfUnchanged: true,
  });
  assert.equal(answer.kind, "ok");
  assert.equal(github.graphqlCalls.length, 1);
  assert.deepEqual(answer.kind === "ok" ? answer.etags : undefined, {
    ...KNOWN,
    [PATHS[1]!]: 'W/"checks-2"',
  });
  assert.equal(answer.kind === "ok" ? answer.probedUnchanged : undefined, undefined);
});

test("a forced read after an unchanged probe still reads, and says the probe saw nothing", async () => {
  const github = fakeApi({
    probe: (request) => ({
      kind: "not-modified",
      ...(request.ifNoneMatch ? { etag: request.ifNoneMatch } : {}),
    }),
  });
  const answer = await new PullRequestFollowReader(github.api).read(probed, undefined, {
    etags: KNOWN,
    skipIfUnchanged: false,
  });
  assert.equal(answer.kind, "ok");
  assert.equal(github.graphqlCalls.length, 1);
  assert.equal(answer.kind === "ok" ? answer.probedUnchanged : undefined, true);
});

test("a rate-limited probe aborts sibling probes before the full read and asks to retry when GitHub said", async () => {
  const abortedPaths: string[] = [];
  const github = fakeApi({
    probe: (request) => {
      if (request.path === PATHS[0]) {
        return { kind: "rate-limited", retryAt: T0 + 60_000, message: "slow down", sent: true };
      }
      return new Promise<GitHubApiResult<unknown>>((_resolve, reject) => {
        const onAbort = () => {
          abortedPaths.push(request.path);
          const error = new Error("The operation was aborted");
          error.name = "AbortError";
          reject(error);
        };
        if (request.signal?.aborted) onAbort();
        else request.signal?.addEventListener("abort", onAbort, { once: true });
      }) as unknown as GitHubApiResult<unknown>;
    },
  });
  const answer = await new PullRequestFollowReader(github.api).read(probed, undefined, {
    etags: KNOWN,
    skipIfUnchanged: true,
  });
  assert.deepEqual(answer, {
    kind: "retry",
    message: "GitHub's rate limit was reached; Aiden will try again later.",
    retryAt: T0 + 60_000,
  });
  assert.equal(github.graphqlCalls.length, 0);
  assert.equal(github.restCalls.length, PATHS.length, "all probe paths start together");
  assert.deepEqual(
    abortedPaths.sort(),
    PATHS.slice(1).sort(),
    "sibling probes abort as soon as one hits a rate limit",
  );
});

test("a follow without tags yet probes plainly, and one without a head commit probes only the pull request", async () => {
  const github = fakeApi({
    probe: (request) => ({ kind: "ok", status: 200, data: {}, etag: `W/"${request.path.length}"` }),
  });
  const first = await new PullRequestFollowReader(github.api).read(probed, undefined, {
    skipIfUnchanged: false,
  });
  assert.equal(first.kind, "ok");
  assert.ok(github.restCalls.every((call) => call.ifNoneMatch === undefined));
  assert.deepEqual(Object.keys(first.kind === "ok" ? (first.etags ?? {}) : {}), PATHS);

  const headless = fakeApi({ probe: () => ({ kind: "not-modified" }) });
  await new PullRequestFollowReader(headless.api).read(follow, undefined, {
    skipIfUnchanged: true,
  });
  assert.deepEqual(
    headless.restCalls.map((call) => call.path),
    [PATHS[0]],
  );
});

test("review bots count as reviewers without a permission check; deploy and coverage bots do not", async () => {
  const bot = (id: string, login: string, at: string) => ({
    id,
    body: `${login} says`,
    author: { __typename: "Bot", login },
    authorAssociation: "NONE",
    createdAt: at,
  });
  const { api, restCalls } = fakeApi({
    graphql: () => ({
      kind: "ok",
      status: 200,
      data: {
        viewer: { login: "sambit" },
        repository: {
          nameWithOwner: "acme/app",
          owner: { login: "acme" },
          pullRequest: pullRequestNode({
            comments: {
              nodes: [
                bot("b-review", "pullfrog", "2026-10-26T12:01:00Z"),
                bot("b-vercel", "vercel", "2026-10-26T12:02:00Z"),
                bot("b-actions", "github-actions[bot]", "2026-10-26T12:03:00Z"),
                {
                  id: "c-lookalike",
                  body: "I am not a bot",
                  author: { __typename: "User", login: "pullfrog-fan" },
                  authorAssociation: "NONE",
                  createdAt: "2026-10-26T12:04:00Z",
                },
              ],
            },
            reviews: { nodes: [] },
          }),
        },
      },
    }),
  });
  const result = await new PullRequestFollowReader(api, () => T0).read(follow);
  assert.equal(result.kind, "ok");
  if (result.kind !== "ok") return;
  const byId = new Map(result.observation.comments.map((comment) => [comment.id, comment]));
  assert.equal(byId.get("b-review")?.trusted, true, "a review bot");
  assert.equal(byId.get("b-review")?.bot, true);
  assert.equal(byId.get("b-vercel")?.trusted, false, "a deploy bot is skipped");
  assert.equal(byId.get("b-actions")?.trusted, false, "the skip list ignores the [bot] suffix");
  assert.equal(byId.get("c-lookalike")?.trusted, false, "a person's account is not a bot");
  assert.equal(byId.get("c-lookalike")?.bot, undefined);
  assert.equal(
    restCalls.some((call) => call.path.includes("/collaborators/")),
    false,
    "bots and outsiders need no permission check",
  );
});

test("comment trust checks run in parallel while keeping comment order, deduplicating shared authors, and isolating caller aborts", async () => {
  const pendingPermissions = new Map<
    string,
    { signal?: AbortSignal; resolve: (role: string) => void }
  >();
  const permissionRequests: string[] = [];
  const api = {
    async graphql<T>(request: GitHubGraphQlRequest): Promise<GitHubApiResult<T>> {
      const number = Number(request.variables?.number ?? 42);
      const comments =
        number === 42
          ? [
              {
                id: "c-slow-1",
                body: "First by alice",
                ...author("Alice", "MEMBER", "2026-10-26T12:01:00Z"),
              },
              {
                id: "c-fast",
                body: "Second by bob",
                ...author("bob", "COLLABORATOR", "2026-10-26T12:02:00Z"),
              },
              {
                id: "c-owner",
                body: "Third by owner",
                ...author("acme", "OWNER", "2026-10-26T12:03:00Z"),
              },
              {
                id: "c-slow-2",
                body: "Fourth by alice again",
                ...author("alice", "MEMBER", "2026-10-26T12:04:00Z"),
              },
              {
                id: "c-solo",
                body: "Fifth by solo",
                ...author("solo", "COLLABORATOR", "2026-10-26T12:05:00Z"),
              },
            ]
          : [
              {
                id: "p2-alice",
                body: "Alice on PR 43",
                ...author("alice", "COLLABORATOR", "2026-10-26T12:01:30Z"),
              },
              {
                id: "p2-bob",
                body: "Bob on PR 43",
                ...author("bob", "MEMBER", "2026-10-26T12:02:30Z"),
              },
            ];
      return {
        kind: "ok",
        status: 200,
        data: {
          viewer: { login: "sambit" },
          repository: {
            nameWithOwner: "acme/app",
            owner: { login: "acme" },
            pullRequest: pullRequestNode({
              number,
              comments: { nodes: comments },
              reviews: { nodes: [] },
            }),
          },
        },
      } as GitHubApiResult<T>;
    },
    async rest<T>(request: GitHubRestRequest): Promise<GitHubApiResult<T>> {
      const login = /\/collaborators\/([^/]+)\/permission$/u.exec(request.path)?.[1]?.toLowerCase();
      assert.ok(login);
      permissionRequests.push(login);
      return new Promise<GitHubApiResult<T>>((resolve, reject) => {
        const onAbort = () => {
          const error = new Error("The operation was aborted");
          error.name = "AbortError";
          reject(error);
        };
        if (request.signal?.aborted) {
          onAbort();
          return;
        }
        request.signal?.addEventListener("abort", onAbort, { once: true });
        pendingPermissions.set(`${login}-${permissionRequests.length}`, {
          signal: request.signal,
          resolve: (permission) => {
            request.signal?.removeEventListener("abort", onAbort);
            resolve({ kind: "ok", status: 200, data: { permission } } as GitHubApiResult<T>);
          },
        });
      });
    },
  };

  const reader = new PullRequestFollowReader(api, () => T0);
  const firstAbort = new AbortController();
  const secondAbort = new AbortController();
  const firstRead = reader.read(
    { host: "github.com", repository: "acme/app", number: 42 },
    firstAbort.signal,
  );
  const secondRead = reader.read(
    { host: "github.com", repository: "acme/app", number: 43 },
    secondAbort.signal,
  );

  await new Promise<void>((resolve) => setImmediate(resolve));
  // Alice (3 comments across 2 concurrent reads), Bob (2 comments across 2 reads), and Solo (1 comment on PR 42)
  // each send one permission request concurrently.
  assert.deepEqual([...permissionRequests].sort(), ["alice", "bob", "solo"]);

  const aliceEntry = [...pendingPermissions.entries()].find(([key]) =>
    key.startsWith("alice-"),
  )![1];
  const bobEntry = [...pendingPermissions.entries()].find(([key]) => key.startsWith("bob-"))![1];
  const soloEntry = [...pendingPermissions.entries()].find(([key]) => key.startsWith("solo-"))![1];

  // Aborting PR 42 cancels solo (no other waiter) but keeps shared alice and bob alive for PR 43.
  firstAbort.abort();
  await assert.rejects(firstRead, { name: "AbortError" });
  assert.equal(
    soloEntry.signal?.aborted,
    true,
    "sole-waiter permission lookup aborts with its caller",
  );
  assert.equal(
    aliceEntry.signal?.aborted,
    false,
    "shared permission lookup survives one caller aborting",
  );
  assert.equal(
    bobEntry.signal?.aborted,
    false,
    "shared permission lookup survives one caller aborting",
  );

  // Resolve bob before alice to verify comment order stays stable regardless of completion order.
  bobEntry.resolve("read");
  aliceEntry.resolve("write");
  const secondResult = await secondRead;
  assert.equal(secondResult.kind, "ok");
  if (secondResult.kind !== "ok") return;
  assert.deepEqual(
    secondResult.observation.comments.map((comment) => [comment.id, comment.trusted]),
    [
      ["p2-alice", true],
      ["p2-bob", false],
    ],
  );

  // Start a fresh read of PR 42: alice and bob come from the hourly cache, while solo is requested fresh
  // because its earlier request was aborted before completing.
  permissionRequests.length = 0;
  const replay = reader.read({ host: "github.com", repository: "acme/app", number: 42 });
  await new Promise<void>((resolve) => setImmediate(resolve));
  assert.deepEqual(permissionRequests, ["solo"]);
  const replaySolo = [...pendingPermissions.entries()].find(
    ([key]) => key.startsWith("solo-") && !pendingPermissions.get(key)?.signal?.aborted,
  )![1];
  replaySolo.resolve("maintain");
  const replayResult = await replay;
  assert.equal(replayResult.kind, "ok");
  if (replayResult.kind !== "ok") return;
  assert.deepEqual(
    replayResult.observation.comments.map((comment) => [comment.id, comment.trusted]),
    [
      ["c-slow-1", true],
      ["c-fast", false],
      ["c-owner", true],
      ["c-slow-2", true],
      ["c-solo", true],
    ],
  );
});

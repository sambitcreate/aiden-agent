import assert from "node:assert/strict";
import test from "node:test";
import { GitHubApi, type GitHubApiResult } from "./github-api.js";
import { GitHubCredentialSource } from "./github-credentials.js";
import { fixedCredentials, jsonResponse, recordingFetch } from "./github-test-fetch.js";

const NOW = Date.parse("2026-10-07T20:00:00Z");

function api(
  responder: Parameters<typeof recordingFetch>[0],
  tokens = { "github.com": "dotcom-token" } as Record<string, string>,
) {
  const recorded = recordingFetch(responder);
  const credentials = fixedCredentials(tokens);
  const client = new GitHubApi({ credentials, fetch: recorded.fetch, now: () => NOW });
  return { client, credentials, ...recorded };
}

const read = { operation: "test.read" } as const;

test("requests reach the API root for github.com, GHE.com and GHES", async () => {
  const { client, requests } = api(() => jsonResponse({ data: { viewer: { login: "me" } } }), {
    "github.com": "a",
    "acme.ghe.com": "b",
    "github.acme.test": "c",
  });
  await client.rest({ ...read, host: "github.com", path: "/repos/acme/app" });
  await client.rest({ ...read, host: "acme.ghe.com", path: "/repos/acme/app" });
  await client.rest({ ...read, host: "github.acme.test", path: "/repos/acme/app" });
  await client.graphql({ ...read, host: "github.com", query: "query { viewer { login } }" });
  await client.graphql({ ...read, host: "acme.ghe.com", query: "query { viewer { login } }" });
  await client.graphql({ ...read, host: "github.acme.test", query: "query { viewer { login } }" });
  assert.deepEqual(
    requests.map((request) => request.url),
    [
      "https://api.github.com/repos/acme/app",
      "https://api.acme.ghe.com/repos/acme/app",
      "https://github.acme.test/api/v3/repos/acme/app",
      "https://api.github.com/graphql",
      "https://api.acme.ghe.com/graphql",
      "https://github.acme.test/api/graphql",
    ],
  );
  assert.equal(requests[0].headers["X-GitHub-Api-Version"], "2022-11-28");
});

test("an unauthorized discovered host never receives the enterprise token", async () => {
  const recorded = recordingFetch(() => jsonResponse({ data: { viewer: { login: "me" } } }));
  const credentials = new GitHubCredentialSource({
    env: () => ({ GH_ENTERPRISE_TOKEN: "enterprise-secret" }),
    knownHosts: async () => [],
    ghAuthToken: async () => {
      throw new Error("gh must not run for an unauthorized host");
    },
  });
  const client = new GitHubApi({ credentials, fetch: recorded.fetch, now: () => NOW });
  const attacker = await client.graphql({
    ...read,
    host: "attacker.example",
    query: "query { viewer { login } }",
  });
  assert.equal(attacker.kind, "unavailable");
  assert.equal(recorded.requests.length, 0);

  const configured = new GitHubApi({
    credentials: new GitHubCredentialSource({
      env: () => ({ GH_ENTERPRISE_TOKEN: "enterprise-secret", GH_HOST: "git.corp.example" }),
      knownHosts: async () => [],
    }),
    fetch: recorded.fetch,
    now: () => NOW,
  });
  const accepted = await configured.graphql({
    ...read,
    host: "git.corp.example",
    query: "query { viewer { login } }",
  });
  assert.equal(accepted.kind, "ok");
  assert.equal(recorded.requests.length, 1);
  assert.equal(recorded.requests[0]!.url, "https://git.corp.example/api/graphql");
  assert.equal(recorded.requests[0]!.headers.Authorization, "Bearer enterprise-secret");
});

test("each host's token is only ever sent to that host", async () => {
  const { client, requests } = api(() => jsonResponse({}), {
    "github.com": "dotcom-secret",
    "github.acme.test": "enterprise-secret",
  });
  await client.rest({ ...read, host: "github.acme.test", path: "/repos/acme/app" });
  await client.rest({ ...read, host: "github.com", path: "/repos/acme/app" });
  for (const request of requests) {
    const host = new URL(request.url).hostname;
    const expected = host === "api.github.com" ? "dotcom-secret" : "enterprise-secret";
    assert.equal(request.headers.Authorization, `Bearer ${expected}`);
  }
  await assert.rejects(
    () => client.rest({ ...read, host: "github.com", path: "//evil.test/steal" }),
    /relative/u,
  );
  await assert.rejects(
    () => client.rest({ ...read, host: "github.com", path: "https://evil.test/x" }),
    /relative/u,
  );
  assert.equal(requests.length, 2);
});

test("a credential issued for another host is refused before sending", async () => {
  const recorded = recordingFetch(() => jsonResponse({}));
  const client = new GitHubApi({
    fetch: recorded.fetch,
    credentials: {
      resolve: async () => ({
        ok: true,
        credential: {
          host: "github.com",
          token: "dotcom-secret",
          fingerprint: "x",
          source: "environment",
        },
      }),
      invalidate: () => undefined,
    },
  });
  const result = await client.rest({ ...read, host: "github.acme.test", path: "/repos/a/b" });
  assert.equal(result.kind, "unavailable");
  assert.equal(recorded.requests.length, 0);
});

test("rate limits are recognized in every shape GitHub uses, with the right retry time", async () => {
  const resetSeconds = NOW / 1000 + 600;
  const cases: Array<[string, () => Response, number | undefined]> = [
    [
      "429 with retry-after seconds",
      () => jsonResponse({ message: "Too many" }, 429, { "retry-after": "60" }),
      NOW + 60_000,
    ],
    [
      "403 with remaining 0",
      () =>
        jsonResponse({ message: "API rate limit exceeded" }, 403, {
          "x-ratelimit-remaining": "0",
          "x-ratelimit-reset": String(resetSeconds),
        }),
      resetSeconds * 1000,
    ],
    [
      "403 with an HTTP-date retry-after",
      () =>
        jsonResponse({ message: "slow down" }, 403, {
          "retry-after": new Date(NOW + 120_000).toUTCString(),
        }),
      NOW + 120_000,
    ],
    [
      "403 secondary rate limit without headers",
      () => jsonResponse({ message: "You have exceeded a secondary rate limit." }, 403),
      undefined,
    ],
    [
      "403 secondary limit with leftover primary quota",
      () =>
        jsonResponse({ message: "You have exceeded a secondary rate limit." }, 403, {
          "x-ratelimit-remaining": "4999",
          "x-ratelimit-reset": String(resetSeconds),
        }),
      undefined,
    ],
  ];
  for (const [name, respond, retryAt] of cases) {
    const { client } = api(respond);
    const result = await client.rest({ ...read, host: "github.com", path: "/repos/a/b" });
    assert.equal(result.kind, "rate-limited", name);
    assert.equal(result.kind === "rate-limited" ? result.retryAt : "none", retryAt, name);
  }
});

test("GraphQL rate limits are recognized from typed, header and untyped errors", async () => {
  const resetSeconds = NOW / 1000 + 300;
  const responses = [
    jsonResponse(
      { errors: [{ type: "RATE_LIMITED", message: "API rate limit exceeded for user." }] },
      200,
      {
        "x-ratelimit-reset": String(resetSeconds),
        "x-ratelimit-remaining": "0",
      },
    ),
    jsonResponse({ data: null, errors: [{ message: "Something went wrong" }] }, 200, {
      "x-ratelimit-remaining": "0",
      "x-ratelimit-reset": String(resetSeconds),
    }),
    jsonResponse({ errors: [{ message: "API rate limit already exceeded for user ID 1." }] }, 200),
  ];
  for (const response of responses) {
    const { client } = api(() => response);
    const result = await client.graphql({
      ...read,
      host: "github.com",
      query: "query { viewer { login } }",
    });
    assert.equal(result.kind, "rate-limited");
  }
});

test("a permission 403 is a failure, not a rate limit", async () => {
  const { client } = api(() =>
    jsonResponse({ message: "Resource not accessible by integration" }, 403, {
      "x-ratelimit-remaining": "4999",
    }),
  );
  const result = await client.rest({ ...read, host: "github.com", path: "/repos/a/b" });
  assert.deepEqual(result, {
    kind: "failed",
    status: 403,
    message: "Resource not accessible by integration",
  });
});

test("304 is a success only when the request was conditional", async () => {
  const { client } = api(() => new Response(null, { status: 304, headers: { etag: '"abc"' } }));
  const conditional = await client.rest({
    ...read,
    host: "github.com",
    path: "/repos/a/b/pulls/1",
    ifNoneMatch: '"abc"',
  });
  assert.deepEqual(conditional, { kind: "not-modified", etag: '"abc"' });
  const unconditional = await client.rest({
    ...read,
    host: "github.com",
    path: "/repos/a/b/pulls/1",
  });
  assert.equal(unconditional.kind, "failed");
});

test("GraphQL errors fail with GitHub's message; NOT_FOUND keeps partial data", async () => {
  const { client } = api((request) =>
    request.json?.query?.includes("partial")
      ? jsonResponse({
          data: { a: { id: 1 }, b: null },
          errors: [{ type: "NOT_FOUND", message: "Could not resolve to a PullRequest." }],
        })
      : jsonResponse({
          data: null,
          errors: [{ type: "FORBIDDEN", message: "Resource not accessible" }],
        }),
  );
  const failed = await client.graphql({ ...read, host: "github.com", query: "query { x }" });
  assert.deepEqual(failed, { kind: "failed", status: 200, message: "Resource not accessible" });
  const partial = await client.graphql<{ a: unknown; b: unknown }>({
    ...read,
    host: "github.com",
    query: "query partial { x }",
  });
  assert.equal(partial.kind, "not-found");
  assert.deepEqual(partial.kind === "not-found" ? partial.data : undefined, {
    a: { id: 1 },
    b: null,
  });
});

test("errors scoped to one field leave the rest of a GraphQL answer usable", async () => {
  const { client } = api(() =>
    jsonResponse({
      data: { e0: { nameWithOwner: "a/b" }, e1: null },
      errors: [{ type: "FORBIDDEN", message: "Resource not accessible", path: ["e1"] }],
    }),
  );
  const result = await client.graphql({ ...read, host: "github.com", query: "query { e0 e1 }" });
  assert.equal(result.kind, "ok");
  assert.deepEqual(result.kind === "ok" ? result.data : undefined, {
    e0: { nameWithOwner: "a/b" },
    e1: null,
  });
  assert.deepEqual(result.kind === "ok" ? result.errors : undefined, [
    { type: "FORBIDDEN", message: "Resource not accessible", path: ["e1"] },
  ]);
});

test("a 401 drops the token so the next request asks the credential source again", async () => {
  let issued = 0;
  const recorded = recordingFetch((request) =>
    request.headers.Authorization === "Bearer token-1"
      ? jsonResponse({ message: "Bad credentials" }, 401)
      : jsonResponse({ full_name: "a/b" }),
  );
  const credentials = new GitHubCredentialSource({
    env: () => ({}),
    ghAuthToken: async () => `token-${++issued}`,
  });
  const client = new GitHubApi({ credentials, fetch: recorded.fetch });
  const refused = await client.rest({ ...read, host: "github.com", path: "/repos/a/b" });
  assert.equal(refused.kind, "unauthorized");
  const retried = await client.rest({ ...read, host: "github.com", path: "/repos/a/b" });
  assert.equal(retried.kind, "ok");
  assert.deepEqual(
    recorded.requests.map((request) => request.headers.Authorization),
    ["Bearer token-1", "Bearer token-2"],
  );
});

test("a missing credential is reported without contacting GitHub", async () => {
  const { client, requests } = api(() => jsonResponse({}), {});
  const result = await client.rest({ ...read, host: "github.com", path: "/repos/a/b" });
  assert.deepEqual(result, { kind: "unavailable", reason: "unauthenticated", message: "Sign in." });
  assert.equal(requests.length, 0);
});

test("oversized responses and timeouts fail without hanging", async () => {
  const big = recordingFetch(() => new Response("x".repeat(2_048)));
  const capped = new GitHubApi({
    credentials: fixedCredentials({ "github.com": "t" }),
    fetch: big.fetch,
    maxResponseBytes: 1_024,
  });
  assert.equal((await capped.rest({ ...read, host: "github.com", path: "/x" })).kind, "failed");

  const slow = new GitHubApi({
    credentials: fixedCredentials({ "github.com": "t" }),
    timeoutMs: 20,
    fetch: (_url, init) =>
      new Promise((_resolve, reject) =>
        init.signal.addEventListener("abort", () =>
          reject(Object.assign(new Error("aborted"), { name: "AbortError" })),
        ),
      ),
  });
  const result = await slow.rest({ ...read, host: "github.com", path: "/x" });
  assert.equal(result.kind, "failed");
  assert.match(result.kind === "failed" ? result.message : "", /did not answer/u);
});

test("a caller abort rejects instead of becoming a GitHub failure", async () => {
  const controller = new AbortController();
  const client = new GitHubApi({
    credentials: fixedCredentials({ "github.com": "t" }),
    fetch: (_url, init) =>
      new Promise((_resolve, reject) => {
        init.signal.addEventListener("abort", () =>
          reject(Object.assign(new Error("aborted"), { name: "AbortError" })),
        );
        setTimeout(() => controller.abort(), 5);
      }),
  });
  await assert.rejects(
    () => client.rest({ ...read, host: "github.com", path: "/x", signal: controller.signal }),
    /aborted/u,
  );
});

test("no more than eight requests are in flight at once", async () => {
  let active = 0;
  let peak = 0;
  const release: Array<() => void> = [];
  const client = new GitHubApi({
    credentials: fixedCredentials({ "github.com": "t" }),
    fetch: () =>
      new Promise<Response>((resolve) => {
        active += 1;
        peak = Math.max(peak, active);
        release.push(() => {
          active -= 1;
          resolve(jsonResponse({}));
        });
      }),
  });
  const all: Array<Promise<GitHubApiResult<unknown>>> = [];
  for (let index = 0; index < 12; index += 1) {
    all.push(client.rest({ ...read, interactive: true, host: "github.com", path: `/x/${index}` }));
  }
  while (release.length < 8) await new Promise((resolve) => setImmediate(resolve));
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.equal(peak, 8);
  while (release.length > 0) {
    release.shift()?.();
    await new Promise((resolve) => setImmediate(resolve));
  }
  const results = await Promise.all(all);
  assert.equal(results.filter((result) => result.kind === "ok").length, 12);
  assert.equal(peak, 8);
});

test("background requests keep interactive headroom and yield queued priority to interactive reads", async () => {
  interface InFlight {
    path: string;
    finish: () => void;
  }

  let activeTotal = 0;
  let activeBackground = 0;
  let peakTotal = 0;
  let peakBackground = 0;
  const started: string[] = [];
  const inFlight: InFlight[] = [];

  const client = new GitHubApi({
    credentials: fixedCredentials({ "github.com": "t" }),
    fetch: (input, init) =>
      new Promise<Response>((resolve, reject) => {
        const path = new URL(input).pathname;
        const background = path.startsWith("/bg/");
        started.push(path);
        activeTotal += 1;
        if (background) activeBackground += 1;
        peakTotal = Math.max(peakTotal, activeTotal);
        peakBackground = Math.max(peakBackground, activeBackground);
        const onAbort = () => {
          activeTotal -= 1;
          if (background) activeBackground -= 1;
          reject(Object.assign(new Error("aborted"), { name: "AbortError" }));
        };
        init.signal.addEventListener("abort", onAbort, { once: true });
        inFlight.push({
          path,
          finish: () => {
            init.signal.removeEventListener("abort", onAbort);
            activeTotal -= 1;
            if (background) activeBackground -= 1;
            resolve(jsonResponse({ path }));
          },
        });
      }),
  });

  const settleTicks = async () => {
    for (let tick = 0; tick < 6; tick += 1) await new Promise((resolve) => setImmediate(resolve));
  };

  // Saturate background capacity with 10 requests: at most 6 start, reserving 2 slots.
  const background = Array.from({ length: 10 }, (_, index) =>
    client.rest({ ...read, host: "github.com", path: `/bg/${index}` }),
  );
  await settleTicks();
  assert.equal(activeBackground, 6, "background reads stop at 6 to leave interactive headroom");
  assert.equal(activeTotal, 6);

  // Two interactive reads start immediately without waiting for any background read.
  const interactive1 = client.rest({
    ...read,
    interactive: true,
    host: "github.com",
    path: "/ui/1",
  });
  const interactive2 = client.rest({
    ...read,
    interactive: true,
    host: "github.com",
    path: "/ui/2",
  });
  await settleTicks();
  assert.equal(activeTotal, 8);
  assert.ok(started.includes("/ui/1"));
  assert.ok(started.includes("/ui/2"));

  // A third interactive read (and an aborted fourth) queue behind the full 8 slots,
  // but still jump ahead of the 4 earlier-queued background reads when a slot opens.
  const abortedInteractive = new AbortController();
  const interactiveAborted = client.rest({
    ...read,
    interactive: true,
    host: "github.com",
    path: "/ui/aborted",
    signal: abortedInteractive.signal,
  });
  const interactive3 = client.rest({
    ...read,
    interactive: true,
    host: "github.com",
    path: "/ui/3",
  });
  await settleTicks();
  abortedInteractive.abort();
  await assert.rejects(() => interactiveAborted, /aborted/u);

  const firstBgIndex = inFlight.findIndex((item) => item.path.startsWith("/bg/"));
  assert.ok(firstBgIndex >= 0);
  inFlight.splice(firstBgIndex, 1)[0]!.finish();
  await settleTicks();
  assert.ok(
    started.includes("/ui/3"),
    "queued interactive read starts ahead of queued background reads",
  );
  assert.equal(
    started.filter((path) => path.startsWith("/bg/")).length,
    6,
    "no queued background read cut ahead of /ui/3",
  );
  assert.equal(activeTotal, 8);

  // Finishing interactive reads restores headroom without letting background exceed 6.
  while (inFlight.length > 0) {
    inFlight.shift()!.finish();
    await settleTicks();
  }
  const results = await Promise.all([...background, interactive1, interactive2, interactive3]);
  assert.equal(results.filter((result) => result.kind === "ok").length, 13);
  assert.equal(peakBackground, 6);
  assert.equal(peakTotal, 8);
});

test("oversized and stalled GitHub response bodies cancel non-blockingly, unlock streams, and release concurrency slots", async () => {
  let finishOversizeCancel!: () => void;
  let oversizeCancelCalls = 0;
  const oversizeStream = new ReadableStream<Uint8Array>({
    start(controller) {
      controller.enqueue(new Uint8Array(64));
    },
    cancel() {
      oversizeCancelCalls += 1;
      return new Promise<void>((resolve) => {
        finishOversizeCancel = resolve;
      });
    },
  });
  const client = new GitHubApi({
    credentials: fixedCredentials({ "github.com": "t" }),
    maxResponseBytes: 16,
    concurrency: 1,
    timeoutMs: 25,
    fetch: async (url) => {
      if (url.endsWith("/oversize")) return new Response(oversizeStream, { status: 200 });
      if (url.endsWith("/stalled-timeout")) {
        return new Response(stalledTimeoutStream, { status: 200 });
      }
      if (url.endsWith("/stalled-abort")) {
        return new Response(stalledAbortStream, { status: 200 });
      }
      return jsonResponse({ ok: true });
    },
  });

  let finishTimeoutCancel!: () => void;
  let timeoutCancelCalls = 0;
  const stalledTimeoutStream = new ReadableStream<Uint8Array>({
    pull: () => new Promise(() => undefined),
    cancel() {
      timeoutCancelCalls += 1;
      return new Promise<void>((resolve) => {
        finishTimeoutCancel = resolve;
      });
    },
  });

  let finishAbortCancel!: () => void;
  let abortCancelCalls = 0;
  const stalledAbortStream = new ReadableStream<Uint8Array>({
    pull: () => new Promise(() => undefined),
    cancel() {
      abortCancelCalls += 1;
      return new Promise<void>((resolve) => {
        finishAbortCancel = resolve;
      });
    },
  });

  const oversized = await client.rest({ ...read, host: "github.com", path: "/oversize" });
  assert.equal(oversized.kind, "failed");
  assert.match(oversized.kind === "failed" ? oversized.message : "", /larger than Aiden accepts/u);
  assert.equal(oversizeCancelCalls, 1);
  assert.equal(oversizeStream.locked, false);
  finishOversizeCancel();

  const timedOut = await client.rest({ ...read, host: "github.com", path: "/stalled-timeout" });
  assert.equal(timedOut.kind, "failed");
  assert.match(timedOut.kind === "failed" ? timedOut.message : "", /did not answer/u);
  assert.equal(timeoutCancelCalls, 1);
  assert.equal(stalledTimeoutStream.locked, false);
  finishTimeoutCancel();

  const callerAbort = new AbortController();
  const pendingAbort = client.rest({
    ...read,
    host: "github.com",
    path: "/stalled-abort",
    signal: callerAbort.signal,
  });
  setTimeout(() => callerAbort.abort(), 5);
  await assert.rejects(() => pendingAbort, /aborted/u);
  assert.equal(abortCancelCalls, 1);
  assert.equal(stalledAbortStream.locked, false);
  finishAbortCancel();

  // The single concurrency slot must still be free after all three failures.
  const followUp = await client.rest({ ...read, host: "github.com", path: "/ok" });
  assert.equal(followUp.kind, "ok");
});

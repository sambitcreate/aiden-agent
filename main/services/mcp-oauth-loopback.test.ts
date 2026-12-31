import assert from "node:assert/strict";
import * as http from "node:http";
import * as net from "node:net";
import test from "node:test";
import {
  mcpOAuthLoopbackHolder,
  startMcpOAuthLoopback,
  type McpOAuthLoopbackOptions,
} from "./mcp-oauth-loopback.js";
import { McpOAuthCallbackError } from "./mcp-oauth-session.js";
import { aidenLoopbackPorts } from "./loopback-ports.js";

async function freePort(): Promise<number> {
  const server = net.createServer();
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as net.AddressInfo;
  await new Promise<void>((resolve) => server.close(() => resolve()));
  return port;
}

function options(
  port: number,
  patch: Partial<McpOAuthLoopbackOptions> = {},
  state = "expected",
): McpOAuthLoopbackOptions {
  return {
    port,
    redirectUri: `http://127.0.0.1:${port}/callback`,
    label: "Linear",
    timeoutMs: 5_000,
    authorization: {
      state,
      callback: (url) => {
        if (url.searchParams.get("state") !== state) throw new Error("bad state");
        const error = url.searchParams.get("error");
        if (error)
          return {
            error: new McpOAuthCallbackError(
              error,
              url.searchParams.get("error_description") ?? undefined,
            ),
          };
        return { code: url.searchParams.get("code") ?? "" };
      },
    },
    ...patch,
  };
}

function page(
  port: number,
  path: string,
  headers?: http.OutgoingHttpHeaders,
): Promise<{ status: number; body: string }> {
  return new Promise((resolve, reject) => {
    http
      .get({ host: "127.0.0.1", port, path, headers, agent: false }, (res) => {
        let body = "";
        res.setEncoding("utf8");
        res.on("data", (chunk: string) => {
          body += chunk;
        });
        res.on("end", () => resolve({ status: res.statusCode ?? 0, body }));
      })
      .on("error", reject);
  });
}

async function get(
  port: number,
  path: string,
  headers?: http.OutgoingHttpHeaders,
): Promise<number> {
  return (await page(port, path, headers)).status;
}

function ipv6Page(
  port: number,
  path: string,
  headers?: http.OutgoingHttpHeaders,
): Promise<{ status: number; body: string }> {
  return new Promise((resolve, reject) => {
    http
      .get({ host: "::1", family: 6, port, path, headers, agent: false }, (res) => {
        let body = "";
        res.setEncoding("utf8");
        res.on("data", (chunk: string) => {
          body += chunk;
        });
        res.on("end", () => resolve({ status: res.statusCode ?? 0, body }));
      })
      .on("error", reject);
  });
}

function rawHttp(port: number, payload: string): Promise<{ status: number; body: string }> {
  return new Promise((resolve, reject) => {
    const socket = net.connect(port, "127.0.0.1", () => socket.write(payload));
    socket.setEncoding("utf8");
    let response = "";
    socket.on("data", (chunk: string) => {
      response += chunk;
    });
    socket.on("error", reject);
    socket.on("close", () => {
      const status = Number(/^HTTP\/1\.1 (\d{3})/u.exec(response)?.[1] ?? 0);
      const body = response.split("\r\n\r\n").slice(1).join("\r\n\r\n");
      resolve({ status, body });
    });
  });
}

async function ipv6LoopbackAvailable(): Promise<boolean> {
  return new Promise((resolve) => {
    const server = net.createServer();
    server.once("error", () => resolve(false));
    server.listen(0, "::1", () => server.close(() => resolve(true)));
  });
}

test("the browser callback delivers the code, waits for the outcome, and closing frees the port", async () => {
  const port = await freePort();
  const loopback = await startMcpOAuthLoopback(options(port));
  assert.equal(await get(port, "/callback?state=forged&code=x"), 400);
  let answered = false;
  const browser = page(port, "/callback?state=expected&code=abc").finally(() => {
    answered = true;
  });
  assert.equal(await loopback.waitForCode(), "abc");
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(answered, false, "the tab is not told anything before the code exchange");
  loopback.finish({ ok: true });
  const shown = await browser;
  assert.equal(shown.status, 200);
  assert.match(shown.body, /Connected/u);
  loopback.close();
  assert.equal(mcpOAuthLoopbackHolder(port), undefined);
  const again = await startMcpOAuthLoopback(options(port));
  again.close();
});

test("concurrent sign-ins share one loopback listener, route by state, and close only after the last attempt finishes", async () => {
  const port = await freePort();
  const [first, second] = await Promise.all([
    startMcpOAuthLoopback(options(port, { label: "Notion" }, "state-notion")),
    startMcpOAuthLoopback(options(port, { label: "Linear" }, "state-linear")),
  ]);
  assert.equal(aidenLoopbackPorts.has(port), true);

  // Unknown state returns 400 without disturbing waiting attempts.
  assert.equal(await get(port, "/callback?state=unknown&code=bad"), 400);

  let secondAnswered = false;
  const secondTab = page(port, "/callback?state=state-linear&code=code-linear", {
    host: `localhost:${port}`,
  }).finally(() => {
    secondAnswered = true;
  });
  const firstTab = page(port, "/callback?state=state-notion&code=code-notion", {
    host: `127.0.0.1:${port}`,
  });

  assert.equal(await second.waitForCode(), "code-linear");
  assert.equal(await first.waitForCode(), "code-notion");
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(secondAnswered, false, "each tab stays open until its own finish is called");

  second.finish({ ok: true });
  const secondShown = await secondTab;
  assert.equal(secondShown.status, 200);
  assert.match(secondShown.body, /Connected/u);
  second.close();
  assert.equal(
    aidenLoopbackPorts.has(port),
    true,
    "shared listener stays registered while another attempt is still active",
  );
  assert.equal(mcpOAuthLoopbackHolder(port), "Notion");

  first.finish({ ok: false, message: "Token exchange failed." });
  const firstShown = await firstTab;
  assert.equal(firstShown.status, 200);
  assert.match(firstShown.body, /Sign-in failed/u);
  first.close();
  assert.equal(aidenLoopbackPorts.has(port), false);
  assert.equal(mcpOAuthLoopbackHolder(port), undefined);
});

test("requests with a non-loopback Host header receive HTTP 403 without affecting waiting attempts", async () => {
  const port = await freePort();
  const loopback = await startMcpOAuthLoopback(options(port, {}, "state-host"));
  try {
    assert.equal(
      await get(port, "/callback?state=state-host&code=x", { host: `evil.example:${port}` }),
      403,
    );
    assert.equal(await get(port, "/callback?state=state-host&code=x", { host: "127.0.0.1" }), 403);
    assert.equal(
      await get(port, "/callback?state=state-host&code=x", { host: `localhost:${port + 1}` }),
      403,
    );
    const tab = page(port, "/callback?state=state-host&code=good", {
      host: `localhost:${port}`,
    });
    assert.equal(await loopback.waitForCode(), "good");
    loopback.finish({ ok: true });
    assert.equal((await tab).status, 200);
  } finally {
    loopback.close();
  }
});

test("timing out the last active attempt closes the shared listener and frees the port", async () => {
  const port = await freePort();
  const loopback = await startMcpOAuthLoopback(options(port, { timeoutMs: 30 }, "state-timeout"));
  assert.equal(aidenLoopbackPorts.has(port), true);
  await assert.rejects(loopback.waitForCode(), /timed out/u);
  assert.equal(aidenLoopbackPorts.has(port), false);
  assert.equal(mcpOAuthLoopbackHolder(port), undefined);
});

test("timing out one attempt keeps the shared listener for the remaining attempt and explains a late callback", async () => {
  const port = await freePort();
  const short = await startMcpOAuthLoopback(
    options(port, { timeoutMs: 30, label: "Short" }, "state-short"),
  );
  const long = await startMcpOAuthLoopback(
    options(port, { timeoutMs: 5_000, label: "Long" }, "state-long"),
  );
  try {
    await assert.rejects(short.waitForCode(), /timed out/u);
    assert.equal(aidenLoopbackPorts.has(port), true);
    assert.equal(mcpOAuthLoopbackHolder(port), "Long");

    // The provider reports the flow's final outcome after the timeout.
    short.finish({ ok: false, message: "Sign-in timed out." });
    const late = await page(port, "/callback?state=state-short&code=late");
    assert.match(late.body, /Sign-in timed out\./u);

    const tab = page(port, "/callback?state=state-long&code=still-waiting");
    assert.equal(await long.waitForCode(), "still-waiting");
    long.finish({ ok: true });
    const shown = await tab;
    assert.equal(shown.status, 200);
    assert.match(shown.body, /Connected/u);
  } finally {
    long.close();
  }
  assert.equal(aidenLoopbackPorts.has(port), false);
  assert.equal(mcpOAuthLoopbackHolder(port), undefined);
});

test("a replayed callback for a state that already delivered a code gets 400 without disturbing other attempts", async () => {
  const port = await freePort();
  const [loopback, other] = await Promise.all([
    startMcpOAuthLoopback(options(port, {}, "state-replay")),
    startMcpOAuthLoopback(options(port, { label: "Other" }, "state-other")),
  ]);
  try {
    const tab = page(port, "/callback?state=state-replay&code=first");
    assert.equal(await loopback.waitForCode(), "first");
    const replay = await page(port, "/callback?state=state-replay&code=second");
    assert.equal(replay.status, 400);
    assert.match(replay.body, /Invalid OAuth callback/u);

    loopback.finish({ ok: true });
    assert.equal((await tab).status, 200);
    loopback.close();
    const replayAgain = await page(port, "/callback?state=state-replay&code=third");
    assert.equal(replayAgain.status, 400);
    assert.match(replayAgain.body, /Invalid OAuth callback/u);
    assert.equal(mcpOAuthLoopbackHolder(port), "Other");
  } finally {
    loopback.close();
    other.close();
  }
});

test("a sibling cancelled by another sign-in gets an accurate page when its callback arrives late", async () => {
  const port = await freePort();
  const controller = new AbortController();
  const cancelled = await startMcpOAuthLoopback(
    options(port, { signal: controller.signal, label: "Sibling" }, "state-sibling"),
  );
  const active = await startMcpOAuthLoopback(options(port, { label: "Other" }, "state-active"));
  try {
    controller.abort(new Error("completed elsewhere"));
    cancelled.finish({ ok: "completed-elsewhere" });
    const late = await page(port, "/callback?state=state-sibling&code=late");
    assert.equal(late.status, 200);
    assert.match(late.body, /Sign-in completed in another window/u);

    const tab = page(port, "/callback?state=state-active&code=ok");
    assert.equal(await active.waitForCode(), "ok");
    active.finish({ ok: true });
    assert.equal((await tab).status, 200);
  } finally {
    active.close();
  }
});

test("malformed or absolute-form request targets get 400 without crashing or reaching callback", async () => {
  const port = await freePort();
  const loopback = await startMcpOAuthLoopback(options(port, {}, "state-target"));
  try {
    const malformed = await rawHttp(
      port,
      `GET http://[ HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nConnection: close\r\n\r\n`,
    );
    assert.equal(malformed.status, 400);
    const absolute = await rawHttp(
      port,
      `GET http://evil.example/callback?state=state-target&code=stolen HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nConnection: close\r\n\r\n`,
    );
    assert.equal(absolute.status, 400);
    const protocolRelative = await rawHttp(
      port,
      `GET //evil.example/callback?state=state-target&code=stolen HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nConnection: close\r\n\r\n`,
    );
    assert.equal(protocolRelative.status, 400);

    let received: string | undefined;
    const pendingCode = loopback.waitForCode().then((value) => {
      received = value;
      return value;
    });
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.equal(received, undefined);
    const tab = page(port, "/callback?state=state-target&code=good");
    assert.equal(await pendingCode, "good");
    loopback.finish({ ok: true });
    assert.equal((await tab).status, 200);
  } finally {
    loopback.close();
  }
});

test("localhost callbacks work over the IPv6 loopback and the Host allowlist accepts [::1]", async (t) => {
  if (!(await ipv6LoopbackAvailable())) {
    t.skip("IPv6 loopback is not available");
    return;
  }
  const port = await freePort();
  const [first, second] = await Promise.all([
    startMcpOAuthLoopback(options(port, {}, "state-v6-localhost")),
    startMcpOAuthLoopback(options(port, {}, "state-v6-literal")),
  ]);
  try {
    assert.equal(
      await get(port, "/callback?state=state-v6-localhost&code=x", {
        host: `evil.example:${port}`,
      }),
      403,
    );
    assert.equal(
      await get(port, "/callback?state=state-v6-localhost&code=x", {
        host: `[::1]:${port + 1}`,
      }),
      403,
    );
    const localhostTab = ipv6Page(port, "/callback?state=state-v6-localhost&code=via-localhost", {
      host: `localhost:${port}`,
    });
    assert.equal(await first.waitForCode(), "via-localhost");
    first.finish({ ok: true });
    const shownLocalhost = await localhostTab;
    assert.equal(shownLocalhost.status, 200);
    assert.match(shownLocalhost.body, /Connected/u);

    const literalTab = ipv6Page(port, "/callback?state=state-v6-literal&code=via-literal", {
      host: `[::1]:${port}`,
    });
    assert.equal(await second.waitForCode(), "via-literal");
    second.finish({ ok: true });
    assert.equal((await literalTab).status, 200);
  } finally {
    first.close();
    second.close();
  }
});

test("a failed exchange answers the waiting tab with a failure page, escaped", async () => {
  const port = await freePort();
  const loopback = await startMcpOAuthLoopback(options(port));
  const browser = page(port, "/callback?state=expected&code=abc");
  await loopback.waitForCode();
  loopback.finish({ ok: false, message: "Client <b>secret</b> required." });
  loopback.finish({ ok: true });
  const shown = await browser;
  assert.match(shown.body, /Sign-in failed/u);
  assert.doesNotMatch(shown.body, /Connected|<b>/u);
  assert.match(shown.body, /Client &#60;b&#62;secret&#60;\/b&#62; required\./u);
  loopback.close();
});

test("a callback carrying an OAuth error is answered with the provider's reason at once", async () => {
  const port = await freePort();
  const loopback = await startMcpOAuthLoopback(options(port));
  const code = loopback.waitForCode();
  code.catch(() => undefined);
  const shown = await page(
    port,
    `/callback?state=expected&error=access_denied&error_description=${encodeURIComponent("Admin approval required")}`,
  );
  assert.match(shown.body, /Sign-in failed/u);
  assert.match(shown.body, /denied in the browser: Admin approval required/u);
  await assert.rejects(code, /Admin approval required/u);
  loopback.close();
});

test("closing before an outcome answers a waiting tab with a failure page", async () => {
  const port = await freePort();
  const loopback = await startMcpOAuthLoopback(options(port));
  const browser = page(port, "/callback?state=expected&code=abc");
  await loopback.waitForCode();
  loopback.close();
  const shown = await browser;
  assert.match(shown.body, /Sign-in failed/u);
  assert.equal(mcpOAuthLoopbackHolder(port), undefined);
});

test("cancelling rejects the pending code and releases the port immediately", async () => {
  const port = await freePort();
  const controller = new AbortController();
  const loopback = await startMcpOAuthLoopback(options(port, { signal: controller.signal }));
  const code = loopback.waitForCode();
  controller.abort(new Error("Sign-in was cancelled."));
  await assert.rejects(code, /cancelled/u);
  assert.equal(mcpOAuthLoopbackHolder(port), undefined);
  const next = await startMcpOAuthLoopback(options(port));
  next.close();
});

test("a port held by another app is reported clearly and leaves no holder behind", async () => {
  const port = await freePort();
  const squatter = net.createServer();
  await new Promise<void>((resolve) => squatter.listen(port, "127.0.0.1", resolve));
  try {
    await assert.rejects(
      startMcpOAuthLoopback(options(port)),
      new RegExp(`Port ${port} is in use by another app`, "u"),
    );
    assert.equal(mcpOAuthLoopbackHolder(port), undefined);
  } finally {
    await new Promise<void>((resolve) => squatter.close(() => resolve()));
  }
});

test("an already-cancelled sign-in never binds the port", async () => {
  const port = await freePort();
  const controller = new AbortController();
  controller.abort(new Error("Sign-in was cancelled."));
  await assert.rejects(
    startMcpOAuthLoopback(options(port, { signal: controller.signal })),
    /cancelled/u,
  );
  assert.equal(mcpOAuthLoopbackHolder(port), undefined);
});

test("the callback port is Aiden's own while the sign-in listens, including a system-chosen one", async () => {
  const port = await freePort();
  const fixed = await startMcpOAuthLoopback(options(port));
  assert.equal(aidenLoopbackPorts.has(port), true);
  fixed.close();
  assert.equal(aidenLoopbackPorts.has(port), false);

  const chosen = await startMcpOAuthLoopback(
    options(0, { redirectUri: "http://127.0.0.1/callback" }),
  );
  const chosenPort = Number(new URL(chosen.redirectUri).port);
  assert.equal(aidenLoopbackPorts.has(chosenPort), true);
  chosen.close();
  assert.equal(aidenLoopbackPorts.has(chosenPort), false);
});

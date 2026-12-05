import assert from "node:assert/strict";
import test from "node:test";
import {
  applyBrowserGuestIdentityHeaders,
  browserGuestBrands,
  browserGuestUserAgent,
  browserGoogleSignInUserAgent,
  browserUrl,
  browserDisplayUrl,
  browserRedactPreviewUrls,
  browserPageCaptureBounds,
  browserCropBounds,
  BrowserFillMeasurements,
  browserMeasuredViewport,
  browserPartition,
  browserDeadline,
  browserResult,
  browserLocalServers,
  mergeBrowserServers,
  BrowserActionQueue,
  savedLinkOpening,
  externalUrl,
  sameBrowserPage,
} from "./core.js";
import { playwrightInjectedSource } from "./playwright-source.generated.js";

test("navigation normalizes public and loopback hosts but refuses privileged schemes and credentials", () => {
  assert.equal(browserUrl("example.com/path"), "https://example.com/path");
  assert.equal(browserUrl("localhost:5173"), "http://localhost:5173/");
  assert.equal(browserUrl("[::1]:4000/path"), "http://[::1]:4000/path");
  assert.equal(browserUrl("localhost:3000?tab=1"), "http://localhost:3000/?tab=1");
  assert.equal(browserUrl("localhost:5173#section"), "http://localhost:5173/#section");
  assert.equal(browserUrl("127.0.0.1:8080?x=1"), "http://127.0.0.1:8080/?x=1");
  assert.equal(browserUrl("example.com:8443?q=1"), "https://example.com:8443/?q=1");
  assert.equal(browserUrl("about:blank"), "about:blank");
  for (const url of [
    "javascript:alert(1)",
    "file:///etc/passwd",
    "data:text/html,test",
    "http://user:pass@example.com",
    "chrome://settings",
    "https://",
  ]) {
    assert.throws(() => browserUrl(url));
  }
});
test("guest user-agent drops Electron and Aiden product tokens and reduces Chrome to its major", () => {
  const electron =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Aiden Agent/0.43.0 Chrome/142.0.7444.175 Electron/43.1.1 Safari/537.36";
  const guest = browserGuestUserAgent(electron);
  // Shipping Chrome's reduced User-Agent: the build number is never exposed.
  assert.equal(
    guest,
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36",
  );
  assert.doesNotMatch(guest, /Electron|Aiden/u);
  const linux = browserGuestUserAgent(
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) aiden-agent/0.43.0 Chrome/142.0.0.0 Electron/43.1.1 Safari/537.36",
  );
  assert.match(linux, /Linux x86_64/u);
  assert.doesNotMatch(linux, /Electron|aiden/iu);
});

test("guest identity headers rewrite Client Hints without dropping preview grants", () => {
  const ua = browserGuestUserAgent(
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Aiden Agent/0.43.0 Chrome/142.0.7444.175 Electron/43.1.1 Safari/537.36",
  );
  const headers = applyBrowserGuestIdentityHeaders(
    {
      "User-Agent": "Electron",
      Cookie: "session=1",
      "X-Aiden-Preview-Authorization": "grant",
      "Sec-CH-UA": '"Electron";v="43"',
      "Sec-CH-UA-Full-Version-List": '"Electron";v="43.1.1"',
    },
    ua,
    "https://mail.google.com/",
    "darwin",
  );
  assert.equal(headers["User-Agent"], ua);
  assert.equal(headers["X-Aiden-Preview-Authorization"], "grant");
  assert.equal(headers.Cookie, "session=1");
  // Exactly the brand list Chromium 142 exposes via navigator.userAgentData in
  // an unbranded (Electron) build: no invented "Google Chrome" brand.
  assert.equal(headers["sec-ch-ua"], '"Not_A Brand";v="99", "Chromium";v="142"');
  assert.equal(headers["sec-ch-ua-platform"], '"macOS"');
  assert.equal(headers["sec-ch-ua-mobile"], "?0");
  // Stale or high-entropy hints are dropped, never forged or passed through.
  assert.deepEqual(
    Object.keys(headers)
      .filter((name) => /^sec-ch-ua/iu.test(name))
      .sort(),
    ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"],
  );
  const linux = applyBrowserGuestIdentityHeaders({}, ua, "http://localhost:3000/", "linux");
  assert.equal(linux["sec-ch-ua-platform"], '"Linux"');
  // Chromium never sends UA-CH to insecure origins.
  const insecure = applyBrowserGuestIdentityHeaders(
    { "sec-ch-ua": "x" },
    ua,
    "http://example.com/",
    "darwin",
  );
  assert.deepEqual(insecure, { "User-Agent": ua });
});

test("Google's sign-in host alone gets a current Firefox identity with no Client Hints", () => {
  const ua = browserGuestUserAgent(
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/150.0.7871.114 Electron/43.1.1 Safari/537.36",
  );
  const now = Date.UTC(2026, 9, 20);
  const signIn = applyBrowserGuestIdentityHeaders(
    { Cookie: "SID=1", "sec-ch-ua": '"Chromium";v="150"', "User-Agent": ua },
    ua,
    "https://accounts.google.com/v3/signin/identifier?flowName=GlifWebSignIn",
    "darwin",
    now,
  );
  assert.deepEqual(signIn, {
    Cookie: "SID=1",
    "User-Agent":
      "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:157.0) Gecko/20100101 Firefox/157.0",
  });
  // Every other host, including other Google hosts and look-alikes, stays Chromium.
  for (const url of [
    "https://www.google.com/",
    "https://accounts.google.com.example.com/",
    "http://accounts.google.com/",
  ]) {
    assert.equal(applyBrowserGuestIdentityHeaders({}, ua, url, "darwin", now)["User-Agent"], ua);
  }
});

test("Google sign-in Firefox version follows the four-week release train without running ahead", () => {
  // Firefox 144 shipped 2025-10-14 and 157 is due 2026-10-13 on the four-week train.
  assert.match(
    browserGoogleSignInUserAgent("linux", Date.UTC(2025, 9, 20)),
    /^Mozilla\/5\.0 \(X11; Linux x86_64; rv:(\d+)\.0\) Gecko\/20100101 Firefox\/\1\.0$/u,
  );
  const version = (when: number) =>
    Number(browserGoogleSignInUserAgent("win32", when).match(/Firefox\/(\d+)/u)?.[1]);
  assert.ok(version(Date.UTC(2025, 9, 20)) <= 144);
  assert.ok(version(Date.UTC(2025, 9, 20)) >= 142);
  assert.ok(version(Date.UTC(2026, 9, 20)) > version(Date.UTC(2025, 9, 20)));
  assert.match(
    browserGoogleSignInUserAgent("win32", Date.UTC(2026, 9, 20)),
    /Windows NT 10\.0; Win64; x64/u,
  );
});

test("guest brands follow Chromium's GREASE spelling and order for each major", () => {
  const brands = (major: number) =>
    browserGuestBrands(`Mozilla/5.0 (X11) Chrome/${major}.0.0.0 Safari/537.36`);
  // Verified against Electron 43.1.1 (Chromium 150) navigator.userAgentData.brands.
  assert.deepEqual(brands(150), [
    { brand: "Not;A=Brand", version: "8" },
    { brand: "Chromium", version: "150" },
  ]);
  // Known Chrome releases: the GREASE brand of 120 and 124.
  assert.equal(brands(120)[0].brand, "Not_A Brand");
  assert.deepEqual(brands(124)[0], { brand: "Not-A.Brand", version: "99" });
  assert.deepEqual(
    brands(151).map(({ brand }) => brand),
    ["Chromium", "Not=A?Brand"],
  );
});

test("profile partitions isolate persistent, ephemeral, and unusual identity bytes", () => {
  assert.match(browserPartition("one", false), /^persist:aiden-browser-profile-/);
  assert.doesNotMatch(browserPartition("one", true), /^persist:/);
  assert.notEqual(browserPartition("one", false), browserPartition("two", false));
  assert.notEqual(browserPartition("p\ud800", false), browserPartition("p\ufffd", false));
  assert.notEqual(browserPartition("p\\ud800", false), browserPartition("p\ud800", false));
});
test("local preview capabilities are omitted from exported URLs without changing ordinary queries", () => {
  assert.equal(
    browserDisplayUrl("http://127.0.0.1:3000/report.html?__aiden_preview=secret&tab=one"),
    "http://127.0.0.1:3000/report.html?tab=one",
  );
  assert.equal(
    browserDisplayUrl("https://example.com/?__aiden_preview=site-value"),
    "https://example.com/?__aiden_preview=site-value",
  );
});
test("viewport measurements reject unsafe dimensions and retain small fill slots", () => {
  assert.deepEqual(browserMeasuredViewport({ width: 120, height: 90 }), { width: 120, height: 90 });
  assert.deepEqual(browserMeasuredViewport({ width: 3840, height: 2160 }), {
    width: 3840,
    height: 2160,
  });
  assert.deepEqual(browserMeasuredViewport({ width: 7680, height: 4320 }), {
    width: 7680,
    height: 4320,
  });
  for (const dimension of [
    0,
    -1,
    NaN,
    Infinity,
    -Infinity,
    Number.MAX_SAFE_INTEGER + 1,
    1e100,
    1.5,
    "640",
    null,
    undefined,
  ]) {
    assert.equal(browserMeasuredViewport({ width: dimension, height: 480 }), undefined);
    assert.equal(browserMeasuredViewport({ width: 640, height: dimension }), undefined);
  }
  assert.equal(browserMeasuredViewport(null), undefined);
});

test("responsive captures exclude mismatched-aspect native slot letterboxing", () => {
  assert.deepEqual(
    browserPageCaptureBounds(
      { width: 400, height: 500 },
      { mode: "responsive", width: 1280, height: 720 },
    ),
    { x: 0, y: 0, width: 400, height: 225 },
  );
  assert.deepEqual(
    browserPageCaptureBounds(
      { width: 900, height: 400 },
      { mode: "responsive", width: 390, height: 844 },
    ),
    { x: 0, y: 0, width: 185, height: 400 },
  );
  assert.deepEqual(
    browserPageCaptureBounds(
      { width: 400, height: 500 },
      { mode: "fill", width: 1280, height: 720 },
    ),
    { x: 0, y: 0, width: 400, height: 500 },
  );
});

test("fill crops keep their requested size when the page has not laid out a native resize yet", () => {
  // The native slot has grown to 912x520 but the page still reports its earlier 400x400 layout.
  const region = { x: 20, y: 20, width: 60, height: 40 };
  const page = browserPageCaptureBounds(
    { width: 912, height: 520 },
    { mode: "fill", width: 400, height: 400 },
  );
  const stale = { width: 400, height: 400 };
  assert.deepEqual(browserCropBounds(region, page, "fill", 1, stale), region);
  // Any reading, fresh or stale, gives the same crop: fill maps CSS pixels through guest zoom alone.
  assert.deepEqual(browserCropBounds(region, page, "fill", 1, { width: 912, height: 520 }), region);
});

test("zoomed fill crops scale by guest zoom and stay inside the native page", () => {
  const page = { x: 0, y: 0, width: 1000, height: 700 };
  const measured = { width: 4000, height: 2800 };
  assert.deepEqual(
    browserCropBounds({ x: 20, y: 20, width: 60, height: 40 }, page, "fill", 0.25, measured),
    { x: 5, y: 5, width: 15, height: 10 },
  );
  assert.deepEqual(
    browserCropBounds({ x: 3980, y: 2780, width: 40, height: 40 }, page, "fill", 0.25, measured),
    { x: 995, y: 695, width: 5, height: 5 },
  );
  assert.throws(
    () =>
      browserCropBounds({ x: 4020, y: 20, width: 40, height: 40 }, page, "fill", 0.25, measured),
    /outside the browser viewport/,
  );
});

test("responsive crops map the emulated layout onto its scaled native page", () => {
  // A 1280x720 preset letterboxed into a 400-wide slot shows the page at 0.3125 scale.
  const page = browserPageCaptureBounds(
    { width: 400, height: 500 },
    { mode: "responsive", width: 1280, height: 720 },
  );
  assert.deepEqual(
    browserCropBounds({ x: 640, y: 360, width: 320, height: 160 }, page, "responsive", 1, {
      width: 1280,
      height: 720,
    }),
    { x: 200, y: 113, width: 100, height: 50 },
  );
});

test("crops fail closed when the page size or guest zoom cannot be trusted", () => {
  const region = { x: 20, y: 20, width: 60, height: 40 };
  const page = { x: 0, y: 0, width: 640, height: 480 };
  for (const measured of [
    null,
    { width: 0, height: 480 },
    { width: 640, height: NaN },
    { width: "640", height: 480 },
    { width: 1.5, height: 480 },
  ])
    assert.throws(
      () => browserCropBounds(region, page, "fill", 1, measured),
      /cannot be measured safely/,
    );
  for (const zoom of [0, -1, NaN, Infinity])
    assert.throws(
      () => browserCropBounds(region, page, "fill", zoom, { width: 640, height: 480 }),
      /cannot be measured safely/,
    );
});

test("only the latest fill presentation's measurement is stored, even on the same saved viewport", () => {
  const measurements = new BrowserFillMeasurements();
  const viewport = { mode: "fill", width: 640, height: 480 };
  // Two present() calls share the saved viewport object; the first one's 400x400 reading lands late.
  const first = measurements.begin();
  const second = measurements.begin();
  assert.equal(measurements.store(second, viewport, { width: 912, height: 520 }), true);
  assert.equal(measurements.store(first, viewport, { width: 400, height: 400 }), false);
  assert.deepEqual(viewport, { mode: "fill", width: 912, height: 520 });
});

test("a float transition or a switch to a responsive preset drops a fill measurement in flight", () => {
  const measurements = new BrowserFillMeasurements();
  const viewport = { mode: "fill", width: 640, height: 480 };
  const docked = measurements.begin();
  measurements.invalidate();
  assert.equal(measurements.store(docked, viewport, { width: 560, height: 550 }), false);
  assert.deepEqual(viewport, { mode: "fill", width: 640, height: 480 });
  // present() started measuring the fill slot; a viewport command then chose the iPhone 12 Pro preset.
  const fill = measurements.begin();
  const preset = { mode: "responsive", width: 390, height: 844 };
  measurements.begin();
  assert.equal(measurements.store(fill, preset, { width: 560, height: 550 }), false);
  assert.deepEqual(preset, { mode: "responsive", width: 390, height: 844 });
});

test("a fill measurement is stored only when it is a safe reading", () => {
  const measurements = new BrowserFillMeasurements();
  const viewport = { mode: "fill", width: 640, height: 480 };
  for (const measured of [
    { width: 0, height: 550 },
    { width: 560, height: NaN },
    { width: "560", height: 550 },
    null,
  ])
    assert.equal(measurements.store(measurements.begin(), viewport, measured), false);
  assert.deepEqual(viewport, { mode: "fill", width: 640, height: 480 });
  assert.equal(
    measurements.store(measurements.begin(), viewport, { width: 560, height: 550 }),
    true,
  );
  assert.deepEqual(viewport, { mode: "fill", width: 560, height: 550 });
});

test("nested accessibility and diagnostic URL properties do not expose preview capabilities", () => {
  const source = {
    nodes: [
      {
        properties: [
          {
            name: "url",
            value: { value: "http://127.0.0.1:3000/doc.html?__aiden_preview=secret" },
          },
        ],
      },
    ],
    title: "Preview",
  };
  const redacted = browserRedactPreviewUrls(source);
  assert.equal(redacted.nodes[0].properties[0].value.value, "http://127.0.0.1:3000/doc.html");
  assert.equal(redacted.title, "Preview");
  assert.match(source.nodes[0].properties[0].value.value, /secret/);
});
test("queued actions serialize and human intervention revokes active and already queued work", async () => {
  const queue = new BrowserActionQueue();
  let release!: () => void;
  const first = queue.run(async (check) => {
    await new Promise<void>((resolve) => (release = resolve));
    check();
    return 1;
  });
  const second = queue.run(async () => 2);
  await Promise.resolve();
  await Promise.resolve();
  queue.interrupt();
  assert.equal(queue.signal?.aborted, true);
  release();
  await assert.rejects(first, /interrupted/);
  await assert.rejects(second, /interrupted/);
  assert.equal(await queue.run(async () => 3), 3);
});
test("physical input preserves the person's navigation but cancels agent work", async () => {
  const queue = new BrowserActionQueue();
  for (const source of ["user", "agent"] as const) {
    let release!: () => void;
    let started!: () => void;
    const ready = new Promise<void>((resolve) => {
      started = resolve;
    });
    const pending = queue.run(
      async (check) => {
        started();
        await new Promise<void>((resolve) => {
          release = resolve;
        });
        check();
        return "loaded";
      },
      undefined,
      source,
    );
    await ready;
    queue.interruptForHumanInput();
    assert.equal(queue.signal?.aborted, source === "agent");
    release();
    if (source === "user") assert.equal(await pending, "loaded");
    else await assert.rejects(pending, /interrupted/);
  }
});
test("physical input while a person's command waits behind agent work cancels only agent work", async () => {
  const queue = new BrowserActionQueue();
  let releaseAgent!: () => void;
  let agentStarted!: () => void;
  const started = new Promise<void>((resolve) => {
    agentStarted = resolve;
  });
  const agent = queue.run(async (check) => {
    agentStarted();
    await new Promise<void>((resolve) => {
      releaseAgent = resolve;
    });
    check();
    return "agent";
  });
  await started;
  // The person's command revokes the running agent action and queues behind it.
  queue.interrupt();
  const person = queue.run(
    async (check) => {
      check();
      return "loaded";
    },
    undefined,
    "user",
  );
  const laterAgent = queue.run(async () => "later agent");
  // A click in the page before the agent action has unwound.
  queue.interruptForHumanInput();
  releaseAgent();
  await assert.rejects(agent, /interrupted/);
  assert.equal(await person, "loaded");
  await assert.rejects(laterAgent, /interrupted/);
  assert.equal(await queue.run(async () => "next"), "next");
});
test("closing a tab still cancels a user-sourced navigation", async () => {
  const queue = new BrowserActionQueue();
  let release!: () => void;
  let started!: () => void;
  const ready = new Promise<void>((resolve) => {
    started = resolve;
  });
  const pending = queue.run(
    async () => {
      started();
      await new Promise<void>((resolve) => {
        release = resolve;
      });
    },
    undefined,
    "user",
  );
  await ready;
  queue.interrupt();
  release();
  await assert.rejects(pending, /interrupted/);
});
test("action deadlines cancel pending operations and preserve rejection cleanup", async () => {
  const controller = new AbortController();
  const pending = browserDeadline(new Promise(() => {}), 10000, controller.signal);
  controller.abort(new Error("generation stopped"));
  await assert.rejects(pending, /generation stopped/);
  await assert.rejects(browserDeadline(new Promise(() => {}), 1), /timed out/);
  assert.equal(await browserDeadline(Promise.resolve(42), 10), 42);
});
test("page evaluations are bounded and Playwright's complete locator runtime ships offline", () => {
  assert.deepEqual(browserResult({ ok: true }), { ok: true });
  assert.throws(() => browserResult({ text: "x".repeat(300000) }), /too large/);
  assert.ok(playwrightInjectedSource.length > 100000);
  assert.ok(playwrightInjectedSource.includes("generateSelectorSimple"));
  assert.ok(playwrightInjectedSource.includes("querySelector"));
  assert.ok(playwrightInjectedSource.includes("strictModeViolationError"));
});
test("terminal server discovery recognizes only printed loopback URLs without probing", () => {
  const servers = browserLocalServers(
    "\u001b[32mLocal: http://localhost:5173/\u001b[0m\nListening http://0.0.0.0:3000\nRemote: https://example.com:443/\nhttp://[::1]:8080/test",
  );
  assert.deepEqual(
    servers.map((server) => server.url),
    ["http://localhost:5173/", "http://localhost:3000/", "http://[::1]:8080/test"],
  );
  assert.deepEqual(browserLocalServers("localhost password=secret 3000"), []);
});

test("mergeBrowserServers puts design-mode servers first, then the terminal's", () => {
  const design = [{ url: "http://127.0.0.1:5173/", label: "Vite · . · design mode" }];
  const terminal = [
    { url: "http://localhost:3000/", label: "localhost:3000" },
    { url: "http://[::1]:8080/", label: "[::1]:8080" },
  ];
  assert.deepEqual(mergeBrowserServers(design, terminal), [...design, ...terminal]);
  assert.deepEqual(mergeBrowserServers([], terminal), terminal);
});

test("mergeBrowserServers keeps one entry per URL, with the design label", () => {
  const merged = mergeBrowserServers(
    [{ url: "http://127.0.0.1:5173/", label: "Vite · apps/web · design mode" }],
    [
      { url: "http://127.0.0.1:5173/", label: "127.0.0.1:5173" },
      { url: "http://localhost:3000/", label: "localhost:3000" },
      { url: "http://localhost:3000/", label: "localhost:3000" },
    ],
  );
  assert.deepEqual(
    merged.map((server) => server.label),
    ["Vite · apps/web · design mode", "localhost:3000"],
  );
});

test("mergeBrowserServers caps the list at 12, design servers kept first", () => {
  const design = Array.from({ length: 3 }, (_, index) => ({
    url: `http://127.0.0.1:${5_000 + index}/`,
    label: `design ${index}`,
  }));
  const terminal = Array.from({ length: 20 }, (_, index) => ({
    url: `http://localhost:${6_000 + index}/`,
    label: `terminal ${index}`,
  }));
  const merged = mergeBrowserServers(design, terminal);
  assert.equal(merged.length, 12);
  assert.deepEqual(merged.slice(0, 3), design);
  assert.equal(merged[11]!.label, "terminal 8");
});

test("a design server that stopped is gone at the next merge, and the terminal's entries stay", () => {
  const terminal = [
    { url: "http://127.0.0.1:5173/", label: "127.0.0.1:5173" },
    { url: "http://localhost:3000/", label: "localhost:3000" },
  ];
  const running = mergeBrowserServers(
    [{ url: "http://127.0.0.1:4321/", label: "Astro · docs · design mode" }],
    terminal,
  );
  assert.equal(running.length, 3);
  assert.deepEqual(mergeBrowserServers([], terminal), terminal);
});

test("saved link opening keeps a valid choice and migrates the legacy target", () => {
  assert.equal(savedLinkOpening({ linkOpening: "browser" }), "browser");
  assert.equal(savedLinkOpening({ linkOpening: "external", linkTarget: "browser" }), "external");
  assert.equal(savedLinkOpening({ linkTarget: "external" }), "external");
  // The old "browser" default was never chosen by the user, so they get the prompt.
  assert.equal(savedLinkOpening({ linkTarget: "browser" }), "ask");
  assert.equal(savedLinkOpening({}), "ask");
  assert.equal(savedLinkOpening({ linkOpening: "sometimes" }), "ask");
});

test("external URLs allow only web pages and mail", () => {
  assert.equal(externalUrl("https://example.com/a?b=1#c"), "https://example.com/a?b=1#c");
  assert.equal(externalUrl("http://localhost:5173"), "http://localhost:5173/");
  assert.equal(externalUrl("mailto:hi@example.com"), "mailto:hi@example.com");
  for (const bad of [
    "javascript:alert(1)",
    "file:///etc/passwd",
    "https://user:pass@example.com",
    "ftp://example.com",
    "aiden-design://abcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopqrstu/design/a.html",
    "not a url",
    "",
    42,
    null,
    `https://example.com/${"a".repeat(9000)}`,
  ])
    assert.throws(
      () => externalUrl(bad),
      /can't be opened outside Aiden/,
      String(bad).slice(0, 40),
    );
});

test("same browser page compares normalized URLs", () => {
  assert.equal(sameBrowserPage("https://Example.com", "https://example.com/"), true);
  assert.equal(sameBrowserPage("https://example.com/a", "https://example.com/b"), false);
  assert.equal(sameBrowserPage("https://example.com/#x", "https://example.com/#y"), false);
  assert.equal(sameBrowserPage("about:blank", "nope"), false);
});
test("human input while a user action runs keeps epoch stable and cancels only queued agent work", async () => {
  const queue = new BrowserActionQueue();
  const initialEpoch = queue.epoch;
  let userStarted!: () => void;
  let releaseUser!: () => void;
  const started = new Promise<void>((resolve) => {
    userStarted = resolve;
  });
  const userRun = queue.run(
    async (check) => {
      userStarted();
      await new Promise<void>((resolve) => {
        releaseUser = resolve;
      });
      check();
      return "user-ok";
    },
    undefined,
    "user",
  );
  let queuedAgentRan = false;
  const queuedAgent = queue.run(
    async () => {
      queuedAgentRan = true;
      return "agent-ran";
    },
    undefined,
    "agent",
  );
  await started;

  queue.interruptForHumanInput();
  assert.equal(queue.epoch, initialEpoch);
  assert.equal(queue.signal?.aborted, false);
  releaseUser();

  assert.equal(await userRun, "user-ok");
  await assert.rejects(queuedAgent, /interrupted/);
  assert.equal(queuedAgentRan, false);

  queue.interrupt();
  assert.equal(queue.epoch, initialEpoch + 1);
  assert.equal(await queue.run(async () => "post-interrupt"), "post-interrupt");
});

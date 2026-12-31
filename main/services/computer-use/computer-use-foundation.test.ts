import assert from "node:assert/strict";
import childProcess, { type ChildProcess } from "node:child_process";
import { syncBuiltinESMExports } from "node:module";
import { EventEmitter, getEventListeners } from "node:events";
import {
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  rename,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import os from "node:os";
import { createConnection } from "node:net";
import path from "node:path";
import { PassThrough, Writable } from "node:stream";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN,
  CUA_DRIVER_UPSTREAM_PIN,
  codesignVerifyArguments,
  resolveCuaDriverInstallation,
  resolveVendoredCuaDriverExecutable,
  resolveVendoredLinuxCuaDriverExecutable,
  vendoredCuaDriverNoticePath,
} from "./binary.js";
import {
  CUA_DRIVER_ALLOWED_TOOLS,
  CUA_DRIVER_BROKER_EXECUTABLE,
  CuaDriverError,
  buildCuaDriverEnvironment,
  cuaDriverToolDeclaresSession,
  parseCuaDriverTools,
} from "./contract.js";
import { TestCuaDriverHost, type CuaDriverHostTestHooks } from "./host.testing.js";
import { CuaDriverHost, type CuaDriverHostOptions } from "./host.js";
import { runCuaDriverCommand } from "./process.js";
import {
  TOOL_DEFINITIONS,
  UNFORWARDED_TOOLS,
  pngHeaderBase64,
  toolListResult,
} from "./fixtures/cua-driver-catalog.mjs";
import {
  CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES,
  CUA_DRIVER_MAX_SERVER_MESSAGE_BYTES,
  AuthenticatedBridgeTransport,
  CuaDriverSession,
} from "./session.js";

// Keep fixture polling on wall time while a test controls the host deadline clock.
const realSetTimeout = setTimeout;
const fixture = fileURLToPath(new URL("./fixtures/fake-cua-driver.mjs", import.meta.url));

test("Computer Use helper layout follows physical packaging, not the runtime profile", async () => {
  const source = await readFile(new URL("./runtime.ts", import.meta.url), "utf8");
  assert.match(source, /isPackaged:\s*app\.isPackaged/);
  assert.doesNotMatch(source, /isPackagedRuntime/);
});

function fragmentedImageBridge(
  imageBytes: number,
  fragmentBytes: number,
): {
  bridge: ChildProcess;
  destroy: () => void;
  fragmentWrites: () => number;
  imageData: string;
} {
  const input = new PassThrough();
  const output = new PassThrough();
  const diagnostics = new PassThrough();
  const imageData = "a".repeat(imageBytes);
  let requestInput = "";
  let writes = 0;
  const bridge = Object.assign(new EventEmitter(), {
    connected: false,
    exitCode: null,
    kill: () => false,
    pid: undefined,
    signalCode: null,
    stderr: diagnostics,
    stdin: input,
    stdio: [input, output, diagnostics, null, null],
    stdout: output,
  }) as unknown as ChildProcess;
  const listing = toolListResult([...CUA_DRIVER_ALLOWED_TOOLS]);
  const send = (message: Record<string, unknown>, fragmented = false) => {
    const payload = `${JSON.stringify(message)}\n`;
    if (!fragmented) {
      output.write(payload);
      return;
    }
    for (let offset = 0; offset < payload.length; offset += fragmentBytes) {
      writes += 1;
      output.write(payload.slice(offset, offset + fragmentBytes));
    }
  };
  input.on("data", (chunk: Buffer) => {
    requestInput += chunk.toString("utf8");
    while (true) {
      const newline = requestInput.indexOf("\n");
      if (newline < 0) return;
      const line = requestInput.slice(0, newline);
      requestInput = requestInput.slice(newline + 1);
      const message = JSON.parse(line) as {
        id?: number | string | null;
        method?: string;
        params?: { name?: string; protocolVersion?: string };
      };
      if (message.method === "initialize") {
        send({
          jsonrpc: "2.0",
          id: message.id ?? null,
          result: {
            protocolVersion: message.params?.protocolVersion ?? "2024-11-05",
            capabilities: { tools: {} },
            serverInfo: { name: "fragmented-image-bridge", version: "0.84.1" },
          },
        });
      } else if (message.method === "tools/list") {
        send({
          jsonrpc: "2.0",
          id: message.id ?? null,
          result: listing,
        });
      } else if (message.method === "tools/call") {
        const imageResult = message.params?.name === "get_window_state";
        send(
          {
            jsonrpc: "2.0",
            id: message.id ?? null,
            result: imageResult
              ? {
                  content: [{ type: "image", data: imageData, mimeType: "image/png" }],
                  structuredContent: { fragmented: true },
                }
              : { content: [{ type: "text", text: "ok" }] },
          },
          imageResult,
        );
      }
    }
  });
  return {
    bridge,
    destroy: () => {
      input.destroy();
      output.destroy();
      diagnostics.destroy();
    },
    fragmentWrites: () => writes,
    imageData,
  };
}

async function readEvents(logPath: string): Promise<Array<Record<string, unknown>>> {
  const text = await readFile(logPath, "utf8");
  return text
    .trim()
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line) as Record<string, unknown>);
}

async function waitForEvent(
  logPath: string,
  predicate: (event: Record<string, unknown>) => boolean,
  timeoutMs = 4_000,
): Promise<Record<string, unknown>> {
  const deadline = performance.now() + timeoutMs;
  while (performance.now() < deadline) {
    try {
      const match = (await readEvents(logPath)).find(predicate);
      if (match) return match;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    await new Promise((resolve) => realSetTimeout(resolve, 20));
  }
  throw new Error("Timed out waiting for a fake Computer Use event.");
}

async function waitForCondition(predicate: () => boolean, timeoutMs = 4_000): Promise<void> {
  const deadline = performance.now() + timeoutMs;
  while (performance.now() < deadline) {
    if (predicate()) return;
    await new Promise((resolve) => realSetTimeout(resolve, 20));
  }
  throw new Error("Timed out waiting for a Computer Use lifecycle condition.");
}

function assertProcessExited(pid: number): void {
  assert.throws(
    () => process.kill(pid, 0),
    (error: unknown) => (error as NodeJS.ErrnoException).code === "ESRCH",
  );
}

function assertProcessRunning(pid: number): void {
  assert.doesNotThrow(() => process.kill(pid, 0));
}

function pendingMcpResponseHandlers(session: CuaDriverSession): number {
  const client = (
    session as unknown as {
      client: { pending: Map<number, unknown> } | null;
    }
  ).client;
  assert.ok(client, "the ready Computer Use session should retain its MCP client");
  return client.pending.size;
}

async function killExactProcess(pid: number | undefined): Promise<void> {
  if (!pid) return;
  try {
    process.kill(pid, "SIGKILL");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ESRCH") throw error;
  }
  await waitForCondition(() => {
    try {
      process.kill(pid, 0);
      return false;
    } catch (error) {
      return (error as NodeJS.ErrnoException).code === "ESRCH";
    }
  });
}

function fakeHost(
  root: string,
  logPath: string,
  flags: string[] = [],
  overrides: Partial<CuaDriverHostOptions> &
    Pick<CuaDriverHostTestHooks, "verifyBridgeProcess" | "exitConfirmed"> = {},
): CuaDriverHost {
  const invocation = {
    command: process.execPath,
    prefixArgs: [fixture, "--log", logPath, ...flags],
  };
  const { verifyBridgeProcess, exitConfirmed, ...hostOverrides } = overrides;
  return new TestCuaDriverHost(
    {
      invocation,
      broker: { appPath: "/test/CuaDriver.app" },
      tempRoot: root,
      ...hostOverrides,
    },
    { brokerInvocation: invocation, verifyBridgeProcess, exitConfirmed },
  );
}

test("buildCuaDriverEnvironment strips secrets and disables telemetry and updates", () => {
  const env = buildCuaDriverEnvironment({
    HOME: "/Users/test",
    LANG: "en_US.UTF-8",
    OPENAI_API_KEY: "secret",
    ANTHROPIC_API_KEY: "secret",
    NODE_OPTIONS: "--require evil.js",
    DYLD_INSERT_LIBRARIES: "/tmp/evil.dylib",
    HTTPS_PROXY: "https://token@example.test",
  });
  assert.equal(env.HOME, "/Users/test");
  assert.equal(env.LANG, "en_US.UTF-8");
  assert.equal(env.CUA_DRIVER_RS_TELEMETRY_ENABLED, "0");
  assert.equal(env.CUA_TELEMETRY_ENABLED, "0");
  assert.equal(env.CUA_DRIVER_RS_UPDATE_CHECK, "false");
  assert.equal(env.CUA_DRIVER_DISABLE_RUN_SCRIPT, "1");
  assert.equal(env.DO_NOT_TRACK, "1");
  assert.equal(env.OPENAI_API_KEY, undefined);
  assert.equal(env.ANTHROPIC_API_KEY, undefined);
  assert.equal(env.NODE_OPTIONS, undefined);
  assert.equal(env.DYLD_INSERT_LIBRARIES, undefined);
  assert.equal(env.HTTPS_PROXY, undefined);
});

test("tool catalog parsing retains pinned versions, exact schemas, and capabilities", () => {
  // The unfiltered 0.84.1 tools/list wire shape, including fields Aiden
  // ignores (`enforcement_adapters`, per-tool `risk` and `outputSchema`) and
  // the batch, script, guide, browser, display, and cursor tools the broker would drop.
  const listing = toolListResult(Object.keys(TOOL_DEFINITIONS)) as {
    tools: Array<Record<string, unknown>>;
  };
  const tools = listing.tools;
  assert.ok(tools.some((tool) => tool.name === "run_steps"));
  assert.ok(tools.some((tool) => tool.name === "run_script"));
  assert.ok(tools.some((tool) => tool.name === "get_guide"));
  assert.ok(tools.some((tool) => tool.name === "browser_select"));
  assert.ok(tools.some((tool) => tool.name === "agent_display"));
  assert.ok(tools.some((tool) => tool.name === "set_agent_cursor_badge"));
  assert.ok(tools.some((tool) => tool.name === "browser_motion_policy"));
  const forbiddenTools = ["launch_app", "kill_app", "move_cursor", "get_desktop_state"].map(
    (name) => ({
      name,
      inputSchema: { type: "object", additionalProperties: false, properties: {} },
      capabilities: ["forbidden.test"],
    }),
  );
  const catalog = parseCuaDriverTools({ ...listing, tools: [...tools, ...forbiddenTools] });
  assert.equal(catalog.schemaVersion, "1");
  assert.equal(catalog.capabilityVersion, "1");
  assert.deepEqual(
    catalog.tools.get("get_window_state")?.inputSchema,
    tools.find((tool) => tool.name === "get_window_state")?.inputSchema,
  );
  assert.equal(catalog.tools.get("get_window_state")?.readOnly, true);
  assert.equal(catalog.tools.get("click")?.destructive, true);
  // 0.36 admits `session` on every closed schema, so every tool receives it.
  for (const name of CUA_DRIVER_ALLOWED_TOOLS) {
    assert.equal(cuaDriverToolDeclaresSession(catalog.tools.get(name)!), true, name);
  }
  assert.equal(
    cuaDriverToolDeclaresSession({
      name: "legacy",
      inputSchema: { type: "object", additionalProperties: false, properties: {} },
      capabilities: new Set(),
    }),
    false,
  );
  assert.deepEqual(new Set(catalog.tools.keys()), new Set(CUA_DRIVER_ALLOWED_TOOLS));
  for (const name of [
    "launch_app",
    "kill_app",
    "move_cursor",
    "get_desktop_state",
    ...UNFORWARDED_TOOLS,
  ]) {
    assert.equal(catalog.tools.has(name), false, name);
  }
  for (const name of [
    "click",
    "press_key",
    "scroll",
    "type_text",
    "get_window_state",
    "set_value",
  ]) {
    assert.equal(
      catalog.tools.get(name)?.capabilities.has("accessibility.element_tokens"),
      true,
      name,
    );
  }
  assert.equal(catalog.tools.get("drag")?.capabilities.has("accessibility.element_tokens"), false);
  for (const name of ["verify_state", "invoke_menu", "set_window_frame"]) {
    assert.ok(catalog.tools.has(name), name);
    assert.throws(
      () =>
        parseCuaDriverTools({
          ...listing,
          tools: tools.filter((tool) => tool.name !== name),
        }),
      (error: unknown) => error instanceof CuaDriverError && error.code === "incompatible_driver",
    );
  }

  for (const invalid of [
    { tools, capability_version: "1" },
    { tools, schema_version: "1" },
    { tools, schema_version: "1", capability_version: 1 },
    { tools, schema_version: "1", capability_version: "2" },
    {
      tools: tools.map((tool, index) => (index === 0 ? { ...tool, capabilities: [1] } : tool)),
      schema_version: "1",
      capability_version: "1",
    },
    {
      tools: tools.map((tool, index) =>
        index === 0 ? { ...tool, inputSchema: { type: "object" } } : tool,
      ),
      schema_version: "1",
      capability_version: "1",
    },
    {
      tools: tools.map((tool, index) =>
        index === 0
          ? {
              ...tool,
              inputSchema: {
                type: "object",
                additionalProperties: false,
                properties: { session: { type: "number" } },
              },
            }
          : tool,
      ),
      schema_version: "1",
      capability_version: "1",
    },
  ]) {
    assert.throws(
      () => parseCuaDriverTools(invalid),
      (error: unknown) => error instanceof CuaDriverError,
    );
  }
});

test("driver installation resolution rejects unsupported platforms and symlinked helper apps", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-path-"));
  try {
    const cancelled = new AbortController();
    cancelled.abort();
    await assert.rejects(
      resolveCuaDriverInstallation(
        {
          appPath: root,
          isPackaged: false,
          platform: "darwin",
          resourcesPath: root,
        },
        cancelled.signal,
      ),
      (error: unknown) => error instanceof CuaDriverError && error.code === "cancelled",
    );
    await assert.rejects(
      resolveCuaDriverInstallation({
        appPath: root,
        isPackaged: false,
        platform: "linux",
        resourcesPath: root,
      }),
      (error: unknown) => error instanceof CuaDriverError && error.code === "unsupported_platform",
    );
    const helperParent = path.join(root, "build", "computer-use");
    await mkdir(helperParent, { recursive: true });
    const actualApp = path.join(root, "actual.app");
    await mkdir(actualApp);
    await symlink(actualApp, path.join(helperParent, "CuaDriver.app"));
    await assert.rejects(
      resolveCuaDriverInstallation({
        appPath: root,
        isPackaged: false,
        platform: "darwin",
        resourcesPath: root,
      }),
      (error: unknown) => error instanceof CuaDriverError && error.code === "driver_missing",
    );

    // A helper bundle with a wrong-sized cua-driver fails the compiled byte-size pin before plutil/hashing.
    await rm(path.join(helperParent, "CuaDriver.app"));
    const macosDir = path.join(helperParent, "CuaDriver.app", "Contents", "MacOS");
    await mkdir(macosDir, { recursive: true });
    await writeFile(path.join(macosDir, CUA_DRIVER_BROKER_EXECUTABLE), "#!/bin/sh\n", {
      mode: 0o755,
    });
    await writeFile(path.join(macosDir, "cua-driver"), "#!/bin/sh\necho wrong size\n", {
      mode: 0o755,
    });
    await assert.rejects(
      resolveCuaDriverInstallation({
        appPath: root,
        isPackaged: false,
        platform: "darwin",
        resourcesPath: root,
      }),
      (error: unknown) =>
        error instanceof CuaDriverError &&
        error.code === "driver_integrity_failed" &&
        /pinned 0\.84\.1 release/u.test(error.message),
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("the driver a Bot computer's guest gets is only the vendored, pinned executable inside a real helper bundle", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-guest-copy-"));
  const options = {
    appPath: root,
    isPackaged: false,
    platform: "darwin" as const,
    resourcesPath: root,
  };
  const helper = path.join(root, "build", "computer-use", "CuaDriver.app");
  const driver = path.join(helper, "Contents", "MacOS", "cua-driver");
  try {
    // Nothing vendored yet: the person is told how to vendor, and nothing is copied.
    await assert.rejects(
      resolveVendoredCuaDriverExecutable(options),
      (error: unknown) =>
        error instanceof CuaDriverError &&
        error.code === "driver_missing" &&
        /computer-use:vendor/u.test(error.message),
    );
    await assert.rejects(
      resolveVendoredCuaDriverExecutable({ ...options, platform: "linux" }),
      (error: unknown) => error instanceof CuaDriverError && error.code === "unsupported_platform",
    );

    // A file in the right place that isn't the pinned release is refused before any signature check.
    await mkdir(path.dirname(driver), { recursive: true });
    await writeFile(driver, "#!/bin/sh\necho not the pinned driver\n", { mode: 0o755 });
    await assert.rejects(
      resolveVendoredCuaDriverExecutable(options),
      (error: unknown) =>
        error instanceof CuaDriverError &&
        error.code === "driver_integrity_failed" &&
        /pinned 0\.84\.1 release/u.test(error.message),
    );

    // A helper bundle that is a symlink to another folder is never the vendored one.
    const elsewhere = path.join(root, "elsewhere.app");
    await rename(helper, elsewhere);
    await symlink(elsewhere, helper);
    await assert.rejects(
      resolveVendoredCuaDriverExecutable(options),
      (error: unknown) => error instanceof CuaDriverError && error.code === "driver_missing",
    );

    const cancelled = new AbortController();
    cancelled.abort();
    await assert.rejects(
      resolveVendoredCuaDriverExecutable(options, cancelled.signal),
      (error: unknown) => error instanceof CuaDriverError && error.code === "cancelled",
    );
    // The licence notice travels with the copy, from inside the same helper bundle.
    assert.equal(
      vendoredCuaDriverNoticePath(options),
      path.join(helper, "Contents", "Resources", "LICENSE.cua-driver.md"),
    );
    assert.equal(
      vendoredCuaDriverNoticePath({
        ...options,
        isPackaged: true,
        resourcesPath: "/Applications/Aiden Agent.app/Contents/Resources",
      }),
      "/Applications/Aiden Agent.app/Contents/Helpers/CuaDriver.app/Contents/Resources/LICENSE.cua-driver.md",
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("the Linux arm64 guest driver resolver enforces platform, non-symlink directory, exact size, ELF aarch64, and cancellation", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-linux-guest-copy-"));
  const options = {
    appPath: root,
    isPackaged: false,
    platform: "darwin" as const,
    resourcesPath: root,
  };
  const driverDir = path.join(root, "build", "computer-use", "cua-driver-linux-arm64");
  const driver = path.join(driverDir, "cua-driver");
  try {
    await assert.rejects(
      resolveVendoredLinuxCuaDriverExecutable(options),
      (error: unknown) => error instanceof CuaDriverError && error.code === "driver_missing",
    );
    await assert.rejects(
      resolveVendoredLinuxCuaDriverExecutable({ ...options, platform: "linux" }),
      (error: unknown) => error instanceof CuaDriverError && error.code === "unsupported_platform",
    );

    await mkdir(driverDir, { recursive: true });
    await writeFile(driver, "wrong size", { mode: 0o644 });
    await assert.rejects(
      resolveVendoredLinuxCuaDriverExecutable(options),
      (error: unknown) =>
        error instanceof CuaDriverError &&
        error.code === "driver_integrity_failed" &&
        /size/u.test(error.message),
    );

    const elsewhere = path.join(root, "elsewhere-linux");
    await rename(driverDir, elsewhere);
    await symlink(elsewhere, driverDir);
    await assert.rejects(
      resolveVendoredLinuxCuaDriverExecutable(options),
      (error: unknown) => error instanceof CuaDriverError && error.code === "driver_missing",
    );

    const cancelled = new AbortController();
    cancelled.abort();
    await assert.rejects(
      resolveVendoredLinuxCuaDriverExecutable(options, cancelled.signal),
      (error: unknown) => error instanceof CuaDriverError && error.code === "cancelled",
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("live codesign verification avoids unsupported strict process requirements", () => {
  assert.deepEqual(codesignVerifyArguments("+4242", "identifier test"), ["--verify", "+4242"]);
  assert.deepEqual(codesignVerifyArguments("/tmp/Test.app", "identifier test"), [
    "--verify",
    "--strict",
    "--verbose=2",
    "-R=identifier test",
    "/tmp/Test.app",
  ]);
});

test("production host rejects a direct test broker launcher", () => {
  const invocation = { command: process.execPath, prefixArgs: [fixture] };
  const legacyTestOptions = {
    invocation,
    testOnly: true,
    broker: { appPath: "/test/CuaDriver.app", testInvocation: invocation },
  } as unknown as CuaDriverHostOptions;
  assert.throws(
    () => new CuaDriverHost(legacyTestOptions),
    (error: unknown) => error instanceof CuaDriverError && error.code === "broker_required",
  );
});

test("each session owns an authenticated broker bridge and preserves MCP multimodal results", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-host-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath, ["--tool-delay-ms", "80"], {
    baseEnv: {
      HOME: os.homedir(),
      OPENAI_API_KEY: "must-not-leak",
      NODE_OPTIONS: "--inspect",
      DYLD_INSERT_LIBRARIES: "/tmp/evil.dylib",
    },
  });
  try {
    const first = await host.createSession();
    const second = await host.createSession();
    assert.notEqual(first.id, second.id);
    assert.equal(first.supports("get_window_state", "accessibility.element_tokens"), true);
    assert.equal(first.toolCatalog.get("get_window_state")?.readOnly, true);
    assert.equal(first.toolCatalog.get("click")?.destructive, true);
    assert.equal(first.toolCatalog.size, 20);
    assert.deepEqual(new Set(first.toolCatalog.keys()), new Set(CUA_DRIVER_ALLOWED_TOOLS));
    assert.equal(first.toolCatalog.has("echo"), false);
    assert.equal(first.schemaVersion, "1");
    assert.equal(first.capabilityVersion, "1");

    const slowFirst = first.callTool("health_report", { include: ["binary_version"] });
    const fastSecond = first.callTool("list_apps");
    await Promise.all([slowFirst, fastSecond]);
    const image = (await second.callTool("get_window_state", {
      pid: 42,
      window_id: 7,
      include_screenshot: true,
      tree_format: "elements",
    })) as {
      content?: Array<{ type?: string; data?: string; mimeType?: string }>;
      structuredContent?: { screenshot_width?: number; elements?: unknown[] };
    };
    const imagePart = image.content?.find((part) => part.type === "image");
    assert.equal(imagePart?.data, pngHeaderBase64(400, 200));
    assert.equal(imagePart?.mimeType, "image/png");
    assert.equal(image.structuredContent?.screenshot_width, 400);
    assert.equal(image.structuredContent?.elements?.length, 2);
    await first.close();
    await second.close();
  } finally {
    await host.shutdown();
  }

  const events = await readEvents(logPath);
  const spawns = events.filter((event) => event.event === "spawn");
  assert.equal(spawns.filter((event) => event.command === "broker").length, 2);
  assert.equal(spawns.filter((event) => event.command === "bridge").length, 2);
  const commandsBySessionDirectory = new Map<string, Set<unknown>>();
  for (const spawnEvent of spawns) {
    const env = spawnEvent.env as Record<string, unknown>;
    assert.equal(env.telemetry, "0");
    assert.equal(env.legacyTelemetry, "0");
    assert.equal(env.updateCheck, "false");
    assert.equal(env.hasOpenAiKey, false);
    assert.equal(env.hasNodeOptions, false);
    assert.equal(env.hasDyldInjection, false);
    const argv = spawnEvent.argv as string[];
    const leaseIndex = argv.indexOf("--launch-lease-socket");
    assert.equal(leaseIndex >= 0, true);
    const leasePath = argv[leaseIndex + 1] ?? "";
    assert.match(leasePath, /\/acu-[^/]+\/lease\.sock$/);
    const sessionDirectory = path.dirname(leasePath);
    const commands = commandsBySessionDirectory.get(sessionDirectory) ?? new Set();
    commands.add(spawnEvent.command);
    commandsBySessionDirectory.set(sessionDirectory, commands);
  }
  assert.equal(commandsBySessionDirectory.size, 2);
  for (const commands of commandsBySessionDirectory.values()) {
    assert.deepEqual(commands, new Set(["broker", "bridge"]));
  }
  const calls = events.filter((event) => event.event === "tool-call");
  assert.deepEqual(
    events
      .filter(
        (event) =>
          (event.event === "tool-call" || event.event === "tool-result") &&
          (event.name === "health_report" || event.name === "list_apps"),
      )
      .map((event) => `${String(event.event)}:${String(event.name)}`),
    [
      "tool-call:health_report",
      "tool-result:health_report",
      "tool-call:list_apps",
      "tool-result:list_apps",
    ],
  );
  const starts = calls.filter((event) => event.name === "start_session");
  const ends = calls.filter((event) => event.name === "end_session");
  assert.equal(starts.length, 2);
  assert.equal(ends.length, 2);
  assert.deepEqual(
    new Set(starts.map((event) => (event.args as { session?: string }).session)),
    new Set(ends.map((event) => (event.args as { session?: string }).session)),
  );
  assert.equal(events.filter((event) => event.event === "broker-bridge-authenticated").length, 2);
  assert.equal(events.filter((event) => event.event === "broker-launch-lease-connected").length, 2);
  assert.equal(
    events.every((event) => event.hadCallerAuth !== true),
    true,
  );
  assert.equal(JSON.stringify(events).includes("authorizationToken"), false);
  await rm(root, { recursive: true, force: true });
});

test("fragmented multi-megabyte MCP image results are assembled once and preserved", async () => {
  const fake = fragmentedImageBridge(3 * 1024 * 1024, 1_021);
  const session = new CuaDriverSession({ bridge: fake.bridge });
  try {
    await session.connect();
    const result = (await session.callTool("get_window_state", {
      pid: 42,
      window_id: 7,
      include_screenshot: true,
    })) as {
      content?: Array<{ type?: string; data?: string; mimeType?: string }>;
      structuredContent?: { fragmented?: boolean };
    };
    assert.equal(result.content?.[0]?.type, "image");
    assert.equal(result.content?.[0]?.data, fake.imageData);
    assert.equal(result.content?.[0]?.mimeType, "image/png");
    assert.equal(result.structuredContent?.fragmented, true);
    assert.equal(fake.fragmentWrites() > 3_000, true);
  } finally {
    await session.close();
    fake.destroy();
  }
});

test("inbound MCP framing accepts the exact 64 MiB contract boundary and poisons on one byte more", async () => {
  assert.equal(CUA_DRIVER_MAX_SERVER_MESSAGE_BYTES, 64 * 1024 * 1024);

  const fake = fragmentedImageBridge(1, 1);
  const testLimit = 128;
  const transport = new AuthenticatedBridgeTransport(fake.bridge, testLimit);
  const messages: unknown[] = [];
  const errors: Error[] = [];
  let closeNotifications = 0;
  transport.onMessage((message) => messages.push(message));
  transport.onError((error) => errors.push(error));
  transport.onClose(() => {
    closeNotifications += 1;
  });

  try {
    await transport.start();
    const message = JSON.stringify({ jsonrpc: "2.0", id: 1, result: {} });
    const output = fake.bridge.stdout as PassThrough;
    const exactFrame = Buffer.from(
      `${message}${" ".repeat(testLimit - Buffer.byteLength(message))}\n`,
    );
    assert.equal(exactFrame.byteLength - 1, testLimit);
    output.write(exactFrame);
    assert.equal(messages.length, 1);
    assert.equal(errors.length, 0);
    assert.equal(closeNotifications, 0);

    const oversizedFrame = Buffer.from(
      `${message}${" ".repeat(testLimit + 1 - Buffer.byteLength(message))}\n`,
    );
    assert.equal(oversizedFrame.byteLength - 1, testLimit + 1);
    output.write(oversizedFrame);
    assert.equal(errors.length, 1);
    assert.equal(
      errors[0] instanceof CuaDriverError && (errors[0] as CuaDriverError).code,
      "response_too_large",
    );
    assert.equal(closeNotifications, 1);
  } finally {
    await transport.close();
    fake.destroy();
  }
});

test("a message waiting on a full bridge pipe fails when teardown destroys the pipe", async () => {
  // A bridge that never reads: the first write fills the pipe and waits for drain.
  const stuckInput = new Writable({ highWaterMark: 1, write: () => undefined });
  const output = new PassThrough();
  const diagnostics = new PassThrough();
  const bridge = Object.assign(new EventEmitter(), {
    connected: false,
    exitCode: null,
    kill: () => false,
    pid: undefined,
    signalCode: null,
    stderr: diagnostics,
    stdin: stuckInput,
    stdio: [stuckInput, output, diagnostics, null, null],
    stdout: output,
  }) as unknown as ChildProcess;
  const transport = new AuthenticatedBridgeTransport(bridge, 1024);
  try {
    await transport.start();
    const sent = transport.send({ jsonrpc: "2.0", id: 1, method: "tools/list", params: {} });
    stuckInput.destroy();
    let timer: NodeJS.Timeout | undefined;
    const outcome = await Promise.race([
      sent.then(
        () => "resolved",
        () => "rejected",
      ),
      new Promise<string>((resolve) => {
        timer = setTimeout(() => resolve("still waiting"), 1_000);
      }),
    ]);
    clearTimeout(timer);
    assert.equal(outcome, "rejected");
  } finally {
    await transport.close();
    output.destroy();
    diagnostics.destroy();
  }
});

test("outbound MCP messages enforce the exact native byte limit without poisoning the session", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-client-frame-limit-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath);
  try {
    const session = await host.createSession();
    const requestId = 3;
    const emptyRequest = {
      method: "tools/call",
      params: {
        name: "type_text",
        arguments: { pid: 42, text: "", session: session.id },
      },
      jsonrpc: "2.0",
      id: requestId,
    };
    const fixedBytes = Buffer.byteLength(JSON.stringify(emptyRequest), "utf8");
    const exactText = "a".repeat(CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES - fixedBytes);
    assert.equal(
      Buffer.byteLength(
        JSON.stringify({
          ...emptyRequest,
          params: {
            ...emptyRequest.params,
            arguments: { ...emptyRequest.params.arguments, text: exactText },
          },
        }),
        "utf8",
      ),
      CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES,
    );

    await session.callTool("type_text", { pid: 42, text: exactText });
    assert.equal(pendingMcpResponseHandlers(session), 0);
    for (let attempt = 0; attempt < 3; attempt += 1) {
      await assert.rejects(
        session.callTool("type_text", { pid: 42, text: `${exactText}a` }),
        (error: unknown) =>
          error instanceof CuaDriverError &&
          error.code === "request_too_large" &&
          error.retryable === false,
      );
      assert.equal(
        pendingMcpResponseHandlers(session),
        0,
        "a locally rejected frame must consume its MCP response handler",
      );
    }
    assert.equal(session.ready, true);
    await session.callTool("list_apps");

    const exactCall = (await readEvents(logPath)).find(
      (event) => event.event === "tool-call" && event.name === "type_text",
    );
    assert.equal(exactCall?.wireBytes, CUA_DRIVER_MAX_CLIENT_MESSAGE_BYTES);
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("successful MCP calls do not retain listeners on a caller-owned abort signal", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-signal-listeners-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath);
  try {
    const session = await host.createSession();
    const controller = new AbortController();
    const before = getEventListeners(controller.signal, "abort").length;
    for (let index = 0; index < 24; index += 1) {
      await session.callTool("list_apps", {}, { signal: controller.signal });
      assert.equal(getEventListeners(controller.signal, "abort").length, before);
    }
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("the broker lease is one-shot and Aiden exposes no reusable pathname authentication oracle", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-one-shot-lease-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath);
  try {
    const session = await host.createSession();
    const broker = (await readEvents(logPath)).find(
      (event) => event.event === "spawn" && event.command === "broker",
    );
    assert.ok(broker);
    const argv = broker?.argv as string[];
    const leasePath = argv[argv.indexOf("--launch-lease-socket") + 1];
    await assert.rejects(
      new Promise<void>((resolve, reject) => {
        const socket = createConnection(leasePath);
        socket.once("connect", () => {
          socket.destroy();
          resolve();
        });
        socket.once("error", reject);
      }),
      (error: unknown) =>
        ["ECONNREFUSED", "ENOENT"].includes((error as NodeJS.ErrnoException).code ?? ""),
    );
    await session.close();
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("session rejects non-allowlisted tools and private broker arguments", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-allow-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath);
  try {
    const session = await host.createSession();
    for (const name of ["launch_app", "kill_app", "move_cursor", "echo"]) {
      await assert.rejects(
        session.callTool(name),
        (error: unknown) => error instanceof CuaDriverError && error.code === "unsupported_tool",
      );
    }
    await assert.rejects(
      session.callTool("click", { _aiden_auth: "attacker" }),
      (error: unknown) => error instanceof CuaDriverError && error.code === "reserved_argument",
    );
  } finally {
    await host.shutdown();
  }
  const events = await readEvents(logPath);
  assert.equal(
    events.some(
      (event) =>
        event.event === "tool-call" &&
        ["launch_app", "kill_app", "move_cursor", "echo"].includes(String(event.name)),
    ),
    false,
  );
  await rm(root, { recursive: true, force: true });
});

test("runtime macOS and Linux arm64 upstream pins stay aligned with the checked-in provenance", async () => {
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
  const macProvenance = JSON.parse(
    await readFile(path.join(repoRoot, "resources/computer-use/cua-driver-artifact.json"), "utf8"),
  ) as { version: string; binaryBytes: number; binarySha256: string };
  const linuxProvenance = JSON.parse(
    await readFile(
      path.join(repoRoot, "resources/computer-use/cua-driver-linux-arm64-artifact.json"),
      "utf8",
    ),
  ) as {
    version: string;
    tag: string;
    url: string;
    archiveBytes: number;
    sha256: string;
    binaryBytes: number;
    binarySha256: string;
  };
  assert.equal(CUA_DRIVER_UPSTREAM_PIN.version, macProvenance.version);
  assert.equal(CUA_DRIVER_UPSTREAM_PIN.binaryBytes, macProvenance.binaryBytes);
  assert.equal(CUA_DRIVER_UPSTREAM_PIN.binarySha256, macProvenance.binarySha256);
  assert.equal(CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN.version, linuxProvenance.version);
  assert.equal(CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN.tag, linuxProvenance.tag);
  assert.equal(CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN.url, linuxProvenance.url);
  assert.equal(CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN.archiveBytes, linuxProvenance.archiveBytes);
  assert.equal(CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN.archiveSha256, linuxProvenance.sha256);
  assert.equal(CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN.binaryBytes, linuxProvenance.binaryBytes);
  assert.equal(CUA_DRIVER_LINUX_ARM64_UPSTREAM_PIN.binarySha256, linuxProvenance.binarySha256);
});

test("schema-driven session injection binds every 0.84.1 tool call to Aiden's session", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-session-schema-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath);
  let sessionId = "";
  const results: unknown[] = [];
  try {
    const session = await host.createSession();
    sessionId = session.id;
    // 0.84.1 admits `session` on every closed schema, so each call carries it.
    const calls: Array<[string, Record<string, unknown>]> = [
      ["health_report", { include: ["binary_version"] }],
      ["check_permissions", { prompt: false }],
      ["list_apps", {}],
      ["list_windows", { on_screen_only: true }],
      ["bring_to_front", { pid: 42, window_id: 7 }],
      ["get_window_state", { pid: 42, window_id: 7, include_screenshot: false }],
      // The 0.35 view options are part of the closed schema.
      [
        "get_window_state",
        {
          pid: 42,
          window_id: 7,
          include_screenshot: false,
          tree_format: "elements",
          verbose: false,
        },
      ],
      // A caller-supplied label never replaces Aiden's own session.
      ["list_apps", { session: "caller-controlled" }],
    ];
    for (const [name, args] of calls) results.push(await session.callTool(name, args));
  } finally {
    await host.shutdown();
  }
  for (const result of results) assert.equal((result as { isError?: boolean }).isError, undefined);
  const events = await readEvents(logPath);
  const toolCalls = events.filter(
    (event) =>
      event.event === "tool-call" && event.name !== "start_session" && event.name !== "end_session",
  );
  assert.equal(toolCalls.length, 8);
  for (const call of toolCalls) {
    assert.equal((call.args as { session?: string }).session, sessionId, String(call.name));
  }
  assert.equal(
    events.some((event) => event.event === "driver-refused-arguments"),
    false,
    "all calls must satisfy the strict 0.84.1 schemas",
  );
  await rm(root, { recursive: true, force: true });
});

test("the 0.84.1 fake refuses removed options and unknown arguments as invalid_arguments", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-closed-schema-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath);
  try {
    const session = await host.createSession();
    for (const [tool, args] of [
      ["click", { pid: 42, window_id: 7, element_index: 0 }],
      ["click", { pid: 42, window_id: 7, snapshot_id: "s00000001", element_token: "s00000001:0" }],
      ["get_window_state", { pid: 42, window_id: 7, capture_mode: "ax" }],
      ["get_window_state", { pid: 42, window_id: 7, max_dimension: 1024 }],
    ] as const) {
      const result = (await session.callTool(tool, { ...args })) as {
        isError?: boolean;
        structuredContent?: { refusal?: { code?: string } };
      };
      assert.equal(result.isError, true, tool);
      assert.equal(result.structuredContent?.refusal?.code, "invalid_arguments", tool);
    }
  } finally {
    await host.shutdown();
  }
  await rm(root, { recursive: true, force: true });
});

test("direct bridge and broker teardown returns promptly after child reap", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-direct-reap-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath);
  try {
    const session = await host.createSession();
    const processes = (await readEvents(logPath)).filter(
      (event) =>
        event.event === "spawn" && (event.command === "broker" || event.command === "bridge"),
    );
    const startedAt = Date.now();
    await session.close();
    await host.shutdown();
    assert.equal(
      Date.now() - startedAt < 750,
      true,
      "direct-child teardown should not wait to escalate a reaped child",
    );
    for (const child of processes) assertProcessExited(child.pid as number);
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("bounded commands settle after supervising only the exact direct child", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-tree-"));
  const logPath = path.join(root, "events.jsonl");
  const descendantPidFile = path.join(root, "descendant.pid");
  const controller = new AbortController();
  let descendantPid: number | undefined;
  try {
    const pending = runCuaDriverCommand(
      {
        command: process.execPath,
        prefixArgs: [fixture, "--log", logPath, "--descendant-pid-file", descendantPidFile],
      },
      ["hold-stdio"],
      {
        env: buildCuaDriverEnvironment(process.env),
        signal: controller.signal,
        timeoutMs: 5_000,
      },
    );
    const ready = await waitForEvent(logPath, (event) => event.event === "descendant-ready");
    descendantPid = ready.descendantPid as number;
    const startedAt = Date.now();
    controller.abort();
    await assert.rejects(
      pending,
      (error: unknown) => error instanceof CuaDriverError && error.code === "cancelled",
    );
    assert.equal(Date.now() - startedAt < 750, true, "inherited stdio must not delay settlement");
    assertProcessExited(ready.pid as number);
    assertProcessRunning(descendantPid);
  } finally {
    await killExactProcess(descendantPid);
    await rm(root, { recursive: true, force: true });
  }
});

test("bounded command timeout escalates and reaps the exact stubborn child", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-direct-kill-"));
  const logPath = path.join(root, "events.jsonl");
  let childPid: number | undefined;
  try {
    const pending = runCuaDriverCommand(
      { command: process.execPath, prefixArgs: [fixture, "--log", logPath] },
      ["ignore-term"],
      {
        env: buildCuaDriverEnvironment(process.env),
        timeoutMs: 200,
      },
    );
    const ready = await waitForEvent(logPath, (event) => event.event === "direct-child-ready");
    childPid = ready.pid as number;
    const startedAt = Date.now();
    await assert.rejects(
      pending,
      (error: unknown) => error instanceof CuaDriverError && error.code === "timeout",
    );
    assert.equal(Date.now() - startedAt < 1_500, true, "direct-child escalation must be bounded");
    assertProcessExited(childPid);
  } finally {
    await killExactProcess(childPid);
    await rm(root, { recursive: true, force: true });
  }
});

test("a pre-aborted startup never launches a broker or bridge", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-preabort-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath);
  const controller = new AbortController();
  controller.abort();
  try {
    await assert.rejects(
      host.createSession(controller.signal),
      (error: unknown) => error instanceof CuaDriverError && error.code === "cancelled",
    );
    await assert.rejects(readFile(logPath, "utf8"), { code: "ENOENT" });
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("bridge readiness fails closed when caller authentication is rejected", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-caller-auth-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath, ["--reject-caller"]);
  try {
    await assert.rejects(
      host.createSession(),
      (error: unknown) =>
        error instanceof CuaDriverError && ["bridge_closed", "bridge_failed"].includes(error.code),
    );
    await waitForEvent(logPath, (event) => event.event === "bridge-rejected-caller");
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("aborting readiness kills the bridge and broker without an orphan", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-ready-abort-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath, ["--ready-delay-ms", "1000"]);
  const controller = new AbortController();
  try {
    const creating = host.createSession(controller.signal);
    const bridge = await waitForEvent(logPath, (event) => event.event === "bridge-authenticated");
    const broker = (await readEvents(logPath)).find(
      (event) => event.event === "spawn" && event.command === "broker",
    );
    controller.abort();
    await assert.rejects(
      creating,
      (error: unknown) => error instanceof CuaDriverError && error.code === "cancelled",
    );
    assertProcessExited(bridge.pid as number);
    assertProcessExited(broker?.pid as number);
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

for (const phase of ["before fixture initialization", "during bridge verification"] as const) {
  test(`one startup deadline cleans up ${phase}`, { timeout: 10_000 }, async (t) => {
    const root = await mkdtemp(path.join(os.tmpdir(), "acu-verifier-deadline-"));
    const logPath = path.join(root, "events.jsonl");
    const gated = phase === "before fixture initialization";
    const children: Array<{ child: ChildProcess; role: string }> = [];
    const originalSpawn = childProcess.spawn;
    const spawnMock = t.mock.method(childProcess, "spawn", ((
      ...args: Parameters<typeof originalSpawn>
    ) => {
      const child = originalSpawn(...args);
      children.push({ child, role: args[1]?.includes("--bridge") ? "bridge" : "broker" });
      return child;
    }) as typeof originalSpawn);
    syncBuiltinESMExports();
    let bridgePid: number | undefined;
    let verifierSignal: AbortSignal | undefined;
    let verifierObservedAbort = false;
    const host = fakeHost(
      root,
      logPath,
      gated ? ["--initialization-gate", path.join(root, "gate")] : [],
      {
        startupTimeoutMs: 120,
        verifyBridgeProcess: async (pid, _expectedExecutable, signal) => {
          bridgePid = pid;
          verifierSignal = signal;
          assert.ok(signal, "verification must receive the startup signal");
          await new Promise<void>((_resolve, reject) => {
            const aborted = () => {
              verifierObservedAbort = true;
              signal.removeEventListener("abort", aborted);
              reject(signal.reason);
            };
            signal.addEventListener("abort", aborted, { once: true });
            if (signal.aborted) aborted();
          });
        },
      },
    );
    let settled = false;
    let outcome: Promise<void> | undefined;
    try {
      // Only the host clock is virtual. Real children and filesystem cleanup stay real.
      t.mock.timers.enable({ apis: ["Date", "setTimeout"], now: Date.now() });
      const creating = host.createSession();
      outcome = assert.rejects(
        creating,
        (error: unknown) => error instanceof CuaDriverError && error.code === "startup_timeout",
      );
      void creating.then(
        () => {
          settled = true;
        },
        () => {
          settled = true;
        },
      );
      await waitForCondition(() => verifierSignal !== undefined);
      assert.deepEqual(
        children.map(({ role }) => role),
        ["broker", "bridge"],
      );
      assert.equal(bridgePid, children[1].child.pid);
      for (const { child } of children) {
        assert.ok(child.pid);
        assertProcessRunning(child.pid);
      }
      if (gated) {
        // The unopened gate makes absence of the child-owned log intentional.
        await assert.rejects(readFile(logPath), { code: "ENOENT" });
      } else {
        for (const { child, role } of children) {
          await waitForEvent(
            logPath,
            (event) => event.event === "spawn" && event.command === role && event.pid === child.pid,
          );
        }
      }
      assert.equal((await readdir(root)).filter((name) => name.startsWith("acu-")).length, 1);
      t.mock.timers.tick(119);
      assert.equal(verifierSignal?.aborted, false, "startup must retain the whole deadline budget");
      assert.equal(settled, false);
      t.mock.timers.tick(1);
      assert.equal(verifierObservedAbort, true, "the host deadline must abort the active verifier");
      // Restore real timers before asynchronous process termination/escalation runs.
      t.mock.timers.reset();
      await outcome;
      for (const { child } of children) {
        assert.ok(
          child.exitCode !== null || child.signalCode !== null,
          "the parent must reap each child",
        );
        assertProcessExited(child.pid!);
      }
      if (gated) await assert.rejects(readFile(logPath), { code: "ENOENT" });
      const leftovers = (await readdir(root)).filter((name) => name !== path.basename(logPath));
      assert.deepEqual(leftovers, [], "deadline cleanup should remove the launch lease directory");
    } finally {
      t.mock.timers.reset();
      await host.shutdown();
      // Observe a rejection even when an earlier phase assertion fails.
      await outcome?.catch(() => {});
      for (const { child } of children) {
        if (child.exitCode === null && child.signalCode === null) await killExactProcess(child.pid);
      }
      spawnMock.mock.restore();
      syncBuiltinESMExports();
      await rm(root, { recursive: true, force: true });
    }
  });
}

test("a bridge whose exit was not seen fails shutdown and keeps its lease directory", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-stuck-"));
  const logPath = path.join(root, "events.jsonl");
  // SIGKILL cannot be ignored, so the host is told the exit never showed up.
  const host = fakeHost(root, logPath, [], { exitConfirmed: () => false });
  try {
    await host.createSession();
    await assert.rejects(
      host.shutdown(),
      (error: unknown) => error instanceof CuaDriverError && error.code === "cleanup_unconfirmed",
    );
    const leases = (await readdir(root)).filter((name) => name.startsWith("acu-"));
    assert.equal(leases.length, 1, "nothing may reclaim what a live bridge could still hold");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a bridge seen exiting late no longer fails shutdown, and its lease directory is reclaimed", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-late-"));
  const logPath = path.join(root, "events.jsonl");
  let exitSeen = false;
  const host = fakeHost(root, logPath, [], { exitConfirmed: () => exitSeen });
  try {
    const session = await host.createSession();
    await session.close();
    await new Promise((resolve) => setTimeout(resolve, 50));
    assert.equal((await readdir(root)).filter((name) => name.startsWith("acu-")).length, 1);
    exitSeen = true;
    await host.shutdown();
    assert.deepEqual(
      (await readdir(root)).filter((name) => name.startsWith("acu-")),
      [],
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a bridge that exits after shutdown already failed is still reclaimed", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-after-"));
  const logPath = path.join(root, "events.jsonl");
  let exitSeen = false;
  const host = fakeHost(root, logPath, [], { exitConfirmed: () => exitSeen });
  const leases = async () => (await readdir(root)).filter((name) => name.startsWith("acu-"));
  try {
    await host.createSession();
    await assert.rejects(host.shutdown(), { code: "cleanup_unconfirmed" });
    assert.equal((await leases()).length, 1);
    exitSeen = true;
    for (let attempt = 0; attempt < 150 && (await leases()).length > 0; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 20));
    }
    assert.deepEqual(await leases(), []);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("a late exit's lease directory gets its bounded retries after shutdown failed", async (t) => {
  for (const [name, failures, expectedAttempts, expectedLeases] of [
    ["one failed removal is retried until it succeeds", 1, 2, 0],
    ["a removal that never succeeds stops at the retry limit", Infinity, 3, 1],
  ] as const) {
    await t.test(name, async () => {
      const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-retry-"));
      const logPath = path.join(root, "events.jsonl");
      let exitSeen = false;
      let attempts = 0;
      const host = fakeHost(root, logPath, [], {
        exitConfirmed: () => exitSeen,
        removeDirectory: async (directory, options) => {
          if (!exitSeen) return rm(directory, options);
          attempts += 1;
          if (attempts <= failures) throw new Error("simulated cleanup failure");
          await rm(directory, options);
        },
      });
      const leases = async () => (await readdir(root)).filter((entry) => entry.startsWith("acu-"));
      try {
        await host.createSession();
        await assert.rejects(host.shutdown(), { code: "cleanup_unconfirmed" });
        exitSeen = true;
        for (let wait = 0; wait < 250 && attempts < expectedAttempts; wait += 1) {
          await new Promise((resolve) => setTimeout(resolve, 20));
        }
        // One more poll interval shows the retries have stopped, not paused.
        await new Promise((resolve) => setTimeout(resolve, 1_200));
        assert.equal(attempts, expectedAttempts);
        assert.equal((await leases()).length, expectedLeases);
      } finally {
        await rm(root, { recursive: true, force: true });
      }
    });
  }
});

test("a session whose bridge exited normally still shuts down cleanly", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-clean-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath);
  try {
    const session = await host.createSession();
    await session.close();
    await host.shutdown();
    assert.deepEqual(
      (await readdir(root)).filter((name) => name.startsWith("acu-")),
      [],
    );
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("shutdown racing session startup cannot return an orphan session", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-race-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath, ["--start-session-delay-ms", "500"]);
  try {
    const creating = host.createSession();
    await waitForEvent(
      logPath,
      (event) => event.event === "tool-call" && event.name === "start_session",
    );
    const shuttingDown = host.shutdown();
    await assert.rejects(
      creating,
      (error: unknown) => error instanceof CuaDriverError && error.code === "host_closed",
    );
    await shuttingDown;
    assert.equal(host.running, false);
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("an MCP request timeout poisons one process session and the next session is fresh", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-timeout-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath, ["--tool-delay-ms", "2000"]);
  try {
    const session = await host.createSession();
    const slow = session.callTool(
      "health_report",
      { include: ["binary_version"] },
      { timeoutMs: 40 },
    );
    const queued = session.callTool("list_apps");
    await assert.rejects(
      slow,
      (error: unknown) => error instanceof CuaDriverError && error.code === "timeout",
    );
    await assert.rejects(
      queued,
      (error: unknown) => error instanceof CuaDriverError && error.code === "session_unavailable",
    );
    await waitForEvent(logPath, (event) => event.event === "broker-stopped");
    const restarted = await host.createSession();
    assert.notEqual(restarted.id, session.id);
    assert.equal(restarted.ready, true);
    await restarted.close();
  } finally {
    await host.shutdown();
  }
  const events = await readEvents(logPath);
  assert.equal(
    events.some((event) => event.event === "tool-call" && event.name === "list_apps"),
    false,
  );
  assert.equal(
    events.filter((event) => event.event === "spawn" && event.command === "broker").length,
    2,
  );
  await rm(root, { recursive: true, force: true });
});

test("session startup fails closed when start_session returns an MCP tool error", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-start-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath, ["--fail-start-session"]);
  try {
    await assert.rejects(
      host.createSession(),
      (error: unknown) => error instanceof CuaDriverError && error.code === "session_start_failed",
    );
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("an aborted MCP request poisons and closes its process session", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-abort-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath, ["--tool-delay-ms", "2000"]);
  try {
    const session = await host.createSession();
    const controller = new AbortController();
    const pending = session.callTool(
      "health_report",
      { include: ["binary_version"] },
      { signal: controller.signal },
    );
    setTimeout(() => controller.abort(), 40);
    await assert.rejects(
      pending,
      (error: unknown) => error instanceof CuaDriverError && error.code === "cancelled",
    );
    assert.equal(session.ready, false);
    await assert.rejects(
      session.callTool("list_apps"),
      (error: unknown) => error instanceof CuaDriverError && error.code === "session_unavailable",
    );
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("aborting a queued MCP request rejects promptly, poisons the session, and never dispatches", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-queued-abort-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath, ["--tool-delay-ms", "2000"]);
  try {
    const session = await host.createSession();
    const active = session.callTool("health_report", { include: ["binary_version"] });
    const activeRejected = assert.rejects(
      active,
      (error: unknown) => error instanceof CuaDriverError && error.code === "transport_closed",
    );
    await waitForEvent(
      logPath,
      (event) => event.event === "tool-call" && event.name === "health_report",
    );

    const controller = new AbortController();
    const listenerBaseline = getEventListeners(controller.signal, "abort").length;
    const queued = session.callTool("list_apps", {}, { signal: controller.signal });
    const startedAt = Date.now();
    controller.abort();
    await assert.rejects(
      queued,
      (error: unknown) => error instanceof CuaDriverError && error.code === "cancelled",
    );
    assert.equal(Date.now() - startedAt < 500, true, "queued cancellation should reject promptly");
    assert.equal(session.ready, false);
    assert.equal(getEventListeners(controller.signal, "abort").length, listenerBaseline);
    await activeRejected;
    await waitForEvent(logPath, (event) => event.event === "broker-stopped");
  } finally {
    await host.shutdown();
  }

  const events = await readEvents(logPath);
  assert.equal(
    events.some((event) => event.event === "tool-call" && event.name === "list_apps"),
    false,
  );
  await rm(root, { recursive: true, force: true });
});

test("readiness fails closed when the pinned driver omits a required tool", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-tools-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath, ["--omit-tool", "health_report", "--stderr-warning"]);
  try {
    await assert.rejects(
      host.createSession(),
      (error: unknown) =>
        error instanceof CuaDriverError &&
        error.code === "incompatible_driver" &&
        error.retryable === false &&
        error.message.includes("Fake Computer Use diagnostic warning."),
    );
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("malformed tools/list data is a permanent incompatibility with bounded diagnostics", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-malformed-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath, ["--malformed-tool-catalog", "--stderr-warning"]);
  try {
    await assert.rejects(
      host.createSession(),
      (error: unknown) =>
        error instanceof CuaDriverError &&
        error.code === "incompatible_driver" &&
        error.retryable === false &&
        error.message.includes("Fake Computer Use diagnostic warning."),
    );
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("an idle bridge death immediately invalidates its session", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-bridge-death-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath);
  try {
    const session = await host.createSession();
    const bridge = (await readEvents(logPath)).find(
      (event) => event.event === "spawn" && event.command === "bridge",
    );
    process.kill(bridge?.pid as number, "SIGKILL");
    await waitForCondition(() => !session.ready);
    await assert.rejects(
      session.callTool("list_apps"),
      (error: unknown) => error instanceof CuaDriverError && error.code === "session_unavailable",
    );
    await session.close();
    await session.close();
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

test("broker death invalidates its session and a later session launches a fresh pair", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "acu-broker-death-"));
  const logPath = path.join(root, "events.jsonl");
  const host = fakeHost(root, logPath);
  try {
    const session = await host.createSession();
    const broker = (await readEvents(logPath)).find(
      (event) => event.event === "spawn" && event.command === "broker",
    );
    process.kill(broker?.pid as number, "SIGKILL");
    await waitForCondition(() => !session.ready);
    const restarted = await host.createSession();
    assert.notEqual(restarted.id, session.id);
    assert.equal(restarted.ready, true);
    await restarted.close();
  } finally {
    await host.shutdown();
  }
  const events = await readEvents(logPath);
  assert.equal(
    events.filter((event) => event.event === "spawn" && event.command === "bridge").length,
    2,
  );
  await rm(root, { recursive: true, force: true });
});

test("a runtime directory that can never be removed does not block later sessions", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-stuck-cleanup-"));
  const logPath = path.join(root, "events.jsonl");
  let stuckDirectory: string | null = null;
  let stuckAttempts = 0;
  const host = fakeHost(root, logPath, [], {
    removeDirectory: async (directory, options) => {
      stuckDirectory ??= String(directory);
      if (directory === stuckDirectory) {
        stuckAttempts += 1;
        throw Object.assign(new Error("operation not permitted"), { code: "EPERM" });
      }
      await rm(directory, options);
    },
  });
  try {
    await host.createSession();
    const bridge = (await readEvents(logPath)).find(
      (event) => event.event === "spawn" && event.command === "bridge",
    );
    process.kill(bridge?.pid as number, "SIGKILL");
    await waitForCondition(() => !host.running);
    for (let session = 0; session < 4; session += 1) {
      const next = await host.createSession();
      assert.equal(next.ready, true);
      await next.close();
    }
    await host.shutdown();
    assert.ok(stuckAttempts >= 2, "the stuck directory is retried before it is given up");
    assert.ok(stuckAttempts <= 4, "the stuck directory is not retried forever");
  } finally {
    await host.shutdown();
    if (stuckDirectory) await rm(stuckDirectory, { recursive: true, force: true });
    await rm(root, { recursive: true, force: true });
  }
});

test("shutdown retries cleanup that failed after an unexpected bridge exit", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "aiden-cua-cleanup-"));
  const logPath = path.join(root, "events.jsonl");
  let attempts = 0;
  const host = fakeHost(root, logPath, [], {
    removeDirectory: async (directory, options) => {
      attempts += 1;
      if (attempts === 1) throw new Error("simulated cleanup failure");
      await rm(directory, options);
    },
  });
  try {
    await host.createSession();
    const bridge = (await readEvents(logPath)).find(
      (event) => event.event === "spawn" && event.command === "bridge",
    );
    process.kill(bridge?.pid as number, "SIGKILL");
    await waitForCondition(() => !host.running);
    await host.shutdown();
    assert.equal(attempts >= 2, true);
  } finally {
    await host.shutdown();
    await rm(root, { recursive: true, force: true });
  }
});

// Run with `npx tsx scripts/benchmark-aiden-remote-auth.ts [--baseline <ref>]`.
// Synthetic, local-only comparison: in-memory Remote state, loopback HTTP, and
// a temporary 16 KiB file. No provider/catalog/profile/network traffic.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs/promises";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { promisify } from "node:util";
import { gzip } from "node:zlib";
import {
  AidenRemoteStateRegistry,
  createDefaultAidenRemoteState,
} from "../main/services/aiden-remote-state.js";
import { createAidenRemoteRequestHandler } from "../main/services/aiden-remote-router.js";

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const baselineRef = process.argv[2] === "--baseline" ? process.argv[3] : "4117e84d4";
assert.ok(baselineRef, "usage: tsx scripts/benchmark-aiden-remote-auth.ts [--baseline <ref>]");
const baselineSha = execFileSync("git", ["rev-parse", baselineRef], {
  cwd: root,
  encoding: "utf8",
}).trim();
const headSha = execFileSync("git", ["rev-parse", "HEAD"], {
  cwd: root,
  encoding: "utf8",
}).trim();
const gzipAsync = promisify(gzip);

interface BenchmarkDevice {
  id: string;
  revoked: boolean;
  capabilities: ReadonlySet<string>;
}

interface BenchmarkRegistry {
  issueDevice(input: {
    name: string;
    type: "iphone";
    clientVersion: string;
  }): Promise<{ credential: string; device: { id: string } }>;
  authenticate(credential: string): Promise<BenchmarkDevice | null>;
  getAuthenticatedDevice?(deviceId: string): Promise<BenchmarkDevice | null>;
}

interface StateModule {
  AidenRemoteStateRegistry: new (storage: {
    load(): Promise<unknown>;
    save(document: unknown): Promise<void>;
  }) => BenchmarkRegistry;
  createDefaultAidenRemoteState(random?: (size: number) => Buffer): unknown;
}

interface RouterModule {
  createAidenRemoteRequestHandler(
    dependencies: unknown,
  ): (request: IncomingMessage, response: ServerResponse) => void;
}

function createMemoryStorage(initial: unknown) {
  let stored = structuredClone(initial);
  return {
    load: async () => structuredClone(stored),
    save: async (document: unknown) => {
      stored = structuredClone(document);
    },
  };
}

async function copyBaselineModules(
  directory: string,
  names: readonly string[],
): Promise<Map<string, string>> {
  const overrides = new Map<string, string>();
  for (const name of names) {
    overrides.set(`./${name}`, path.join(directory, `${name}.ts`));
  }
  for (const name of names) {
    const destination = overrides.get(`./${name}`)!;
    const source = execFileSync("git", ["show", `${baselineSha}:main/services/${name}.ts`], {
      cwd: root,
      encoding: "utf8",
    });
    const rewritten = source.replace(
      /(from\s+|import\s*\(\s*)"(\.[^"]+)\.js"/gu,
      (_match: string, prefix: string, specifier: string) => {
        const target =
          overrides.get(specifier) ?? path.join(root, "main/services", `${specifier}.ts`);
        return `${prefix}"${pathToFileURL(target).href}"`;
      },
    );
    await fs.writeFile(destination, rewritten);
  }
  return overrides;
}

async function prepareRegistry(stateModule: StateModule) {
  const registry = new stateModule.AidenRemoteStateRegistry(
    createMemoryStorage(stateModule.createDefaultAidenRemoteState()),
  );
  const issued = await registry.issueDevice({
    name: "Benchmark Phone",
    type: "iphone",
    clientVersion: "1",
  });
  // Warm authentication persists lastSeenAt and fills the after-version cache.
  const warmed = await registry.authenticate(issued.credential);
  assert.equal(warmed?.id, issued.device.id);
  return { registry, credential: issued.credential, deviceId: issued.device.id };
}

function median(values: readonly number[]): number {
  const sorted = [...values].sort((left, right) => left - right);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? sorted[middle]! : (sorted[middle - 1]! + sorted[middle]!) / 2;
}

async function measureWarmAuthenticate(stateModule: StateModule): Promise<number> {
  const { registry, credential, deviceId } = await prepareRegistry(stateModule);
  const samples: number[] = [];
  for (let sample = 0; sample < 5; sample++) {
    const started = performance.now();
    const device = await registry.authenticate(credential);
    const elapsed = performance.now() - started;
    assert.equal(device?.id, deviceId);
    assert.equal(device?.revoked, false);
    samples.push(elapsed);
  }
  return median(samples);
}

async function gzipReadProbe(filePath: string): Promise<number> {
  const started = performance.now();
  const data = await fs.readFile(filePath);
  await gzipAsync(data);
  return performance.now() - started;
}

async function measureIdleGzipRead(filePath: string): Promise<number> {
  const samples: number[] = [];
  for (let batch = 0; batch < 5; batch++) {
    samples.push(...(await Promise.all(Array.from({ length: 8 }, () => gzipReadProbe(filePath)))));
  }
  return median(samples);
}

async function measureBurstGzipRead(
  registry: BenchmarkRegistry,
  credential: string,
  deviceId: string,
  filePath: string,
): Promise<number> {
  const roundMedians: number[] = [];
  for (let round = 0; round < 3; round++) {
    const burst = Promise.all(Array.from({ length: 8 }, () => registry.authenticate(credential)));
    // Let every authenticate continuation enqueue its verifier work before the
    // probes compete for the same libuv thread pool.
    await new Promise<void>((resolve) => setImmediate(resolve));
    const probes = await Promise.all(Array.from({ length: 8 }, () => gzipReadProbe(filePath)));
    const results = await burst;
    assert.equal(
      results.every((device) => device?.id === deviceId && device.revoked === false),
      true,
    );
    roundMedians.push(median(probes));
  }
  return median(roundMedians);
}

async function measureMultiCheckRoute(
  routerModule: RouterModule,
  stateModule: StateModule,
): Promise<number> {
  const { registry, credential, deviceId } = await prepareRegistry(stateModule);
  const handler = routerModule.createAidenRemoteRequestHandler({
    instanceId: "benchmark-instance",
    displayName: () => "Benchmark Host",
    appVersion: "0.0.0",
    connectionMode: () => "lan",
    devices: {
      acquireDeviceAuthorization: () => () => undefined,
      authenticate: (token: string) => registry.authenticate(token),
      getAuthenticatedDevice: (id: string) =>
        registry.getAuthenticatedDevice
          ? registry.getAuthenticatedDevice(id)
          : Promise.resolve(null),
    },
    pairing: {
      exchange: async () => {
        throw new Error("unused");
      },
    },
    speech: {
      status: async () => ({ available: true, models: [] }),
      select: async () => ({}),
      startDownload: async () => ({}),
      cancelDownload: async () => ({}),
      deleteModel: async () => ({}),
      transcribe: async () => ({ text: "ok" }),
    },
    now: Date.now,
    log: () => {},
  } as never);
  const server = createServer(handler);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  const url = `http://127.0.0.1:${address.port}/api/aiden/v1/speech/transcriptions`;
  const headers = {
    authorization: `Bearer ${credential}`,
    "aiden-protocol-version": "1",
    "content-type": "application/json",
  };
  const body = JSON.stringify({ audioBase64: "" });
  const requestOnce = async () => {
    const started = performance.now();
    const response = await fetch(url, { method: "POST", headers, body });
    const text = await response.text();
    const elapsed = performance.now() - started;
    assert.equal(response.status, 200, text);
    assert.equal(JSON.parse(text).text, "ok");
    assert.ok(deviceId.length > 0);
    return elapsed;
  };
  try {
    await requestOnce();
    const samples: number[] = [];
    for (let sample = 0; sample < 5; sample++) samples.push(await requestOnce());
    return median(samples);
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
}

const temporary = await fs.mkdtemp(path.join(tmpdir(), "aiden-remote-auth-benchmark-"));
try {
  // Keep copied baseline modules ESM even though the temp directory is outside
  // the repository's `"type": "module"` package boundary.
  await fs.writeFile(path.join(temporary, "package.json"), JSON.stringify({ type: "module" }));
  const baselinePaths = await copyBaselineModules(temporary, [
    "aiden-remote-state",
    "aiden-remote-router",
  ]);
  const baselineState = (await import(
    pathToFileURL(baselinePaths.get("./aiden-remote-state")!).href
  )) as StateModule;
  const baselineRouter = (await import(
    pathToFileURL(baselinePaths.get("./aiden-remote-router")!).href
  )) as RouterModule;
  const currentState: StateModule = {
    AidenRemoteStateRegistry,
    createDefaultAidenRemoteState,
  };
  const currentRouter: RouterModule = { createAidenRemoteRequestHandler };

  const probePath = path.join(temporary, "probe-16k.bin");
  await fs.writeFile(probePath, Buffer.alloc(16 * 1024, 97));

  const variants = [
    { name: "before", state: baselineState, router: baselineRouter },
    { name: "after", state: currentState, router: currentRouter },
  ] as const;
  const results: Record<string, { before: number; after: number }> = {};
  const before = variants[0];
  const after = variants[1];

  const warmBefore = await measureWarmAuthenticate(before.state);
  const warmAfter = await measureWarmAuthenticate(after.state);
  results["Warm authenticate p50"] = { before: warmBefore, after: warmAfter };

  const routeBefore = await measureMultiCheckRoute(before.router, before.state);
  const routeAfter = await measureMultiCheckRoute(after.router, after.state);
  results["Multi-check /speech/transcriptions p50"] = {
    before: routeBefore,
    after: routeAfter,
  };

  const idleBefore = await measureIdleGzipRead(probePath);
  const idleAfter = await measureIdleGzipRead(probePath);
  results["Idle 16 KiB readFile+gzip p50"] = { before: idleBefore, after: idleAfter };

  const burstRegistryBefore = await prepareRegistry(before.state);
  const burstBefore = await measureBurstGzipRead(
    burstRegistryBefore.registry,
    burstRegistryBefore.credential,
    burstRegistryBefore.deviceId,
    probePath,
  );
  const burstRegistryAfter = await prepareRegistry(after.state);
  const burstAfter = await measureBurstGzipRead(
    burstRegistryAfter.registry,
    burstRegistryAfter.credential,
    burstRegistryAfter.deviceId,
    probePath,
  );
  results["8-auth warm burst 16 KiB readFile+gzip p50"] = {
    before: burstBefore,
    after: burstAfter,
  };

  console.log("Aiden Remote auth benchmark (synthetic, local-only)");
  console.log(
    `stamped: ${new Date().toISOString()} | node ${process.version} | ${process.platform}-${process.arch}`,
  );
  console.log(`baseline: ${baselineRef} (${baselineSha}) | after: HEAD (${headSha})`);
  for (const [metric, value] of Object.entries(results)) {
    console.log(
      `${metric}: before ${value.before.toFixed(3)} ms | after ${value.after.toFixed(3)} ms`,
    );
  }
  console.log(
    JSON.stringify(
      {
        stampedAt: new Date().toISOString(),
        node: process.version,
        platform: `${process.platform}-${process.arch}`,
        baseline: baselineSha,
        after: headSha,
        metricsMs: Object.fromEntries(
          Object.entries(results).map(([metric, value]) => [
            metric,
            { before: Number(value.before.toFixed(3)), after: Number(value.after.toFixed(3)) },
          ]),
        ),
      },
      null,
      2,
    ),
  );
} finally {
  await fs.rm(temporary, { recursive: true, force: true });
}

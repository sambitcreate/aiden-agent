// Manual diagnostic experiment. This does not retry or accept a canonical gate.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash, randomUUID, X509Certificate } from "node:crypto";
import { constants, closeSync, existsSync, fstatSync, lstatSync, mkdirSync, mkdtempSync, openSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { request as httpsRequest } from "node:https";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const self = fileURLToPath(import.meta.url), pkg = resolve(dirname(self), "../..");
const LIMITS = { profiles: 32, readsPerProfile: 2, requestMs: 15000, diagnosticMs: 180000, cleanupMs: 5000 };
const digest = bytes => createHash("sha256").update(bytes).digest("hex");
const safeCode = error => typeof error?.code === "string" && /^[A-Z0-9_]{1,80}$/u.test(error.code) ? error.code : null;
const isTlsError = error => /CERT|VERIFY|SSL|TLS/u.test(safeCode(error) ?? "");
function writeJson(file, value) {
  const temporary = `${file}.tmp`;
  writeFileSync(temporary, JSON.stringify(value, null, 2) + "\n", { mode: 0o600 });
  renameSync(temporary, file);
}
function readPublic(file, maximum = 65536) {
  const fd = openSync(file, constants.O_RDONLY | constants.O_NOFOLLOW);
  try { const stat = fstatSync(fd); assert.ok(stat.isFile() && stat.size > 0 && stat.size <= maximum); return readFileSync(fd); }
  finally { closeSync(fd); }
}

if (process.argv.length === 3 && process.argv[2] === "--help") {
  process.stdout.write("Usage: node tls-fresh-profile-baseline.mjs --run\nOne diagnostic batch, at most 32 fresh profiles and 64 reads.\n");
} else if (process.argv.length === 3 && process.argv[2] === "--run") {
  if (process.versions.node !== "22.23.4") throw new Error("Baseline requires pinned Node 22.23.4.");
  const root = realpathSync(mkdtempSync(join(tmpdir(), "rune-tls-baseline-")));
  const base = join(pkg, "build/tls-baseline"); mkdirSync(base, { recursive: true, mode: 0o700 });
  const evidence = mkdtempSync(join(base, "run-")), nonce = randomUUID();
  const home = join(root, "home"), temporary = join(root, "tmp");
  for (const dir of [home, temporary]) mkdirSync(dir, { mode: 0o700 });
  writeFileSync(join(root, "owned"), nonce, { flag: "wx", mode: 0o600 });
  const env = {};
  for (const name of ["PATH", "LANG", "LC_ALL", "TZ"]) if (process.env[name] !== undefined) env[name] = process.env[name];
  Object.assign(env, { HOME: home, TMPDIR: temporary, XDG_CONFIG_HOME: join(home, "config"), XDG_CACHE_HOME: join(home, "cache"),
    PI_OFFLINE: "1", PI_TELEMETRY: "0", AIDEN_ANALYTICS: "0", DO_NOT_TRACK: "1", AIDEN_CLI_ENTRY: join(pkg, "dist/app/cli.js") });
  const child = spawn(process.execPath, [self, "--child", root, evidence, nonce], { env, detached: true, stdio: ["ignore", "ignore", "ignore", "ipc"] });
  let timedOut = false, grace, settled = false, originalFailure = null;
  const signalOwned = signal => { if (!settled && child.pid && child.exitCode === null && child.signalCode === null) { try { process.kill(-child.pid, signal); } catch { /* The owned child may have just exited. */ } } };
  const timer = setTimeout(() => { timedOut = true; signalOwned("SIGTERM"); grace = setTimeout(() => signalOwned("SIGKILL"), LIMITS.cleanupMs); }, LIMITS.diagnosticMs);
  child.on("message", message => {
    if (message?.type === "progress" && Number.isInteger(message.completed) && message.completed >= 0 && message.completed <= LIMITS.profiles) {
      process.stdout.write(`TLS baseline completed ${message.completed}/${LIMITS.profiles} profiles.\n`);
    }
    if (message?.type === "failure" && typeof message.tls === "boolean") {
      originalFailure = { code: safeCode(message), tls: message.tls,
        evidenceErrors: Number.isSafeInteger(message.evidenceErrors) && message.evidenceErrors >= 0 ? message.evidenceErrors : null };
    }
  });
  const outcome = await new Promise(resolveExit => {
    child.once("error", error => resolveExit({ exitCode: null, signal: null, spawnCode: safeCode(error) }));
    child.once("exit", (exitCode, signal) => resolveExit({ exitCode, signal, spawnCode: null }));
  });
  settled = true; clearTimeout(timer); clearTimeout(grace);
  let cleanupError = false;
  try { rmSync(root, { recursive: true, force: true }); } catch { cleanupError = true; }
  writeJson(join(evidence, "supervisor.json"), { limits: LIMITS, ...outcome, timedOut, profileRootRemoved: !existsSync(root), cleanupError, originalFailure });
  const passed = outcome.exitCode === 0 && !timedOut && !cleanupError;
  process.stdout.write(`TLS baseline ${passed ? "completed without reproduction" : "stopped without acceptance"}. Public diagnostic receipt: ${evidence}\n`);
  process.exitCode = passed ? 0 : 1;
} else if (process.argv.length === 6 && process.argv[2] === "--child" && typeof process.send === "function") {
  const [root, evidence, nonce] = process.argv.slice(3);
  assert.equal(process.versions.node, "22.23.4");
  assert.equal(realpathSync(root), root);
  assert.equal(readFileSync(join(root, "owned"), "utf8"), nonce);
  assert.equal(process.env.HOME, join(root, "home"));
  assert.equal(lstatSync(root).mode & 0o777, 0o700);
  assert.equal(lstatSync(evidence).mode & 0o777, 0o700);
  const { observeQuestionTls } = await import("./question-tls-observer.mjs");
  const api = await import("../../dist/parity-test-api.js");
  const receipt = { limits: LIMITS, node: process.version, openssl: process.versions.openssl,
    hashes: Object.fromEntries([self, join(pkg, "dist/parity-test-api.js"), join(pkg, "dist/app/cli.js"), fileURLToPath(new URL("./question-tls-observer.mjs", import.meta.url))].map(file => [file === self ? "launcher" : file.endsWith("question-tls-observer.mjs") ? "observer" : file.endsWith("parity-test-api.js") ? "parityBundle" : "cliEntry", digest(readFileSync(file))])),
    issuer: null, endpoint: null, profilesStarted: 0, profilesCompleted: 0, requestsAttempted: 0, requestsCompleted: 0, uniqueCaCount: 0,
    stopReason: "running", stage: "port reservation", failureCode: null, failure: null, originalRequestFailure: null, evidenceErrors: 0, cleanupErrors: 0, ledger: [] };
  const persist = () => writeJson(join(evidence, "baseline.json"), receipt);
  let remote, scheduler, daemon, agentDir, currentRequest, interrupted = false;
  process.once("SIGTERM", () => { interrupted = true; currentRequest?.destroy(Object.assign(new Error("Diagnostic budget exhausted"), { code: "DIAGNOSTIC_ABORT" })); });
  async function stopOwned() {
    try { if (remote) await remote.stop(); else if (daemon) await daemon.stop(); } catch { receipt.cleanupErrors++; }
    try { if (scheduler) await scheduler.service.stopAndSettle(); } catch { receipt.cleanupErrors++; }
    remote = scheduler = daemon = undefined;
  }
  async function reservePair() {
    const probe = createServer();
    await new Promise((accept, reject) => { probe.once("error", reject); probe.listen(0, "127.0.0.1", accept); });
    const port = probe.address().port & ~1;
    await new Promise(resolveClose => probe.close(resolveClose));
    assert.ok(port > 1024 && port < 65534 && !(port >= 49220 && port <= 49346) && !(port >= 50220 && port <= 50346));
    const held = [];
    try {
      for (const candidate of [port, port + 1]) for (const host of ["127.0.0.1", "::1"]) {
        const server = createServer(); held.push(server);
        await new Promise((accept, reject) => { server.once("error", reject); server.listen({ port: candidate, host, ipv6Only: true }, accept); });
      }
    } finally { await Promise.all(held.map(server => new Promise(resolveClose => server.close(resolveClose)))); }
    return port;
  }
  function preserveFailure(error, observation) {
    const kept = join(evidence, `failure-${receipt.profilesStarted}-${receipt.requestsAttempted}`); mkdirSync(kept, { mode: 0o700 });
    const result = { observerCaptured: false, peerCaptured: false, diskCaptured: false, originalCode: safeCode(error), offline: null, captureError: false };
    try {
      if (observation?.directory) {
        for (const name of ["request-ca.pem", "request-peer-chain.pem", "failure.json"]) {
          const source = join(observation.directory, name);
          if (existsSync(source)) writeFileSync(join(kept, name), readPublic(source, name === "request-peer-chain.pem" ? 393216 : 65536), { flag: "wx", mode: 0o600 });
        }
        result.observerCaptured = existsSync(join(kept, "request-ca.pem")); result.peerCaptured = existsSync(join(kept, "request-peer-chain.pem"));
      }
      for (const [source, destination] of [["ca-certificate.pem", "disk-ca.pem"], ["server-certificate.pem", "disk-leaf.pem"]]) {
        writeFileSync(join(kept, destination), readPublic(join(agentDir, "remote-tls", source)), { flag: "wx", mode: 0o600 });
      }
      result.diskCaptured = true;
      const ca = new X509Certificate(readPublic(join(kept, "disk-ca.pem"))), leaf = new X509Certificate(readPublic(join(kept, "disk-leaf.pem")));
      result.disk = { caSha256: digest(ca.raw), leafSha256: digest(leaf.raw), caSelfSignature: ca.verify(ca.publicKey), leafSignature: leaf.verify(ca.publicKey) };
      result.offline = [];
      for (const tool of ["openssl", "/usr/bin/openssl"]) {
        const verified = spawnSync(tool, ["verify", "-purpose", "sslserver", "-verify_ip", "127.0.0.1", "-CAfile", join(kept, "disk-ca.pem"), join(kept, "disk-leaf.pem")], { encoding: "utf8", timeout: 5000, maxBuffer: 65536 });
        result.offline.push({ tool, diskStatus: verified.status, diskSignal: verified.signal, spawnCode: safeCode(verified.error) });
        if (result.peerCaptured) {
          const peer = spawnSync(tool, ["verify", "-purpose", "sslserver", "-verify_ip", "127.0.0.1", "-CAfile", join(kept, "request-ca.pem"), join(kept, "request-peer-chain.pem")], { encoding: "utf8", timeout: 5000, maxBuffer: 65536 });
          Object.assign(result.offline.at(-1), { peerStatus: peer.status, peerSignal: peer.signal, peerSpawnCode: safeCode(peer.error) });
        }
      }
    } catch { result.captureError = true; }
    writeJson(join(kept, "capture.json"), result);
    return result;
  }
  async function readWorkspace(ca, credential, workspaceId, profile, read) {
    receipt.requestsAttempted++;
    const row = { profile, read, ordinal: receipt.requestsAttempted, caSha256: digest(new X509Certificate(ca).raw), secureEvents: 0, reusedSocket: false, sessionReused: null, peerLeafSha256: null, port: receipt.endpoint, status: null };
    receipt.ledger.push(row);
    let observation;
    try {
      await new Promise((accept, reject) => {
        const request = httpsRequest({ hostname: "127.0.0.1", port: receipt.endpoint, ca, path: "/api/aiden/v1/workspaces", method: "GET",
          headers: { authorization: `Bearer ${credential}`, "aiden-protocol-version": "1" } }, response => {
          const chunks = []; let bytes = 0;
          response.on("data", chunk => { bytes += chunk.length; if (bytes > 65536) request.destroy(Object.assign(new Error("Response budget exceeded"), { code: "RESPONSE_BUDGET" })); else chunks.push(chunk); });
          response.once("error", reject);
          response.once("end", () => { try {
            row.status = response.statusCode; assert.equal(response.statusCode, 200);
            const body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
            assert.deepEqual(body.workspaces.map(workspace => workspace.id), [workspaceId]); accept();
          } catch (error) { reject(error); } });
        });
        currentRequest = request;
        observation = observeQuestionTls(request, ca, { ordinal: row.ordinal, method: "GET", routeClass: "workspaces" });
        request.once("socket", socket => {
          row.reusedSocket = request.reusedSocket === true;
          const meter = () => { row.sessionReused = socket.isSessionReused(); const peer = socket.getPeerCertificate(); if (peer?.raw) row.peerLeafSha256 = digest(peer.raw); };
          if (socket.secureConnecting === false) meter(); else socket.prependOnceListener("secure", () => { row.secureEvents++; meter(); });
        });
        request.setTimeout(LIMITS.requestMs, () => request.destroy(Object.assign(new Error("Remote request timed out"), { code: "REQUEST_TIMEOUT" })));
        request.once("error", reject); request.end();
      });
      receipt.requestsCompleted++;
    } catch (error) {
      // Retention failures must not replace the original request's authority.
      receipt.originalRequestFailure = { code: safeCode(error), tls: isTlsError(error) };
      try { receipt.failure = preserveFailure(error, observation); }
      catch { receipt.evidenceErrors++; receipt.failure = { captureError: true, originalCode: safeCode(error) }; }
      throw error;
    } finally {
      currentRequest = undefined;
      try { persist(); } catch (error) { receipt.evidenceErrors++; if (!receipt.originalRequestFailure) throw error; }
    }
  }
  try {
    const version = spawnSync("openssl", ["version"], { encoding: "utf8", timeout: 5000, maxBuffer: 65536 });
    assert.equal(version.status, 0); receipt.issuer = version.stdout.trim().slice(0, 512);
    receipt.endpoint = await reservePair(); persist();
    const cas = new Set();
    for (let profile = 1; profile <= LIMITS.profiles; profile++) {
      assert.equal(interrupted, false);
      receipt.profilesStarted = profile; receipt.stage = "profile setup";
      agentDir = join(root, "home", `profile-${profile}`); mkdirSync(agentDir, { mode: 0o700 });
      const project = join(agentDir, "project"); mkdirSync(project, { mode: 0o700 });
      api.atomicJson(join(agentDir, "aiden.json"), { memoryEnabled: false });
      const workspace = await api.workspaceCommand(agentDir, ["add", project]);
      daemon = api.createDaemonChats(agentDir); scheduler = api.createCliScheduler(agentDir);
      remote = await api.createCliRemote(agentDir, daemon, scheduler, { port: receipt.endpoint, discovery: { async start() {}, stop() {} } });
      await remote.state.commitLanPort(receipt.endpoint);
      receipt.stage = "remote start"; await remote.start();
      const status = await remote.service.status(); assert.equal(status.running, true); assert.equal(status.lanPort, receipt.endpoint);
      const ca = readPublic(join(agentDir, "remote-tls/ca-certificate.pem")), caSha256 = digest(new X509Certificate(ca).raw);
      assert.equal(cas.has(caSha256), false); cas.add(caSha256); receipt.uniqueCaCount = cas.size;
      const issued = await remote.state.issueDevice({ name: "TLS baseline fixture", type: "iphone", clientVersion: "diagnostic" });
      for (let read = 1; read <= LIMITS.readsPerProfile; read++) {
        assert.equal(interrupted, false); receipt.stage = "authenticated read";
        await readWorkspace(ca, issued.credential, workspace.id, profile, read);
      }
      receipt.stage = "profile cleanup"; await stopOwned(); assert.equal(receipt.cleanupErrors, 0);
      rmSync(agentDir, { recursive: true, force: true }); assert.equal(existsSync(agentDir), false);
      receipt.profilesCompleted++; persist();
      if (profile % 8 === 0) process.send({ type: "progress", completed: profile });
    }
    receipt.stopReason = "no reproduction within fixed bound";
  } catch (error) {
    receipt.failureCode = receipt.originalRequestFailure ? receipt.originalRequestFailure.code : safeCode(error);
    receipt.stopReason = (receipt.originalRequestFailure?.tls || isTlsError(error)) ? "original TLS failure" : interrupted ? "diagnostic budget interrupted" : "setup or protocol failure";
    process.exitCode = 1;
  } finally {
    await stopOwned(); if (receipt.cleanupErrors) process.exitCode = 1;
    try { persist(); } catch { receipt.evidenceErrors++; process.exitCode = 1; }
    if (process.exitCode) process.send({ type: "failure", code: receipt.failureCode, tls: receipt.stopReason === "original TLS failure", evidenceErrors: receipt.evidenceErrors });
    process.disconnect();
  }
} else {
  process.stderr.write("Usage: node tls-fresh-profile-baseline.mjs --run\n"); process.exitCode = 1;
}

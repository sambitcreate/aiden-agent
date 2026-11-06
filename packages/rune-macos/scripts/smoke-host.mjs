#!/usr/bin/env node
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash, X509Certificate } from 'node:crypto';
import { cp, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import https from 'node:https';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkServerIdentity } from 'node:tls';

const packageDir = fileURLToPath(new URL('..', import.meta.url));
let app = path.join(packageDir, 'dist/Aiden Rune.app');
let node, entry;
for (let i = 2; i < process.argv.length; i += 2) {
  const flag = process.argv[i], value = process.argv[i + 1];
  if (flag === '--help') { console.log('Usage: node scripts/smoke-host.mjs [--app PATH] [--node PATH --entry PATH]'); process.exit(0); }
  if (!value || !['--app', '--node', '--entry'].includes(flag)) throw new Error('Use --app PATH or --node PATH --entry PATH.');
  if (flag === '--app') app = path.resolve(value);
  if (flag === '--node') node = path.resolve(value);
  if (flag === '--entry') entry = path.resolve(value);
}
node ??= path.join(app, 'Contents/Helpers/node');
entry ??= path.join(app, 'Contents/Resources/host/app/embedded-host.js');
const temp = await mkdtemp(path.join(os.tmpdir(), 'aiden-rune-host-smoke-'));
const profile = path.join(temp, 'profile');
let child;
let exited = false;
try {
  // Relocate the exact host artifact away from all checkout node_modules.
  const isolatedApp = path.join(temp, 'app');
  await cp(path.dirname(entry), isolatedApp, { recursive: true,
    filter: (source) => path.basename(source) !== 'sherpa-onnx-node' });
  const attemptFile = path.join(temp, 'external-network-attempt');
  const guard = path.join(temp, 'network-guard.cjs');
  await writeFile(guard, `const fs=require('node:fs');const net=require('node:net');
const original=net.Socket.prototype.connect;
net.Socket.prototype.connect=function(...args){let a=args[0];if(Array.isArray(a))a=a[0];
const host=a&&typeof a==='object'?a.host:typeof args[1]==='string'?args[1]:undefined;
if(host&&!['127.0.0.1','::1','localhost'].includes(host)){fs.writeFileSync(${JSON.stringify(attemptFile)},'attempt');throw new Error('External networking is forbidden in this smoke.');}
return original.apply(this,args);};\n`);
  const env = { PATH: '/usr/bin:/bin', LANG: 'en_US.UTF-8', TMPDIR: temp,
    AIDEN_CODING_AGENT_DIR: profile, AIDEN_ANALYTICS: '0', PI_SKIP_VERSION_CHECK: '1', PI_TELEMETRY: '0' };
  child = spawn(node, ['--require', guard, path.join(isolatedApp, path.basename(entry))], { cwd: temp, env, stdio: ['pipe', 'pipe', 'pipe'] });
  const messages = [], waiters = new Set();
  let buffer = '', diagnostics = '';
  child.stdout.setEncoding('utf8');
  child.stdout.on('data', (data) => {
    buffer += data;
    if (buffer.length > 1024 * 1024) child.kill('SIGKILL');
    while (buffer.includes('\n')) {
      const end = buffer.indexOf('\n'), line = buffer.slice(0, end); buffer = buffer.slice(end + 1);
      try { messages.push(JSON.parse(line)); } catch { child.kill('SIGKILL'); }
      for (const wake of waiters) wake();
    }
  });
  child.stderr.on('data', (data) => { diagnostics += data; if (diagnostics.length > 256 * 1024) child.kill('SIGKILL'); });
  const closed = new Promise((resolve, reject) => {
    child.once('error', () => reject(new Error('Could not start the bundled host runtime.')));
    child.once('exit', (code, signal) => { exited = true; resolve({ code, signal }); for (const wake of waiters) wake(); });
  });
  async function waitFor(predicate) {
    const deadline = Date.now() + 30_000;
    while (Date.now() < deadline) {
      const message = messages.find(predicate);
      if (message) return message;
      if (exited) throw new Error('The embedded host exited before readiness.');
      await new Promise((resolve) => {
        const timer = setTimeout(done, 100);
        function done() { clearTimeout(timer); waiters.delete(done); resolve(); }
        waiters.add(done);
      });
    }
    throw new Error('The embedded host did not become ready.');
  }
  const ready = await waitFor((m) => m.type === 'ready');
  assert.equal(ready.protocolVersion, 1);
  const endpoint = new URL(ready.connection.endpoint);
  assert.equal(endpoint.protocol, 'https:');
  assert.equal(endpoint.hostname, '127.0.0.1');
  assert.equal(endpoint.pathname, '/api/aiden/v1');
  assert.ok(typeof ready.credential === 'string' && ready.credential.length >= 32);
  const ca = new X509Certificate(Buffer.from(ready.connection.trust.caCertificateDerBase64, 'base64'));
  function get(route, credential) {
    return new Promise((resolve, reject) => {
      const req = https.get(endpoint.href + route, { ca: ca.toString(), rejectUnauthorized: true,
        headers: { 'Aiden-Protocol-Version': '1', ...(credential ? { Authorization: `Bearer ${credential}` } : {}) },
        checkServerIdentity(host, cert) {
          const invalid = checkServerIdentity(host, cert);
          if (invalid) return invalid;
          const publicKey = new X509Certificate(cert.raw).publicKey.export({ type: 'spki', format: 'der' });
          if (`sha256/${createHash('sha256').update(publicKey).digest('base64')}` !== ready.connection.serverSpkiSha256) return new Error('Host public-key pin mismatch.');
        },
      }, (res) => {
        let data = '';
        res.on('data', (chunk) => { data += chunk; if (data.length > 4 * 1024 * 1024) req.destroy(); });
        res.on('end', () => { try { resolve({ status: res.statusCode, body: JSON.parse(data) }); } catch { reject(new Error('Invalid host response.')); } });
      });
      req.setTimeout(5000, () => req.destroy(new Error('Host response timed out.')));
      req.on('error', reject);
    });
  }
  const unauthenticated = await get('/workspaces');
  assert.ok([401, 403].includes(unauthenticated.status), 'An uncredentialed client could read workspaces.');
  const wrong = await get('/workspaces', 'deliberately-invalid-smoke-token');
  assert.ok([401, 403].includes(wrong.status), 'The host accepted an invalid credential.');
  const workspaces = await get('/workspaces', ready.credential);
  assert.equal(workspaces.status, 200);
  assert.ok(Array.isArray(workspaces.body.workspaces));
  child.stdin.write(JSON.stringify({ id: 'smoke_status', method: 'status', params: {} }) + '\n');
  const status = await waitFor((m) => m.type === 'response' && m.id === 'smoke_status');
  assert.ok(!status.error && Array.isArray(status.result.providers) && Array.isArray(status.result.workspaces));
  assert.ok(status.result.providers.length > 0 && status.result.providers.every((provider) => provider.configured === false),
    'An isolated profile unexpectedly inherited provider credentials.');
  const listeners = spawnSync('/usr/sbin/lsof', ['-nP', '-a', '-p', String(child.pid), '-iTCP', '-sTCP:LISTEN', '-Fn'], { encoding: 'utf8' });
  assert.equal(listeners.status, 0, 'Could not inspect host listeners.');
  const addresses = listeners.stdout.split('\n').filter((line) => line.startsWith('n'));
  assert.ok(addresses.length > 0 && addresses.every((line) => /^n(?:127\.0\.0\.1|\[::1\]):\d+$/.test(line)), 'The host opened a non-loopback TCP listener.');
  child.stdin.end();
  let shutdownTimer;
  const result = await Promise.race([closed, new Promise((_, reject) => {
    shutdownTimer = setTimeout(() => reject(new Error('Host did not exit after parent EOF.')), 10_000);
  })]).finally(() => clearTimeout(shutdownTimer));
  assert.equal(result.code, 0, 'The embedded host did not exit cleanly.');
  assert.ok(!result.signal);
  assert.ok(!diagnostics.includes(ready.credential), 'The host logged its private credential.');
  assert.ok(!(await readdir(temp)).includes('external-network-attempt'), 'The host attempted external networking during offline startup.');
  await new Promise((resolve, reject) => {
    const socket = net.connect(Number(endpoint.port), endpoint.hostname);
    socket.once('connect', () => { socket.destroy(); reject(new Error('Host listener survived parent EOF.')); });
    socket.once('error', (error) => error.code === 'ECONNREFUSED' ? resolve() : reject(error));
  });
  console.log('Packaged host smoke passed: isolated runtime/dependencies, offline readiness, trusted TLS, credential gates, loopback-only listeners, status, and parent-EOF shutdown.');
} finally {
  if (child && !exited) child.kill('SIGKILL');
  await rm(temp, { recursive: true, force: true });
}

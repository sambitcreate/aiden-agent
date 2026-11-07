#!/usr/bin/env node
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash, randomBytes, X509Certificate } from 'node:crypto';
import { chmod, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import https from 'node:https';
import { register } from 'node:module';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const packageDir = fileURLToPath(new URL('..', import.meta.url));
const repoDir = path.resolve(packageDir, '../..');
let controllerOnly = false;
let binary = path.join(packageDir, 'dist/Aiden Rune.app/Contents/MacOS/aiden-rune');
if (process.argv.includes('--help')) {
  console.log('Usage: node scripts/verify-transport.mjs [--binary PATH] [--controller-only]\nRuns an ephemeral HTTPS Aiden fixture. No live host, profile, or Keychain is used.');
  process.exit(0);
}
for (let index = 2; index < process.argv.length; index++) {
  if (process.argv[index] === '--binary' && process.argv[index + 1]) binary = path.resolve(process.argv[++index]);
  else if (process.argv[index] === '--controller-only') controllerOnly = true;
  else throw new Error('Use --binary PATH and/or --controller-only.');
}

// Use the repository's real protocol parsers without installing npm dependencies.
// Node 22.13+ strips TypeScript; NodeNext source imports need .js -> .ts resolution.
register(`data:text/javascript,${encodeURIComponent(`
  import { readFile } from 'node:fs/promises';
  import { stripTypeScriptTypes } from 'node:module';
  export async function resolve(specifier, context, next) {
    try { return await next(specifier, context); }
    catch (error) {
      if (error.code === 'ERR_MODULE_NOT_FOUND' && specifier.startsWith('.') && specifier.endsWith('.js'))
        return next(specifier.slice(0, -3) + '.ts', context);
      throw error;
    }
  }
  export async function load(url, context, next) {
    if (url.endsWith('.ts')) return { format: 'module', shortCircuit: true,
      source: stripTypeScriptTypes(await readFile(new URL(url), 'utf8'), { mode: 'transform' }) };
    return next(url, context);
  }
`)}`);
const protocol = await import(pathToFileURL(path.join(repoDir, 'main/services/aiden-remote-protocol.ts')).href);
const contract = JSON.parse(await readFile(path.join(repoDir, 'protocol/aiden-remote/v1/fixtures/contract.json'), 'utf8'));
protocol.parseAidenRemoteContractFixture(contract);
const openapi = JSON.parse(await readFile(path.join(repoDir, 'protocol/aiden-remote/v1/openapi.json'), 'utf8'));
assert.ok(openapi.paths['/approvals/{approvalId}/respond'].post.responses['200']);
assert.ok(openapi.paths['/streams/{streamId}/cancel'].post.responses['202']);

const tempDir = await mkdtemp(path.join(os.tmpdir(), 'aiden-rune-transport-'));
await chmod(tempDir, 0o700);
let server;
const sockets = new Set();
const failures = [];
let activeCase;
const secret = randomBytes(32).toString('base64url');
const credential = randomBytes(32).toString('base64url');
const now = () => new Date().toISOString();
const clone = (value) => structuredClone(value);
const base = '/api/aiden/v1';
const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function openssl(args) {
  const result = spawnSync('openssl', args, { cwd: tempDir, encoding: 'utf8' });
  if (result.error || result.status !== 0) throw new Error('OpenSSL certificate setup failed.');
  return result.stdout;
}
function json(response, status, value) {
  response.writeHead(status, { 'content-type': 'application/json' });
  response.end(JSON.stringify(value));
}
async function body(request) {
  let input = '';
  for await (const chunk of request) {
    input += chunk;
    if (input.length > 32_768) throw new Error('Fixture request exceeded the limit.');
  }
  try { return input ? JSON.parse(input) : {}; }
  catch { throw new Error('Fixture received invalid JSON.'); }
}
function event(type, payload, sequence, terminal = false, streamId = contract.turnStart.streamId) {
  const value = { protocolVersion: 1, streamId, sequence, timestamp: now(), type, terminal, payload };
  assert.ok(protocol.parseAidenRemoteStreamEvent(value), 'Fixture event must pass the shared protocol parser.');
  return value;
}
function frame(value) { return `id: ${value.sequence}\nevent: ${value.type}\ndata: ${JSON.stringify(value)}\n\n`; }

async function runCase(mode, pairing) {
  activeCase = { mode, requests: [], exchanges: 0, trap: 0, approved: false, questionAnswered: false, cancelled: false, deltas: 0, sentBeforeApproval: 0, postKeys: new Set(), turns: 0, firstCompleted: false, stopStreamOpen: false, stopTerminalSent: false };
  const file = path.join(tempDir, `${mode}.json`);
  await writeFile(file, JSON.stringify(pairing), { mode: 0o600 });
  const state = activeCase;
  const result = await new Promise((resolve, reject) => {
    const child = spawn(binary, [mode === 'controller' ? '--verify-controller' : '--verify-fixture', file], { env: { ...process.env, AIDEN_ANALYTICS: '0' }, stdio: ['ignore', 'pipe', 'pipe'] });
    let output = '';
    const timer = setTimeout(() => { child.kill('SIGKILL'); }, 20_000);
    for (const stream of [child.stdout, child.stderr]) stream.on('data', (chunk) => {
      output += chunk;
      if (output.length > 128 * 1024) child.kill('SIGKILL');
    });
    child.once('error', (error) => { clearTimeout(timer); reject(new Error(`Could not start fixture binary: ${error.code ?? 'unknown'}`)); });
    child.once('close', (code, signal) => { clearTimeout(timer); resolve({ code, signal, output }); });
  });
  assert.ok(!result.output.includes(secret) && !result.output.includes(credential), 'Fixture binary exposed a pairing secret or credential in output.');
  assert.ok(!result.signal, `Fixture binary did not finish: ${mode}.`);
  assert.equal(failures.length, 0, failures.join('\n'));
  assert.equal(state.trap, 0, 'The client followed a redirect.');
  if (mode === 'happy' || mode === 'controller') {
    if (result.code !== 0) {
      // The secret check above runs before this diagnostic. Never echo the input file.
      throw new Error(`${mode} HTTPS fixture failed with exit ${result.code}: ${result.output.slice(-4000)}`);
    }
    assert.ok(state.approved, 'No approval was answered through HTTPS.');
    if (mode === 'controller') assert.ok(state.questionAnswered, 'No native question intent was answered through HTTPS.');
    assert.ok(state.cancelled, 'No stream cancellation reached HTTPS.');
    assert.ok(state.turns === 2 && state.stopTerminalSent, 'The second active stream did not terminate through cancellation.');
    assert.ok(state.deltas >= 2 && state.sentBeforeApproval >= 2, 'Incremental text was not sent before approval.');
    for (const required of ['GET /server', 'GET /workspaces', 'GET /models', 'GET /chats', 'POST /chats', `POST /chats/${contract.chat.id}/turns`, `GET /chats/${contract.chat.id}`])
      assert.ok(state.requests.includes(required), `Missing fixture request: ${required}`);
  } else {
    assert.ok(result.code !== 0, `The client accepted ${mode}.`);
    if (mode === 'wrong-pin' || mode === 'wrong-hostname') assert.equal(state.requests.length, 0, 'The client sent HTTP data before authenticating the host.');
    if (mode === 'redirect-pair') assert.equal(state.exchanges, 1, 'Pairing redirect was not exercised.');
    if (mode === 'redirect-auth') assert.ok(state.requests.includes('GET /server'), 'Authenticated redirect was not exercised.');
  }
  console.log(`Passed HTTPS fixture: ${mode}`);
}

try {
  await writeFile(path.join(tempDir, 'ca.conf'), '[req]\nprompt=no\ndistinguished_name=dn\n[dn]\nCN=Aiden Rune temporary fixture CA\n[v3_ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\n');
  await writeFile(path.join(tempDir, 'server.ext'), 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost\n');
  openssl(['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-keyout', 'ca.key', '-out', 'ca.pem', '-days', '1', '-sha256', '-config', 'ca.conf', '-extensions', 'v3_ca']);
  openssl(['req', '-new', '-newkey', 'rsa:2048', '-nodes', '-keyout', 'server.key', '-out', 'server.csr', '-subj', '/CN=localhost']);
  openssl(['x509', '-req', '-in', 'server.csr', '-CA', 'ca.pem', '-CAkey', 'ca.key', '-CAcreateserial', '-out', 'server.pem', '-days', '1', '-sha256', '-extfile', 'server.ext']);
  for (const file of ['ca.key', 'server.key']) await chmod(path.join(tempDir, file), 0o600);
  const cert = new X509Certificate(await readFile(path.join(tempDir, 'server.pem')));
  const ca = new X509Certificate(await readFile(path.join(tempDir, 'ca.pem')));
  const pin = `sha256/${createHash('sha256').update(cert.publicKey.export({ type: 'spki', format: 'der' })).digest('base64')}`;
  let endpoint;
  const chat = clone(contract.chat);
  delete chat.botId;
  chat.messages = [];
  // Original cancelled turns save their partial reply and terminal timeline;
  // the cancelled event itself deliberately has no done.messageId.
  const cancelledTimeline = { version: 3, generationId: 'stream_fixture_cancelled',
    status: 'cancelled', startedAt: Date.now(), finishedAt: Date.now(), steps: [] };
  protocol.parseAidenRemoteChatProjection(chat);
  const question = { promptId: 'question_fixture_native', streamId: contract.turnStart.streamId, chatId: chat.id,
    toolCallId: 'call_fixture_question', expiresAt: new Date(Date.now() + 120_000).toISOString(), questions: [
      { header: 'Report', question: 'Which report?', multiSelect: false, options: [
        { label: 'Brief (Recommended)', description: 'A brief report.' },
        { label: 'Full', description: 'A full report.' } ] } ] };

  server = https.createServer({ key: await readFile(path.join(tempDir, 'server.key')), cert: await readFile(path.join(tempDir, 'server.pem')) }, async (request, response) => {
    const state = activeCase;
    try {
      const url = new URL(request.url, endpoint);
      if (url.pathname === '/redirect-trap') { state.trap++; await body(request); return json(response, 500, { error: { code: 'unexpected_redirect' } }); }
      assert.ok(url.pathname.startsWith(base), 'Unexpected fixture path.');
      const route = url.pathname.slice(base.length);
      state.requests.push(`${request.method} ${route}`);
      const input = await body(request);
      if (route === '/pairing/exchange') {
        state.exchanges++;
        assert.ok(!request.headers.authorization, 'Pairing must not send an old credential.');
        assert.ok(input.secret === secret, 'Pairing secret did not match.');
        assert.equal(input.deviceType, 'mac');
        if (state.mode === 'redirect-pair') { response.writeHead(302, { location: '/redirect-trap' }); return response.end(); }
        return json(response, 200, { ...contract.pairingExchange, endpoint, serverSpkiSha256: pin, credential });
      }
      assert.ok(request.headers.authorization === `Bearer ${credential}`, 'Authenticated request did not carry the scoped fixture credential.');
      assert.equal(request.headers['aiden-protocol-version'], '1');
      assert.ok(!JSON.stringify(input).includes(secret), 'Pairing secret escaped into an authenticated request.');
      if (request.method === 'POST') {
        const key = request.headers['idempotency-key'];
        assert.ok(typeof key === 'string' && /^[A-Za-z0-9_.-]+$/.test(key), 'A mutation needs a valid idempotency key.');
        assert.ok(!state.postKeys.has(key), 'Distinct fixture mutations reused an idempotency key.');
        state.postKeys.add(key);
      }
      if (route === '/server') {
        if (state.mode === 'redirect-auth') { response.writeHead(307, { location: '/redirect-trap' }); return response.end(); }
        return json(response, 200, contract.server);
      }
      if (route === '/workspaces') return json(response, 200, { workspaces: contract.workspaces });
      if (route === '/models') return json(response, 200, { providers: [{ id: chat.providerId, label: 'Fixture provider', models: [{ id: chat.modelId, label: 'Fixture model' }] }], defaults: { [chat.providerId]: chat.modelId } });
      if (route === '/chats' && request.method === 'GET') {
        assert.equal(url.searchParams.get('workspaceId'), chat.workspaceId);
        return json(response, 200, { chats: [chat] });
      }
      if (route === '/chats' && request.method === 'POST') {
        assert.equal(input.workspaceId, chat.workspaceId);
        return json(response, 201, chat);
      }
      if (route === `/chats/${chat.id}/turns`) {
        assert.ok(typeof input.text === 'string' && input.text.trim(), 'Turn request needs text.');
        state.turns++;
        assert.ok(state.turns <= 2, 'A turn was sent more than once.');
        if (state.turns === 2) assert.ok(state.firstCompleted, 'The second turn started before the first completed.');
        return json(response, 202, { ...contract.turnStart,
          ...(state.turns === 2 ? { turnId: 'turn_fixture_stop', streamId: 'stream_fixture_cancelled' } : {}),
          message: { ...contract.turnStart.message, text: input.text } });
      }
      if (route === `/streams/${contract.turnStart.streamId}/question`) {
        assert.equal(state.mode, 'controller');
        assert.ok(state.approved && !state.questionAnswered, 'Question GET must read the active pending prompt.');
        return json(response, 200, { question });
      }
      if (route === `/questions/${question.promptId}/respond`) {
        assert.equal(state.mode, 'controller');
        assert.deepEqual(input, { cancelled: false, answers: [{ questionIndex: 0, kind: 'option', answer: 'Brief (Recommended)' }] });
        assert.match(request.headers['idempotency-key'], /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
        state.questionAnswered = true;
        // SSE continuation settles presentation before this definite receipt arrives.
        await delay(200);
        return json(response, 200, { promptId: question.promptId, resolvedAt: now() });
      }
      if (route === `/streams/${contract.turnStart.streamId}/approval`) return json(response, 200, contract.streamApproval);
      if (route === `/approvals/${contract.streamApproval.approval.approvalId}/respond`) {
        assert.equal(input.decision, 'allow');
        assert.ok(!('scope' in input) || input.scope === 'once', 'Prototype must request one-time approval only.');
        state.approved = true;
        // Deliver terminal SSE/history first to exercise late acknowledgement adoption.
        if (state.mode === 'controller') await delay(200);
        return json(response, 200, { approvalId: contract.streamApproval.approval.approvalId, decision: 'allow', resolvedAt: now() });
      }
      if (route === `/streams/${contract.turnStart.streamId}/events`) {
        assert.equal(request.headers.accept, 'text/event-stream');
        assert.equal(request.headers['last-event-id'], '0');
        assert.equal(url.searchParams.get('after'), '0');
        response.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
        response.flushHeaders();
        for (const [index, text] of ['Hello ', 'from the fixture.'].entries()) {
          const data = frame(event('text_delta', { text }, index + 1));
          // Split a frame across writes to exercise buffering on a real TLS socket.
          response.write(data.slice(0, 19)); await delay(30); response.write(data.slice(19));
          state.deltas++;
          if (!state.approved) state.sentBeforeApproval++;
          await delay(80);
        }
        response.write(frame(event('approval_required', clone(contract.events.find((e) => e.type === 'approval_required').payload), 3)));
        const deadline = Date.now() + 5000;
        while (!state.approved && Date.now() < deadline && !response.destroyed) await delay(20);
        assert.ok(state.approved, 'Approval callback did not respond while the SSE connection was open.');
        let sequence = 4;
        if (state.mode === 'controller') {
          response.write(frame(event('question_required', { promptId: question.promptId, questions: question.questions, expiresAt: question.expiresAt }, sequence++)));
          const questionDeadline = Date.now() + 5000;
          while (!state.questionAnswered && Date.now() < questionDeadline && !response.destroyed) await delay(20);
          assert.ok(state.questionAnswered, 'Question callback did not respond while SSE remained open.');
        }
        response.write(frame(event('status', { state: 'running' }, sequence++)));
        state.firstCompleted = true;
        response.end(frame(event('done', { messageId: 'message_fixture_assistant_02' }, sequence, true)));
        return;
      }
      if (route === '/streams/stream_fixture_cancelled/events') {
        assert.ok(state.turns === 2 && state.firstCompleted, 'The active cancellation stream was not admitted.');
        assert.equal(request.headers.accept, 'text/event-stream');
        assert.equal(request.headers['last-event-id'], '0');
        assert.equal(url.searchParams.get('after'), '0');
        response.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
        response.flushHeaders();
        state.stopStreamOpen = true;
        response.write(frame(event('text_delta', { text: 'This reply is still active.' }, 1, false, 'stream_fixture_cancelled')));
        const deadline = Date.now() + 5000;
        while (!state.cancelled && Date.now() < deadline && !response.destroyed) await delay(20);
        assert.ok(state.cancelled && !response.destroyed, 'Stop did not reach the server while the active SSE connection was open.');
        state.stopTerminalSent = true;
        response.write(frame(event('timeline', { timeline: cancelledTimeline }, 2, false, 'stream_fixture_cancelled')));
        response.end(frame(event('cancelled', { source: 'device' }, 3, true, 'stream_fixture_cancelled')));
        state.stopStreamOpen = false;
        return;
      }
      if (route === '/streams/stream_fixture_cancelled/cancel') {
        assert.ok(state.stopStreamOpen && !state.stopTerminalSent, 'Cancellation arrived after the stream had already ended.');
        state.cancelled = true;
        if (state.mode === 'controller') await delay(200);
        return json(response, 202, { ...contract.streamStatus, streamId: 'stream_fixture_cancelled', turnId: 'turn_fixture_stop', state: 'cancelled', lastSequence: 1, updatedAt: now() });
      }
      if (route === `/chats/${chat.id}`) {
        assert.ok(state.approved && state.firstCompleted && (state.mode === 'controller' || state.cancelled), 'History was refreshed before its run settled.');
        const history = { ...chat, revision: 'fixture_final', messages: [{ id: 'message_fixture_assistant_02', role: 'assistant', text: 'Hello from the fixture.', createdAt: now() }] };
        if (state.cancelled) history.messages.push({ id: 'message_fixture_cancelled', role: 'assistant',
          text: 'This reply is still active.', createdAt: now(), timeline: cancelledTimeline });
        protocol.parseAidenRemoteChatProjection(history);
        return json(response, 200, history);
      }
      throw new Error('Unexpected fixture route.');
    } catch (error) {
      failures.push(error.message);
      if (!response.headersSent) json(response, 500, { error: { code: 'fixture_invariant_failed' } });
      else response.destroy();
    }
  });
  server.on('connection', (socket) => { sockets.add(socket); socket.on('close', () => sockets.delete(socket)); });
  server.on('tlsClientError', () => {}); // Negative trust cases deliberately abort handshakes.
  await new Promise((resolve, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolve); });
  endpoint = `https://localhost:${server.address().port}${base}`;
  const pairing = { kind: 'aiden-pairing-v1', bootstrap: { ...contract.pairingBootstrap, endpoint, serverSpkiSha256: pin, secret, expiresAt: new Date(Date.now() + 240_000).toISOString() }, trust: { mode: 'private-ca', caCertificateDerBase64: ca.raw.toString('base64') } };
  if (!controllerOnly) {
  await runCase('wrong-pin', { ...pairing, bootstrap: { ...pairing.bootstrap, serverSpkiSha256: `sha256/${Buffer.alloc(32).toString('base64')}` } });
  await runCase('wrong-hostname', { ...pairing, bootstrap: { ...pairing.bootstrap, endpoint: endpoint.replace('localhost', '127.0.0.1') } });
  await runCase('redirect-pair', pairing);
  await runCase('redirect-auth', pairing);
  await runCase('happy', pairing);
  }
  await runCase('controller', pairing);
  console.log(controllerOnly
    ? 'Real HTTPS coordinator dispatch, incremental SSE, approval, native question, active cancellation, reordered acknowledgements, and history checks passed.'
    : 'Real HTTPS pairing, pin/hostname rejection, redirect rejection, incremental SSE, approval, cancellation, coordinator adoption, and history checks passed.');
} finally {
  for (const socket of sockets) socket.destroy();
  if (server) await new Promise((resolve) => server.close(resolve));
  await rm(tempDir, { recursive: true, force: true });
}

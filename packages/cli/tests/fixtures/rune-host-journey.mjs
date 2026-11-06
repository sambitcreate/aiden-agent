// Synthetic portable-host comparison. This does not launch Electron or the Rune UI.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdirSync, mkdtempSync, readFileSync, existsSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import * as api from '../../dist/parity-test-api.js';

async function until(check, label) {
  const end = Date.now() + 15_000;
  while (Date.now() < end) { const value = await check(); if (value) return value; await new Promise(r => setTimeout(r, 15)); }
  throw new Error(`Timed out: ${label}`);
}
const contentOf = chat => chat.messages.map(m => ({ role: m.role, content: m.content ?? m.text }));

// Auth fixture uses the production coordinator with a controlled provider backend.
// It does not prove real provider login or the parent-pipe auth command path.
async function authOracle() {
  let provider, commits = 0, releaseLogin;
  const frames = [], listeners = new Set();
  provider = { id: 'fixture-auth', name: 'Fixture', auth: { oauth: { login: async () => {
    await new Promise(resolve => { releaseLogin = resolve; });
    return { type: 'oauth', access: 'synthetic', refresh: 'synthetic', expires: Date.now() + 3600000 };
  } } } };
  const runtime = { getProvider: () => provider, listCredentials: async () => [], registerNativeProvider: next => { provider = next; },
    login: async (_id, _type, interaction) => { await provider.auth.oauth.login(interaction); commits++; }, refresh: async () => ({}), logout: async () => {} };
  const coordinator = api.createCliAuthCoordinator(runtime, async () => {});
  const owner = { id: 1, documentId: 'fixture-auth-owner', isDestroyed: () => false, send: (channel, payload) => frames.push({ channel, payload }),
    onInvalidated: listener => { listeners.add(listener); return () => listeners.delete(listener); } };
  try {
    for (const cancel of [false, true]) {
      releaseLogin = undefined;
      const request = { flowId: randomUUID(), providerId: 'fixture-auth', authType: 'oauth' };
      coordinator.start(owner, request); await until(() => releaseLogin, 'provider login');
      assert.equal(commits, cancel ? 1 : 0);
      if (cancel) for (const listener of [...listeners]) listener();
      releaseLogin();
      if (cancel) { await until(() => listeners.size === 0, 'invalidated auth settlement'); assert.equal(commits, 1, 'late login committed before cleanup'); assert.equal(frames.some(f => f.channel === 'providers:auth:done' && f.payload.flowId === request.flowId), false, 'invalidated owner received a late completion'); }
      else { const done = await until(() => frames.find(f => f.channel === 'providers:auth:done' && f.payload.flowId === request.flowId), 'auth completion'); assert.equal(done.payload.cancelled, false); }
    }
    await coordinator.shutdown(); assert.equal(commits, 1, 'late login committed after owner invalidation');
    return { committedCredentials: commits, cancelledLateCredential: true };
  } finally { releaseLogin?.(); await coordinator.shutdown(); }
}

export async function comparePortableHostJourney(t, launchHost, fetchJson) {
  const auth = await authOracle();
  const results = [];
  for (const mode of ['daemon', 'embedded-https']) {
    const root = mkdtempSync(join(tmpdir(), 'rune-outcomes-')), agent = join(root, 'agent'), config = join(root, 'config'), folder = join(root, 'project');
    for (const p of [agent, config, folder]) mkdirSync(p, { mode: 0o700 });
    const marker = join(folder, 'approved.txt'), requests = [];
    // One cleanup hook stops writers before removing their disposable storage.
    let cleanupDaemon, cleanupHost, cleanupFixture;
    t.after(async () => {
      if (cleanupHost?.child.exitCode === null && cleanupHost.child.signalCode === null) { const exited = once(cleanupHost.child, 'exit'); cleanupHost.child.kill('SIGKILL'); await exited; }
      if (cleanupDaemon) await cleanupDaemon.stop();
      cleanupFixture?.closeAllConnections();
      if (cleanupFixture?.listening) await new Promise(resolve => cleanupFixture.close(resolve));
      rmSync(root, { recursive: true, force: true });
    });
    const fixture = createServer(async (req, res) => {
      let body = ''; for await (const part of req) body += part;
      const input = JSON.parse(body); requests.push(input);
      const lastUser = input.messages.findLastIndex(m => m.role === 'user');
      const stopping = JSON.stringify(input.messages[lastUser]).includes('Stop fixture');
      const toolDone = input.messages.slice(lastUser + 1).some(m => m.role === 'tool');
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      const chunk = (delta, finish_reason = null) => res.write(`data: ${JSON.stringify({ id: 'fixture', object: 'chat.completion.chunk', choices: [{ index: 0, delta, finish_reason }] })}\n\n`);
      if (stopping) { chunk({ role: 'assistant', content: 'Partial fixture reply' }); return; }
      if (!toolDone) chunk({ role: 'assistant', tool_calls: [{ index: 0, id: 'write-fixture', type: 'function', function: { name: 'bash', arguments: JSON.stringify({ command: "printf 'approved once' >> approved.txt" }) } }] });
      else { chunk({ role: 'assistant', content: 'Accepted fixture ' }); chunk({ content: 'reply' }); }
      chunk({}, toolDone ? 'stop' : 'tool_calls'); res.end('data: [DONE]\n\n');
    });
    await new Promise(r => fixture.listen(0, '127.0.0.1', r));
    cleanupFixture = fixture;
    api.atomicJson(join(agent, 'models.json'), { providers: { 'rune-fixture': { api: 'openai-completions', baseUrl: `http://127.0.0.1:${fixture.address().port}/v1`, apiKey: 'fixture-only', models: [{ id: 'fixture-model', name: 'Fixture', reasoning: false, input: ['text'], contextWindow: 32000, maxTokens: 4096, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }] } } });
    let host, daemon, workspace, chatId, events = [], admitted, activeTurn, streamId;
    const json = async (path, body, credential, key) => {
      const response = await fetchJson(host.ready, path, credential ?? host.ready.credential, { ...(body === undefined ? {} : { body }), key });
      return { status: response.status, body: JSON.parse(response.data) };
    };
    async function boot() {
      if (mode === 'embedded-https') { host = await launchHost(t, agent, config); cleanupHost = host; assert.equal(host.ready.type, 'ready'); }
      else { daemon = api.createDaemonChats(agent); cleanupDaemon = daemon; }
    }
    async function shutdown() {
      if (mode === 'embedded-https') { const exited = once(host.child, 'exit'); host.child.stdin.end(); assert.equal((await exited)[0], 0); }
      else await daemon.stop();
    }
    await boot(); assert.equal(requests.length, 0, `${mode} startup contacted inference`);
    if (mode === 'daemon') { workspace = await api.workspaceCommand(agent, ['add', folder]); chatId = 'fixture-chat'; await daemon.chatStore.create({ id: chatId, title: 'Fixture', workspaceId: workspace.id }); }
    else {
      host.child.stdin.write(JSON.stringify({ id: 'add', method: 'workspace.add', params: { path: folder } }) + '\n');
      const reply = await host.next(); assert.equal(reply.id, 'add'); workspace = reply.result;
      const created = await json('/chats', { workspaceId: workspace.id, providerId: 'rune-fixture', modelId: 'fixture-model' }); assert.equal(created.status, 201); chatId = created.body.id;
    }
    assert.equal(workspace.permission, 'ask');
    async function start(text, key = randomUUID()) {
      if (mode === 'embedded-https') { const value = await json(`/chats/${chatId}/turns`, { text, providerId: 'rune-fixture', modelId: 'fixture-model' }, undefined, key); assert.equal(value.status, 202, JSON.stringify(value)); streamId = value.body.streamId; return value.body; }
      streamId = randomUUID(); events = [];
      const owner = { id: 1, documentId: 'fixture-owner', isDestroyed: () => false, onInvalidated: () => () => {}, send: (channel, value) => events.push({ channel, value }) };
      admitted = daemon.llmClient.beginChatTurn(chatId, streamId, owner.documentId); assert.ok(admitted);
      assert.equal(daemon.llmClient.beginChatTurn(chatId, 'competing-stream', 'other-owner'), null);
      await daemon.chatStore.appendMessage(chatId, { role: 'user', content: text }); admitted.settleAsyncWork();
      activeTurn = daemon.llmClient.start(streamId, { chatId, workspaceId: workspace.id, providerId: 'rune-fixture', model: 'fixture-model', messages: [{ role: 'user', content: text }] }, owner, { usageSource: 'chat' }).finally(() => admitted.release());
    }
    async function history() { return mode === 'daemon' ? daemon.chatStore.get(chatId) : (await json(`/chats/${chatId}`)).body; }
    async function settle(expectedState) {
      if (mode === 'daemon') { await activeTurn; await daemon.llmClient.waitForChatIdle(chatId); return; }
      const terminal = await until(async () => { const value = (await json(`/streams/${streamId}`)).body; return ['done', 'cancelled', 'error', 'interrupted'].includes(value.state) ? value : undefined; }, 'stream terminal state');
      assert.equal(terminal.state, expectedState);
    }
    const turnKey = randomUUID(), firstTurn = await start('Approve fixture', turnKey);
    if (mode === 'embedded-https') { const retried = await start('Approve fixture', turnKey); assert.deepEqual(retried, firstTurn, 'lost acknowledgement retry changed the admitted turn'); }
    const approval = await until(async () => mode === 'daemon' ? events.find(e => e.channel === 'chat:approval')?.value : (await json(`/streams/${streamId}/approval`)).body.approval, 'approval');
    assert.equal(existsSync(marker), false, `${mode} wrote before consent`);
    assert.equal(approval.toolName, 'bash');
    if (mode === 'daemon') {
      assert.equal(daemon.llmClient.approve(approval.approvalId, 'allow', 'foreign-owner'), false);
      assert.equal(daemon.llmClient.approve(approval.approvalId, 'allow', 'fixture-owner'), true);
      assert.equal(daemon.llmClient.approve(approval.approvalId, 'allow', 'fixture-owner'), false);
    } else {
      const key = randomUUID(), allowed = await json(`/approvals/${approval.approvalId}/respond`, { decision: 'allow' }, undefined, key);
      assert.equal(allowed.status, 200, JSON.stringify(allowed));
      const duplicate = await json(`/approvals/${approval.approvalId}/respond`, { decision: 'allow' }, undefined, key);
      assert.equal(duplicate.status, 200); assert.deepEqual(duplicate.body, allowed.body);
    }
    await settle('done');
    if (mode === 'daemon') { assert.equal(events.filter(e => e.channel === 'chat:delta').map(e => e.value.delta).join(''), 'Accepted fixture reply'); assert.equal(events.at(-1).channel, 'chat:done'); }
    else { const replay = await fetchJson(host.ready, `/streams/${streamId}/events?after=0`); assert.equal(replay.status, 200); const trace = replay.data.split('\n').filter(line => line.startsWith('data: ')).map(line => JSON.parse(line.slice(6))); assert.equal(trace.at(-1).type, 'done'); assert.equal(trace.filter(e => e.type === 'text_delta').map(e => e.payload.text).join(''), 'Accepted fixture reply'); const approvalIndex = trace.findIndex(e => e.type === 'approval_required'), textIndex = trace.findIndex(e => e.type === 'text_delta'); assert.ok(approvalIndex >= 0 && textIndex > approvalIndex, 'missing or out-of-order approval event'); assert.ok(trace.every((e, i) => e.sequence === i + 1)); }
    assert.equal(readFileSync(marker, 'utf8'), 'approved once');
    assert.equal(requests.length, 2); assert.equal(requests[0].model, 'fixture-model');
    assert.ok(JSON.stringify(requests[0].messages).includes('Approve fixture'));
    const completed = contentOf(await history()); assert.deepEqual(completed, [{ role: 'user', content: 'Approve fixture' }, { role: 'assistant', content: 'Accepted fixture reply' }]);
    await start('Stop fixture');
    if (mode === 'daemon') await until(() => events.some(e => e.channel === 'chat:delta' && e.value.delta.includes('Partial')), 'partial reply');
    else { const partial = await fetchJson(host.ready, `/streams/${streamId}/events?after=0`, host.ready.credential, { until: 'Partial fixture reply' }); assert.equal(partial.status, 200); assert.ok(partial.data.includes('Partial fixture reply')); }
    if (mode === 'daemon') { assert.equal(daemon.llmClient.cancel(streamId, 'foreign-owner'), false); assert.equal(daemon.llmClient.cancel(streamId, 'fixture-owner'), true); }
    else assert.equal((await json(`/streams/${streamId}/cancel`, {})).status, 202);
    await settle('cancelled');
    const stopped = contentOf(await history()); assert.deepEqual(stopped, [...completed, { role: 'user', content: 'Stop fixture' }, { role: 'assistant', content: 'Partial fixture reply' }]);
    if (mode === 'daemon') { assert.equal(events.filter(e => e.channel === 'chat:done').length, 0); assert.equal(events.find(e => e.channel === 'chat:error')?.value.cancelled, true); }
    assert.equal(requests.length, 3, `${mode} Stop issued extra inference`);
    const old = host?.ready.credential, count = requests.length;
    await shutdown(); await boot(); assert.deepEqual(contentOf(await history()), stopped); assert.equal(requests.length, count, 'restart replayed inference'); assert.equal(requests.length, 3, `${mode} restart changed the independent request budget`);
    if (mode === 'embedded-https') { const revoked = await json(`/chats/${chatId}`, undefined, old); assert.equal(revoked.status, 403); assert.equal(revoked.body.error.code, 'credential_revoked'); }
    results.push({ mode, messages: stopped, marker: readFileSync(marker, 'utf8'), inferenceRequests: count });
    await shutdown();
  }
  assert.deepEqual({ ...results[0], mode: undefined }, { ...results[1], mode: undefined });
  t.diagnostic(JSON.stringify({ schema: 'aiden.rune.round0-portable-comparison.v1', auth, results }));
  return results;
}

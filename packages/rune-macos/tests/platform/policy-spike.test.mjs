// Execute actual, immutable Aiden policy modules under plain Node. This proves
// reusable policy seams, not a browser engine, PTY integration or UI parity.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { stripTypeScriptTypes } from 'node:module';
import { fileURLToPath } from 'node:url';
import { mkdtemp, mkdir, rm, readFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { platformRefs } from '../../scripts/platform-refs.mjs';
const root = fileURLToPath(new URL('../../../../', import.meta.url));
async function frozen(ref, file) {
  const text = ref
    ? execFileSync('git', ['show', `${ref}:${file}`], { cwd: root, encoding: 'utf8' })
    : await readFile(path.join(root, file), 'utf8');
  const javascript = stripTypeScriptTypes(text, { mode: 'strip' });
  return import(`data:text/javascript;base64,${Buffer.from(`${javascript}\n//# sourceURL=${ref}/${file}\n`).toString('base64')}`);
}
const snapshots = process.env.AIDEN_RUNE_COMPARE_REFS === '1' ? platformRefs : { checkout: null };
for (const [label, ref] of Object.entries(snapshots)) {
  test(`${label}: browser check/request callbacks preserve origin, frame and owner boundaries`, async () => {
    const { configureBrowserPermissionHandlers } = await frozen(ref, 'main/services/browser/permission-policy.ts');
    let check, request, destroyed = false;
    const owner = {};
    configureBrowserPermissionHandlers({
      setPermissionCheckHandler: (fn) => { check = fn; },
      setPermissionRequestHandler: (fn) => { request = fn; },
    }, (contents) => { if (destroyed) throw new Error('guest closed'); return contents === owner ? 'https://example.com/page' : undefined; });
    const cases = [
      { permission: 'clipboard-sanitized-write', origin: 'https://example.com', page: 'https://example.com/other', frame: true, owner: true, allow: true },
      { permission: 'clipboard-read', origin: 'https://example.com', page: 'https://example.com/other', frame: true, owner: true, allow: false },
      { permission: 'media', origin: 'https://example.com', page: 'https://example.com/other', frame: true, owner: true, allow: false },
      { permission: 'clipboard-sanitized-write', origin: 'https://attacker.test', page: 'https://attacker.test', frame: true, owner: true, allow: false },
      { permission: 'clipboard-sanitized-write', origin: 'https://attacker.test', page: 'https://example.com/page', frame: true, owner: true, checkAllow: false, requestAllow: true },
      { permission: 'clipboard-sanitized-write', origin: 'https://example.com', page: 'https://example.com/other', frame: false, owner: true, allow: false },
      { permission: 'clipboard-sanitized-write', origin: 'https://example.com', page: 'https://example.com/other', frame: true, owner: false, allow: false },
      { permission: 'clipboard-sanitized-write', origin: 'https://example.com', page: 'file:///tmp/page', frame: true, owner: true, allow: false },
    ];
    for (const c of cases) {
      const guest = c.owner ? owner : {};
      const details = { isMainFrame: c.frame, requestingUrl: c.page };
      assert.equal(check(guest, c.permission, c.origin, details), c.checkAllow ?? c.allow);
      const replies = [];
      request(guest, c.permission, (allowed) => replies.push(allowed), details);
      assert.deepEqual(replies, [c.requestAllow ?? c.allow], 'request callback must decide exactly once');
    }
    destroyed = true;
    const replies = [];
    request(owner, 'clipboard-sanitized-write', (value) => replies.push(value), { isMainFrame: true, requestingUrl: 'https://example.com/page' });
    assert.deepEqual(replies, [false]);
    assert.equal(check(owner, 'clipboard-sanitized-write', 'https://example.com', { isMainFrame: true, requestingUrl: 'https://example.com/page' }), false);
  });
  test(`${label}: Bot sign-in names a public HTTPS origin without widening local access`, async () => {
    const { normalizeSignInOrigin } = await frozen(ref, 'main/services/browser/sign-in-origin.ts');
    assert.equal(normalizeSignInOrigin('github.com/login?next=project'), 'https://github.com');
    assert.equal(normalizeSignInOrigin('https://EXAMPLE.com:443/path'), 'https://example.com');
    for (const value of ['http://example.com', 'https://user:secret@example.com', 'localhost', '127.0.0.1', 'https://[::1]', 'https://example.com:8443', 'file:///tmp/test', 'data:text/html,hello'])
      assert.throws(() => normalizeSignInOrigin(value), undefined, value);
  });
  test(`${label}: Mac-only and architecture-specific capabilities stay explicit`, async () => {
    const { hostPlatformCapabilities } = await frozen(ref, 'main/services/host-platform-capabilities.ts');
    const mac = hostPlatformCapabilities('darwin', 'arm64');
    assert.deepEqual([mac.botComputers, mac.appleFoundationModels, mac.nativeShare, mac.computerUse, mac.backgroundJobs], [true, true, true, true, true]);
    assert.equal(hostPlatformCapabilities('darwin', 'x64').botComputers, false);
    const linux = hostPlatformCapabilities('linux', 'arm64');
    assert.deepEqual([linux.botComputers, linux.appleFoundationModels, linux.nativeShare, linux.computerUse, linux.backgroundJobs], [false, false, false, false, true]);
    assert.equal(hostPlatformCapabilities('win32', 'x64').backgroundJobs, false);
  });
  test(`${label}: terminal helper discovery works outside Electron ASAR without inventing a shell path`, async () => {
    const { resolveNodePtyDiskPackageDir, resolveNodePtySpawnHelperPaths } = await frozen(ref, 'main/services/terminal-spawn-helper.ts');
    const dir = await mkdtemp(path.join(os.tmpdir(), 'rune-platform-terminal-'));
    try {
      const pkg = path.join(dir, 'node-pty');
      await mkdir(path.join(pkg, 'prebuilds', 'darwin-arm64'), { recursive: true });
      const expected = [path.join(pkg, 'build/Release/spawn-helper'), path.join(pkg, 'prebuilds/darwin-arm64/spawn-helper')];
      assert.deepEqual(await resolveNodePtySpawnHelperPaths(pkg), expected);
      assert.equal(resolveNodePtyDiskPackageDir('/App/Contents/Resources/app.asar/node_modules/node-pty'), '/App/Contents/Resources/app.asar.unpacked/node_modules/node-pty');
      assert.deepEqual(await resolveNodePtySpawnHelperPaths(path.join(dir, 'missing')), [path.join(dir, 'missing/build/Release/spawn-helper')]);
    } finally { await rm(dir, { recursive: true, force: true }); }
  });
}

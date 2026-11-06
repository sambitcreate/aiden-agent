#!/usr/bin/env node
// Source discovery only. This catalog does not establish behavioral parity.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import ts from 'typescript';
const root = fileURLToPath(new URL('../../../', import.meta.url));
const git = (...args) => execFileSync('git', args, { cwd: root, maxBuffer: 128 * 1024 * 1024 });
const stableId = value => createHash('sha256').update(value).digest('hex').slice(0, 16);
const refs = { reference: 'bc663001f5efe88e94d26be8d2e7828ed92cfec4', seed: 'b8c3a0da1d5a71724908d766acbebfb2b156fc85', main: 'f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc' };
const scopes = ['main', 'packages/cli/src', 'renderer/preload-channels.ts'];
const excluded = p => /(?:\.test\.|\/test-support\/|\/fixtures\/)/.test(p);
const family = p => p.startsWith('packages/cli') ? 'cli' : p.startsWith('main/handlers') ? 'ipc' : p.includes('aiden-remote') || p.includes('peer-') ? 'remote' : /bot|telegram/.test(p) ? 'bots' : /provider|model|auth|credential|catalog|insight/.test(p) ? 'providers' : /chat|generation|transcript|session|run-|timeline|compaction|approval|question/.test(p) ? 'chat' : /workspace|worktree|git|file|attachment/.test(p) ? 'workspace' : /mcp|composio|skill|memory|connector/.test(p) ? 'connections' : /speech|voice|audio|image|tts|dictation|transcri/.test(p) ? 'media' : /computer|simulator|devices|browser|terminal/.test(p) ? 'platform' : /schedule/.test(p) ? 'schedules' : 'support';
function snapshot(ref) {
  const entries = git('ls-tree', '-rz', ref, '--', ...scopes).toString().split('\0').filter(Boolean).map(line => { const [meta, path] = line.split('\t'); return { blob: meta.split(' ')[2], path }; }).filter(x => /\.tsx?$/.test(x.path) && !excluded(x.path));
  const batch = execFileSync('git', ['cat-file', '--batch'], { cwd: root, input: entries.map(x => x.blob).join('\n') + '\n', maxBuffer: 128 * 1024 * 1024 });
  let offset = 0;
  return entries.map(entry => {
    const end = batch.indexOf(10, offset), header = batch.subarray(offset, end).toString().split(' '), size = Number(header[2]);
    const source = batch.subarray(end + 1, end + 1 + size).toString(); offset = end + 1 + size + 1;
    const ast = ts.createSourceFile(entry.path, source, ts.ScriptTarget.Latest, true);
    const discovered = [], exports = [], electron = [], occurrences = new Map();
    const record = (kind, value, node, dynamic = false) => {
      const key = entry.path + ':' + kind + ':' + value, ordinal = occurrences.get(key) ?? 0;
      occurrences.set(key, ordinal + 1);
      discovered.push({ id: `HOST-${kind}-${stableId(key + ':' + ordinal)}`, kind, value, line: ast.getLineAndCharacterOfPosition(node.getStart(ast)).line + 1, ...(dynamic ? { unresolved: true } : {}) });
    };
    const unwrap = n => { while (n && (ts.isAsExpression(n) || ts.isParenthesizedExpression(n) || ts.isSatisfiesExpression(n))) n = n.expression; return n; };
    const bindingNames = name => ts.isIdentifier(name) ? [name.text] : name.elements.flatMap(element => ts.isOmittedExpression(element) ? [] : bindingNames(element.name));
    function visit(n) {
      if (ts.isImportDeclaration(n) && ts.isStringLiteral(n.moduleSpecifier) && /electron|platform\.js/.test(n.moduleSpecifier.text)) electron.push(n.moduleSpecifier.text);
      if (n.modifiers?.some(m => m.kind === ts.SyntaxKind.ExportKeyword)) {
        if (ts.isVariableStatement(n)) for (const declaration of n.declarationList.declarations) exports.push(...bindingNames(declaration.name));
        else if (n.name) exports.push(n.name.getText(ast));
      }
      if (ts.isCallExpression(n)) {
        const name = n.expression.getText(ast), arg = n.arguments[0];
        if (/\.handle$|\.handleOnce$/.test(name) || (/\.on$/.test(name) && /ipc|Ipc/.test(name)) || (entry.path.startsWith('main/handlers/') && name === 'handle')) record('ipc', arg && ts.isStringLiteral(arg) ? arg.text : arg?.getText(ast) ?? '<missing>', n, !arg || !ts.isStringLiteral(arg));
        if (/registerTool$/.test(name)) record('tool-registration', arg?.getText(ast).slice(0, 160) ?? '<missing>', n, !arg || !ts.isObjectLiteralExpression(arg));
      }
      if (ts.isObjectLiteralExpression(n)) {
        const properties = new Map(n.properties.filter(p => p.name).map(p => [p.name.getText(ast).replaceAll('"', '').replaceAll("'", ''), p]));
        if (properties.has('name') && properties.has('execute')) { const p = properties.get('name'), value = p.initializer; record('tool', value && ts.isStringLiteral(value) ? value.text : value?.getText(ast) ?? '<computed>', p, !value || !ts.isStringLiteral(value)); }
      }
      if (ts.isVariableDeclaration(n) && n.name.getText(ast) === 'AIDEN_REMOTE_ROUTE_TEMPLATES') {
        const object = unwrap(n.initializer);
        if (object && ts.isObjectLiteralExpression(object)) for (const p of object.properties) { const a = unwrap(p.initializer); if (a && ts.isArrayLiteralExpression(a)) for (const s of a.elements) if (ts.isStringLiteral(s)) record('remote-route-template', s.text, s); }
      }
      ts.forEachChild(n, visit);
    }
    visit(ast);
    return { ...entry, source: `https://github.com/sambitcreate/aiden-agent/blob/${ref}/${entry.path}`, family: family(entry.path), exports, electron: [...new Set(electron)], discovered };
  });
}
const snapshots = Object.fromEntries(Object.entries(refs).map(([key, ref]) => [key, snapshot(ref)]));
const paths = [...new Set(Object.values(snapshots).flat().map(x => x.path))].sort();
const maps = Object.fromEntries(Object.entries(snapshots).map(([k, v]) => [k, new Map(v.map(x => [x.path, x]))]));
const classify = (a, b) => !a && !b ? 'absent' : !a ? 'added' : !b ? 'removed' : a.blob === b.blob ? 'unchanged' : 'changed';
const modules = paths.map(path => { const a = maps.reference.get(path), s = maps.seed.get(path), m = maps.main.get(path); return { id: `HOST-module-${stableId(path)}`, path, family: family(path), referenceToMain: classify(a, m), seedToMain: classify(s, m), referenceToSeed: classify(a, s), status: 'uninventoried', reference: a, seed: s, main: m }; });
const counts = rows => rows.reduce((r, x) => { r[x] = (r[x] ?? 0) + 1; return r; }, {});
const result = { schema: 'aiden.rune.host-discovery.v1', warning: 'Static source discovery, not behavioral coverage. Every module remains uninventoried until outcome records and execution evidence exist. Dynamic registrations require runtime enumeration.', refs, counts: Object.fromEntries(Object.entries(snapshots).map(([k, v]) => [k, { modules: v.length, kinds: counts(v.flatMap(x => x.discovered.map(d => d.kind))), unresolved: v.flatMap(x => x.discovered).filter(x => x.unresolved).length }])), drift: { referenceToMain: counts(modules.map(x => x.referenceToMain)), seedToMain: counts(modules.map(x => x.seedToMain)) }, modules };
const { modules: rows, ...metadata } = result;
const output = JSON.stringify(metadata).slice(0, -1) + ',"modules":[\n' + rows.map(row => JSON.stringify(row)).join(',\n') + '\n]}\n';
if (process.argv[2]) writeFileSync(process.argv[2], output); else process.stdout.write(output);
process.stderr.write(JSON.stringify({ counts: result.counts, drift: result.drift, sha256: createHash('sha256').update(output).digest('hex') }) + '\n');

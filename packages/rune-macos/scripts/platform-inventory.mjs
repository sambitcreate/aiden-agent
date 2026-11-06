#!/usr/bin/env node
// Static discovery only: this output cannot establish behavior or parity.
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { writeFileSync } from 'node:fs';
import path from 'node:path';
import { platformRefs } from './platform-refs.mjs';
const require = createRequire(new URL('../../cli/package.json', import.meta.url));
const ts = require('typescript');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const git = (...args) => execFileSync('git', args, { cwd: root, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });
const electron = (name) => name === 'electron' || name.startsWith('electron/');
const modules = new Map();
const counts = {};
const unresolvedLoads = {};
for (const [label, ref] of Object.entries(platformRefs)) {
  if (git('rev-parse', `${ref}^{commit}`).trim() !== ref) throw new Error('Unresolved immutable ref');
  const rows = git('ls-tree', '-r', ref, '--', 'main', 'renderer', 'packages/cli/src', 'scripts').trim().split('\n');
  const summary = { scannedModules: 0, electronModules: 0, valueImportSites: 0, typeOnlyImportSites: 0, namespaceOnlyModules: 0 };
  const unresolved = [];
  for (const row of rows) {
    const [, blob, file] = row.match(/^\d+ blob ([a-f0-9]+)\t(.+)$/) ?? [];
    if (!file || !/\.(?:[cm]?js|tsx?)$/.test(file) || /(?:^|\/)(?:tests?|fixtures|__tests__)(?:\/)|\.(?:test|spec)\./.test(file)) continue;
    summary.scannedModules++;
    const text = git('cat-file', 'blob', blob);
    const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true);
    const sites = [], namespaces = [];
    const location = (node) => source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;
    function visit(node) {
      if (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) {
        const specifier = node.moduleSpecifier;
        if (specifier && ts.isStringLiteral(specifier) && electron(specifier.text)) {
          const clause = node.importClause;
          const bindings = clause?.namedBindings;
          let typeOnly = !!(node.isTypeOnly || clause?.isTypeOnly);
          if (bindings && ts.isNamedImports(bindings) && !clause?.name)
            typeOnly ||= bindings.elements.length > 0 && bindings.elements.every((b) => b.isTypeOnly);
          sites.push({ line: location(node), kind: ts.isImportDeclaration(node) ? 'import' : 're-export', specifier: specifier.text, typeOnly });
        }
      }
      if (ts.isCallExpression(node) && (node.expression.kind === ts.SyntaxKind.ImportKeyword || (ts.isIdentifier(node.expression) && node.expression.text === 'require'))) {
        const argument = node.arguments[0];
        if (argument && ts.isStringLiteralLike(argument)) {
          if (electron(argument.text)) sites.push({ line: location(node), kind: node.expression.kind === ts.SyntaxKind.ImportKeyword ? 'dynamic-import' : 'require', specifier: argument.text, typeOnly: false });
        } else unresolved.push({ path: file, line: location(node), expression: node.expression.kind === ts.SyntaxKind.ImportKeyword ? 'import' : 'require' });
      }
      if ((ts.isQualifiedName(node) && node.left.getText(source) === 'Electron') || (ts.isPropertyAccessExpression(node) && node.expression.getText(source) === 'Electron')) namespaces.push(location(node));
      ts.forEachChild(node, visit);
    }
    visit(source);
    if (!sites.length && !namespaces.length) continue;
    if (sites.length) summary.electronModules++;
    else summary.namespaceOnlyModules++;
    summary.typeOnlyImportSites += sites.filter((s) => s.typeOnly).length;
    summary.valueImportSites += sites.filter((s) => !s.typeOnly).length;
    const record = modules.get(file) ?? { path: file, status: 'requires-semantic-inventory' };
    record[label] = { blob, source: `https://github.com/sambitcreate/aiden-agent/blob/${ref}/${file}`, sites, electronNamespaceLines: [...new Set(namespaces)] };
    modules.set(file, record);
  }
  counts[label] = summary;
  unresolvedLoads[label] = unresolved;
}
const entries = [...modules.values()].sort((a, b) => a.path.localeCompare(b.path, 'en'));
for (const entry of entries) entry.referenceToMain = !entry.reference ? 'added' : !entry.main ? 'removed' : entry.reference.blob === entry.main.blob ? 'unchanged' : 'changed';
const result = { schema: 'aiden.rune.platform-discovery.v1', refs: platformRefs,
  warning: 'AST import/namespace discovery, not executable dependency closure or behavioral parity. Value imports may be elided by compilation. Dynamic aliases, eval, native code and computed loads require separate inspection.', counts, unresolvedLoads, modules: entries };
const output = path.resolve(root, process.argv[2] ?? 'docs/plans/rune-port/platform-discovery.json');
writeFileSync(output, `${JSON.stringify(result, null, 2)}\n`);
console.log(JSON.stringify({ output, modules: entries.length, counts }, null, 2));

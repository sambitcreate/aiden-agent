// Checks the AGENTS.md and docs/design-guide.md rules a script can check.
// Prints `file:line rule message` per violation and exits 1 on any.
//
// A line that needs an exception takes `// check-aiden-rules: allow <rule> <why>`
// (or `/* ... */` in CSS) on the line itself or the line above. Whole files or
// per-file upper-bound budgets go in scripts/aiden-rules-allowlist.json as
// `{ "rule", "file", "reason", "max"? }`. Without `max` an entry covers every
// hit of that rule in the file and fails if unused; with `max` the file may
// have at most that many hits (`actual <= max` passes, printing a non-blocking
// tightening notice when `actual < max`, while `actual > max` fails). There is
// deliberately no `--update`.
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import ts from "typescript";

const ALLOWLIST_PATH = "scripts/aiden-rules-allowlist.json";
const SKIPPED_DIRS = /(^|\/)(node_modules|dist|out|build|\.git|\.memory|DerivedData|\.gradle)\//u;
const SKIPPED_PREFIXES = ["packages/cli/dist/", "docs/", "gui/", "website/"];
const CODE_FILE = /\.(?:[cm]?[jt]s|tsx|jsx)$/u;
const TEST_FILE = /(?:\.test\.[cm]?[jt]sx?$|(^|\/)tests?\/)/u;
const RENDERER_SOURCE = /^renderer\/.*\.(?:ts|tsx)$/u;

const isTest = (file) => TEST_FILE.test(file);
const isRendererSource = (file) => RENDERER_SOURCE.test(file) && !isTest(file);

function lineOf(sourceFile, node) {
  return sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile)).line + 1;
}

function parse(file, text) {
  const kind =
    file.endsWith(".tsx") || file.endsWith(".jsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS;
  return ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, kind);
}

function walk(node, visit) {
  visit(node);
  ts.forEachChild(node, (child) => walk(child, visit));
}

function stringTexts(node, out = []) {
  walk(node, (child) => {
    if (
      ts.isStringLiteral(child) ||
      ts.isNoSubstitutionTemplateLiteral(child) ||
      ts.isTemplateHead(child) ||
      ts.isTemplateMiddle(child) ||
      ts.isTemplateTail(child)
    ) {
      out.push(child.text);
    }
  });
  return out;
}

function isModuleSpecifier(node) {
  const parent = node.parent;
  if (!parent) return false;
  if (
    (ts.isImportDeclaration(parent) || ts.isExportDeclaration(parent)) &&
    parent.moduleSpecifier === node
  )
    return true;
  if (ts.isExternalModuleReference(parent)) return true;
  return ts.isCallExpression(parent) && parent.expression.kind === ts.SyntaxKind.ImportKeyword;
}

function calleeName(call) {
  const callee = call.expression;
  if (ts.isIdentifier(callee)) return callee.text;
  if (ts.isPropertyAccessExpression(callee)) return callee.name.text;
  return "";
}

// no-brain-icon — AGENTS.md: "Never introduce brain icons or brain illustrations anywhere in the app."
const BRAIN_NAME = /^(?:Lucide)?Brain(?:[A-Z0-9]\w*)?$|Brain(?:Icon|Illustration|Art|Glyph)$/u;
const BRAIN_ICON_STRING = /^(?:lucide[-:])?brain(?:-[a-z0-9]+)*$/u;
function noBrainIcon(file, text) {
  const hits = [];
  if (
    /^(?:renderer|public)\//u.test(file) &&
    /brain/iu.test(path.posix.basename(file)) &&
    !isTest(file)
  ) {
    hits.push({
      line: 1,
      message: "file is named for a brain; brain illustrations are not used in Aiden",
    });
  }
  if (!isRendererSource(file) || !/brain/iu.test(text)) return hits;
  const sourceFile = parse(file, text);
  walk(sourceFile, (node) => {
    if (
      ts.isImportSpecifier(node) &&
      (BRAIN_NAME.test(node.name.text) || BRAIN_NAME.test(node.propertyName?.text ?? ""))
    ) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `imports ${node.propertyName?.text ?? node.name.text}; use a non-brain icon`,
      });
    } else if (
      (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) &&
      BRAIN_NAME.test(node.tagName.getText(sourceFile))
    ) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `renders <${node.tagName.getText(sourceFile)}>; use a non-brain icon`,
      });
    } else if (
      (ts.isFunctionDeclaration(node) || ts.isVariableDeclaration(node)) &&
      node.name &&
      ts.isIdentifier(node.name) &&
      BRAIN_NAME.test(node.name.text)
    ) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `declares ${node.name.text}; brain illustrations are not used in Aiden`,
      });
    } else if (
      ts.isStringLiteral(node) &&
      !isModuleSpecifier(node) &&
      BRAIN_ICON_STRING.test(node.text)
    ) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `names the "${node.text}" icon; use a non-brain icon`,
      });
    }
  });
  return hits;
}

// text-input-focus-ring — AGENTS.md: "Text-entry controls must not add an accent border, outline, or ring when focused."
const TEXT_ENTRY_TAGS = new Set(["input", "textarea", "Input", "Textarea"]);
const NON_TEXT_INPUT_TYPES = new Set([
  "checkbox",
  "radio",
  "range",
  "color",
  "file",
  "submit",
  "button",
  "reset",
  "image",
  "hidden",
]);
const FOCUS_VARIANT = /^(?:focus|focus-visible|focus-within)$/u;
// A focus shadow that names the accent is a ring by another name.
const FOCUS_UTILITY = /^-?(?:ring|outline|border)(?:-|$)|^shadow-.*accent/u;
const FOCUS_UTILITY_OK = new Set([
  "ring-0",
  "ring-transparent",
  "outline-none",
  "outline-hidden",
  "outline-0",
  "border-0",
  "border-none",
  "border-transparent",
]);

function splitVariants(token) {
  const parts = [];
  let depth = 0;
  let current = "";
  for (const char of token) {
    if (char === "[" || char === "(") depth += 1;
    if (char === "]" || char === ")") depth -= 1;
    if (char === ":" && depth === 0) {
      parts.push(current);
      current = "";
    } else {
      current += char;
    }
  }
  parts.push(current);
  return parts;
}

export function focusRingClass(className) {
  return className.split(/\s+/u).find((token) => {
    if (!token) return false;
    const parts = splitVariants(token);
    const utility = parts.pop().replace(/^!|!$/gu, "");
    return (
      parts.some((variant) => FOCUS_VARIANT.test(variant)) &&
      FOCUS_UTILITY.test(utility) &&
      !FOCUS_UTILITY_OK.has(utility)
    );
  });
}

function textInputFocusRing(file, text) {
  if (!isRendererSource(file) || !file.endsWith(".tsx") || !/focus/u.test(text)) return [];
  const sourceFile = parse(file, text);
  const hits = [];
  walk(sourceFile, (node) => {
    if (!ts.isJsxOpeningElement(node) && !ts.isJsxSelfClosingElement(node)) return;
    const tag = node.tagName.getText(sourceFile);
    if (!TEXT_ENTRY_TAGS.has(tag)) return;
    let className;
    let classLine;
    let type;
    for (const attribute of node.attributes.properties) {
      if (!ts.isJsxAttribute(attribute) || !attribute.initializer) continue;
      const name = attribute.name.getText(sourceFile);
      if (name === "className") {
        className = attribute.initializer;
        classLine = lineOf(sourceFile, attribute);
      }
      if (name === "type" && ts.isStringLiteral(attribute.initializer))
        type = attribute.initializer.text;
    }
    if (!className || NON_TEXT_INPUT_TYPES.has(type)) return;
    const bad = focusRingClass(stringTexts(className).join(" "));
    if (bad) {
      // An allowance may sit on or above the element's line or its className line.
      hits.push({
        line: lineOf(sourceFile, node),
        allowLines: [classLine],
        message: `<${tag}> adds "${bad}" on focus; text entry shows focus with fill and caret only`,
      });
    }
  });
  return hits;
}

// no-dialog-dom-sniff — open overlays come from the shared layer stack, not DOM queries
// for `[data-slot="dialog-content"]` or an open menu/popover (see .memory/ui-and-design-gotchas.md).
const DIALOG_SLOT = /\[data-slot=["']?dialog-content["']?\]/u;
const OPEN_STATE = /\[data-state=["']?open["']?\]/u;
const OVERLAY_MARKER =
  /\[(?:role=["']?(?:menu|dialog|alertdialog|listbox)["']?|data-slot=["']?[\w-]*(?:content|overlay)["']?|data-radix-popper-content-wrapper)\]/u;
export function isOverlaySniff(selector) {
  return DIALOG_SLOT.test(selector) || (OPEN_STATE.test(selector) && OVERLAY_MARKER.test(selector));
}

function noDialogDomSniff(file, text) {
  if (!isRendererSource(file) || !/data-(?:slot|state)=/u.test(text)) return [];
  const sourceFile = parse(file, text);
  const hits = [];
  walk(sourceFile, (node) => {
    if (
      (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) &&
      !ts.isJsxAttribute(node.parent) &&
      isOverlaySniff(node.text)
    ) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `sniffs the DOM for an open overlay (${node.text}); ask the layer stack instead`,
      });
    }
  });
  return hits;
}

// network-allowlist — AGENTS.md "Release model metadata" and "Product analytics": these hosts are
// contacted only by their fixed, manual or consented owners. The retired OpenRouter benchmark and
// Artificial Analysis endpoints have no owner left, so naming them anywhere fails.
const NETWORK_HOSTS = [
  /\/\/models\.dev\b/u,
  // PostHog ingestion hosts (us.i, eu.i, app); the user-added PostHog MCP connector is not analytics.
  /\/\/(?:[\w-]+\.)*(?:i|app)\.posthog\.com\b/u,
  /\/\/api\.fal\.ai\b/u,
  /\/\/api\.replicate\.com\b/u,
  /openrouter\.ai\/api\/v1\/(?:models|benchmarks)\b/u,
  /\/\/(?:[\w-]+\.)*artificialanalysis\.ai\b/u,
];
const OPENROUTER_BASE = /\/\/openrouter\.ai\/api\/v1\b/u;
function networkAllowlist(file, text) {
  if (!CODE_FILE.test(file) || isTest(file)) return [];
  const hits = [];
  text.split("\n").forEach((line, index) => {
    const match = NETWORK_HOSTS.map((pattern) => line.match(pattern)).find(Boolean);
    if (match)
      hits.push({
        line: index + 1,
        message: `names the governed endpoint "${match[0]}"; only its owning module may`,
      });
  });
  // The OpenRouter base URL is fine for inference, but not in a file that also builds a catalog path.
  if (hits.length === 0 && /(?:["'`]|\})\/(?:models|benchmarks)\b/u.test(text)) {
    text.split("\n").forEach((line, index) => {
      if (OPENROUTER_BASE.test(line))
        hits.push({
          line: index + 1,
          message:
            "joins the OpenRouter API base with a /models or /benchmarks path; only the catalog owners may",
        });
    });
  }
  return hits;
}

// no-source-grep-test — AGENTS.md Tests: "Do not add or extend tests that readFileSync production
// .ts / .tsx / .css ... and assert.match / assert.doesNotMatch / substring counts against that source".
const PRODUCTION_SOURCE_PATH = /\.(?:tsx?|[cm]ts|css)$/u;
const NOT_PRODUCTION_PATH = /\.(?:test|spec)\.|\.d\.ts$|fixture/u;
const isSourcePath = (value) =>
  PRODUCTION_SOURCE_PATH.test(value) && !NOT_PRODUCTION_PATH.test(value);

// Does `node` (a read call's path argument) name a production source file? Follows identifiers to
// their variable, for-of or parameter origins a few levels, so `read(file)` helpers are seen through.
function namesSourcePath(node, index, depth, seen = new Set()) {
  if (depth > 4 || seen.has(node)) return false;
  seen.add(node);
  if (stringTexts(node).some(isSourcePath)) return true;
  const names = new Set();
  walk(node, (child) => {
    if (
      ts.isIdentifier(child) &&
      !(ts.isPropertyAccessExpression(child.parent) && child.parent.name === child)
    )
      names.add(child.text);
  });
  for (const name of names) {
    for (const origin of index.get(name) ?? []) {
      if (namesSourcePath(origin, index, depth + 1, seen)) return true;
    }
  }
  return false;
}

// Maps each name to the expressions its value can come from in this file.
function originIndex(sourceFile) {
  const index = new Map();
  const add = (name, node) => {
    if (!index.has(name)) index.set(name, []);
    index.get(name).push(node);
  };
  const callsByName = new Map();
  walk(sourceFile, (node) => {
    if (ts.isCallExpression(node)) {
      const name = calleeName(node);
      if (!callsByName.has(name)) callsByName.set(name, []);
      callsByName.get(name).push(node);
    }
  });
  walk(sourceFile, (node) => {
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name)) {
      if (node.initializer) add(node.name.text, node.initializer);
      const loop = node.parent?.parent;
      if (loop && (ts.isForOfStatement(loop) || ts.isForInStatement(loop)))
        add(node.name.text, loop.expression);
    } else if (ts.isParameter(node) && ts.isIdentifier(node.name)) {
      const fn = node.parent;
      const position = fn.parameters.indexOf(node);
      let fnName = fn.name && ts.isIdentifier(fn.name) ? fn.name.text : "";
      if (!fnName && ts.isVariableDeclaration(fn.parent) && ts.isIdentifier(fn.parent.name))
        fnName = fn.parent.name.text;
      if (!fnName && ts.isCallExpression(fn.parent)) {
        // `paths.map((file) => read(file))`: the parameter comes from the array being mapped.
        if (ts.isPropertyAccessExpression(fn.parent.expression))
          add(node.name.text, fn.parent.expression.expression);
        return;
      }
      for (const call of callsByName.get(fnName) ?? []) {
        if (call.arguments[position]) add(node.name.text, call.arguments[position]);
      }
    }
  });
  return index;
}

function noSourceGrepTest(file, text) {
  if (!isTest(file) || !CODE_FILE.test(file) || !/readFile/u.test(text)) return [];
  const sourceFile = parse(file, text);
  const reads = [];
  let asserts = false;
  walk(sourceFile, (node) => {
    if (!ts.isCallExpression(node)) return;
    const name = calleeName(node);
    if ((name === "readFileSync" || name === "readFile") && node.arguments[0]) reads.push(node);
    if (name === "match" || name === "doesNotMatch" || name === "includes") asserts = true;
    if (
      name === "test" &&
      ts.isPropertyAccessExpression(node.expression) &&
      ts.isRegularExpressionLiteral(node.expression.expression)
    )
      asserts = true;
  });
  if (!asserts || reads.length === 0) return [];
  const index = originIndex(sourceFile);
  const read = reads.find((call) => namesSourcePath(call.arguments[0], index, 0));
  if (!read) return [];
  return [
    {
      line: lineOf(sourceFile, read),
      message: "reads production source and greps it; test the behavior instead",
    },
  ];
}

// literal-motion — GUI.md: "Do not introduce colors, text steps, spacing steps, radii, shadows, or motion
// values to finish a screen." Curves live in the `--motion-*` / `--ease-*` token definitions.
const TOKEN_DEFINITION = /--(?:motion|ease)-[\w-]*["']?\s*:[^;]*$/u;

// CSS lines with /* */ comment content blanked (across lines), skipping quoted strings, so
// `url("x/*")` does not open a comment. Line numbers are kept.
function cssCodeLines(text) {
  let inComment = false;
  return text.split("\n").map((line) => {
    let code = "";
    let quote = "";
    for (let at = 0; at < line.length; at += 1) {
      const char = line[at];
      if (inComment) {
        if (line.startsWith("*/", at)) {
          inComment = false;
          at += 1;
        }
      } else if (quote) {
        code += char;
        if (char === "\\") code += line[++at] ?? "";
        else if (char === quote) quote = "";
      } else if (char === '"' || char === "'") {
        quote = char;
        code += char;
      } else if (line.startsWith("/*", at)) {
        inComment = true;
        at += 1;
      } else {
        code += char;
      }
    }
    return code;
  });
}

const MOTION_MESSAGE =
  "uses a literal cubic-bezier(); use a motion token (var(--motion-easing), ease-standard, ease-emphasized)";
const TOKEN_KEY = /^--(?:motion|ease)-/u;

function literalMotion(file, text) {
  if (
    !/^renderer\/.*\.(?:css|ts|tsx)$/u.test(file) ||
    isTest(file) ||
    !text.includes("cubic-bezier(")
  )
    return [];
  const hits = [];
  if (file.endsWith(".css")) {
    cssCodeLines(text).forEach((line, index) => {
      for (
        let at = line.indexOf("cubic-bezier(");
        at !== -1;
        at = line.indexOf("cubic-bezier(", at + 1)
      ) {
        if (!TOKEN_DEFINITION.test(line.slice(0, at)))
          hits.push({ line: index + 1, message: MOTION_MESSAGE });
      }
    });
    return hits;
  }
  // Code: only string and template text counts, so comments and regexes are never scanned.
  const sourceFile = parse(file, text);
  walk(sourceFile, (node) => {
    const isText =
      ts.isStringLiteral(node) ||
      ts.isNoSubstitutionTemplateLiteral(node) ||
      ts.isTemplateHead(node) ||
      ts.isTemplateMiddle(node) ||
      ts.isTemplateTail(node);
    if (!isText) return;
    const parent = node.parent;
    if (
      parent &&
      ts.isPropertyAssignment(parent) &&
      parent.initializer === node &&
      TOKEN_KEY.test(parent.name.getText(sourceFile).replace(/^["']|["']$/gu, ""))
    )
      return;
    const raw = node.getText(sourceFile);
    const start = node.getStart(sourceFile);
    for (
      let at = raw.indexOf("cubic-bezier(");
      at !== -1;
      at = raw.indexOf("cubic-bezier(", at + 1)
    ) {
      const lineStart = raw.lastIndexOf("\n", at) + 1;
      if (TOKEN_DEFINITION.test(raw.slice(lineStart, at))) continue;
      hits.push({
        line: sourceFile.getLineAndCharacterOfPosition(start + at).line + 1,
        message: MOTION_MESSAGE,
      });
    }
  });
  hits.sort((a, b) => a.line - b.line);
  return hits;
}

// default-session-owner — design mode v2 Phase 3a (D6, D8): only default-session-web-request.ts
// and default-session-permissions.ts touch the default session's webRequest, its permission
// setters and its will-download / select-*-device events. It sees the default session as
// `<x>.defaultSession`, `fromPartition("")`, `<x>.webContents.session` and a const bound to one
// of those in the same file. A session reached dynamically escapes an AST rule; that is what the
// dispatchers' runtime setter guard (non-packaged builds) is for.
const DEFAULT_SESSION_OWNER = /^main\/services\/default-session-[\w-]+\.ts$/u;
const PERMISSION_SETTERS = new Set([
  "setPermissionCheckHandler",
  "setPermissionRequestHandler",
  "setDisplayMediaRequestHandler",
  "setDevicePermissionHandler",
]);
const WEB_REQUEST_METHODS = new Set([
  "onBeforeRequest",
  "onBeforeSendHeaders",
  "onSendHeaders",
  "onHeadersReceived",
  "onResponseStarted",
  "onBeforeRedirect",
  "onCompleted",
  "onErrorOccurred",
]);
const SESSION_EVENTS = new Set([
  "will-download",
  "select-hid-device",
  "select-serial-port",
  "select-usb-device",
]);
const LISTEN_METHODS = new Set([
  "on",
  "once",
  "addListener",
  "prependListener",
  "prependOnceListener",
]);
function defaultSessionOwner(file, text) {
  if (
    !/^main\/.*\.(?:[cm]?ts|tsx)$/u.test(file) ||
    isTest(file) ||
    DEFAULT_SESSION_OWNER.test(file)
  )
    return [];
  if (!/defaultSession|fromPartition|\.session\b/u.test(text)) return [];
  const sourceFile = parse(file, text);
  const aliases = new Set();
  const isDefault = (node) => {
    while (
      ts.isParenthesizedExpression(node) ||
      ts.isNonNullExpression(node) ||
      ts.isAsExpression(node)
    )
      node = node.expression;
    if (ts.isIdentifier(node)) return aliases.has(node.text);
    if (ts.isPropertyAccessExpression(node)) {
      if (node.name.text === "defaultSession") return true;
      if (node.name.text === "session") {
        const owner = node.expression;
        return (
          (ts.isPropertyAccessExpression(owner) && owner.name.text === "webContents") ||
          (ts.isIdentifier(owner) && owner.text === "webContents")
        );
      }
      return false;
    }
    if (ts.isCallExpression(node) && calleeName(node) === "fromPartition") {
      const [arg] = node.arguments;
      return Boolean(
        arg &&
        (ts.isStringLiteral(arg) || ts.isNoSubstitutionTemplateLiteral(arg)) &&
        arg.text === "",
      );
    }
    return false;
  };
  walk(sourceFile, (node) => {
    if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      node.initializer &&
      isDefault(node.initializer)
    )
      aliases.add(node.name.text);
  });
  const hits = [];
  walk(sourceFile, (node) => {
    if (!ts.isCallExpression(node) || !ts.isPropertyAccessExpression(node.expression)) return;
    const method = node.expression.name.text;
    const receiver = node.expression.expression;
    let hit = false;
    if (PERMISSION_SETTERS.has(method)) hit = isDefault(receiver);
    else if (WEB_REQUEST_METHODS.has(method))
      hit =
        ts.isPropertyAccessExpression(receiver) &&
        receiver.name.text === "webRequest" &&
        isDefault(receiver.expression);
    else if (LISTEN_METHODS.has(method)) {
      const [event] = node.arguments;
      hit = Boolean(
        event && ts.isStringLiteral(event) && SESSION_EVENTS.has(event.text) && isDefault(receiver),
      );
    }
    if (hit)
      hits.push({
        line: lineOf(sourceFile, node),
        message: `${method} on the default session; register through default-session-web-request.ts or default-session-permissions.ts`,
      });
  });
  return hits;
}

// no-local-structural-guard — import structural record/key guards from main/shared/guards.ts
// (or main/shared/plain-record.ts for Node-only proxy checks) instead of defining local copies.
const STRUCTURAL_GUARD_OWNERS = new Set(["main/shared/guards.ts", "main/shared/plain-record.ts"]);
const STRUCTURAL_GUARD_NAMES = new Set([
  "isRecord",
  "ownRecord",
  "plainRecord",
  "isPlainRecord",
  "isPlainObject",
  "plainObject",
  "exactKeys",
  "hasExactKeys",
  "hasOnlyKeys",
  "hasExactObjectKeys",
  "isUnproxiedPlainObject",
  "snapshotPlainRecord",
  "snapshotPlainDataRecord",
  "snapshotExactPlainRecord",
]);
const STRUCTURAL_GUARD_PREFILTER =
  /\b(?:isRecord|ownRecord|plainRecord|isPlainRecord|isPlainObject|plainObject|exactKeys|hasExactKeys|hasOnlyKeys|hasExactObjectKeys|isUnproxiedPlainObject|snapshotPlainRecord|snapshotPlainDataRecord|snapshotExactPlainRecord)\b/u;

function noLocalStructuralGuard(file, text) {
  if (
    !/^(?:main|renderer)\/.*\.tsx?$/u.test(file) ||
    file.endsWith(".d.ts") ||
    isTest(file) ||
    STRUCTURAL_GUARD_OWNERS.has(file) ||
    file.startsWith("main/services/web-search-") ||
    !STRUCTURAL_GUARD_PREFILTER.test(text)
  ) {
    return [];
  }
  const sourceFile = parse(file, text);
  const hits = [];
  walk(sourceFile, (node) => {
    if (ts.isFunctionDeclaration(node) && node.name && STRUCTURAL_GUARD_NAMES.has(node.name.text)) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `declares local structural guard "${node.name.text}"; import from main/shared/guards.ts or main/shared/plain-record.ts`,
      });
    } else if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      STRUCTURAL_GUARD_NAMES.has(node.name.text) &&
      node.initializer &&
      (ts.isArrowFunction(node.initializer) || ts.isFunctionExpression(node.initializer))
    ) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `declares local structural guard "${node.name.text}"; import from main/shared/guards.ts or main/shared/plain-record.ts`,
      });
    }
  });
  return hits;
}

// no-local-bounded-body — read buffered HTTP response bodies through main/shared/bounded-body.ts
// (`readBoundedBody`, `readBoundedText`, `cancelResponseBody`) instead of writing local `.getReader()`
// loops in `main/`. Streaming/pass-through and disk-download readers go on the allowlist with a
// ratcheting `max` budget.
const BOUNDED_BODY_OWNER = "main/shared/bounded-body.ts";

function noLocalBoundedBody(file, text) {
  if (
    !/^main\/.*\.(?:[cm]?ts|tsx)$/u.test(file) ||
    file.endsWith(".d.ts") ||
    isTest(file) ||
    file === BOUNDED_BODY_OWNER ||
    !text.includes("getReader")
  ) {
    return [];
  }
  const sourceFile = parse(file, text);
  const hits = [];
  walk(sourceFile, (node) => {
    if (!ts.isCallExpression(node)) return;
    const callee = node.expression;
    const isDirectGetReader =
      (ts.isPropertyAccessExpression(callee) && callee.name.text === "getReader") ||
      (ts.isElementAccessExpression(callee) &&
        ts.isStringLiteral(callee.argumentExpression) &&
        callee.argumentExpression.text === "getReader");
    if (isDirectGetReader) {
      hits.push({
        line: lineOf(sourceFile, node),
        message:
          'calls ".getReader()" directly; use readBoundedBody or readBoundedText from main/shared/bounded-body.ts (or allowlist streaming/disk readers with a reason)',
      });
    }
  });
  return hits;
}

// loopback-listen-registered — design mode v2 Phase 3a (D5, S72): live app frames may reach any
// loopback port except Aiden's own, so every `.listen(` in main/ sits in a module that registers
// its port with main/services/loopback-ports.ts (`aidenLoopbackPorts.add`, `registerListeningPort`
// or `registerLoopbackUrlPort`). Test-only listeners, probes that close at once and other launch
// modes go on the allowlist with a reason.
const PORT_REGISTRATION = new Set(["registerListeningPort", "registerLoopbackUrlPort"]);
function loopbackListenRegistered(file, text) {
  if (!/^main\/.*\.(?:[cm]?ts|tsx)$/u.test(file) || isTest(file) || /fixture/u.test(file))
    return [];
  if (!text.includes(".listen(")) return [];
  const sourceFile = parse(file, text);
  const listens = [];
  let registers = false;
  walk(sourceFile, (node) => {
    if (!ts.isCallExpression(node)) return;
    const callee = node.expression;
    if (ts.isPropertyAccessExpression(callee)) {
      const method = callee.name.text;
      if (method === "listen") listens.push(node);
      if (
        method === "add" &&
        ts.isIdentifier(callee.expression) &&
        callee.expression.text === "aidenLoopbackPorts"
      )
        registers = true;
    }
    if (PORT_REGISTRATION.has(calleeName(node))) registers = true;
  });
  if (registers) return [];
  return listens.map((node) => ({
    line: lineOf(sourceFile, node),
    message:
      "listens without registering the port as Aiden's own; call registerListeningPort (main/services/loopback-ports.ts) or allowlist it with a reason",
  }));
}

// shared-ipc-contracts — Shared IPC domain modules (`renderer/shared/ipc-*-contracts.ts`) stay
// renderer-safe (type-only relative `.js` imports, no Electron/Node/package runtime imports), and
// `renderer/lib/types.ts` re-exports unified IPC types without redeclaring main/services symbols or
// exposing main-only `StoredProvider`.
const SHARED_IPC_CONTRACT = /^renderer\/shared\/ipc-[a-z0-9-]+-contracts\.ts$/u;
const SHARED_IPC_CONTRACT_SPECIFIER = /(?:^|\/)ipc-[a-z0-9-]+-contracts(?:\.js)?$/u;
const RELATIVE_JS_SPECIFIER = /^\.{1,2}\/.+\.js$/u;
const UNIFIED_MAIN_IPC_FILES = [
  "main/services/types.ts",
  "main/services/codex-provider.ts",
  "main/services/provider-auth-flow-core.ts",
  "main/services/git.ts",
  "main/services/workspace-files.ts",
  "main/services/hook-blocked-prompt.ts",
  "main/services/subagents/subagent-model-selection.ts",
];

function hasExportModifier(node) {
  return Boolean(node.modifiers?.some((modifier) => modifier.kind === ts.SyntaxKind.ExportKeyword));
}

function topLevelDeclaredNodes(sourceFile) {
  const entries = [];
  for (const statement of sourceFile.statements) {
    if (
      ts.isInterfaceDeclaration(statement) ||
      ts.isTypeAliasDeclaration(statement) ||
      ts.isEnumDeclaration(statement)
    ) {
      entries.push({
        name: statement.name.text,
        node: statement,
        exported: hasExportModifier(statement),
      });
    } else if (
      (ts.isClassDeclaration(statement) || ts.isFunctionDeclaration(statement)) &&
      statement.name
    ) {
      entries.push({
        name: statement.name.text,
        node: statement,
        exported: hasExportModifier(statement),
        callableOrClass: true,
      });
    } else if (ts.isVariableStatement(statement)) {
      const exported = hasExportModifier(statement);
      for (const declaration of statement.declarationList.declarations) {
        if (ts.isIdentifier(declaration.name)) {
          entries.push({ name: declaration.name.text, node: declaration, exported });
        }
      }
    }
  }
  return entries;
}

function resolveRelativeSourcePath(fromFile, specifier, filesByPath) {
  if (!specifier.startsWith(".")) return null;
  const baseDir = path.posix.dirname(fromFile);
  const exact = path.posix.normalize(path.posix.join(baseDir, specifier));
  if (filesByPath.has(exact)) return exact;
  if (specifier.endsWith(".js")) {
    const tsCandidate = path.posix.normalize(
      path.posix.join(baseDir, `${specifier.slice(0, -3)}.ts`),
    );
    if (filesByPath.has(tsCandidate)) return tsCandidate;
  }
  return null;
}

function exposedAndDeclaredIpcNames(
  file,
  filesByPath,
  { exportedDeclarationsOnly = false } = {},
  visited = new Set(),
) {
  if (visited.has(file)) return new Set();
  visited.add(file);
  const text = filesByPath.get(file);
  if (text === undefined) return new Set();

  const sourceFile = parse(file, text);
  const names = new Set();
  for (const { name, exported, callableOrClass } of topLevelDeclaredNodes(sourceFile)) {
    if ((exportedDeclarationsOnly || callableOrClass) && !exported) continue;
    names.add(name);
  }

  const sharedIpcOriginByLocal = new Map();
  for (const statement of sourceFile.statements) {
    if (
      ts.isImportDeclaration(statement) &&
      ts.isStringLiteral(statement.moduleSpecifier) &&
      SHARED_IPC_CONTRACT_SPECIFIER.test(statement.moduleSpecifier.text) &&
      statement.importClause?.namedBindings &&
      ts.isNamedImports(statement.importClause.namedBindings)
    ) {
      for (const element of statement.importClause.namedBindings.elements) {
        const origin = (element.propertyName ?? element.name).text;
        if (origin !== "default") sharedIpcOriginByLocal.set(element.name.text, origin);
      }
    }
  }

  for (const statement of sourceFile.statements) {
    if (!ts.isExportDeclaration(statement)) continue;
    if (statement.exportClause && ts.isNamedExports(statement.exportClause)) {
      const fromSharedContract =
        Boolean(statement.moduleSpecifier) &&
        ts.isStringLiteral(statement.moduleSpecifier) &&
        SHARED_IPC_CONTRACT_SPECIFIER.test(statement.moduleSpecifier.text);
      for (const element of statement.exportClause.elements) {
        if (element.name.text !== "default") names.add(element.name.text);
        if (fromSharedContract) {
          const origin = (element.propertyName ?? element.name).text;
          if (origin !== "default") names.add(origin);
        } else if (!statement.moduleSpecifier) {
          const localName = (element.propertyName ?? element.name).text;
          const sharedOrigin = sharedIpcOriginByLocal.get(localName);
          if (sharedOrigin) names.add(sharedOrigin);
        }
      }
    } else if (
      !statement.exportClause &&
      statement.moduleSpecifier &&
      ts.isStringLiteral(statement.moduleSpecifier)
    ) {
      const target = resolveRelativeSourcePath(file, statement.moduleSpecifier.text, filesByPath);
      if (target) {
        for (const name of exposedAndDeclaredIpcNames(
          target,
          filesByPath,
          { exportedDeclarationsOnly: true },
          visited,
        )) {
          names.add(name);
        }
      }
    }
  }

  return names;
}

function sharedIpcContracts(file, text, filesByPath) {
  if (SHARED_IPC_CONTRACT.test(file) && !isTest(file)) {
    const sourceFile = parse(file, text);
    const hits = [];
    for (const statement of sourceFile.statements) {
      if (ts.isImportDeclaration(statement) && ts.isStringLiteral(statement.moduleSpecifier)) {
        const specifier = statement.moduleSpecifier.text;
        if (!statement.importClause?.isTypeOnly) {
          hits.push({
            line: lineOf(sourceFile, statement),
            message: `imports "${specifier}" at runtime; shared IPC contract modules must use import type`,
          });
        }
        if (!RELATIVE_JS_SPECIFIER.test(specifier)) {
          hits.push({
            line: lineOf(sourceFile, statement.moduleSpecifier),
            message: `imports "${specifier}"; shared IPC contract modules must use relative .js specifiers (no electron, node:, or package imports)`,
          });
        }
      } else if (
        ts.isExportDeclaration(statement) &&
        statement.moduleSpecifier &&
        ts.isStringLiteral(statement.moduleSpecifier)
      ) {
        const specifier = statement.moduleSpecifier.text;
        if (!statement.isTypeOnly) {
          hits.push({
            line: lineOf(sourceFile, statement),
            message: `re-exports from "${specifier}" at runtime; shared IPC contract modules must use export type`,
          });
        }
        if (!RELATIVE_JS_SPECIFIER.test(specifier)) {
          hits.push({
            line: lineOf(sourceFile, statement.moduleSpecifier),
            message: `re-exports from "${specifier}"; shared IPC contract modules must use relative .js specifiers (no electron, node:, or package imports)`,
          });
        }
      }
    }
    walk(sourceFile, (node) => {
      if (ts.isCallExpression(node)) {
        if (node.expression.kind === ts.SyntaxKind.ImportKeyword) {
          hits.push({
            line: lineOf(sourceFile, node),
            message:
              "uses dynamic import(); shared IPC contract modules must have no runtime imports",
          });
        } else if (ts.isIdentifier(node.expression) && node.expression.text === "require") {
          hits.push({
            line: lineOf(sourceFile, node),
            message: "uses require(); shared IPC contract modules must have no runtime imports",
          });
        }
      }
    });
    return hits;
  }

  if (file !== "renderer/lib/types.ts") return [];

  const sourceFile = parse(file, text);
  const hits = [];

  for (const statement of sourceFile.statements) {
    if (!ts.isExportDeclaration(statement)) continue;
    if (statement.exportClause && ts.isNamedExports(statement.exportClause)) {
      for (const element of statement.exportClause.elements) {
        if (
          element.name.text === "StoredProvider" ||
          element.propertyName?.text === "StoredProvider"
        ) {
          hits.push({
            line: lineOf(sourceFile, element),
            message:
              "exports StoredProvider; StoredProvider is main-only and must stay unexported from renderer/lib/types.ts",
          });
        }
      }
    } else if (
      (!statement.exportClause || ts.isNamespaceExport(statement.exportClause)) &&
      statement.moduleSpecifier &&
      ts.isStringLiteral(statement.moduleSpecifier) &&
      /\/ipc-provider-contracts(?:\.js)?$/u.test(statement.moduleSpecifier.text)
    ) {
      hits.push({
        line: lineOf(sourceFile, statement),
        message:
          "wildcard/namespace re-export from ipc-provider-contracts.js would leak main-only StoredProvider; use explicit named exports",
      });
    }
  }

  const mainDeclaredByName = new Map();
  if (filesByPath) {
    for (const mainFile of UNIFIED_MAIN_IPC_FILES) {
      for (const name of exposedAndDeclaredIpcNames(mainFile, filesByPath)) {
        if (!mainDeclaredByName.has(name)) mainDeclaredByName.set(name, mainFile);
      }
    }
    for (const filePath of filesByPath.keys()) {
      if (!SHARED_IPC_CONTRACT.test(filePath) || isTest(filePath)) continue;
      for (const name of exposedAndDeclaredIpcNames(filePath, filesByPath, {
        exportedDeclarationsOnly: true,
      })) {
        if (!mainDeclaredByName.has(name)) mainDeclaredByName.set(name, filePath);
      }
    }
  }

  for (const { name, node, exported } of topLevelDeclaredNodes(sourceFile)) {
    if (name === "StoredProvider") {
      hits.push({
        line: lineOf(sourceFile, node),
        message: exported
          ? "exports StoredProvider; StoredProvider is main-only and must stay unexported from renderer/lib/types.ts"
          : "declares StoredProvider; StoredProvider is main-only and must stay out of renderer/lib/types.ts",
      });
      continue;
    }
    const owner = mainDeclaredByName.get(name);
    if (owner) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `redeclares "${name}" from ${owner}; re-export the shared IPC contract instead`,
      });
    }
  }

  return hits;
}

// Design mode (`renderer/design/`, design mode v2 and its follow-ups) is migrated by its own
// owners, outside the desktop UI unification ledger (docs/design/ui-unification-plan.md). Only the
// three unification rules below skip it; every older rule still checks it.
const DESIGN_MODE_SOURCE = /^renderer\/design\//u;
const isUnificationRendererSource = (file) =>
  isRendererSource(file) && !DESIGN_MODE_SOURCE.test(file);

// Helper: walk string/template literal chunks in renderer source outside design mode, skipping imports/exports.
function forEachRendererStringChunk(file, text, visit) {
  if (!isUnificationRendererSource(file)) return;
  const sourceFile = parse(file, text);
  walk(sourceFile, (node) => {
    if (
      (ts.isStringLiteral(node) ||
        ts.isNoSubstitutionTemplateLiteral(node) ||
        ts.isTemplateHead(node) ||
        ts.isTemplateMiddle(node) ||
        ts.isTemplateTail(node)) &&
      !isModuleSpecifier(node)
    ) {
      visit(sourceFile, node, node.text);
    }
  });
}

// no-decorative-status-border — AGENTS.md & DESIGN.md: keep status colors in soft semantic fills,
// labels, and icons; never add decorative colored status borders to badges, alerts, cards, or controls.
const DECORATIVE_STATUS_BORDER =
  /^border-(?:[trblxyse]-)?(?:red|status|support|amber|emerald|green|yellow|orange|rose|blue)(?:-|$|\/)/u;

function noDecorativeStatusBorder(file, text) {
  if (!isUnificationRendererSource(file) || !/border-/u.test(text)) return [];
  const hits = [];
  forEachRendererStringChunk(file, text, (sourceFile, node, chunk) => {
    const bad = chunk.split(/\s+/u).find((token) => {
      if (!token) return false;
      const parts = splitVariants(token);
      const utility = parts.pop().replace(/^!|!$/gu, "");
      return DECORATIVE_STATUS_BORDER.test(utility);
    });
    if (bad) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `uses decorative status border "${bad}"; communicate status with soft semantic fills, labels, or icons instead`,
      });
    }
  });
  return hits;
}

// no-stacked-focus-ring — DESIGN.md & styles.css:865: non-text controls inherit one global
// neutral `2px solid var(--focus-ring)` outline; stacking `focus-visible:ring-*` draws double rings.
const STACKED_FOCUS_RING_UTILITY = /^ring(?:-(?!0$|none$|transparent$).*|$)/u;
const isFocusVisibleVariant = (part) =>
  part === "focus-visible" || part.endsWith("-focus-visible") || part.includes(":focus-visible");

function noStackedFocusRing(file, text) {
  if (!isUnificationRendererSource(file) || !/focus-visible/u.test(text)) return [];
  const hits = [];
  forEachRendererStringChunk(file, text, (sourceFile, node, chunk) => {
    const bad = chunk.split(/\s+/u).find((token) => {
      if (!token) return false;
      const parts = splitVariants(token);
      const utility = parts.pop().replace(/^!|!$/gu, "");
      return parts.some(isFocusVisibleVariant) && STACKED_FOCUS_RING_UTILITY.test(utility);
    });
    if (bad) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `stacks "${bad}" over the global --focus-ring outline; rely on the shared neutral focus-visible outline instead`,
      });
    }
  });
  return hits;
}

// no-raw-color-literal — AGENTS.md & DESIGN.md: use semantic design tokens instead of raw
// Tailwind color palettes (`bg-white`, `bg-black`, `bg-zinc-*`, `text-gray-*`, `bg-[#...]`, etc.).
const RAW_COLOR_UTILITY =
  /^(?:bg|text|border|border-[trblxyse]|ring|ring-offset|outline|divide|fill|stroke|from|via|to|decoration|accent|caret|placeholder)-(?:(?:white|black)(?:$|\/)|(?:slate|gray|zinc|neutral|stone|red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet|purple|fuchsia|pink|rose)-(?:50|100|200|300|400|500|600|700|800|900|950)(?:$|\/)|\[(?:#[0-9a-fA-F]{3,8}|(?:rgba?|hsla?|oklch)\([^\]]+\))\])/u;

function noRawColorLiteral(file, text) {
  if (!isUnificationRendererSource(file)) return [];
  if (
    !/(?:white|black|slate-|gray-|zinc-|neutral-|stone-|red-|orange-|amber-|yellow-|lime-|green-|emerald-|teal-|cyan-|sky-|blue-|indigo-|violet-|purple-|fuchsia-|pink-|rose-|-\[#|-\[(?:rgba?|hsla?|oklch)\()/u.test(
      text,
    )
  ) {
    return [];
  }
  const hits = [];
  forEachRendererStringChunk(file, text, (sourceFile, node, chunk) => {
    const bad = chunk.split(/\s+/u).find((token) => {
      if (!token) return false;
      const parts = splitVariants(token);
      const utility = parts.pop().replace(/^!|!$/gu, "");
      return RAW_COLOR_UTILITY.test(utility);
    });
    if (bad) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `uses raw color utility "${bad}"; use Aiden semantic surface, text, or status tokens from renderer/styles.css instead`,
      });
    }
  });
  return hits;
}

// remote-protocol-barrel-only — keep main/services/aiden-remote-protocol.ts as a thin re-export barrel.
function remoteProtocolBarrelOnly(file, text) {
  if (file !== "main/services/aiden-remote-protocol.ts") return [];
  const sourceFile = parse(file, text);
  const hits = [];
  for (const statement of sourceFile.statements) {
    const isReExport =
      ts.isExportDeclaration(statement) &&
      statement.moduleSpecifier !== undefined &&
      ts.isStringLiteral(statement.moduleSpecifier);
    if (!isReExport) {
      hits.push({
        line: lineOf(sourceFile, statement),
        message:
          "main/services/aiden-remote-protocol.ts is a thin re-export barrel; add new declarations under main/services/remote-protocol/",
      });
    }
  }
  return hits;
}

// stale-settings-path — User-facing Settings paths come from `settingsPathLabel` in
// `renderer/shared/settings-section.ts`, never hardcoded `Settings →` strings, so page renames and
// tab moves never leave stale wayfinding behind. macOS `System Settings →` strings are ignored.
const SETTINGS_PATH_OWNER = "renderer/shared/settings-section.ts";
const SETTINGS_PATH_ARROW = /Settings\s*→/gu;
const SYSTEM_SETTINGS_PREFIX = /\bSystem\s+$/u;

function hasHardcodedSettingsPath(chunk) {
  SETTINGS_PATH_ARROW.lastIndex = 0;
  let match;
  while ((match = SETTINGS_PATH_ARROW.exec(chunk)) !== null) {
    const before = chunk.slice(0, match.index);
    if (!SYSTEM_SETTINGS_PREFIX.test(before)) return true;
  }
  return false;
}

function staleSettingsPath(file, text) {
  if (
    !/^(?:main|renderer)\/.*\.[cm]?tsx?$/u.test(file) ||
    file.endsWith(".d.ts") ||
    isTest(file) ||
    /fixture/u.test(file) ||
    file === SETTINGS_PATH_OWNER ||
    !text.includes("→") ||
    !text.includes("Settings")
  ) {
    return [];
  }
  const sourceFile = parse(file, text);
  const hits = [];
  walk(sourceFile, (node) => {
    const isTextNode =
      ts.isStringLiteral(node) ||
      ts.isNoSubstitutionTemplateLiteral(node) ||
      ts.isTemplateHead(node) ||
      ts.isTemplateMiddle(node) ||
      ts.isTemplateTail(node) ||
      ts.isJsxText(node);
    if (!isTextNode || isModuleSpecifier(node)) return;
    if (hasHardcodedSettingsPath(node.text)) {
      hits.push({
        line: lineOf(sourceFile, node),
        message:
          'hardcodes a "Settings →" path; use settingsPathLabel() from renderer/shared/settings-section.ts',
      });
    }
  });
  return hits;
}

// no-render-ref-write — mutating a React ref's `.current` during render makes renders impure,
// retains stale closures, and breaks concurrent rendering. Use `useStableCallback` for handlers
// or synchronize non-callable refs in a commit-phase effect (`useInsertionEffect`/`useLayoutEffect`).
const COMPONENT_OR_HOOK_NAME = /^(?:[A-Z]|use[A-Z0-9])/u;
const REF_WRITE_ASSIGNMENT_OPS = new Set([
  ts.SyntaxKind.EqualsToken,
  ts.SyntaxKind.PlusEqualsToken,
  ts.SyntaxKind.MinusEqualsToken,
  ts.SyntaxKind.AsteriskEqualsToken,
  ts.SyntaxKind.AsteriskAsteriskEqualsToken,
  ts.SyntaxKind.SlashEqualsToken,
  ts.SyntaxKind.PercentEqualsToken,
  ts.SyntaxKind.LessThanLessThanEqualsToken,
  ts.SyntaxKind.GreaterThanGreaterThanEqualsToken,
  ts.SyntaxKind.GreaterThanGreaterThanGreaterThanEqualsToken,
  ts.SyntaxKind.AmpersandEqualsToken,
  ts.SyntaxKind.CaretEqualsToken,
  ts.SyntaxKind.BarEqualsToken,
  ts.SyntaxKind.BarBarEqualsToken,
  ts.SyntaxKind.AmpersandAmpersandEqualsToken,
  ts.SyntaxKind.QuestionQuestionEqualsToken,
]);

function isFunctionLikeNode(node) {
  return (
    ts.isFunctionDeclaration(node) ||
    ts.isFunctionExpression(node) ||
    ts.isArrowFunction(node) ||
    ts.isMethodDeclaration(node) ||
    ts.isGetAccessorDeclaration(node) ||
    ts.isSetAccessorDeclaration(node) ||
    ts.isConstructorDeclaration(node)
  );
}

function declaredFunctionName(node) {
  if (node.name && ts.isIdentifier(node.name)) return node.name.text;
  let parent = node.parent;
  while (parent && ts.isParenthesizedExpression(parent)) parent = parent.parent;
  if (parent && ts.isVariableDeclaration(parent) && ts.isIdentifier(parent.name)) {
    return parent.name.text;
  }
  return "";
}

function isMemoWrappedComponent(node) {
  let parent = node.parent;
  while (parent && ts.isParenthesizedExpression(parent)) parent = parent.parent;
  if (!parent || !ts.isCallExpression(parent) || parent.arguments[0] !== node) return false;
  return calleeName(parent) === "memo";
}

function isUseMemoCallback(node) {
  if (!ts.isArrowFunction(node) && !ts.isFunctionExpression(node)) return false;
  let parent = node.parent;
  while (parent && ts.isParenthesizedExpression(parent)) parent = parent.parent;
  if (!parent || !ts.isCallExpression(parent) || parent.arguments[0] !== node) return false;
  return isReactHookCall(parent, USE_MEMO_HOOK_NAMES);
}

const USE_MEMO_HOOK_NAMES = new Set(["useMemo"]);
const REACT_CLASS_BASE = /^(?:React\.)?(?:Pure)?Component$/u;

function isReactClassRenderMethod(node, sourceFile) {
  if (!ts.isMethodDeclaration(node)) return false;
  if (!node.name || !ts.isIdentifier(node.name) || node.name.text !== "render") return false;
  const cls = node.parent;
  if (!cls || (!ts.isClassDeclaration(cls) && !ts.isClassExpression(cls))) return false;
  return Boolean(
    cls.heritageClauses?.some(
      (clause) =>
        clause.token === ts.SyntaxKind.ExtendsKeyword &&
        clause.types.some((type) => REACT_CLASS_BASE.test(type.expression.getText(sourceFile))),
    ),
  );
}

function isComponentOrHookFunction(node) {
  if (
    !ts.isFunctionDeclaration(node) &&
    !ts.isFunctionExpression(node) &&
    !ts.isArrowFunction(node)
  )
    return false;
  const name = declaredFunctionName(node);
  return COMPONENT_OR_HOOK_NAME.test(name) || isMemoWrappedComponent(node);
}

function isCurrentPropertyAccess(node) {
  while (
    ts.isParenthesizedExpression(node) ||
    ts.isNonNullExpression(node) ||
    ts.isAsExpression(node)
  ) {
    node = node.expression;
  }
  return ts.isPropertyAccessExpression(node) && node.name.text === "current";
}

function noRenderRefWrite(file, text) {
  if (!isRendererSource(file) || !text.includes(".current")) return [];
  const sourceFile = parse(file, text);
  const hits = [];

  function visit(node, inRenderBody) {
    if (isFunctionLikeNode(node)) {
      const nextInRender =
        isComponentOrHookFunction(node) ||
        isReactClassRenderMethod(node, sourceFile) ||
        (inRenderBody && isUseMemoCallback(node));
      if (node.body) {
        ts.forEachChild(node.body, (child) => visit(child, nextInRender));
      }
      return;
    }
    if (inRenderBody) {
      if (
        ts.isBinaryExpression(node) &&
        REF_WRITE_ASSIGNMENT_OPS.has(node.operatorToken.kind) &&
        isCurrentPropertyAccess(node.left)
      ) {
        hits.push({
          line: lineOf(sourceFile, node),
          message:
            "mutates a ref (.current) during render; use useStableCallback for handlers or sync refs in commit-phase effects",
        });
      } else if (
        (ts.isPrefixUnaryExpression(node) || ts.isPostfixUnaryExpression(node)) &&
        (node.operator === ts.SyntaxKind.PlusPlusToken ||
          node.operator === ts.SyntaxKind.MinusMinusToken) &&
        isCurrentPropertyAccess(node.operand)
      ) {
        hits.push({
          line: lineOf(sourceFile, node),
          message:
            "mutates a ref (.current) during render; use useStableCallback for handlers or sync refs in commit-phase effects",
        });
      }
    }
    ts.forEachChild(node, (child) => visit(child, inRenderBody));
  }

  visit(sourceFile, false);
  return hits;
}

// no-unreasoned-state-sync — calling a React state setter synchronously at the top level of
// `useEffect` or `useLayoutEffect` causes extra render passes and stale intermediate frames.
// Derive state during render, or document the external system being synchronized with
// `// check-aiden-rules: allow no-unreasoned-state-sync <external system>`.
const EFFECT_HOOK_NAMES = new Set(["useEffect", "useLayoutEffect"]);
const STATE_HOOK_NAMES = new Set(["useState", "useReducer"]);
const SETTER_BINDING_NAME = /^set[A-Z]/u;

function isReactHookCall(call, allowedNames) {
  const callee = call.expression;
  if (ts.isIdentifier(callee)) return allowedNames.has(callee.text);
  if (
    ts.isPropertyAccessExpression(callee) &&
    ts.isIdentifier(callee.expression) &&
    callee.expression.text === "React"
  ) {
    return allowedNames.has(callee.name.text);
  }
  return false;
}

function isAnyHookCall(call) {
  const callee = call.expression;
  if (ts.isIdentifier(callee)) return USE_HOOK_PREFIX.test(callee.text);
  if (
    ts.isPropertyAccessExpression(callee) &&
    ts.isIdentifier(callee.expression) &&
    callee.expression.text === "React"
  ) {
    return USE_HOOK_PREFIX.test(callee.name.text);
  }
  return false;
}

function collectScopeStateSetters(body) {
  const setters = new Set();
  function visit(node) {
    if (isFunctionLikeNode(node)) return;
    if (
      ts.isVariableDeclaration(node) &&
      node.initializer &&
      ts.isCallExpression(node.initializer)
    ) {
      if (
        ts.isArrayBindingPattern(node.name) &&
        isReactHookCall(node.initializer, STATE_HOOK_NAMES)
      ) {
        const second = node.name.elements[1];
        if (second && ts.isBindingElement(second) && ts.isIdentifier(second.name)) {
          setters.add(second.name.text);
        }
      } else if (isAnyHookCall(node.initializer)) {
        if (ts.isObjectBindingPattern(node.name)) {
          for (const element of node.name.elements) {
            if (!ts.isIdentifier(element.name)) continue;
            const sourceName =
              element.propertyName && ts.isIdentifier(element.propertyName)
                ? element.propertyName.text
                : element.name.text;
            if (
              SETTER_BINDING_NAME.test(sourceName) ||
              SETTER_BINDING_NAME.test(element.name.text)
            ) {
              setters.add(element.name.text);
            }
          }
        } else if (ts.isArrayBindingPattern(node.name)) {
          for (const element of node.name.elements) {
            if (
              ts.isBindingElement(element) &&
              ts.isIdentifier(element.name) &&
              SETTER_BINDING_NAME.test(element.name.text)
            ) {
              setters.add(element.name.text);
            }
          }
        }
      }
    }
    ts.forEachChild(node, visit);
  }
  ts.forEachChild(body, visit);
  return setters;
}

function noUnreasonedStateSync(file, text) {
  if (!isRendererSource(file) || !/\buse(?:Layout)?Effect\b/u.test(text)) return [];
  const sourceFile = parse(file, text);
  const hits = [];

  function inspectBody(body, inheritedSetters) {
    const scopeSetters = new Set([...inheritedSetters, ...collectScopeStateSetters(body)]);

    function visit(node) {
      if (isFunctionLikeNode(node)) {
        if (node.body) inspectBody(node.body, scopeSetters);
        return;
      }
      if (ts.isCallExpression(node) && isReactHookCall(node, EFFECT_HOOK_NAMES)) {
        const effectName = calleeName(node);
        const callback = node.arguments[0];
        if (
          callback &&
          (ts.isArrowFunction(callback) || ts.isFunctionExpression(callback)) &&
          callback.body
        ) {
          const syncSetters = [];
          const setterLines = [];
          const scanEffect = (child) => {
            if (isFunctionLikeNode(child)) return;
            if (
              ts.isCallExpression(child) &&
              ts.isIdentifier(child.expression) &&
              scopeSetters.has(child.expression.text)
            ) {
              syncSetters.push(child.expression.text);
              setterLines.push(lineOf(sourceFile, child));
            }
            ts.forEachChild(child, scanEffect);
          };
          if (ts.isBlock(callback.body)) {
            ts.forEachChild(callback.body, scanEffect);
          } else {
            scanEffect(callback.body);
          }
          if (syncSetters.length > 0) {
            const uniqueNames = [...new Set(syncSetters)];
            hits.push({
              line: lineOf(sourceFile, node),
              allowLines: setterLines,
              message: `calls state setter (${uniqueNames.join(", ")}) synchronously in ${effectName}; derive during render or document the external system with // check-aiden-rules: allow no-unreasoned-state-sync <why>`,
            });
          }
          // Still inspect nested functions inside the effect callback in case of inline components/hooks.
          ts.forEachChild(callback.body, (child) => {
            if (isFunctionLikeNode(child) && child.body) inspectBody(child.body, scopeSetters);
          });
          return;
        }
      }
      ts.forEachChild(node, visit);
    }

    ts.forEachChild(body, visit);
  }

  inspectBody(sourceFile, new Set());
  return hits;
}

// no-hookless-use-function — functions named `use[A-Z]*` are treated as React hooks by ESLint
// and React Compiler. A `use*` helper that calls no hooks should be renamed so it is not
// misclassified as a hook.
const USE_HOOK_PREFIX = /^use[A-Z]/u;

function isHookInvocation(call) {
  const callee = call.expression;
  if (ts.isIdentifier(callee)) {
    return callee.text === "use" || USE_HOOK_PREFIX.test(callee.text);
  }
  if (ts.isPropertyAccessExpression(callee)) {
    const prop = callee.name.text;
    if (USE_HOOK_PREFIX.test(prop)) return true;
    if (
      prop === "use" &&
      ts.isIdentifier(callee.expression) &&
      callee.expression.text === "React"
    ) {
      return true;
    }
  }
  return false;
}

function bodyCallsAnyHook(body) {
  let found = false;
  function visit(node) {
    if (found) return;
    if (ts.isCallExpression(node) && isHookInvocation(node)) {
      found = true;
      return;
    }
    ts.forEachChild(node, visit);
  }
  visit(body);
  return found;
}

function noHooklessUseFunction(file, text) {
  if (!isRendererSource(file) || !/\buse[A-Z]/u.test(text)) return [];
  const sourceFile = parse(file, text);
  const hits = [];

  walk(sourceFile, (node) => {
    if (
      ts.isFunctionDeclaration(node) &&
      node.body &&
      node.name &&
      USE_HOOK_PREFIX.test(node.name.text)
    ) {
      if (!bodyCallsAnyHook(node.body)) {
        hits.push({
          line: lineOf(sourceFile, node),
          message: `declares "${node.name.text}" with a "use" prefix but calls no React hooks; rename it to a plain helper`,
        });
      }
    } else if (
      ts.isVariableDeclaration(node) &&
      ts.isIdentifier(node.name) &&
      USE_HOOK_PREFIX.test(node.name.text) &&
      node.initializer &&
      (ts.isArrowFunction(node.initializer) || ts.isFunctionExpression(node.initializer)) &&
      node.initializer.body
    ) {
      if (!bodyCallsAnyHook(node.initializer.body)) {
        hits.push({
          line: lineOf(sourceFile, node),
          message: `declares "${node.name.text}" with a "use" prefix but calls no React hooks; rename it to a plain helper`,
        });
      }
    }
  });

  return hits;
}

// settings-description-length — docs/settings-design-system.md: keep inline settings
// descriptions scannable (<= 120 chars) and move secondary mechanics into InfoHint.
const SETTINGS_COMPONENT_FILE = /^renderer\/components\/settings\/.*\.tsx$/u;
const SETTINGS_DESCRIPTION_MAX_CHARS = 120;

function extractStaticStringExpression(expr) {
  if (!expr) return null;
  if (ts.isStringLiteral(expr) || ts.isNoSubstitutionTemplateLiteral(expr)) {
    return expr.text;
  }
  if (ts.isParenthesizedExpression(expr)) {
    return extractStaticStringExpression(expr.expression);
  }
  if (ts.isBinaryExpression(expr) && expr.operatorToken.kind === ts.SyntaxKind.PlusToken) {
    const left = extractStaticStringExpression(expr.left);
    const right = extractStaticStringExpression(expr.right);
    if (left !== null && right !== null) return left + right;
  }
  return null;
}

function settingsDescriptionLength(file, text) {
  if (!SETTINGS_COMPONENT_FILE.test(file) || isTest(file)) return [];
  if (!text.includes("description")) return [];
  const sourceFile = parse(file, text);
  const hits = [];
  walk(sourceFile, (node) => {
    if (!ts.isJsxAttribute(node) || !node.initializer) return;
    if (node.name.getText(sourceFile) !== "description") return;
    let value = null;
    if (ts.isStringLiteral(node.initializer)) {
      value = node.initializer.text;
    } else if (ts.isJsxExpression(node.initializer) && node.initializer.expression) {
      value = extractStaticStringExpression(node.initializer.expression);
    }
    if (value === null) return;
    const normalized = value.replace(/\s+/gu, " ").trim();
    if (normalized.length > SETTINGS_DESCRIPTION_MAX_CHARS) {
      hits.push({
        line: lineOf(sourceFile, node),
        message: `static settings description is ${normalized.length} characters (budget: ${SETTINGS_DESCRIPTION_MAX_CHARS}); shorten inline copy or move secondary details to InfoHint`,
      });
    }
  });
  return hits;
}

// settings-search-coverage — docs/settings-design-system.md: every visible Settings
// Field, FieldSet, and SettingsDisclosure title should be discoverable from sidebar
// search and Command Palette via SETTINGS_DESTINATIONS or SETTINGS_DESCRIPTIONS.
const SETTINGS_DESTINATIONS_FILE = "renderer/shared/settings-destinations.ts";
const SETTINGS_DESCRIPTIONS_FILE = "renderer/shared/settings-descriptions.ts";
const SETTINGS_SEARCH_COMPONENTS = new Map([
  ["Field", "label"],
  ["FieldSet", "title"],
  ["SettingsDisclosure", "title"],
]);
const SETTINGS_SEARCH_STOPWORDS = new Set([
  "a",
  "an",
  "and",
  "are",
  "as",
  "at",
  "be",
  "before",
  "by",
  "can",
  "choose",
  "each",
  "for",
  "from",
  "how",
  "if",
  "in",
  "into",
  "is",
  "it",
  "its",
  "let",
  "may",
  "my",
  "no",
  "not",
  "of",
  "on",
  "only",
  "or",
  "per",
  "set",
  "should",
  "show",
  "that",
  "the",
  "this",
  "to",
  "use",
  "what",
  "when",
  "where",
  "while",
  "with",
  "you",
  "your",
]);
const settingsCatalogCorpusCache = new WeakMap();

function normalizeSettingsSearchText(text) {
  return text.toLowerCase().replace(/[\u2018\u2019]/gu, "'");
}

function extractStaticJsxLabel(initializer) {
  if (!initializer) return null;
  if (ts.isStringLiteral(initializer)) return initializer.text;
  if (!ts.isJsxExpression(initializer) || !initializer.expression) return null;
  const staticString = extractStaticStringExpression(initializer.expression);
  if (staticString !== null) return staticString;
  const expr = initializer.expression;
  if (ts.isJsxElement(expr) || ts.isJsxFragment(expr)) {
    const parts = [];
    walk(expr, (child) => {
      if (ts.isJsxText(child)) {
        const trimmed = child.text.replace(/\s+/gu, " ").trim();
        if (trimmed) parts.push(trimmed);
      }
    });
    if (parts.length > 0) return parts.join(" ");
  }
  return null;
}

function extractSettingsCatalogCorpus(filesByPath) {
  if (!filesByPath) return null;
  if (settingsCatalogCorpusCache.has(filesByPath)) {
    return settingsCatalogCorpusCache.get(filesByPath);
  }
  const destText = filesByPath.get(SETTINGS_DESTINATIONS_FILE);
  const descText = filesByPath.get(SETTINGS_DESCRIPTIONS_FILE);
  if (destText === undefined && descText === undefined) {
    settingsCatalogCorpusCache.set(filesByPath, null);
    return null;
  }
  const parts = [];
  for (const [catalogPath, catalogText] of [
    [SETTINGS_DESTINATIONS_FILE, destText],
    [SETTINGS_DESCRIPTIONS_FILE, descText],
  ]) {
    if (!catalogText) continue;
    const sf = parse(catalogPath, catalogText);
    walk(sf, (node) => {
      if (
        (ts.isStringLiteral(node) ||
          ts.isNoSubstitutionTemplateLiteral(node) ||
          ts.isTemplateHead(node) ||
          ts.isTemplateMiddle(node) ||
          ts.isTemplateTail(node)) &&
        !isModuleSpecifier(node)
      ) {
        parts.push(node.text);
      }
    });
  }
  const corpus = normalizeSettingsSearchText(parts.join(" "));
  settingsCatalogCorpusCache.set(filesByPath, corpus);
  return corpus;
}

function settingsSearchTokens(label) {
  return normalizeSettingsSearchText(label)
    .split(/[^a-z0-9'+]+/u)
    .filter((token) => token.length >= 2 && !SETTINGS_SEARCH_STOPWORDS.has(token));
}

function settingsSearchCoverage(file, text, filesByPath) {
  if (!SETTINGS_COMPONENT_FILE.test(file) || isTest(file)) return [];
  const corpus = extractSettingsCatalogCorpus(filesByPath);
  if (corpus === null) return [];
  if (!/(?:Field|FieldSet|SettingsDisclosure)\b/u.test(text)) return [];
  const sourceFile = parse(file, text);
  const hits = [];
  walk(sourceFile, (node) => {
    if (!ts.isJsxOpeningElement(node) && !ts.isJsxSelfClosingElement(node)) return;
    const tag = node.tagName.getText(sourceFile);
    const prop = SETTINGS_SEARCH_COMPONENTS.get(tag);
    if (!prop) return;
    for (const attr of node.attributes.properties) {
      if (!ts.isJsxAttribute(attr) || !attr.initializer) continue;
      if (attr.name.getText(sourceFile) !== prop) continue;
      const rawLabel = extractStaticJsxLabel(attr.initializer);
      if (!rawLabel) continue;
      const normalized = rawLabel.replace(/\s+/gu, " ").trim();
      const tokens = settingsSearchTokens(normalized);
      if (tokens.length === 0) continue;
      const missing = tokens.filter((token) => !corpus.includes(token));
      if (missing.length > 0) {
        hits.push({
          line: lineOf(sourceFile, attr),
          allowLines: [lineOf(sourceFile, node)],
          message: `<${tag} ${prop}="${normalized}"> is not indexed in SETTINGS_DESTINATIONS or SETTINGS_DESCRIPTIONS (missing: ${missing.join(", ")}); add keywords to ${SETTINGS_DESTINATIONS_FILE} or an allowlist entry`,
        });
      }
    }
  });
  return hits;
}

export const RULES = {
  "no-brain-icon": noBrainIcon,
  "text-input-focus-ring": textInputFocusRing,
  "no-dialog-dom-sniff": noDialogDomSniff,
  "network-allowlist": networkAllowlist,
  "no-source-grep-test": noSourceGrepTest,
  "literal-motion": literalMotion,
  "default-session-owner": defaultSessionOwner,
  "loopback-listen-registered": loopbackListenRegistered,
  "no-local-structural-guard": noLocalStructuralGuard,
  "no-local-bounded-body": noLocalBoundedBody,
  "shared-ipc-contracts": sharedIpcContracts,
  "no-decorative-status-border": noDecorativeStatusBorder,
  "no-stacked-focus-ring": noStackedFocusRing,
  "no-raw-color-literal": noRawColorLiteral,
  "remote-protocol-barrel-only": remoteProtocolBarrelOnly,
  "stale-settings-path": staleSettingsPath,
  "no-render-ref-write": noRenderRefWrite,
  "no-unreasoned-state-sync": noUnreasonedStateSync,
  "no-hookless-use-function": noHooklessUseFunction,
  "settings-description-length": settingsDescriptionLength,
  "settings-search-coverage": settingsSearchCoverage,
};

// Ends as a line comment, a CSS comment, or a JSX `{/* ... */}` comment.
const ALLOW_COMMENT = /check-aiden-rules:\s*allow\s+([\w-]+)(?:\s+(.*?))?\s*(?:\*\/\s*\}?)?\s*$/u;
function inlineAllowance(lines, hit, rule) {
  const anchors = [hit.line, ...(hit.allowLines ?? [])].filter(Boolean);
  for (const candidate of anchors.flatMap((line) => [lines[line - 1], lines[line - 2]])) {
    const match = candidate?.match(ALLOW_COMMENT);
    if (match && match[1] === rule) return { reason: match[2]?.trim() ?? "" };
  }
  return null;
}

/**
 * Runs every rule over `files` (`[{ path, text }]`, repo-relative POSIX paths) and applies
 * `allowlist` (the parsed JSON array). Returns `problems` as `{ file, line, rule, message }`
 * plus the count of inline allowances honored.
 */
export function checkAidenRules({
  files,
  allowlist,
  allowlistPath = ALLOWLIST_PATH,
  contextFiles = [],
}) {
  const problems = [];
  const warnings = [];
  const counts = new Map();
  let allowances = 0;
  const entries = new Map();

  allowlist.forEach((entry, index) => {
    const at = { file: allowlistPath, line: index + 2, rule: "allowlist" };
    if (!RULES[entry?.rule])
      return problems.push({ ...at, message: `unknown rule "${entry?.rule}"` });
    if (typeof entry.file !== "string" || !entry.file)
      return problems.push({ ...at, message: `${entry.rule} entry has no file` });
    if (typeof entry.reason !== "string" || !entry.reason.trim())
      return problems.push({ ...at, message: `${entry.rule} ${entry.file} has no reason` });
    if (entry.max !== undefined && (!Number.isInteger(entry.max) || entry.max < 1))
      return problems.push({
        ...at,
        message: `${entry.rule} ${entry.file} max must be a positive integer`,
      });
    const key = `${entry.rule}\0${entry.file}`;
    if (entries.has(key))
      return problems.push({ ...at, message: `${entry.rule} ${entry.file} is listed twice` });
    entries.set(key, { ...entry, at });
  });

  const filesByPath = new Map(contextFiles.map((entry) => [entry.path, entry.text]));
  for (const entry of files) {
    filesByPath.set(entry.path, entry.text);
  }
  const hitsByKey = new Map();
  for (const { path: file, text } of files) {
    const lines = text.split("\n");
    for (const [rule, check] of Object.entries(RULES)) {
      for (const hit of check(file, text, filesByPath)) {
        const allowance = inlineAllowance(lines, hit, rule);
        if (allowance?.reason) {
          allowances += 1;
          continue;
        }
        if (allowance) {
          problems.push({
            file,
            line: hit.line,
            rule,
            message: "inline allowance needs a reason after the rule id",
          });
          continue;
        }
        const key = `${rule}\0${file}`;
        if (!hitsByKey.has(key)) hitsByKey.set(key, []);
        hitsByKey.get(key).push({ file, line: hit.line, rule, message: hit.message });
      }
    }
  }

  for (const [key, hits] of hitsByKey) {
    const entry = entries.get(key);
    counts.set(key, hits.length);
    if (!entry) {
      problems.push(...hits);
    } else if (entry.max !== undefined && hits.length > entry.max) {
      problems.push(
        ...hits.map((hit) => ({
          ...hit,
          message: `${hit.message} (${hits.length} in file, allowlist budget is ${entry.max})`,
        })),
      );
    }
  }

  for (const [key, entry] of entries) {
    const count = counts.get(key) ?? 0;
    if (entry.max !== undefined) {
      if (count === 0) {
        warnings.push({
          ...entry.at,
          message: `allowlist budget can tighten — remove entry (${entry.rule} ${entry.file} has no hits)`,
        });
      } else if (count < entry.max) {
        warnings.push({
          ...entry.at,
          message: `allowlist budget can tighten — lower max to ${count} (${entry.rule} ${entry.file})`,
        });
      }
    } else if (count === 0) {
      problems.push({
        ...entry.at,
        message: `stale allowlist entry — remove it (${entry.rule} ${entry.file} has no hits)`,
      });
    }
  }

  const compareDiagnostics = (a, b) =>
    a.file.localeCompare(b.file) || a.line - b.line || a.rule.localeCompare(b.rule);
  problems.sort(compareDiagnostics);
  warnings.sort(compareDiagnostics);
  return { problems, warnings, allowances };
}

const RELEVANT_FILE = /\.(?:[cm]?[jt]s|tsx|jsx|css|svg|png|webp)$/u;
const TEXT_RULE_FILE = /\.(?:[cm]?[jt]s|tsx|jsx|css)$/u;

export function isRelevantAidenRuleFile(file) {
  return (
    Boolean(file) &&
    RELEVANT_FILE.test(file) &&
    !SKIPPED_DIRS.test(file) &&
    !SKIPPED_PREFIXES.some((prefix) => file.startsWith(prefix))
  );
}

export function listRepoFiles(root) {
  const output = execFileSync(
    "git",
    ["ls-files", "-z", "--cached", "--others", "--exclude-standard"],
    {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
    },
  );
  return [...new Set(output.split("\0"))].filter(isRelevantAidenRuleFile);
}

function readRepoFiles(root) {
  const files = [];
  for (const file of listRepoFiles(root)) {
    if (!TEXT_RULE_FILE.test(file)) {
      files.push({ path: file, text: "" });
      continue;
    }
    try {
      files.push({ path: file, text: readFileSync(path.join(root, file), "utf8") });
    } catch (error) {
      if (error?.code !== "ENOENT") throw error; // deleted but still in the index
    }
  }
  return files;
}

export function parseStagedRawDiff(rawOutput) {
  const present = new Map();
  const deleted = new Set();
  if (!rawOutput) {
    return { present, deleted };
  }
  const tokens = rawOutput.split("\0");
  for (let index = 0; index < tokens.length; ) {
    const meta = tokens[index++];
    if (!meta) continue;
    const match = meta.match(/^:(\d+)\s+(\d+)\s+[0-9a-f]+\s+[0-9a-f]+\s+([A-Z]\d*)$/iu);
    if (!match) continue;
    const [, , newMode, status] = match;
    const code = status[0];
    if (code === "R" || code === "C") {
      const oldPath = tokens[index++] ?? "";
      const newPath = tokens[index++] ?? "";
      if (code === "R" && oldPath) deleted.add(oldPath);
      if (newPath) {
        deleted.delete(newPath);
        present.set(newPath, { status: code, mode: newMode });
      }
    } else {
      const filePath = tokens[index++] ?? "";
      if (!filePath) continue;
      if (code === "D") {
        present.delete(filePath);
        deleted.add(filePath);
      } else {
        deleted.delete(filePath);
        present.set(filePath, { status: code, mode: newMode });
      }
    }
  }
  return { present, deleted };
}

function readIndexBlob(root, file, env = process.env) {
  return execFileSync("git", ["show", `:${file}`], {
    cwd: root,
    env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
}

function listIndexFilesWithModes(root, env = process.env) {
  const output = execFileSync("git", ["ls-files", "--stage", "-z"], {
    cwd: root,
    env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  const entries = [];
  for (const record of output.split("\0")) {
    if (!record) continue;
    const tabIndex = record.indexOf("\t");
    if (tabIndex === -1) continue;
    const mode = record.slice(0, tabIndex).trim().split(/\s+/u)[0] ?? "";
    const file = record.slice(tabIndex + 1);
    if (file) entries.push({ file, mode });
  }
  return entries;
}

export function indexHasRegularFile(root, file, env = process.env) {
  const output = execFileSync("git", ["ls-files", "--stage", "-z", "--", file], {
    cwd: root,
    env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  for (const record of output.split("\0")) {
    if (!record) continue;
    const tabIndex = record.indexOf("\t");
    if (tabIndex === -1) continue;
    const mode = record.slice(0, tabIndex).trim().split(/\s+/u)[0] ?? "";
    const entryPath = record.slice(tabIndex + 1);
    if (entryPath === file && (mode === "100644" || mode === "100755")) {
      return true;
    }
  }
  return false;
}

function collectIndexIpcContextFiles(root, env, files, deleted) {
  const loadedByPath = new Map(files.map((entry) => [entry.path, entry.text]));
  const regularIndexFiles = new Set();
  for (const { file, mode } of listIndexFilesWithModes(root, env)) {
    if (
      (mode === "100644" || mode === "100755") &&
      !deleted.has(file) &&
      isRelevantAidenRuleFile(file)
    ) {
      regularIndexFiles.add(file);
    }
  }

  const queue = [...UNIFIED_MAIN_IPC_FILES];
  for (const file of regularIndexFiles) {
    if (SHARED_IPC_CONTRACT.test(file) && !isTest(file)) {
      queue.push(file);
    }
  }
  for (const file of loadedByPath.keys()) {
    if (SHARED_IPC_CONTRACT.test(file) && !isTest(file)) {
      queue.push(file);
    }
  }

  const knownPaths = new Map();
  for (const file of regularIndexFiles) knownPaths.set(file, true);
  for (const file of loadedByPath.keys()) {
    if (!deleted.has(file)) knownPaths.set(file, true);
  }

  const contextFiles = [];
  const visited = new Set();
  while (queue.length > 0) {
    const file = queue.pop();
    if (!file || visited.has(file) || deleted.has(file)) continue;
    visited.add(file);

    let text = loadedByPath.get(file);
    if (text === undefined) {
      if (!regularIndexFiles.has(file)) continue;
      text = readIndexBlob(root, file, env);
      contextFiles.push({ path: file, text });
    }

    if (!text.includes("export")) continue;
    const sourceFile = parse(file, text);
    for (const statement of sourceFile.statements) {
      if (
        ts.isExportDeclaration(statement) &&
        !statement.exportClause &&
        statement.moduleSpecifier &&
        ts.isStringLiteral(statement.moduleSpecifier)
      ) {
        const target = resolveRelativeSourcePath(file, statement.moduleSpecifier.text, knownPaths);
        if (target && !visited.has(target)) {
          queue.push(target);
        }
      }
    }
  }

  return { contextFiles, reachablePaths: visited };
}

export function checkStagedAidenRules(root, { env = process.env } = {}) {
  const rawDiff = execFileSync("git", ["diff", "--cached", "--raw", "-z"], {
    cwd: root,
    env,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  const { present, deleted } = parseStagedRawDiff(rawDiff);
  if (present.size === 0 && deleted.size === 0) {
    return { problems: [], warnings: [], allowances: 0, allowlistCount: 0, checkedFiles: 0 };
  }

  let allowlist = [];
  if (indexHasRegularFile(root, ALLOWLIST_PATH, env)) {
    allowlist = JSON.parse(readIndexBlob(root, ALLOWLIST_PATH, env));
  }

  const fullIndexScan =
    present.has(ALLOWLIST_PATH) ||
    deleted.has(ALLOWLIST_PATH) ||
    present.has("scripts/check-aiden-rules.mjs") ||
    deleted.has("scripts/check-aiden-rules.mjs") ||
    present.has(SETTINGS_DESTINATIONS_FILE) ||
    deleted.has(SETTINGS_DESTINATIONS_FILE) ||
    present.has(SETTINGS_DESCRIPTIONS_FILE) ||
    deleted.has(SETTINGS_DESCRIPTIONS_FILE);

  const files = [];
  if (fullIndexScan) {
    for (const { file, mode } of listIndexFilesWithModes(root, env)) {
      if (!isRelevantAidenRuleFile(file)) continue;
      if (mode !== "100644" && mode !== "100755") continue;
      files.push({
        path: file,
        text: TEXT_RULE_FILE.test(file) ? readIndexBlob(root, file, env) : "",
      });
    }
    const { problems, warnings, allowances } = checkAidenRules({ files, allowlist });
    return {
      problems,
      warnings,
      allowances,
      allowlistCount: allowlist.length,
      checkedFiles: files.length,
    };
  }

  for (const [file, { mode }] of present.entries()) {
    if (!isRelevantAidenRuleFile(file)) continue;
    if (mode !== "100644" && mode !== "100755") continue;
    files.push({
      path: file,
      text: TEXT_RULE_FILE.test(file) ? readIndexBlob(root, file, env) : "",
    });
  }

  const touchedPaths = new Set([...present.keys(), ...deleted]);
  let contextFiles = [];
  if (present.has("renderer/lib/types.ts") && !deleted.has("renderer/lib/types.ts")) {
    ({ contextFiles } = collectIndexIpcContextFiles(root, env, files, deleted));
  } else if (
    !deleted.has("renderer/lib/types.ts") &&
    [...present.keys()].some((file) => !isTest(file) && /\.tsx?$/u.test(file)) &&
    indexHasRegularFile(root, "renderer/lib/types.ts", env)
  ) {
    const ipcGraph = collectIndexIpcContextFiles(root, env, files, deleted);
    if ([...present.keys()].some((file) => ipcGraph.reachablePaths.has(file))) {
      files.push({
        path: "renderer/lib/types.ts",
        text: readIndexBlob(root, "renderer/lib/types.ts", env),
      });
      touchedPaths.add("renderer/lib/types.ts");
      contextFiles = ipcGraph.contextFiles;
    }
  }

  if (files.some((entry) => SETTINGS_COMPONENT_FILE.test(entry.path) && !isTest(entry.path))) {
    const contextPaths = new Set([
      ...files.map((entry) => entry.path),
      ...contextFiles.map((entry) => entry.path),
    ]);
    for (const catalogFile of [SETTINGS_DESTINATIONS_FILE, SETTINGS_DESCRIPTIONS_FILE]) {
      if (
        !contextPaths.has(catalogFile) &&
        !deleted.has(catalogFile) &&
        indexHasRegularFile(root, catalogFile, env)
      ) {
        contextFiles.push({ path: catalogFile, text: readIndexBlob(root, catalogFile, env) });
        contextPaths.add(catalogFile);
      }
    }
  }

  const scopedAllowlist = allowlist.filter((entry) => touchedPaths.has(entry?.file));
  if (files.length === 0 && scopedAllowlist.length === 0) {
    return { problems: [], warnings: [], allowances: 0, allowlistCount: 0, checkedFiles: 0 };
  }

  const { problems, warnings, allowances } = checkAidenRules({
    files,
    allowlist: scopedAllowlist,
    contextFiles,
  });
  return {
    problems,
    warnings,
    allowances,
    allowlistCount: scopedAllowlist.length,
    checkedFiles: files.length,
  };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const stagedMode = process.argv.slice(2).includes("--staged");
  if (stagedMode) {
    const root = execFileSync("git", ["rev-parse", "--show-toplevel"], { encoding: "utf8" }).trim();
    const { problems, warnings, allowances, allowlistCount } = checkStagedAidenRules(root);
    for (const problem of problems)
      console.log(`${problem.file}:${problem.line} ${problem.rule} ${problem.message}`);
    for (const warning of warnings)
      console.log(`note: ${warning.file}:${warning.line} ${warning.rule} ${warning.message}`);
    if (problems.length) {
      console.log(
        `\n${problems.length} problem(s). Fix them, or add an entry with a reason to ${ALLOWLIST_PATH} (see docs/design-guide.md "Enforced rules").`,
      );
      process.exit(1);
    }
    const noticeSuffix = warnings.length ? `, ${warnings.length} budget tightening notice(s)` : "";
    console.log(
      `Aiden design rules pass for staged changes (${allowlistCount} allowlist entries, ${allowances} inline allowances${noticeSuffix}).`,
    );
  } else {
    const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
    const allowlist = JSON.parse(readFileSync(path.join(root, ALLOWLIST_PATH), "utf8"));
    const { problems, warnings, allowances } = checkAidenRules({
      files: readRepoFiles(root),
      allowlist,
    });
    for (const problem of problems)
      console.log(`${problem.file}:${problem.line} ${problem.rule} ${problem.message}`);
    for (const warning of warnings)
      console.log(`note: ${warning.file}:${warning.line} ${warning.rule} ${warning.message}`);
    if (problems.length) {
      console.log(
        `\n${problems.length} problem(s). Fix them, or add an entry with a reason to ${ALLOWLIST_PATH} (see docs/design-guide.md "Enforced rules").`,
      );
      process.exit(1);
    }
    const noticeSuffix = warnings.length ? `, ${warnings.length} budget tightening notice(s)` : "";
    console.log(
      `Aiden design rules pass (${allowlist.length} allowlist entries, ${allowances} inline allowances${noticeSuffix}).`,
    );
  }
}

import { existsSync, globSync, readdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { isDeepStrictEqual } from "node:util";
import { AREA_NAMES } from "./ci-changes.mjs";
import { planIosUiShards } from "./ci-ios-ui-shards.mjs";
import { PROJECT_ROOT } from "./ci-project-root.mjs";
import {
  isDarwinDivergentUnitTest,
  unitTestHasDarwinPlatformBranch,
  unitTestHasLinuxPlatformBranch,
} from "./ci-related-tests.mjs";

export { PROJECT_ROOT };
const PACKAGE_JSON_PATH = path.join(PROJECT_ROOT, "package.json");
const REGISTRY_JSON_PATH = path.join(PROJECT_ROOT, "scripts/ci-test-registry.json");
const WORKFLOWS_PATH = path.join(PROJECT_ROOT, ".github/workflows");
const TEST_FILE_PATTERN = /\.test\.(?:cjs|mjs|js|ts|tsx)$/u;
const SMOKE_SCRIPT_PATTERN = /-smoke\.(?:cjs|mjs|js|ts|tsx)$/u;
const VALID_WORKFLOW_PLATFORMS = new Set(["darwin", "linux"]);
// `mac-e2e` is a ci.yml change output; `release` is the release workflow gate.
const VALID_WORKFLOW_AREAS = new Set([...AREA_NAMES, "mac-e2e", "release"]);
// Every test file under these roots must run in CI or be allowlisted as manual.
// packages/cli/tests, native/*/Package.swift, and ios/AidenOnTheGoUITests are
// audited by their dedicated manifest parsers below; tests/ holds Playwright specs.
const DISCOVERY_ROOTS = ["main", "renderer", "scripts", "services"];
// `npm test` runs the registry through scripts/run-ci-tests.mjs. The serial
// npm graph stays the place new test files are registered, and the registry
// must assign every file it reaches.
const SOURCE_SCRIPTS = ["pretest:serial", "test:serial"];
// npm would run these hooks around the registry runner without the registry
// seeing their tests.
const RUNNER_LIFECYCLE_HOOKS = ["pretest", "posttest"];
const TERMINAL_COVERAGE_FLAGS = new Set([
  "--experimental-test-coverage",
  "--test-coverage-include=main/services/terminal-spawn-helper.ts",
  "--test-coverage-include=main/services/terminal.ts",
  "--test-coverage-lines=100",
  "--test-coverage-lines=95",
  "--test-coverage-branches=100",
  "--test-coverage-branches=80",
  "--test-coverage-functions=100",
  "--test-coverage-functions=90",
]);
const SWIFT_TARGET_KINDS = new Set(["target", "executableTarget", "testTarget"]);
const COVERED_ALIAS_HELPER_SCRIPTS = new Set([
  "build",
  "build:electron",
  "build:electron:production",
  "build:global-shortcuts-portal",
  "build:lease-flock",
  "build:native:c",
  "build:secret-service-authority",
  "build:subagent-file-mutator",
  "build:subagent-run-store",
  "build:subagent-shell-runner",
  "build:vcc",
  "build:visual-viewer",
  "build:workflow-script-host",
  "build:worktree-file-io",
  "build:worktree-remover",
  "type-check:e2e",
]);

function readJson(filePath) {
  return JSON.parse(readFileSync(filePath, "utf8"));
}

export function readPackageManifest() {
  return readJson(PACKAGE_JSON_PATH);
}

export function readCliPackageManifest(root = PROJECT_ROOT) {
  return readJson(path.join(root, "packages/cli/package.json"));
}

export function readRegistry() {
  return readJson(REGISTRY_JSON_PATH);
}

export function readWorkflows() {
  return readdirSync(WORKFLOWS_PATH)
    .filter((name) => /\.ya?ml$/u.test(name))
    .sort()
    .map((name) => readFileSync(path.join(WORKFLOWS_PATH, name), "utf8"))
    .join("\n---\n");
}

/** Lists repository-relative test files on disk under the discovery roots. */
export function discoverTestFiles(root = PROJECT_ROOT) {
  const files = [];
  for (const directory of DISCOVERY_ROOTS) {
    const absolute = path.join(root, directory);
    if (!existsSync(absolute)) continue;
    for (const entry of readdirSync(absolute, { recursive: true, withFileTypes: true })) {
      if (!entry.isFile() || !TEST_FILE_PATTERN.test(entry.name)) continue;
      const file = path
        .relative(root, path.join(entry.parentPath, entry.name))
        .replaceAll(path.sep, "/");
      if (file.split("/").includes("node_modules")) continue;
      files.push(file);
    }
  }
  return files.sort();
}

/** Lists repository-relative standalone smoke scripts on disk under the discovery roots. */
export function discoverSmokeScripts(root = PROJECT_ROOT) {
  const files = [];
  for (const directory of DISCOVERY_ROOTS) {
    const absolute = path.join(root, directory);
    if (!existsSync(absolute)) continue;
    for (const entry of readdirSync(absolute, { recursive: true, withFileTypes: true })) {
      if (!entry.isFile() || !SMOKE_SCRIPT_PATTERN.test(entry.name)) continue;
      const file = path
        .relative(root, path.join(entry.parentPath, entry.name))
        .replaceAll(path.sep, "/");
      const segments = file.split("/");
      if (segments.includes("node_modules") || segments.includes("fixtures")) continue;
      files.push(file);
    }
  }
  return files.sort();
}

/** Lists repository-relative CLI test files under packages/cli/tests. */
export function discoverCliTestFiles(root = PROJECT_ROOT) {
  const testsDirectory = path.join(root, "packages/cli/tests");
  if (!existsSync(testsDirectory)) return [];
  const files = [];
  for (const entry of readdirSync(testsDirectory, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile() || !TEST_FILE_PATTERN.test(entry.name)) continue;
    const file = path
      .relative(root, path.join(entry.parentPath, entry.name))
      .replaceAll(path.sep, "/");
    const segments = file.split("/");
    if (segments.includes("node_modules") || segments.includes("fixtures")) continue;
    files.push(file);
  }
  return files.sort();
}

/**
 * Reads a Swift string literal (plain, multiline or raw `#"…"#`) starting at
 * `start`, or returns null when none starts there. Interpolations `\(…)`
 * are skipped as code, including nested string literals and parentheses, so a
 * `"}"` or `")"` inside them cannot end the literal early. The returned value
 * omits interpolated code.
 */
function readSwiftStringLiteral(source, start) {
  let hashes = 0;
  while (source[start + hashes] === "#") hashes += 1;
  let index = start + hashes;
  if (source[index] !== '"') return null;
  const multiline = source.startsWith('"""', index);
  const quote = multiline ? '"""' : '"';
  const closing = `${quote}${"#".repeat(hashes)}`;
  const escapePrefix = `\\${"#".repeat(hashes)}`;
  index += quote.length;
  let value = "";
  while (index < source.length) {
    if (source.startsWith(closing, index)) {
      return { value, end: index + closing.length };
    }
    if (source.startsWith(escapePrefix, index)) {
      const afterEscape = index + escapePrefix.length;
      if (source[afterEscape] === "(") {
        index = skipSwiftInterpolation(source, afterEscape + 1);
        continue;
      }
      value += source[afterEscape] ?? "";
      index = afterEscape + 1;
      continue;
    }
    value += source[index];
    index += 1;
  }
  return { value, end: index };
}

/** Skips interpolated code after `\(` and returns the index after its `)`. */
function skipSwiftInterpolation(source, start) {
  let depth = 1;
  let index = start;
  while (index < source.length) {
    const character = source[index];
    if (character === '"' || (character === "#" && /^#+"/u.test(source.slice(index, index + 8)))) {
      const nested = readSwiftStringLiteral(source, index);
      if (nested) {
        index = nested.end;
        continue;
      }
    }
    if (character === "(") depth += 1;
    else if (character === ")") {
      depth -= 1;
      if (depth === 0) return index + 1;
    }
    index += 1;
  }
  return index;
}

/**
 * Lexical scanner for Swift manifest and XCTest files. Strips line and nested
 * block comments and decodes string literals without needing Xcode on Ubuntu.
 */
function tokenizeSwift(source) {
  const tokens = [];
  let index = 0;

  while (index < source.length) {
    const character = source[index];
    const next = source[index + 1];

    if (/\s/u.test(character)) {
      index += 1;
      continue;
    }
    if (character === "/" && next === "/") {
      index += 2;
      while (index < source.length && source[index] !== "\n") index += 1;
      continue;
    }
    if (character === "/" && next === "*") {
      index += 2;
      let depth = 1;
      while (index < source.length && depth > 0) {
        if (source[index] === "/" && source[index + 1] === "*") {
          depth += 1;
          index += 2;
        } else if (source[index] === "*" && source[index + 1] === "/") {
          depth -= 1;
          index += 2;
        } else {
          index += 1;
        }
      }
      continue;
    }

    const literal = readSwiftStringLiteral(source, index);
    if (literal) {
      index = literal.end;
      tokens.push({ type: "string", value: literal.value });
      continue;
    }

    if (character === "`") {
      index += 1;
      let ident = "";
      while (index < source.length && source[index] !== "`") {
        ident += source[index];
        index += 1;
      }
      if (source[index] === "`") index += 1;
      if (ident.length > 0) tokens.push({ type: "ident", value: ident });
      continue;
    }

    if (/[A-Za-z_]/u.test(character)) {
      let ident = character;
      index += 1;
      while (index < source.length && /[A-Za-z0-9_]/u.test(source[index])) {
        ident += source[index];
        index += 1;
      }
      tokens.push({ type: "ident", value: ident });
      continue;
    }

    if (".:,()[]{}".includes(character)) {
      tokens.push({ type: "punct", value: character });
      index += 1;
      continue;
    }

    index += 1;
  }

  return tokens;
}

function findMatchingDelimiter(tokens, openIndex, openChar, closeChar) {
  let depth = 0;
  for (let index = openIndex; index < tokens.length; index += 1) {
    const token = tokens[index];
    if (token.type === "punct" && token.value === openChar) depth += 1;
    else if (token.type === "punct" && token.value === closeChar) {
      depth -= 1;
      if (depth === 0) return index;
    }
  }
  return -1;
}

function extractLabeledName(tokens, start, end) {
  let parenDepth = 0;
  let bracketDepth = 0;
  for (let index = start; index < end; index += 1) {
    const token = tokens[index];
    if (token.type === "punct") {
      if (token.value === "(") parenDepth += 1;
      else if (token.value === ")") parenDepth -= 1;
      else if (token.value === "[") bracketDepth += 1;
      else if (token.value === "]") bracketDepth -= 1;
      continue;
    }
    if (
      parenDepth === 0 &&
      bracketDepth === 0 &&
      token.type === "ident" &&
      token.value === "name" &&
      tokens[index + 1]?.type === "punct" &&
      tokens[index + 1]?.value === ":" &&
      tokens[index + 2]?.type === "string"
    ) {
      return tokens[index + 2].value;
    }
  }
  return null;
}

function extractSwiftDependencies(tokens, start, end) {
  const dependencies = [];
  let parenDepth = 0;
  let bracketDepth = 0;
  for (let index = start; index < end; index += 1) {
    const token = tokens[index];
    if (token.type === "punct") {
      if (token.value === "(") parenDepth += 1;
      else if (token.value === ")") parenDepth -= 1;
      else if (token.value === "[") bracketDepth += 1;
      else if (token.value === "]") bracketDepth -= 1;
      continue;
    }
    if (
      parenDepth === 0 &&
      bracketDepth === 0 &&
      token.type === "ident" &&
      token.value === "dependencies" &&
      tokens[index + 1]?.type === "punct" &&
      tokens[index + 1]?.value === ":" &&
      tokens[index + 2]?.type === "punct" &&
      tokens[index + 2]?.value === "["
    ) {
      const closeBracket = findMatchingDelimiter(tokens, index + 2, "[", "]");
      if (closeBracket === -1) break;
      let depDepth = 0;
      for (let depIndex = index + 3; depIndex < closeBracket; depIndex += 1) {
        const depToken = tokens[depIndex];
        if (depToken.type === "punct") {
          if (depToken.value === "(" || depToken.value === "[") depDepth += 1;
          else if (depToken.value === ")" || depToken.value === "]") depDepth -= 1;
        }
        if (depDepth === 0 && depToken.type === "string") {
          dependencies.push(depToken.value);
          continue;
        }
        if (
          depDepth === 0 &&
          depToken.type === "punct" &&
          depToken.value === "." &&
          tokens[depIndex + 1]?.type === "ident" &&
          (tokens[depIndex + 1].value === "target" || tokens[depIndex + 1].value === "byName") &&
          tokens[depIndex + 2]?.type === "punct" &&
          tokens[depIndex + 2].value === "("
        ) {
          const closeCall = findMatchingDelimiter(tokens, depIndex + 2, "(", ")");
          if (closeCall !== -1) {
            const depName = extractLabeledName(tokens, depIndex + 3, closeCall);
            if (depName) dependencies.push(depName);
            depIndex = closeCall;
          }
        }
      }
      break;
    }
  }
  return dependencies;
}

/** Statically parses products and targets from a Swift Package.swift manifest. */
export function parseSwiftPackageManifest(source, packagePath) {
  const tokens = tokenizeSwift(source);
  const productTargets = new Map();
  const targets = [];

  for (let index = 0; index < tokens.length; index += 1) {
    const token = tokens[index];
    if (
      token.type === "ident" &&
      token.value === "products" &&
      tokens[index + 1]?.type === "punct" &&
      tokens[index + 1]?.value === ":" &&
      tokens[index + 2]?.type === "punct" &&
      tokens[index + 2]?.value === "["
    ) {
      const closeProducts = findMatchingDelimiter(tokens, index + 2, "[", "]");
      if (closeProducts === -1)
        throw new Error(`Unterminated products array in ${packagePath}/Package.swift`);
      let depth = 0;
      for (let cursor = index + 3; cursor < closeProducts; cursor += 1) {
        const current = tokens[cursor];
        if (current.type === "punct") {
          if (current.value === "(" || current.value === "[") depth += 1;
          else if (current.value === ")" || current.value === "]") depth -= 1;
        }
        if (
          depth === 0 &&
          current.type === "punct" &&
          current.value === "." &&
          tokens[cursor + 1]?.type === "ident" &&
          tokens[cursor + 2]?.type === "punct" &&
          tokens[cursor + 2]?.value === "("
        ) {
          const closeCall = findMatchingDelimiter(tokens, cursor + 2, "(", ")");
          if (closeCall === -1)
            throw new Error(`Unterminated product declaration in ${packagePath}/Package.swift`);
          const productName = extractLabeledName(tokens, cursor + 3, closeCall);
          const mappedTargets = [];
          let argDepth = 0;
          for (let arg = cursor + 3; arg < closeCall; arg += 1) {
            const argToken = tokens[arg];
            if (argToken.type === "punct") {
              if (argToken.value === "(" || argToken.value === "[") argDepth += 1;
              else if (argToken.value === ")" || argToken.value === "]") argDepth -= 1;
              continue;
            }
            if (
              argDepth === 0 &&
              argToken.type === "ident" &&
              argToken.value === "targets" &&
              tokens[arg + 1]?.type === "punct" &&
              tokens[arg + 1]?.value === ":" &&
              tokens[arg + 2]?.type === "punct" &&
              tokens[arg + 2]?.value === "["
            ) {
              const closeProductTargets = findMatchingDelimiter(tokens, arg + 2, "[", "]");
              if (closeProductTargets !== -1) {
                for (let item = arg + 3; item < closeProductTargets; item += 1) {
                  if (tokens[item].type === "string") mappedTargets.push(tokens[item].value);
                }
              }
              break;
            }
          }
          if (productName) productTargets.set(productName, mappedTargets);
          cursor = closeCall;
        }
      }
      index = closeProducts;
      continue;
    }

    if (
      token.type === "ident" &&
      token.value === "targets" &&
      tokens[index + 1]?.type === "punct" &&
      tokens[index + 1]?.value === ":" &&
      tokens[index + 2]?.type === "punct" &&
      tokens[index + 2]?.value === "["
    ) {
      const closeTargets = findMatchingDelimiter(tokens, index + 2, "[", "]");
      if (closeTargets === -1)
        throw new Error(`Unterminated targets array in ${packagePath}/Package.swift`);
      let depth = 0;
      for (let cursor = index + 3; cursor < closeTargets; cursor += 1) {
        const current = tokens[cursor];
        if (current.type === "punct") {
          if (current.value === "(" || current.value === "[") depth += 1;
          else if (current.value === ")" || current.value === "]") depth -= 1;
        }
        if (
          depth === 0 &&
          current.type === "punct" &&
          current.value === "." &&
          tokens[cursor + 1]?.type === "ident" &&
          tokens[cursor + 2]?.type === "punct" &&
          tokens[cursor + 2]?.value === "("
        ) {
          const kind = tokens[cursor + 1].value;
          const closeCall = findMatchingDelimiter(tokens, cursor + 2, "(", ")");
          if (closeCall === -1)
            throw new Error(`Unterminated target declaration in ${packagePath}/Package.swift`);
          if (!SWIFT_TARGET_KINDS.has(kind)) {
            throw new Error(
              `Unsupported Swift target kind '.${kind}' in ${packagePath}/Package.swift; update CI registry parser`,
            );
          }
          const name = extractLabeledName(tokens, cursor + 3, closeCall);
          if (!name) {
            throw new Error(
              `Swift .${kind} in ${packagePath}/Package.swift is missing a string literal name`,
            );
          }
          const dependencies = extractSwiftDependencies(tokens, cursor + 3, closeCall);
          targets.push({ kind, name, dependencies });
          cursor = closeCall;
        }
      }
      index = closeTargets;
    }
  }

  return {
    packagePath,
    targets,
    productTargets: Object.fromEntries(productTargets),
  };
}

/** Discovers Swift packages and their targets under native/*\/Package.swift. */
export function discoverSwiftPackages(root = PROJECT_ROOT) {
  const nativeRoot = path.join(root, "native");
  if (!existsSync(nativeRoot)) return [];
  const packages = [];
  for (const entry of readdirSync(nativeRoot, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const manifestPath = path.join(nativeRoot, entry.name, "Package.swift");
    if (!existsSync(manifestPath)) continue;
    const packagePath = `native/${entry.name}`;
    packages.push(parseSwiftPackageManifest(readFileSync(manifestPath, "utf8"), packagePath));
  }
  return packages.sort((left, right) => left.packagePath.localeCompare(right.packagePath));
}

function isZeroArgTestFunc(tokens, index) {
  return (
    tokens[index]?.type === "ident" &&
    tokens[index].value === "func" &&
    tokens[index + 1]?.type === "ident" &&
    tokens[index + 1].value.startsWith("test") &&
    tokens[index + 2]?.type === "punct" &&
    tokens[index + 2].value === "(" &&
    tokens[index + 3]?.type === "punct" &&
    tokens[index + 3].value === ")"
  );
}

/** Names of 0-arg `func test…()` declared directly in a `{…}` body. */
function testFuncsInBody(tokens, openBraceIndex, closeBraceIndex) {
  const names = [];
  let braceDepth = 0;
  for (let cursor = openBraceIndex + 1; cursor < closeBraceIndex; cursor += 1) {
    const token = tokens[cursor];
    if (token.type === "punct" && token.value === "{") braceDepth += 1;
    else if (token.type === "punct" && token.value === "}") braceDepth -= 1;
    else if (braceDepth === 0 && isZeroArgTestFunc(tokens, cursor))
      names.push(tokens[cursor + 1].value);
  }
  return names;
}

/**
 * Statically parses XCTestCase classes (direct or through another parsed
 * class, in any file order) and 0-arg test*() methods across Swift UI test
 * sources. A `func test…()` in a class that inherits something unrecognised,
 * or in an extension of a type these sources do not declare, throws: the
 * class may be an XCTestCase the parser cannot see, and dropping its tests
 * from the -only-testing inventory must fail CI rather than pass silently.
 * Classes with no supertype cannot be test cases and are ignored.
 */
export function parseIosUiTestSources(sources) {
  const tokenizedSources = Array.from(sources, (source) => tokenizeSwift(source));
  const declarations = new Map();
  const methodsByClass = new Map();
  const extensions = [];

  // First pass across all files: record class declarations and extensions.
  for (const tokens of tokenizedSources) {
    for (let index = 0; index < tokens.length; index += 1) {
      const token = tokens[index];
      if (
        token.type === "ident" &&
        (token.value === "class" || token.value === "extension") &&
        tokens[index + 1]?.type === "ident"
      ) {
        const kind = token.value;
        const typeName = tokens[index + 1].value;
        let openBrace = -1;
        for (let lookahead = index + 2; lookahead < tokens.length; lookahead += 1) {
          if (tokens[lookahead].type === "punct" && tokens[lookahead].value === "{") {
            openBrace = lookahead;
            break;
          }
        }
        if (openBrace === -1) continue;
        const closeBrace = findMatchingDelimiter(tokens, openBrace, "{", "}");
        if (closeBrace === -1) continue;

        const methods = testFuncsInBody(tokens, openBrace, closeBrace);
        if (kind === "class") {
          const supertypes = tokens
            .slice(index + 2, openBrace)
            .filter((item) => item.type === "ident" && item.value !== "where")
            .map((item) => item.value);
          declarations.set(typeName, { supertypes, methods });
        } else {
          extensions.push({ typeName, methods });
        }
        index = closeBrace;
      }
    }
  }

  const classes = new Set();
  let grew = true;
  while (grew) {
    grew = false;
    for (const [typeName, { supertypes }] of declarations) {
      if (classes.has(typeName)) continue;
      if (
        supertypes.some((name) => name === "XCTestCase" || (name !== typeName && classes.has(name)))
      ) {
        classes.add(typeName);
        grew = true;
      }
    }
  }

  const unrecognised = (typeName, methods) => {
    if (methods.length === 0) return;
    throw new Error(
      `iOS UI tests: ${typeName}.${methods[0]}() is in a type the inventory cannot tie to XCTestCase; ` +
        "make the class inherit XCTestCase (directly or through a parsed test class) or rename the method",
    );
  };
  for (const [typeName, { supertypes, methods }] of declarations) {
    if (classes.has(typeName)) {
      const set = methodsByClass.get(typeName) ?? new Set();
      for (const method of methods) set.add(method);
      methodsByClass.set(typeName, set);
    } else if (supertypes.length > 0) {
      unrecognised(typeName, methods);
    }
  }
  for (const { typeName, methods } of extensions) {
    if (classes.has(typeName)) {
      const set = methodsByClass.get(typeName) ?? new Set();
      for (const method of methods) set.add(method);
      methodsByClass.set(typeName, set);
    } else if (!declarations.has(typeName)) {
      unrecognised(typeName, methods);
    }
  }

  const tests = [];
  for (const className of [...classes].sort()) {
    for (const methodName of [...(methodsByClass.get(className) ?? [])].sort()) {
      tests.push(`${className}/${methodName}`);
    }
  }
  return {
    classes: [...classes].sort(),
    tests,
  };
}

/** Statically parses XCTestCase classes and 0-arg test*() methods from a single Swift UI test file. */
export function parseIosUiTestSource(source) {
  return parseIosUiTestSources([source]);
}

/** Discovers XCTestCase classes and test methods across ios/AidenOnTheGoUITests/*.swift. */
export function discoverIosUiTests(root = PROJECT_ROOT) {
  const uiTestsDir = path.join(root, "ios/AidenOnTheGoUITests");
  if (!existsSync(uiTestsDir)) return { classes: [], tests: [] };
  const sources = readdirSync(uiTestsDir)
    .filter((entry) => entry.endsWith(".swift"))
    .sort()
    .map((name) => readFileSync(path.join(uiTestsDir, name), "utf8"));
  return parseIosUiTestSources(sources);
}

function tokenizeScript(command, scriptName) {
  const segments = [];
  let segment = [];
  let token = "";
  let quote = null;
  let escaped = false;

  const pushToken = () => {
    if (token.length > 0) segment.push(token);
    token = "";
  };
  const pushSegment = () => {
    pushToken();
    if (segment.length > 0) segments.push(segment);
    segment = [];
  };

  for (let index = 0; index < command.length; index += 1) {
    const character = command[index];
    if (escaped) {
      token += character;
      escaped = false;
      continue;
    }
    if (character === "\\") {
      escaped = true;
      continue;
    }
    if (quote) {
      if (character === quote) quote = null;
      else token += character;
      continue;
    }
    if (character === "'" || character === '"') {
      quote = character;
      continue;
    }
    if (/\s/u.test(character)) {
      pushToken();
      continue;
    }
    if (character === "&" && command[index + 1] === "&") {
      pushSegment();
      index += 1;
      continue;
    }
    if (/[;|<>]/u.test(character)) {
      throw new Error(
        `${scriptName} uses unsupported shell operator '${character}'; update the CI registry parser before changing this script`,
      );
    }
    token += character;
  }
  if (escaped || quote) {
    throw new Error(`${scriptName} has an unterminated shell escape or quote`);
  }
  pushSegment();
  return segments;
}

function isEnvironmentAssignment(value) {
  return /^[A-Za-z_][A-Za-z0-9_]*=/u.test(value);
}

function splitEnvironmentAssignments(segment) {
  const assignments = [];
  let index = 0;
  while (isEnvironmentAssignment(segment[index] ?? "")) {
    assignments.push(segment[index]);
    index += 1;
  }
  return { assignments, index };
}

function consumeEnvironmentAssignments(segment, scriptName) {
  const { assignments, index } = splitEnvironmentAssignments(segment);
  if (assignments.length > 0) {
    const allowed =
      scriptName === "test:computer-use:native" &&
      assignments.length === 1 &&
      assignments[0] === "CARGO_TARGET_DIR=../../build/computer-use-broker-test";
    if (!allowed) {
      throw new Error(
        `${scriptName} uses unregistered environment assignments: ${assignments.join(" ")}`,
      );
    }
  }
  return index;
}

function expandTestPath(argument, scriptName, root = PROJECT_ROOT) {
  const hasGlob = /[*?{}[\]]/u.test(argument);
  const matches = hasGlob ? globSync(argument, { cwd: root, nodir: true }) : [argument];
  if (matches.length === 0) {
    throw new Error(`${scriptName} test path did not match any file: ${argument}`);
  }
  return matches.map((match) => {
    const normalized = match.replaceAll(path.sep, "/");
    if (path.isAbsolute(normalized) || normalized.startsWith("../")) {
      throw new Error(`${scriptName} test path escapes the repository: ${argument}`);
    }
    if (!TEST_FILE_PATTERN.test(normalized)) {
      throw new Error(`${scriptName} has an unsupported test file: ${normalized}`);
    }
    if (!existsSync(path.join(root, normalized))) {
      throw new Error(`${scriptName} test file does not exist: ${normalized}`);
    }
    return normalized;
  });
}

function collectDirectTestFiles(segment, scriptName) {
  const index = consumeEnvironmentAssignments(segment, scriptName);
  const command = segment[index];
  if (!command) return [];

  if (command === "npm" && segment[index + 1] === "run") {
    if (segment.length !== index + 3) {
      throw new Error(
        `${scriptName} has malformed npm invocation: ${segment.slice(index).join(" ")}; use 'npm run <script>' with no positional script arguments`,
      );
    }
    return [];
  }

  if (command === "npm") {
    // The standalone CLI is its own npm package. Its suite runs as one
    // preserved command because it installs, bundles, and tests packages/cli.
    const npmCommand = segment.slice(index).join(" ");
    const allowed = {
      "cli:build": ["npm --prefix packages/cli run build"],
      "test:cli": [
        "npm --prefix packages/cli ci",
        "npm --prefix packages/cli run lint",
        "npm --prefix packages/cli run type-check",
        "npm --prefix packages/cli test",
      ],
    };
    if (allowed[scriptName]?.includes(npmCommand)) return [];
    throw new Error(`${scriptName} uses an unregistered npm command: ${npmCommand}`);
  }
  if (command === "cd") {
    if (
      scriptName === "test:computer-use:native" &&
      segment.slice(index).join(" ") === "cd native/computer-use-broker"
    ) {
      return [];
    }
    throw new Error(
      `${scriptName} uses an unregistered directory change: ${segment.slice(index).join(" ")}`,
    );
  }
  if (command === "ruby") {
    if (
      scriptName === "test:ios-release" &&
      segment.slice(index).join(" ") === "ruby ios/ci/select_testflight_build_number_test.rb"
    ) {
      return [];
    }
    throw new Error(
      `${scriptName} uses an unregistered Ruby test command: ${segment.slice(index).join(" ")}`,
    );
  }
  if (command === "playwright") {
    if (
      scriptName === "test:generative-ui" &&
      segment.slice(index).join(" ") ===
        "playwright test --config=playwright.generative-ui.config.ts --fail-on-flaky-tests"
    ) {
      return [];
    }
    throw new Error(
      `${scriptName} uses an unregistered Playwright command: ${segment.slice(index).join(" ")}`,
    );
  }
  if (command === "cargo") {
    const cargoCommand = segment.slice(index).join(" ");
    const allowed = new Set([
      "fmt -- --check",
      "test --locked",
      "clippy --locked --all-targets -- -D warnings",
    ]);
    if (
      scriptName === "test:computer-use:native" &&
      allowed.has(cargoCommand.replace(/^cargo /u, ""))
    ) {
      return [];
    }
    throw new Error(`${scriptName} uses an unregistered Cargo command: ${cargoCommand}`);
  }
  if (command === "esbuild") {
    const buildCommand = segment.slice(index).join(" ");
    if (
      scriptName === "build:vcc" &&
      buildCommand ===
        "esbuild main/services/pi-vcc/worker.ts --bundle --platform=node --target=node22 --format=esm --packages=external --outfile=build/main/pi-vcc-worker.js"
    ) {
      return [];
    }
    throw new Error(`${scriptName} uses an unregistered esbuild command: ${buildCommand}`);
  }
  if (command === "vite") {
    const buildCommand = segment.slice(index).join(" ");
    if (
      scriptName === "build:visual-viewer" &&
      buildCommand === "vite build --config vite.visual-viewer.config.ts"
    ) {
      return [];
    }
    throw new Error(`${scriptName} uses an unregistered Vite command: ${buildCommand}`);
  }
  if (command !== "tsx" && command !== "node") {
    throw new Error(
      `${scriptName} uses an unregistered test command: ${segment.slice(index).join(" ")}`,
    );
  }
  if (segment[index + 1] !== "--test") {
    const buildCommand = segment.slice(index).join(" ");
    const allowedBuildCommands = new Set([
      "node scripts/build-worktree-remover.mjs",
      "node scripts/build-worktree-file-io.mjs",
      "node scripts/build-worktree-file-io.mjs --test",
      "node scripts/build-worktree-remover.mjs --test",
      "node scripts/build-subagent-run-store.mjs",
      "node scripts/build-subagent-run-store.mjs --test",
      "node scripts/build-subagent-file-mutator.mjs",
      "node scripts/build-subagent-file-mutator.mjs --test",
      "node scripts/build-subagent-shell-runner.mjs",
      "node scripts/build-subagent-shell-runner.mjs --test",
      "node scripts/build-workflow-script-host.mjs",
      "node scripts/build-lease-flock.mjs",
      // Linux-only helpers built by test:linux-native, which a workflow runs.
      "node scripts/build-global-shortcuts-portal.mjs",
      "node scripts/build-secret-service-authority.mjs",
    ]);
    if (allowedBuildCommands.has(buildCommand)) return [];
    throw new Error(`${scriptName} uses an unregistered non-test Node command: ${buildCommand}`);
  }

  const files = [];
  for (const argument of segment.slice(index + 2)) {
    if (argument.startsWith("--")) {
      if (scriptName !== "test:terminal:coverage" || !TERMINAL_COVERAGE_FLAGS.has(argument)) {
        throw new Error(`${scriptName} uses an unregistered test flag: ${argument}`);
      }
      continue;
    }
    files.push(...expandTestPath(argument, scriptName));
  }
  if (files.length === 0) {
    throw new Error(`${scriptName} has a test runner command without test files`);
  }
  return files;
}

function sourceScriptNames(packageManifest, sourceScripts) {
  const names = sourceScripts ?? SOURCE_SCRIPTS;
  if (!Array.isArray(names) || names.length === 0) {
    throw new Error("CI registry must declare at least one source package script");
  }
  for (const name of names) {
    if (typeof packageManifest.scripts?.[name] !== "string") {
      throw new Error(`CI registry source package script is missing: ${name}`);
    }
  }
  return names;
}

/**
 * Collects test files from the existing npm test graph for registry auditing.
 * The parser intentionally handles only the package's small, known command
 * vocabulary and fails closed for new shell syntax or npm arguments.
 */
export function collectSourceTests({
  packageManifest = readPackageManifest(),
  sourceScripts = SOURCE_SCRIPTS,
} = {}) {
  const sourceNames = sourceScriptNames(packageManifest, sourceScripts);
  const visited = new Set();
  const filesByScript = new Map();
  const builds = [];

  const visit = (scriptName, required) => {
    if (visited.has(scriptName)) return;
    const command = packageManifest.scripts?.[scriptName];
    if (typeof command !== "string") {
      if (required) throw new Error(`Referenced package script is missing: ${scriptName}`);
      return;
    }
    visited.add(scriptName);
    const files = filesByScript.get(scriptName) ?? new Set();
    for (const segment of tokenizeScript(command, scriptName)) {
      const index = consumeEnvironmentAssignments(segment, scriptName);
      if (segment[index] === "npm" && segment[index + 1] === "run") {
        if (segment.length !== index + 3) {
          throw new Error(
            `${scriptName} has malformed npm invocation: ${segment.slice(index).join(" ")}; use 'npm run <script>' with no positional script arguments`,
          );
        }
        const child = segment[index + 2];
        const lifecycle = `pre${child}`;
        if (packageManifest.scripts?.[lifecycle] && !child.startsWith("pre")) {
          visit(lifecycle, false);
        }
        visit(child, true);
        if (!child.startsWith("pre") && !child.startsWith("post")) visit(`post${child}`, false);
      } else {
        for (const file of collectDirectTestFiles(segment, scriptName)) files.add(file);
        const direct = segment.slice(index);
        if (
          (direct[0] === "node" && direct[1] !== "--test") ||
          direct[0] === "esbuild" ||
          direct[0] === "vite"
        )
          builds.push(direct);
      }
    }
    filesByScript.set(scriptName, files);
  };

  for (const sourceScript of sourceNames) {
    visit(sourceScript, true);
    if (!sourceScript.startsWith("pre") && !sourceScript.startsWith("post"))
      visit(`post${sourceScript}`, false);
  }
  const files = new Map();
  for (const [scriptName, scriptFiles] of filesByScript) {
    for (const file of scriptFiles) {
      const owners = files.get(file) ?? new Set();
      owners.add(scriptName);
      files.set(file, owners);
    }
  }
  return { files, visited: [...visited].sort(), filesByScript, builds };
}

function flattenLaneFiles(registry) {
  const lanes = registry.lanes ?? [];
  const files = new Map();
  for (const lane of lanes) {
    if (!lane || typeof lane.name !== "string" || !Array.isArray(lane.files)) {
      throw new Error("Every CI unit lane needs a name and files array");
    }
    for (const file of lane.files) {
      if (typeof file !== "string") throw new Error(`Invalid file in lane ${lane.name}`);
      const owners = files.get(file) ?? [];
      owners.push(lane.name);
      files.set(file, owners);
    }
  }
  return files;
}

export function registryPreservedFiles(registry, packageManifest = readPackageManifest()) {
  const files = new Map();
  for (const entry of registry.preserved ?? []) {
    if (!entry || typeof entry.id !== "string" || !Array.isArray(entry.command)) {
      throw new Error("Every preserved CI command needs an id and command array");
    }
    if (!Array.isArray(entry.sourceScripts)) continue;
    const source = collectSourceTests({ packageManifest, sourceScripts: entry.sourceScripts });
    for (const [file, owners] of source.files) {
      const existing = files.get(file) ?? [];
      files.set(file, [...existing, `${entry.id} (${[...owners].join(", ")})`]);
    }
  }
  return files;
}

function assertUniqueIds(entries, label) {
  const seen = new Set();
  const duplicates = new Set();
  for (const entry of entries ?? []) {
    if (seen.has(entry?.id)) duplicates.add(entry.id);
    seen.add(entry?.id);
  }
  if (duplicates.size > 0) {
    throw new Error(`Duplicate ${label} ids: ${[...duplicates].sort().join(", ")}`);
  }
}

let cachedParseAllDocuments = null;

/**
 * Lazily loads `yaml` only when workflow validation runs so pre-`npm ci`
 * scripts (`ci-changes.mjs`, `ci-select-tests.mjs`) can import `readRegistry`
 * and `PROJECT_ROOT` without `node_modules` installed.
 */
function parseWorkflowDocuments(workflows) {
  if (!cachedParseAllDocuments) {
    const require = createRequire(import.meta.url);
    ({ parseAllDocuments: cachedParseAllDocuments } = require("yaml"));
  }
  const parsedDocs = [];
  for (const doc of cachedParseAllDocuments(workflows)) {
    if (doc.errors.length > 0) {
      throw new Error(`Invalid workflow YAML: ${doc.errors[0].message}`);
    }
    const parsed = doc.toJS();
    if (parsed && typeof parsed === "object") {
      parsedDocs.push(parsed);
    }
  }
  return parsedDocs;
}

function toActionsBoolean(value) {
  if (value === null || value === false || value === 0 || value === "") return false;
  if (typeof value === "number" && Number.isNaN(value)) return false;
  return true;
}

function toActionsNumber(value) {
  if (value === null || value === false || value === "") return 0;
  if (value === true) return 1;
  if (typeof value === "number") return value;
  const parsed = Number(value);
  return Number.isNaN(parsed) ? Number.NaN : parsed;
}

function actionsEquals(left, right) {
  if (typeof left === "string" && typeof right === "string") {
    return left.toLowerCase() === right.toLowerCase();
  }
  if (typeof left === typeof right) {
    return left === right;
  }
  return toActionsNumber(left) === toActionsNumber(right);
}

function tokenizeActionsExpression(source) {
  const tokens = [];
  let i = 0;
  while (i < source.length) {
    const ch = source[i];
    if (/\s/u.test(ch)) {
      i += 1;
      continue;
    }
    const two = source.slice(i, i + 2);
    if (
      two === "&&" ||
      two === "||" ||
      two === "==" ||
      two === "!=" ||
      two === "<=" ||
      two === ">="
    ) {
      tokens.push({ type: "op", value: two });
      i += 2;
      continue;
    }
    if ("!<>()[],.*-".includes(ch)) {
      tokens.push({ type: "op", value: ch });
      i += 1;
      continue;
    }
    if (ch === "'") {
      let value = "";
      i += 1;
      while (i < source.length) {
        if (source[i] === "'") {
          if (source[i + 1] === "'") {
            value += "'";
            i += 2;
            continue;
          }
          i += 1;
          break;
        }
        value += source[i];
        i += 1;
      }
      tokens.push({ type: "string", value });
      continue;
    }
    if (/\d/u.test(ch)) {
      const match = /^(?:0x[0-9a-f]+|\d+(?:\.\d+)?(?:e[+-]?\d+)?)/iu.exec(source.slice(i));
      if (!match) return null;
      tokens.push({ type: "number", value: Number(match[0]) });
      i += match[0].length;
      continue;
    }
    if (/[A-Za-z_]/u.test(ch)) {
      const match = /^[A-Za-z_][A-Za-z0-9_-]*/u.exec(source.slice(i));
      if (!match) return null;
      tokens.push({ type: "ident", value: match[0] });
      i += match[0].length;
      continue;
    }
    return null;
  }
  return tokens;
}

/**
 * Statically evaluates a GitHub Actions expression.
 * When `assumePassingStatus` is true (used for `if:` conditions), status-check
 * functions are evaluated under a normal passing run (`success()` / `always()`
 * true; `failure()` / `cancelled()` false). When false (used for
 * `continue-on-error`), status-check functions remain runtime-dependent.
 * Returns `{ known: true, value }` when statically decidable, or
 * `{ known: false }` when runtime-dependent.
 */
function evaluateStaticActionsExpression(condition, { assumePassingStatus = true } = {}) {
  if (condition === undefined) return { known: true, value: true };
  if (condition === null || typeof condition === "boolean" || typeof condition === "number") {
    return { known: true, value: condition };
  }
  if (typeof condition !== "string") return { known: false };

  let expr = condition.trim();
  if (expr.length === 0) return { known: true, value: false };
  if (expr.startsWith("${{") && expr.endsWith("}}")) {
    const inner = expr.slice(3, -2);
    if (!inner.includes("}}")) {
      expr = inner.trim();
    }
  }
  if (expr.length === 0) return { known: true, value: false };

  const tokens = tokenizeActionsExpression(expr);
  if (!tokens || tokens.length === 0) return { known: false };

  let pos = 0;
  const peek = () => tokens[pos] ?? null;
  const consume = () => tokens[pos++] ?? null;

  const parseOr = () => {
    let left = parseAnd();
    while (peek()?.type === "op" && peek().value === "||") {
      consume();
      const right = parseAnd();
      if (left.known && toActionsBoolean(left.value)) {
        left = { known: true, value: left.value };
      } else if (right.known && toActionsBoolean(right.value)) {
        left = { known: true, value: right.value };
      } else if (left.known && right.known) {
        left = { known: true, value: false };
      } else {
        left = { known: false };
      }
    }
    return left;
  };

  const parseAnd = () => {
    let left = parseEquality();
    while (peek()?.type === "op" && peek().value === "&&") {
      consume();
      const right = parseEquality();
      if (left.known && !toActionsBoolean(left.value)) {
        left = { known: true, value: false };
      } else if (right.known && !toActionsBoolean(right.value)) {
        left = { known: true, value: false };
      } else if (left.known && right.known) {
        left = { known: true, value: right.value };
      } else {
        left = { known: false };
      }
    }
    return left;
  };

  const parseEquality = () => {
    let left = parseRelational();
    while (peek()?.type === "op" && (peek().value === "==" || peek().value === "!=")) {
      const op = consume().value;
      const right = parseRelational();
      if (left.known && right.known) {
        const equal = actionsEquals(left.value, right.value);
        left = { known: true, value: op === "==" ? equal : !equal };
      } else {
        left = { known: false };
      }
    }
    return left;
  };

  const parseRelational = () => {
    let left = parseUnary();
    while (
      peek()?.type === "op" &&
      (peek().value === "<" ||
        peek().value === "<=" ||
        peek().value === ">" ||
        peek().value === ">=")
    ) {
      const op = consume().value;
      const right = parseUnary();
      if (left.known && right.known) {
        const a = toActionsNumber(left.value);
        const b = toActionsNumber(right.value);
        const result = op === "<" ? a < b : op === "<=" ? a <= b : op === ">" ? a > b : a >= b;
        left = { known: true, value: result };
      } else {
        left = { known: false };
      }
    }
    return left;
  };

  const parseUnary = () => {
    if (peek()?.type === "op" && peek().value === "!") {
      consume();
      const operand = parseUnary();
      return operand.known
        ? { known: true, value: !toActionsBoolean(operand.value) }
        : { known: false };
    }
    if (peek()?.type === "op" && peek().value === "-") {
      consume();
      const operand = parseUnary();
      return operand.known
        ? { known: true, value: -toActionsNumber(operand.value) }
        : { known: false };
    }
    return parsePostfix();
  };

  const parsePostfix = () => {
    let result = parsePrimary();
    while (peek()?.type === "op" && (peek().value === "." || peek().value === "[")) {
      const op = consume().value;
      if (op === ".") {
        if (peek()?.type === "ident" || (peek()?.type === "op" && peek().value === "*")) {
          consume();
        }
        result = { known: false };
      } else {
        parseOr();
        if (peek()?.type === "op" && peek().value === "]") consume();
        result = { known: false };
      }
    }
    return result;
  };

  const parsePrimary = () => {
    const tok = peek();
    if (!tok) return { known: false };
    if (tok.type === "string" || tok.type === "number") {
      consume();
      return { known: true, value: tok.value };
    }
    if (tok.type === "op" && tok.value === "(") {
      consume();
      const inner = parseOr();
      if (peek()?.type === "op" && peek().value === ")") consume();
      return inner;
    }
    if (tok.type === "ident") {
      consume();
      const lower = tok.value.toLowerCase();
      if (peek()?.type === "op" && peek().value === "(") {
        consume();
        let argCount = 0;
        while (peek() && !(peek().type === "op" && peek().value === ")")) {
          parseOr();
          argCount += 1;
          if (peek()?.type === "op" && peek().value === ",") consume();
          else break;
        }
        if (peek()?.type === "op" && peek().value === ")") consume();
        if (assumePassingStatus && argCount === 0) {
          if (lower === "failure" || lower === "cancelled") return { known: true, value: false };
          if (lower === "success" || lower === "always") return { known: true, value: true };
        }
        return { known: false };
      }
      if (lower === "true") return { known: true, value: true };
      if (lower === "false") return { known: true, value: false };
      if (lower === "null") return { known: true, value: null };
      return { known: false };
    }
    consume();
    return { known: false };
  };

  const result = parseOr();
  if (pos !== tokens.length) return { known: false };
  return result;
}

function isSkippedWorkflowCondition(condition) {
  const evaluated = evaluateStaticActionsExpression(condition);
  return evaluated.known && !toActionsBoolean(evaluated.value);
}

function isContinueOnErrorEnabled(node) {
  const value = node?.["continue-on-error"];
  if (value === undefined) return false;
  if (typeof value === "boolean") return value;
  if (typeof value !== "string") return true;

  const trimmed = value.trim();
  if (/^false$/iu.test(trimmed)) return false;
  if (trimmed.startsWith("${{") && trimmed.endsWith("}}")) {
    const inner = trimmed.slice(3, -2);
    if (!inner.includes("}}")) {
      const evaluated = evaluateStaticActionsExpression(trimmed, { assumePassingStatus: false });
      return !evaluated.known || toActionsBoolean(evaluated.value);
    }
  }
  return true;
}

const SHELL_CONTROL_OPENERS = new Set(["if", "for", "while", "until", "case"]);
const SHELL_CONTROL_CLOSERS = new Set(["fi", "done", "esac"]);
const SHELL_CLAUSE_KEYWORDS = new Set(["then", "elif", "else", "do"]);

function updateErrexitState(args, currentDisabled) {
  let disabled = currentDisabled;
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === "--") break;
    if (arg === "+o" && args[i + 1] === "errexit") {
      disabled = true;
      i += 1;
      continue;
    }
    if (arg === "-o" && args[i + 1] === "errexit") {
      disabled = false;
      i += 1;
      continue;
    }
    if (/^\+[A-Za-z]*e[A-Za-z]*$/u.test(arg)) {
      disabled = true;
      continue;
    }
    if (/^-[A-Za-z]*e[A-Za-z]*$/u.test(arg)) {
      disabled = false;
    }
  }
  return disabled;
}

function consumeCommandSubstitution(source, startIndex) {
  let cursor = startIndex + 2;
  let depth = 1;
  while (cursor < source.length && depth > 0) {
    const ch = source[cursor];
    if (ch === "\\") {
      cursor += 2;
      continue;
    }
    if (ch === "'") {
      cursor += 1;
      while (cursor < source.length && source[cursor] !== "'") cursor += 1;
      if (source[cursor] === "'") cursor += 1;
      continue;
    }
    if (ch === '"') {
      cursor += 1;
      while (cursor < source.length && source[cursor] !== '"') {
        if (source[cursor] === "\\") {
          cursor += 2;
          continue;
        }
        if (source[cursor] === "$" && source[cursor + 1] === "(") {
          cursor = consumeCommandSubstitution(source, cursor);
          continue;
        }
        cursor += 1;
      }
      if (source[cursor] === '"') cursor += 1;
      continue;
    }
    if (ch === "$" && source[cursor + 1] === "(") {
      cursor = consumeCommandSubstitution(source, cursor);
      continue;
    }
    if (ch === "(") depth += 1;
    else if (ch === ")") depth -= 1;
    cursor += 1;
  }
  return cursor;
}

/**
 * Extracts shell command segments from a GitHub Actions `step.run` script.
 * Strips `#` comments and heredoc bodies, respects quotes/escapes/`$(...)`/backticks,
 * and marks segments in `&&`/`||` lists, pipelines (`|`), background (`&`),
 * subshells (`(...)`), brace groups (`{ ... }`), shell conditionals (`if`,
 * `for`, `while`, `until`, `case`), unreachable commands after `exit`/`return`/`exec`,
 * and commands run under `set +e` as `unconditional: false`.
 */
function extractWorkflowShellSegments(runSource) {
  const segments = [];
  let listSegments = [];
  let listHasOperator = false;
  let pendingBinaryOp = false;
  let current = [];
  let token = "";
  let controlDepth = 0;
  let parenDepth = 0;
  let braceDepth = 0;
  let terminated = false;
  let errexitDisabled = false;
  const pendingHeredocs = [];
  let index = 0;

  const pushToken = () => {
    if (token.length > 0) {
      current.push(token);
      token = "";
    }
  };

  const pushSegment = () => {
    pushToken();
    while (current.length > 0) {
      if (SHELL_CLAUSE_KEYWORDS.has(current[0])) {
        current.shift();
        continue;
      }
      if (current[0] === "{") {
        braceDepth += 1;
        current.shift();
        continue;
      }
      if (current[0] === "}") {
        braceDepth = Math.max(0, braceDepth - 1);
        current.shift();
        continue;
      }
      if (SHELL_CONTROL_CLOSERS.has(current[0])) {
        controlDepth = Math.max(0, controlDepth - 1);
        current.shift();
        continue;
      }
      break;
    }
    if (current.length === 0) return;

    let closesBraceAfter = false;
    let opensBraceAfter = false;
    if (current[current.length - 1] === "{") {
      current.pop();
      opensBraceAfter = true;
    } else if (current[current.length - 1] === "}") {
      current.pop();
      closesBraceAfter = true;
    }

    if (current.length > 0 && SHELL_CONTROL_OPENERS.has(current[0])) {
      controlDepth += 1;
      current = [];
      if (opensBraceAfter) braceDepth += 1;
      if (closesBraceAfter) braceDepth = Math.max(0, braceDepth - 1);
      return;
    }

    const baseUnconditional =
      controlDepth === 0 && parenDepth === 0 && braceDepth === 0 && !terminated && !errexitDisabled;

    if (current.length > 0) {
      listSegments.push({
        tokens: current,
        baseUnconditional,
      });
    }
    current = [];
    if (opensBraceAfter) braceDepth += 1;
    if (closesBraceAfter) braceDepth = Math.max(0, braceDepth - 1);
  };

  const flushList = () => {
    for (const entry of listSegments) {
      const unconditional = entry.baseUnconditional && !listHasOperator;
      segments.push({
        tokens: entry.tokens,
        unconditional,
      });
      if (unconditional) {
        const { index: cmdIndex } = splitEnvironmentAssignments(entry.tokens);
        const cmd = entry.tokens.slice(cmdIndex);
        if (cmd[0] === "exit" || cmd[0] === "return" || cmd[0] === "exec") {
          terminated = true;
        } else if (cmd[0] === "set") {
          errexitDisabled = updateErrexitState(cmd.slice(1), errexitDisabled);
        }
      }
    }
    listSegments = [];
    listHasOperator = false;
  };

  const consumePendingHeredocs = () => {
    while (pendingHeredocs.length > 0 && index < runSource.length) {
      const { delimiter, stripTabs } = pendingHeredocs.shift();
      while (index < runSource.length) {
        const lineEnd = runSource.indexOf("\n", index);
        const rawLine = lineEnd === -1 ? runSource.slice(index) : runSource.slice(index, lineEnd);
        index = lineEnd === -1 ? runSource.length : lineEnd + 1;
        const normalized = (stripTabs ? rawLine.replace(/^\t+/u, "") : rawLine).replace(/\r$/u, "");
        if (normalized === delimiter) break;
      }
    }
  };

  while (index < runSource.length) {
    const ch = runSource[index];
    const next = runSource[index + 1];

    if (ch === "\\") {
      if (next === "\n") {
        index += 2;
        continue;
      }
      if (next === "\r" && runSource[index + 2] === "\n") {
        index += 3;
        continue;
      }
      pendingBinaryOp = false;
      token += next ?? "";
      index += 2;
      continue;
    }

    if (ch === "'") {
      pendingBinaryOp = false;
      index += 1;
      while (index < runSource.length && runSource[index] !== "'") {
        token += runSource[index];
        index += 1;
      }
      if (runSource[index] === "'") index += 1;
      continue;
    }

    if (ch === '"') {
      pendingBinaryOp = false;
      index += 1;
      while (index < runSource.length && runSource[index] !== '"') {
        if (runSource[index] === "\\") {
          if (runSource[index + 1] === "\n") {
            index += 2;
            continue;
          }
          token += runSource[index + 1] ?? "";
          index += 2;
          continue;
        }
        if (runSource[index] === "$" && runSource[index + 1] === "(") {
          const endSub = consumeCommandSubstitution(runSource, index);
          token += runSource.slice(index, endSub);
          index = endSub;
          continue;
        }
        token += runSource[index];
        index += 1;
      }
      if (runSource[index] === '"') index += 1;
      continue;
    }

    if (ch === "`") {
      pendingBinaryOp = false;
      token += "`";
      index += 1;
      while (index < runSource.length && runSource[index] !== "`") {
        if (runSource[index] === "\\") {
          token += runSource.slice(index, index + 2);
          index += 2;
          continue;
        }
        token += runSource[index];
        index += 1;
      }
      if (runSource[index] === "`") {
        token += "`";
        index += 1;
      }
      continue;
    }

    if (ch === "$" && next === "(") {
      pendingBinaryOp = false;
      const endSub = consumeCommandSubstitution(runSource, index);
      token += runSource.slice(index, endSub);
      index = endSub;
      continue;
    }

    if (ch === "#" && token.length === 0) {
      while (index < runSource.length && runSource[index] !== "\n") index += 1;
      continue;
    }

    if (ch === "\n") {
      pushSegment();
      if (!pendingBinaryOp) {
        flushList();
      }
      index += 1;
      consumePendingHeredocs();
      continue;
    }

    if (/\s/u.test(ch)) {
      pushToken();
      index += 1;
      continue;
    }

    if (ch === ";") {
      pushSegment();
      flushList();
      pendingBinaryOp = false;
      index += 1;
      continue;
    }

    if (ch === "(") {
      pushSegment();
      pendingBinaryOp = false;
      parenDepth += 1;
      index += 1;
      continue;
    }

    if (ch === ")") {
      pushSegment();
      pendingBinaryOp = false;
      parenDepth = Math.max(0, parenDepth - 1);
      index += 1;
      continue;
    }

    if (ch === "&" && next === "&") {
      pushSegment();
      listHasOperator = true;
      pendingBinaryOp = true;
      index += 2;
      continue;
    }

    if (ch === "|" && next === "|") {
      pushSegment();
      listHasOperator = true;
      pendingBinaryOp = true;
      index += 2;
      continue;
    }

    if (ch === "|") {
      pushSegment();
      listHasOperator = true;
      pendingBinaryOp = true;
      index += 1;
      continue;
    }

    if (ch === "<" && next === "<" && runSource[index + 2] !== "<") {
      pushToken();
      pendingBinaryOp = false;
      index += 2;
      let stripTabs = false;
      if (runSource[index] === "-") {
        stripTabs = true;
        index += 1;
      }
      while (index < runSource.length && (runSource[index] === " " || runSource[index] === "\t")) {
        index += 1;
      }
      let delimiter = "";
      while (index < runSource.length && !/[\s;|&<>()]/u.test(runSource[index])) {
        if (runSource[index] === "'" || runSource[index] === '"') {
          const quote = runSource[index];
          index += 1;
          while (index < runSource.length && runSource[index] !== quote) {
            delimiter += runSource[index];
            index += 1;
          }
          if (runSource[index] === quote) index += 1;
          continue;
        }
        if (runSource[index] === "\\") {
          delimiter += runSource[index + 1] ?? "";
          index += 2;
          continue;
        }
        delimiter += runSource[index];
        index += 1;
      }
      if (delimiter.length > 0) {
        pendingHeredocs.push({ delimiter, stripTabs });
      }
      continue;
    }

    if (ch === ">" || ch === "<") {
      if (/^\d+$/u.test(token)) token = "";
      else pushToken();
      pendingBinaryOp = false;
      if (runSource.startsWith("<<<", index)) index += 3;
      else if (next === ">" || next === "<" || next === "&") index += 2;
      else index += 1;
      continue;
    }

    if (ch === "&") {
      pushSegment();
      listHasOperator = true;
      flushList();
      pendingBinaryOp = false;
      index += 1;
      continue;
    }

    pendingBinaryOp = false;
    token += ch;
    index += 1;
  }

  pushSegment();
  flushList();
  return segments;
}

function extractNpmRunScriptName(tokens) {
  if (tokens[0] !== "npm") return null;
  if (tokens[1] !== "run" && tokens[1] !== "run-script") return null;
  const scriptName = tokens[2];
  if (typeof scriptName !== "string" || scriptName.length === 0 || scriptName.startsWith("-")) {
    return null;
  }
  if (tokens.length > 3 && tokens[3] !== "--") {
    return null;
  }
  return scriptName;
}

export function runnerLabelToPlatform(runner) {
  if (typeof runner !== "string") return null;
  const trimmed = runner.trim().toLowerCase();
  if (trimmed.startsWith("macos-") || trimmed.startsWith("xcode-")) return "darwin";
  if (trimmed.startsWith("ubuntu-") || trimmed.startsWith("linux")) return "linux";
  return null;
}

function extractJobPlatforms(job) {
  const platforms = new Set();
  const rawRunsOn = job?.["runs-on"];
  const runners = Array.isArray(rawRunsOn) ? rawRunsOn : [rawRunsOn];
  for (const runner of runners) {
    if (typeof runner !== "string") continue;
    const direct = runnerLabelToPlatform(runner);
    if (direct) {
      platforms.add(direct);
      continue;
    }
    if (/\bmatrix\.runner\b/u.test(runner)) {
      const matrix = job?.strategy?.matrix;
      if (Array.isArray(matrix?.include)) {
        for (const entry of matrix.include) {
          const mapped = runnerLabelToPlatform(entry?.runner);
          if (mapped) platforms.add(mapped);
        }
      }
      if (Array.isArray(matrix?.runner)) {
        for (const entry of matrix.runner) {
          const mapped = runnerLabelToPlatform(entry);
          if (mapped) platforms.add(mapped);
        }
      }
    }
    for (const literal of runner.matchAll(/['"](macos-[^'"]+|ubuntu-[^'"]+)['"]/giu)) {
      const mapped = runnerLabelToPlatform(literal[1]);
      if (mapped) platforms.add(mapped);
    }
  }
  return platforms;
}

function extractInvocationAreas(parsedDoc, job, step) {
  const areas = new Set();
  const combinedIf = `${String(job?.if ?? "")}\n${String(step?.if ?? "")}`;
  for (const match of combinedIf.matchAll(
    /\bneeds\.changes\.outputs\.([a-z0-9-]+)\s*==\s*['"]true['"]/giu,
  )) {
    areas.add(match[1].toLowerCase());
  }
  if (areas.size === 0) {
    const workflowName = String(parsedDoc?.name ?? "").trim();
    if (/\bRELEASES_ENABLED\b/u.test(combinedIf) || workflowName === "Release desktop") {
      areas.add("release");
    } else if (workflowName === "Build Linux installers") {
      areas.add("linux");
    } else if (workflowName === "Build keyed server bundle") {
      areas.add("cli");
    } else {
      areas.add("always");
    }
  }
  return areas;
}

function collectInvokedWorkflowNpmScripts(workflowDocs) {
  const invoked = new Map();
  for (const parsed of workflowDocs) {
    for (const job of Object.values(parsed?.jobs ?? {})) {
      if (isSkippedWorkflowCondition(job?.if) || isContinueOnErrorEnabled(job)) continue;
      // Platform inference is job-wide: a step gated on runner.os still inherits
      // every platform from its job. No workflowScript runs from such a step;
      // narrow per step if one is added.
      const jobPlatforms = extractJobPlatforms(job);
      for (const step of job?.steps ?? []) {
        if (isSkippedWorkflowCondition(step?.if) || isContinueOnErrorEnabled(step)) continue;
        if (typeof step?.run !== "string") continue;
        const stepAreas = extractInvocationAreas(parsed, job, step);
        for (const segment of extractWorkflowShellSegments(step.run)) {
          if (!segment.unconditional) continue;
          const { index } = splitEnvironmentAssignments(segment.tokens);
          const scriptName = extractNpmRunScriptName(segment.tokens.slice(index));
          if (!scriptName) continue;
          let info = invoked.get(scriptName);
          if (!info) {
            info = { platforms: new Set(), areas: new Set() };
            invoked.set(scriptName, info);
          }
          for (const platform of jobPlatforms) info.platforms.add(platform);
          for (const area of stepAreas) info.areas.add(area);
        }
      }
    }
  }
  return invoked;
}

function extractDirectSmokeScript(segment, index, root) {
  const executable = segment[index];
  if (executable !== "node" && executable !== "tsx") return null;
  if (segment[index + 1] === "--test") return null;
  const flagsWithValue = new Set([
    "--import",
    "-r",
    "--require",
    "--loader",
    "--conditions",
    "-C",
    "--tsconfig",
  ]);
  for (let i = index + 1; i < segment.length; i += 1) {
    const token = segment[i];
    if (token === "-e" || token === "--eval" || token === "-p" || token === "--print") {
      return null;
    }
    if (flagsWithValue.has(token)) {
      i += 1;
      continue;
    }
    if (token.startsWith("-")) continue;
    const normalized = token.replace(/^\.\//u, "").replaceAll(path.sep, "/");
    if (SMOKE_SCRIPT_PATTERN.test(normalized) && existsSync(path.join(root, normalized))) {
      return normalized;
    }
    return null;
  }
  return null;
}

/**
 * Audits workflowScripts entries in scripts/ci-test-registry.json:
 * - Every entry must exist in root package.json and appear as an executed
 *   `npm run <script>` command in a non-failure workflow step.
 * - Every entry must declare `platforms` and `areas` matching the parsed
 *   workflow `runs-on` platforms and `if` gates.
 * - Any `tsx --test` / `node --test` segments or direct smoke script runs
 *   reachable from workflowScripts contribute their files to `workflowFiles`.
 * - Reachable `swift test`, `swift build`, and `node scripts/build-*.mjs --required`
 *   segments are returned so Swift manifest targets can be verified against
 *   workflow-invoked scripts.
 */
function collectWorkflowScriptCoverage(
  registry,
  packageManifest,
  invokedWorkflowScripts,
  root = PROJECT_ROOT,
) {
  const entries = registry.workflowScripts ?? [];
  const declared = new Set();
  const entriesByScript = new Map();
  for (const entry of entries) {
    if (
      !entry ||
      typeof entry.script !== "string" ||
      typeof entry.reason !== "string" ||
      entry.reason.trim().length === 0
    ) {
      throw new Error("Every workflow script entry needs a script and reason");
    }
    if (declared.has(entry.script)) {
      throw new Error(`Duplicate workflow script entry: ${entry.script}`);
    }
    declared.add(entry.script);
    entriesByScript.set(entry.script, entry);
    if (typeof packageManifest.scripts?.[entry.script] !== "string") {
      throw new Error(`Workflow script is missing from package.json: ${entry.script}`);
    }
    if (!invokedWorkflowScripts.has(entry.script)) {
      throw new Error(`Workflow script is not invoked by any workflow: ${entry.script}`);
    }
  }

  for (const entry of entries) {
    if (!Array.isArray(entry.platforms) || entry.platforms.length === 0) {
      throw new Error(`Workflow script entry must declare non-empty platforms: ${entry.script}`);
    }
    const declaredPlatforms = new Set();
    for (const platform of entry.platforms) {
      if (typeof platform !== "string" || !VALID_WORKFLOW_PLATFORMS.has(platform)) {
        throw new Error(
          `Workflow script ${entry.script} declares invalid platform: ${JSON.stringify(platform)}`,
        );
      }
      if (declaredPlatforms.has(platform)) {
        throw new Error(`Workflow script ${entry.script} declares duplicate platform: ${platform}`);
      }
      declaredPlatforms.add(platform);
    }
    if (!Array.isArray(entry.areas) || entry.areas.length === 0) {
      throw new Error(`Workflow script entry must declare non-empty areas: ${entry.script}`);
    }
    const declaredAreas = new Set();
    for (const area of entry.areas) {
      if (typeof area !== "string" || !VALID_WORKFLOW_AREAS.has(area)) {
        throw new Error(
          `Workflow script ${entry.script} declares invalid area: ${JSON.stringify(area)}`,
        );
      }
      if (declaredAreas.has(area)) {
        throw new Error(`Workflow script ${entry.script} declares duplicate area: ${area}`);
      }
      declaredAreas.add(area);
    }
    const observed = invokedWorkflowScripts.get(entry.script);
    const expectedPlatforms = [...observed.platforms].sort();
    const actualPlatforms = [...declaredPlatforms].sort();
    if (!isDeepStrictEqual(actualPlatforms, expectedPlatforms)) {
      throw new Error(
        `Workflow script ${entry.script} platforms mismatch: declared=${JSON.stringify(actualPlatforms)}, observed=${JSON.stringify(expectedPlatforms)}`,
      );
    }
    const expectedAreas = [...observed.areas].sort();
    const actualAreas = [...declaredAreas].sort();
    if (!isDeepStrictEqual(actualAreas, expectedAreas)) {
      throw new Error(
        `Workflow script ${entry.script} areas mismatch: declared=${JSON.stringify(actualAreas)}, observed=${JSON.stringify(expectedAreas)}`,
      );
    }
  }

  const visited = new Set();
  const files = new Set();
  const filesByScript = new Map();
  const scriptsByFile = new Map();
  const segmentsByScript = new Map();

  const visit = (scriptName, required, active = new Set()) => {
    if (filesByScript.has(scriptName)) return filesByScript.get(scriptName);
    if (active.has(scriptName)) return new Set();
    const command = packageManifest.scripts?.[scriptName];
    if (typeof command !== "string") {
      if (required) throw new Error(`Referenced package script is missing: ${scriptName}`);
      return new Set();
    }
    visited.add(scriptName);
    active.add(scriptName);
    const scriptFiles = new Set();
    const segments = tokenizeScript(command, scriptName);
    segmentsByScript.set(scriptName, segments);
    for (const segment of segments) {
      const { index } = splitEnvironmentAssignments(segment);
      const executable = segment[index];
      if (!executable) continue;
      if (executable === "npm" && segment[index + 1] === "run") {
        if (segment.length !== index + 3) {
          throw new Error(
            `${scriptName} has malformed npm invocation: ${segment.slice(index).join(" ")}; use 'npm run <script>' with no positional script arguments`,
          );
        }
        const child = segment[index + 2];
        const preHook = `pre${child}`;
        if (packageManifest.scripts?.[preHook] && !child.startsWith("pre")) {
          for (const file of visit(preHook, false, active)) scriptFiles.add(file);
        }
        for (const file of visit(child, true, active)) scriptFiles.add(file);
        if (!child.startsWith("pre") && !child.startsWith("post")) {
          for (const file of visit(`post${child}`, false, active)) scriptFiles.add(file);
        }
        continue;
      }
      if ((executable === "tsx" || executable === "node") && segment[index + 1] === "--test") {
        const directFiles = [];
        for (const argument of segment.slice(index + 2)) {
          if (argument.startsWith("--")) {
            throw new Error(`${scriptName} uses an unregistered test flag: ${argument}`);
          }
          directFiles.push(...expandTestPath(argument, scriptName, root));
        }
        if (directFiles.length === 0) {
          throw new Error(`${scriptName} has a test runner command without test files`);
        }
        for (const file of directFiles) scriptFiles.add(file);
        continue;
      }
      const smokeScript = extractDirectSmokeScript(segment, index, root);
      if (smokeScript) {
        scriptFiles.add(smokeScript);
      }
    }
    active.delete(scriptName);
    filesByScript.set(scriptName, scriptFiles);
    return scriptFiles;
  };

  for (const entry of entries) {
    const entryFiles = new Set();
    const preHook = `pre${entry.script}`;
    if (packageManifest.scripts?.[preHook] && !entry.script.startsWith("pre")) {
      for (const file of visit(preHook, false)) entryFiles.add(file);
    }
    for (const file of visit(entry.script, true)) entryFiles.add(file);
    if (!entry.script.startsWith("pre") && !entry.script.startsWith("post")) {
      for (const file of visit(`post${entry.script}`, false)) entryFiles.add(file);
    }
    for (const file of entryFiles) {
      files.add(file);
      let owners = scriptsByFile.get(file);
      if (!owners) {
        owners = new Set();
        scriptsByFile.set(file, owners);
      }
      owners.add(entry.script);
    }
  }

  return {
    declaredScripts: declared,
    entriesByScript,
    visitedScripts: visited,
    files,
    filesByScript,
    scriptsByFile,
    segmentsByScript,
  };
}

/**
 * True only when the helper module's executable code calls
 * `buildSwiftHelperApp(...)`. Parsing the module (instead of scanning text)
 * keeps comments, strings, template and regular-expression literals from
 * satisfying the coverage gate; unparsable sources fail closed.
 */
let cachedParseAcorn = null;

function invokesSharedSwiftHelperBuild(scriptSource) {
  // Loaded lazily, like `yaml`, so pre-`npm ci` jobs can import this module.
  if (!cachedParseAcorn) {
    const require = createRequire(import.meta.url);
    ({ parse: cachedParseAcorn } = require("acorn"));
  }
  let program;
  try {
    program = cachedParseAcorn(scriptSource, { ecmaVersion: "latest", sourceType: "module" });
  } catch {
    return false;
  }
  const pending = [program];
  while (pending.length > 0) {
    const node = pending.pop();
    if (!node || typeof node.type !== "string") continue;
    if (
      (node.type === "CallExpression" || node.type === "NewExpression") &&
      node.callee.type === "Identifier" &&
      node.callee.name === "buildSwiftHelperApp"
    ) {
      return true;
    }
    for (const value of Object.values(node)) {
      if (Array.isArray(value)) {
        for (const child of value) if (child && typeof child.type === "string") pending.push(child);
      } else if (value && typeof value.type === "string") {
        pending.push(value);
      }
    }
  }
  return false;
}

function parseSwiftHelperBuildScript(scriptSource, scriptPath) {
  const packageJoin = scriptSource.match(
    /packagePath\s*=\s*path\.join\(\s*projectRoot\s*,\s*["']native["']\s*,\s*["']([^"']+)["']\s*\)/u,
  );
  const directPackage = scriptSource.match(/--package-path["']?\s*,\s*["']([^"']+)["']/u);
  const packagePath = packageJoin ? `native/${packageJoin[1]}` : (directPackage?.[1] ?? null);
  const productConst = scriptSource.match(/const\s+product\s*=\s*["']([^"']+)["']/u);
  const targetConst = scriptSource.match(/const\s+target\s*=\s*["']([^"']+)["']/u);
  if (!packagePath || (!productConst && !targetConst)) {
    throw new Error(
      `Unable to determine Swift packagePath and product/target in helper script: ${scriptPath}`,
    );
  }
  return {
    packagePath: packagePath.replaceAll("\\", "/"),
    product: productConst?.[1] ?? null,
    target: targetConst?.[1] ?? null,
  };
}

function validateSwiftPackages({
  swiftPackages,
  workflowCoverage,
  registry,
  root = PROJECT_ROOT,
  helperScriptSources,
}) {
  const testedPackages = new Map();
  const builtProductsByPackage = new Map();
  const builtTargetsByPackage = new Map();

  const recordBuiltProduct = (pkgPath, product) => {
    const set = builtProductsByPackage.get(pkgPath) ?? new Set();
    set.add(product);
    builtProductsByPackage.set(pkgPath, set);
  };
  const recordBuiltTarget = (pkgPath, target) => {
    const set = builtTargetsByPackage.get(pkgPath) ?? new Set();
    set.add(target);
    builtTargetsByPackage.set(pkgPath, set);
  };

  for (const segments of workflowCoverage.segmentsByScript.values()) {
    for (const segment of segments) {
      const { index } = splitEnvironmentAssignments(segment);
      let tokens = segment.slice(index);
      if (tokens[0] === "node" && tokens[1] === "scripts/run-with-apple-developer-tools.mjs") {
        tokens = tokens.slice(2);
      }
      if (tokens[0] === "xcrun") {
        tokens = tokens.slice(1);
      }
      if (tokens[0] === "swift" && (tokens[1] === "test" || tokens[1] === "build")) {
        const subcommand = tokens[1];
        let pkgPath = null;
        let product = null;
        let target = null;
        const filters = [];
        for (let cursor = 2; cursor < tokens.length; cursor += 1) {
          const arg = tokens[cursor];
          if (arg === "--package-path" && tokens[cursor + 1]) {
            pkgPath = tokens[cursor + 1].replaceAll("\\", "/").replace(/\/+$/u, "");
            cursor += 1;
          } else if (arg === "--product" && tokens[cursor + 1]) {
            product = tokens[cursor + 1];
            cursor += 1;
          } else if (arg === "--target" && tokens[cursor + 1]) {
            target = tokens[cursor + 1];
            cursor += 1;
          } else if (arg === "--filter" && tokens[cursor + 1]) {
            filters.push(tokens[cursor + 1]);
            cursor += 1;
          }
        }
        if (pkgPath && subcommand === "test") {
          const existing = testedPackages.get(pkgPath) ?? { unfiltered: false, filters: new Set() };
          if (filters.length === 0) existing.unfiltered = true;
          for (const filter of filters) existing.filters.add(filter);
          testedPackages.set(pkgPath, existing);
        }
        if (pkgPath && subcommand === "build") {
          if (product) recordBuiltProduct(pkgPath, product);
          if (target) recordBuiltTarget(pkgPath, target);
        }
        continue;
      }

      if (
        tokens[0] === "node" &&
        typeof tokens[1] === "string" &&
        tokens[1].startsWith("scripts/build-") &&
        tokens.includes("--required")
      ) {
        const helperRelPath = tokens[1];
        const helperSource =
          helperScriptSources?.[helperRelPath] ??
          (existsSync(path.join(root, helperRelPath))
            ? readFileSync(path.join(root, helperRelPath), "utf8")
            : null);
        if (
          typeof helperSource === "string" &&
          (helperSource.includes('"swift"') ||
            helperSource.includes("'swift'") ||
            invokesSharedSwiftHelperBuild(helperSource))
        ) {
          const parsed = parseSwiftHelperBuildScript(helperSource, helperRelPath);
          if (parsed.product) recordBuiltProduct(parsed.packagePath, parsed.product);
          if (parsed.target) recordBuiltTarget(parsed.packagePath, parsed.target);
        }
      }
    }
  }

  const allTargets = new Set();
  const coveredTargets = new Set();

  for (const pkg of swiftPackages) {
    const pkgPath = pkg.packagePath;
    const testRecord = testedPackages.get(pkgPath);
    const builtProducts = builtProductsByPackage.get(pkgPath) ?? new Set();
    const builtTargets = new Set(builtTargetsByPackage.get(pkgPath) ?? []);

    for (const [productName, mapped] of Object.entries(pkg.productTargets ?? {})) {
      if (builtProducts.has(productName)) {
        for (const targetName of mapped) builtTargets.add(targetName);
      }
    }

    const directlyCovered = new Set();
    const targetMap = new Map(pkg.targets.map((target) => [target.name, target]));

    for (const target of pkg.targets) {
      const id = `${pkgPath}:${target.name}`;
      allTargets.add(id);
      if (target.kind === "testTarget") {
        const covered = Boolean(
          testRecord &&
          (testRecord.unfiltered ||
            [...testRecord.filters].some(
              (pattern) => pattern === target.name || target.name.includes(pattern),
            )),
        );
        if (covered) directlyCovered.add(target.name);
      } else if (target.kind === "executableTarget") {
        if (builtTargets.has(target.name) || builtProducts.has(target.name)) {
          directlyCovered.add(target.name);
        }
      } else if (target.kind === "target" && builtTargets.has(target.name)) {
        directlyCovered.add(target.name);
      }
    }

    const pending = [...directlyCovered];
    const reachable = new Set();
    while (pending.length > 0) {
      const currentName = pending.pop();
      if (reachable.has(currentName)) continue;
      reachable.add(currentName);
      coveredTargets.add(`${pkgPath}:${currentName}`);
      const currentTarget = targetMap.get(currentName);
      for (const dep of currentTarget?.dependencies ?? []) {
        if (targetMap.has(dep) && !reachable.has(dep)) pending.push(dep);
      }
    }
  }

  const manualSwift = new Set();
  for (const entry of registry.manualSwiftTargets ?? []) {
    if (
      !entry ||
      typeof entry.target !== "string" ||
      typeof entry.reason !== "string" ||
      entry.reason.trim().length === 0
    ) {
      throw new Error("Every manualSwiftTargets entry needs a target and reason");
    }
    if (manualSwift.has(entry.target)) {
      throw new Error(`Duplicate manual Swift target: ${entry.target}`);
    }
    if (!allTargets.has(entry.target)) {
      throw new Error(
        `Manual Swift target allowlist references an unknown target: ${entry.target}`,
      );
    }
    manualSwift.add(entry.target);
  }

  const staleSwift = [...manualSwift].filter((target) => coveredTargets.has(target)).sort();
  if (staleSwift.length > 0) {
    throw new Error(
      `Manual Swift target allowlist names targets CI already runs: ${JSON.stringify(staleSwift)}`,
    );
  }

  const unwiredSwift = [...allTargets]
    .filter((target) => !coveredTargets.has(target) && !manualSwift.has(target))
    .sort();
  if (unwiredSwift.length > 0) {
    throw new Error(
      `Swift package targets never run in CI: ${JSON.stringify(unwiredSwift)}; wire a workflow-invoked build/test npm script or allowlist under "manualSwiftTargets" with a reason`,
    );
  }

  return [...allTargets].sort();
}

function collectJobIosUiTests(job, discoveredIosUi, { allowJobContinueOnError = false } = {}) {
  const knownClasses = new Set(discoveredIosUi.classes);
  const knownTests = new Set(discoveredIosUi.tests);
  const covered = new Set();

  if (isSkippedWorkflowCondition(job?.if)) return covered;
  if (!allowJobContinueOnError && isContinueOnErrorEnabled(job)) return covered;
  for (const step of job?.steps ?? []) {
    if (isSkippedWorkflowCondition(step?.if) || isContinueOnErrorEnabled(step)) continue;
    if (typeof step?.run !== "string") continue;
    for (const segment of extractWorkflowShellSegments(step.run)) {
      if (!segment.unconditional) continue;
      const { index } = splitEnvironmentAssignments(segment.tokens);
      let tokens = segment.tokens.slice(index);
      if (tokens[0] === "xcrun") tokens = tokens.slice(1);
      if (tokens[0] !== "xcodebuild") continue;
      if (tokens.includes("-skip-testing:AidenOnTheGoUITests")) continue;
      for (const arg of tokens.slice(1)) {
        const match =
          /^-only-testing:AidenOnTheGoUITests\/([A-Za-z0-9_]+)(?:\/([A-Za-z0-9_]+))?$/u.exec(arg);
        if (!match) continue;
        const [, className, methodName] = match;
        if (!knownClasses.has(className)) {
          throw new Error(
            `Workflow -only-testing references unknown iOS UI test class: ${className}`,
          );
        }
        if (methodName) {
          const testId = `${className}/${methodName}`;
          if (!knownTests.has(testId)) {
            throw new Error(
              `Workflow -only-testing references unknown iOS UI test method: ${testId}`,
            );
          }
          covered.add(testId);
        } else {
          for (const testId of discoveredIosUi.tests) {
            if (testId.startsWith(`${className}/`)) covered.add(testId);
          }
        }
      }
    }
  }
  return covered;
}

function collectShardedJobIosUiTests(job, discoveredIosUi) {
  const covered = new Set();
  if (isSkippedWorkflowCondition(job?.if) || isContinueOnErrorEnabled(job)) return covered;

  const shards = job?.strategy?.matrix?.shard;
  if (
    !Array.isArray(shards) ||
    shards.length === 0 ||
    !shards.every((value, idx) => Number.isInteger(value) && value === idx + 1)
  ) {
    throw new Error(
      'Workflow job "ios-ui" must define consecutive 1-based strategy.matrix.shard integers',
    );
  }

  for (const step of job?.steps ?? []) {
    if (isSkippedWorkflowCondition(step?.if) || isContinueOnErrorEnabled(step)) continue;
    if (typeof step?.run !== "string") continue;

    const invokesShardPlanner =
      step.run.includes("scripts/ci-ios-ui-shards.mjs") &&
      step.run.includes("${{ matrix.shard }}/${{ strategy.job-total }}") &&
      step.run.includes("--args");

    if (!invokesShardPlanner) continue;

    for (const segment of extractWorkflowShellSegments(step.run)) {
      if (!segment.unconditional) continue;
      const { index } = splitEnvironmentAssignments(segment.tokens);
      let tokens = segment.tokens.slice(index);
      if (tokens[0] === "xcrun") tokens = tokens.slice(1);
      if (tokens[0] !== "xcodebuild") continue;
      if (!tokens.includes("test-without-building")) continue;
      if (tokens.includes("-skip-testing:AidenOnTheGoUITests")) continue;
      if (!tokens.includes("-xctestrun")) continue;
      const parallelIndex = tokens.indexOf("-parallel-testing-enabled");
      if (parallelIndex === -1 || tokens[parallelIndex + 1] !== "NO") continue;

      const plannedShards = planIosUiShards(discoveredIosUi.tests, shards.length);
      for (const shardTests of plannedShards) {
        for (const testId of shardTests) {
          if (covered.has(testId)) {
            throw new Error(`Duplicate iOS UI shard assignment for test: ${testId}`);
          }
          covered.add(testId);
        }
      }
    }
  }

  return covered;
}

function collectWorkflowIosUiTests(workflowDocs, discoveredIosUi) {
  let iosUiJob = null;
  let ios27Job = null;

  for (const parsed of workflowDocs) {
    for (const [jobId, job] of Object.entries(parsed?.jobs ?? {})) {
      if (jobId === "ios-ui") iosUiJob = job;
      else if (jobId === "ios-27") ios27Job = job;
    }
  }

  if (!iosUiJob || !ios27Job) {
    throw new Error(
      'Workflows must define both "ios-ui" and "ios-27" jobs to run iOS simulator UI tests',
    );
  }

  const iosUiCovered = collectShardedJobIosUiTests(iosUiJob, discoveredIosUi);
  const ios27Covered = collectJobIosUiTests(ios27Job, discoveredIosUi, {
    allowJobContinueOnError: true,
  });
  if (ios27Covered.size === 0) {
    throw new Error('Workflow job "ios-27" must run at least one iOS UI smoke test');
  }

  return iosUiCovered;
}

function validateIosUiTests({ discoveredIosUi, workflowDocs, registry }) {
  const knownClasses = new Set(discoveredIosUi.classes);
  const knownTests = new Set(discoveredIosUi.tests);
  const workflowCovered = collectWorkflowIosUiTests(workflowDocs, discoveredIosUi);

  const seenManualEntries = new Set();
  const manualMethodMap = new Map();
  for (const entry of registry.manualIosUiTests ?? []) {
    if (
      !entry ||
      typeof entry.test !== "string" ||
      typeof entry.reason !== "string" ||
      entry.reason.trim().length === 0
    ) {
      throw new Error("Every manualIosUiTests entry needs a test and reason");
    }
    if (seenManualEntries.has(entry.test)) {
      throw new Error(`Duplicate manual iOS UI test entry: ${entry.test}`);
    }
    seenManualEntries.add(entry.test);

    if (entry.test.includes("/")) {
      if (!knownTests.has(entry.test)) {
        throw new Error(
          `Manual iOS UI test allowlist references a missing test method: ${entry.test}`,
        );
      }
      if (manualMethodMap.has(entry.test)) {
        throw new Error(`Duplicate manual iOS UI test coverage: ${entry.test}`);
      }
      manualMethodMap.set(entry.test, entry.test);
    } else {
      if (!knownClasses.has(entry.test)) {
        throw new Error(
          `Manual iOS UI test allowlist references a missing test class: ${entry.test}`,
        );
      }
      const classMethods = discoveredIosUi.tests.filter((testId) =>
        testId.startsWith(`${entry.test}/`),
      );
      if (classMethods.length === 0) {
        throw new Error(`Manual iOS UI test class has no test methods: ${entry.test}`);
      }
      for (const methodId of classMethods) {
        if (manualMethodMap.has(methodId)) {
          throw new Error(`Duplicate manual iOS UI test coverage: ${methodId}`);
        }
        manualMethodMap.set(methodId, entry.test);
      }
    }
  }

  const staleManual = [
    ...new Set(
      [...manualMethodMap.entries()]
        .filter(([methodId]) => workflowCovered.has(methodId))
        .map(([, declaredEntry]) => declaredEntry),
    ),
  ].sort();
  if (staleManual.length > 0) {
    throw new Error(
      `Manual iOS UI test allowlist names tests CI already runs: ${JSON.stringify(staleManual)}`,
    );
  }

  const unrun = discoveredIosUi.tests
    .filter((testId) => !workflowCovered.has(testId) && !manualMethodMap.has(testId))
    .sort();
  if (unrun.length > 0) {
    throw new Error(
      `iOS UI tests on disk never run in CI: ${JSON.stringify(unrun)}; add -only-testing flags in ci.yml or allowlist them under "manualIosUiTests" with a reason`,
    );
  }

  return {
    workflowIosUiTests: [...workflowCovered].sort(),
    manualIosUiTests: [...manualMethodMap.keys()].sort(),
  };
}

function normalizeCliPathArg(value) {
  return value.replaceAll("\\", "/").replace(/^\.\//u, "").replace(/\/+$/u, "");
}

function parseNpmCommandWithPrefix(tokens) {
  if (tokens[0] !== "npm") return null;
  let prefix = null;
  const rest = [];
  for (let i = 1; i < tokens.length; i += 1) {
    const arg = tokens[i];
    if (arg === "--prefix" && typeof tokens[i + 1] === "string") {
      prefix = normalizeCliPathArg(tokens[i + 1]);
      i += 1;
      continue;
    }
    if (arg.startsWith("--prefix=")) {
      prefix = normalizeCliPathArg(arg.slice("--prefix=".length));
      continue;
    }
    rest.push(arg);
  }
  return { prefix, rest };
}

function isCliPackCommand(tokens) {
  const parsed = parseNpmCommandWithPrefix(tokens);
  if (!parsed || parsed.rest[0] !== "pack") return false;
  if (parsed.prefix === "packages/cli") return true;
  for (let i = 1; i < parsed.rest.length; i += 1) {
    const arg = parsed.rest[i];
    if (arg === "--pack-destination") {
      i += 1;
      continue;
    }
    if (arg.startsWith("-")) continue;
    if (normalizeCliPathArg(arg) === "packages/cli") return true;
  }
  return false;
}

function isCliDistCommand(tokens) {
  if (extractNpmRunScriptName(tokens) === "cli:dist") return true;
  const parsed = parseNpmCommandWithPrefix(tokens);
  return Boolean(
    parsed &&
    parsed.prefix === "packages/cli" &&
    (parsed.rest[0] === "run" || parsed.rest[0] === "run-script") &&
    parsed.rest[1] === "build:dist",
  );
}

function isCliBuildCommand(tokens) {
  if (extractNpmRunScriptName(tokens) === "cli:build") return true;
  const parsed = parseNpmCommandWithPrefix(tokens);
  return Boolean(
    parsed &&
    parsed.prefix === "packages/cli" &&
    (parsed.rest[0] === "run" || parsed.rest[0] === "run-script") &&
    parsed.rest[1] === "build" &&
    (parsed.rest.length === 2 || parsed.rest[2] === "--"),
  );
}

function isCliTestCommand(tokens) {
  const parsed = parseNpmCommandWithPrefix(tokens);
  if (!parsed || parsed.prefix !== "packages/cli") return false;
  if ((parsed.rest[0] === "test" || parsed.rest[0] === "t") && parsed.rest.length === 1) {
    return true;
  }
  return (
    (parsed.rest[0] === "run" || parsed.rest[0] === "run-script") &&
    parsed.rest[1] === "test" &&
    parsed.rest.length === 2
  );
}

function validateCliInventory({ cliManifest, discoveredCliFiles, workflowDocs }) {
  const testCommand = cliManifest?.scripts?.test;
  if (typeof testCommand !== "string" || testCommand.trim().length === 0) {
    throw new Error("packages/cli/package.json must define a test script");
  }

  const discoveredSet = new Set(discoveredCliFiles);
  const configuredFiles = new Set();
  for (const segment of tokenizeScript(testCommand, "packages/cli:test")) {
    const { assignments, index } = splitEnvironmentAssignments(segment);
    if (assignments.length > 0) {
      throw new Error(
        `packages/cli test script uses unregistered environment assignments: ${assignments.join(" ")}`,
      );
    }
    if (segment[index] !== "node" || segment[index + 1] !== "--test") {
      throw new Error(
        `packages/cli test script uses an unregistered command: ${segment.slice(index).join(" ")}`,
      );
    }
    for (const arg of segment.slice(index + 2)) {
      if (arg.startsWith("--")) {
        throw new Error(`packages/cli test script uses an unregistered flag: ${arg}`);
      }
      const normalized = path.posix.normalize(`packages/cli/${arg.replaceAll("\\", "/")}`);
      if (!TEST_FILE_PATTERN.test(normalized) || !discoveredSet.has(normalized)) {
        throw new Error(
          `packages/cli test script references a missing or unsupported test file: ${arg}`,
        );
      }
      configuredFiles.add(normalized);
    }
  }

  const missingCliFiles = discoveredCliFiles.filter((file) => !configuredFiles.has(file)).sort();
  if (missingCliFiles.length > 0) {
    throw new Error(
      `CLI test files on disk never run in packages/cli test script: ${JSON.stringify(missingCliFiles)}`,
    );
  }

  const stepContainsCommand = (step, predicate) => {
    if (typeof step?.run !== "string") return false;
    return extractWorkflowShellSegments(step.run).some((segment) => {
      const { index } = splitEnvironmentAssignments(segment.tokens);
      return predicate(segment.tokens.slice(index));
    });
  };

  for (const parsed of workflowDocs) {
    const workflowName = parsed?.name ?? "workflow";
    for (const [jobId, job] of Object.entries(parsed?.jobs ?? {})) {
      const steps = job?.steps ?? [];
      const packStepIndex = steps.findIndex((step) => stepContainsCommand(step, isCliPackCommand));
      if (packStepIndex === -1) continue;

      if (isContinueOnErrorEnabled(job)) {
        throw new Error(
          `Workflow "${workflowName}" job "${jobId}" packs packages/cli with non-blocking continue-on-error enabled`,
        );
      }

      const distStepIndex = steps.findIndex((step) => stepContainsCommand(step, isCliDistCommand));
      const upperBound =
        distStepIndex !== -1 && distStepIndex < packStepIndex ? distStepIndex : packStepIndex;

      let keylessBuilt = false;
      let cliTestedBeforePack = false;
      const jobHasPosthogKey =
        Boolean(parsed?.env && Object.hasOwn(parsed.env, "AIDEN_POSTHOG_PROJECT_KEY")) ||
        Boolean(job?.env && Object.hasOwn(job.env, "AIDEN_POSTHOG_PROJECT_KEY"));
      const jobHasDistFlag =
        parsed?.env?.AIDEN_DISTRIBUTION_BUILD === "1" || job?.env?.AIDEN_DISTRIBUTION_BUILD === "1";

      for (let stepIndex = 0; stepIndex < upperBound; stepIndex += 1) {
        const step = steps[stepIndex];
        if (isSkippedWorkflowCondition(step?.if) || isContinueOnErrorEnabled(step)) continue;
        if (typeof step?.run !== "string" || step.run.length === 0) continue;

        const stepEnvHasPosthogKey =
          jobHasPosthogKey ||
          Boolean(step?.env && Object.hasOwn(step.env, "AIDEN_POSTHOG_PROJECT_KEY"));
        const stepEnvHasDistFlag = jobHasDistFlag || step?.env?.AIDEN_DISTRIBUTION_BUILD === "1";
        let stepExportsPosthogKey = false;
        let stepExportsDistFlag = false;

        for (const segment of extractWorkflowShellSegments(step.run)) {
          const { assignments, index } = splitEnvironmentAssignments(segment.tokens);
          const tokens = segment.tokens.slice(index);

          if (
            tokens.length === 0 &&
            assignments.some((item) => item.startsWith("AIDEN_POSTHOG_PROJECT_KEY="))
          ) {
            stepExportsPosthogKey = true;
            continue;
          }
          if (tokens[0] === "export") {
            if (
              tokens
                .slice(1)
                .some(
                  (item) =>
                    item === "AIDEN_POSTHOG_PROJECT_KEY" ||
                    item.startsWith("AIDEN_POSTHOG_PROJECT_KEY="),
                )
            ) {
              stepExportsPosthogKey = true;
            }
            if (tokens.slice(1).includes("AIDEN_DISTRIBUTION_BUILD=1")) {
              stepExportsDistFlag = true;
            }
            continue;
          }

          if (!segment.unconditional) continue;

          const hasPosthogKey =
            stepEnvHasPosthogKey ||
            stepExportsPosthogKey ||
            assignments.some((item) => item.startsWith("AIDEN_POSTHOG_PROJECT_KEY="));
          const hasDistFlag =
            stepEnvHasDistFlag ||
            stepExportsDistFlag ||
            assignments.includes("AIDEN_DISTRIBUTION_BUILD=1");

          if (extractNpmRunScriptName(tokens) === "test:cli") {
            if (hasPosthogKey) {
              throw new Error(
                `Workflow "${workflowName}" job "${jobId}" must run CLI tests without AIDEN_POSTHOG_PROJECT_KEY before packing packages/cli`,
              );
            }
            keylessBuilt = true;
            cliTestedBeforePack = true;
            continue;
          }

          if (isCliDistCommand(tokens)) {
            keylessBuilt = false;
            cliTestedBeforePack = false;
            continue;
          }

          if (isCliBuildCommand(tokens)) {
            if (hasPosthogKey || hasDistFlag) {
              keylessBuilt = false;
              cliTestedBeforePack = false;
            } else {
              keylessBuilt = true;
            }
            continue;
          }

          if (isCliTestCommand(tokens)) {
            if (hasPosthogKey) {
              throw new Error(
                `Workflow "${workflowName}" job "${jobId}" must run CLI tests without AIDEN_POSTHOG_PROJECT_KEY before packing packages/cli`,
              );
            }
            if (keylessBuilt) {
              cliTestedBeforePack = true;
            }
          }
        }
      }

      if (!cliTestedBeforePack) {
        throw new Error(
          `Workflow "${workflowName}" job "${jobId}" packs packages/cli without building a keyless bundle and running CLI tests before cli:dist and npm pack`,
        );
      }
    }
  }

  return [...configuredFiles].sort();
}

function isCoveredScriptAlias(
  scriptName,
  {
    packageManifest,
    laneNames,
    coveredTestFiles,
    coveredScripts,
    workflowScripts,
    root = PROJECT_ROOT,
  },
  visiting = new Set(),
) {
  if (visiting.has(scriptName)) return false;
  const command = packageManifest.scripts?.[scriptName];
  if (typeof command !== "string" || command.trim().length === 0) return false;
  visiting.add(scriptName);

  const checkSegment = (segment, ownerName) => {
    const { assignments, index } = splitEnvironmentAssignments(segment);
    if (assignments.length > 0) return { ok: false, executesTests: false };
    const tokens = segment.slice(index);
    const executable = tokens[0];
    if (!executable) return { ok: true, executesTests: false };

    if (executable === "node" && tokens[1] === "scripts/run-ci-tests.mjs") {
      const rest = tokens.slice(2);
      if (
        rest.length === 0 ||
        (rest.length === 1 && (rest[0] === "--parallel" || rest[0] === "--preserved")) ||
        (rest.length === 2 && rest[0] === "--lane" && laneNames.has(rest[1]))
      ) {
        return { ok: true, executesTests: true };
      }
      return { ok: false, executesTests: false };
    }

    if (
      executable === "node" &&
      tokens[1] === "scripts/run-registered-tests-with-coverage.mjs" &&
      tokens.length === 3 &&
      coveredScripts.has(tokens[2])
    ) {
      return { ok: true, executesTests: true };
    }

    if (executable === "npm" && tokens[1] === "run" && tokens.length === 3) {
      const child = tokens[2];
      if (coveredScripts.has(child)) {
        return { ok: true, executesTests: true };
      }
      if (COVERED_ALIAS_HELPER_SCRIPTS.has(child)) {
        return { ok: true, executesTests: false };
      }
      if (
        child.startsWith("test:") &&
        isCoveredScriptAlias(
          child,
          { packageManifest, laneNames, coveredTestFiles, coveredScripts, workflowScripts, root },
          visiting,
        )
      ) {
        return { ok: true, executesTests: true };
      }
      return { ok: false, executesTests: false };
    }

    if ((executable === "tsx" || executable === "node") && tokens[1] === "--test") {
      const files = [];
      for (const arg of tokens.slice(2)) {
        if (arg.startsWith("--")) {
          if (arg === "--experimental-test-coverage") continue;
          return { ok: false, executesTests: false };
        }
        let expanded;
        try {
          expanded = expandTestPath(arg, ownerName, root);
        } catch {
          return { ok: false, executesTests: false };
        }
        files.push(...expanded);
      }
      if (files.length === 0 || !files.every((file) => coveredTestFiles.has(file))) {
        return { ok: false, executesTests: false };
      }
      return { ok: true, executesTests: true };
    }

    if (
      executable === "playwright" &&
      tokens[1] === "test" &&
      tokens.length === 5 &&
      /^tests\/e2e\/[^/]+\.spec\.ts$/u.test(tokens[2]) &&
      tokens[3] === "--config=playwright.config.ts" &&
      tokens[4] === "--fail-on-flaky-tests" &&
      workflowScripts.has("test:e2e") &&
      existsSync(path.join(root, tokens[2]))
    ) {
      return { ok: true, executesTests: true };
    }

    return { ok: false, executesTests: false };
  };

  for (const hook of [`pre${scriptName}`, `post${scriptName}`]) {
    if (typeof packageManifest.scripts?.[hook] === "string") {
      let hookSegments;
      try {
        hookSegments = tokenizeScript(packageManifest.scripts[hook], hook);
      } catch {
        return false;
      }
      for (const hookSegment of hookSegments) {
        if (!checkSegment(hookSegment, hook).ok) return false;
      }
    }
  }

  let segments;
  try {
    segments = tokenizeScript(command, scriptName);
  } catch {
    return false;
  }
  if (segments.length === 0) return false;

  let executesCoveredTests = false;
  for (const segment of segments) {
    const outcome = checkSegment(segment, scriptName);
    if (!outcome.ok) return false;
    if (outcome.executesTests) executesCoveredTests = true;
  }

  return executesCoveredTests;
}

function validateRootManifestScripts({
  registry,
  packageManifest,
  invokedWorkflowScripts,
  visitedScripts,
  workflowCoverage,
  coveredTestFiles,
  root = PROJECT_ROOT,
}) {
  const auditedScripts = Object.keys(packageManifest.scripts ?? {})
    .filter((name) => name === "build:native" || name.startsWith("test:"))
    .sort();
  if (!auditedScripts.includes("build:native")) {
    throw new Error("package.json must define build:native");
  }

  const laneNames = new Set((registry.lanes ?? []).map((lane) => lane.name));
  const coveredScripts = new Set([...visitedScripts, ...workflowCoverage.visitedScripts]);

  const manualScripts = new Set();
  for (const entry of registry.manualScripts ?? []) {
    if (
      !entry ||
      typeof entry.script !== "string" ||
      typeof entry.reason !== "string" ||
      entry.reason.trim().length === 0
    ) {
      throw new Error("Every manualScripts entry needs a script and reason");
    }
    if (manualScripts.has(entry.script)) {
      throw new Error(`Duplicate manual script entry: ${entry.script}`);
    }
    if (
      !(entry.script === "build:native" || entry.script.startsWith("test:")) ||
      typeof packageManifest.scripts?.[entry.script] !== "string"
    ) {
      throw new Error(
        `Manual script allowlist references a missing or unsupported package script: ${entry.script}`,
      );
    }
    manualScripts.add(entry.script);
  }

  const aliasOptions = {
    packageManifest,
    laneNames,
    coveredTestFiles,
    coveredScripts,
    workflowScripts: workflowCoverage.declaredScripts,
    root,
  };

  const staleManualScripts = [...manualScripts]
    .filter(
      (scriptName) =>
        coveredScripts.has(scriptName) ||
        invokedWorkflowScripts.has(scriptName) ||
        isCoveredScriptAlias(scriptName, aliasOptions),
    )
    .sort();
  if (staleManualScripts.length > 0) {
    throw new Error(
      `Manual script allowlist names scripts CI already runs: ${JSON.stringify(staleManualScripts)}`,
    );
  }

  const unwiredScripts = auditedScripts
    .filter((scriptName) => {
      if (coveredScripts.has(scriptName)) return false;
      if (manualScripts.has(scriptName)) return false;
      if (scriptName !== "build:native" && isCoveredScriptAlias(scriptName, aliasOptions))
        return false;
      return true;
    })
    .sort();
  if (unwiredScripts.length > 0) {
    throw new Error(
      `Package scripts never run in CI: ${JSON.stringify(unwiredScripts)}; wire them into test:serial or workflowScripts, or allowlist them under "manualScripts" with a reason`,
    );
  }

  return {
    manualScripts: [...manualScripts].sort(),
  };
}

export function manualTestFiles(registry, root = PROJECT_ROOT) {
  const files = new Set();
  for (const entry of registry.manual ?? []) {
    if (!entry || typeof entry.file !== "string" || typeof entry.reason !== "string") {
      throw new Error("Every manual test entry needs a file and reason");
    }
    if (files.has(entry.file)) throw new Error(`Duplicate manual test file: ${entry.file}`);
    if (
      (!TEST_FILE_PATTERN.test(entry.file) && !SMOKE_SCRIPT_PATTERN.test(entry.file)) ||
      !existsSync(path.join(root, entry.file))
    ) {
      throw new Error(
        `Manual test allowlist references a missing or unsupported test file: ${entry.file}`,
      );
    }
    files.add(entry.file);
  }
  return files;
}

function validateLinuxOnlyTestFiles({ registry, sourceFiles, workflowCoverage, root, readFile }) {
  const declared = new Set();
  for (const entry of registry.linuxOnlyTestFiles ?? []) {
    if (
      !entry ||
      typeof entry.file !== "string" ||
      typeof entry.reason !== "string" ||
      entry.reason.trim().length === 0
    ) {
      throw new Error("Every linuxOnlyTestFiles entry needs a file and reason");
    }
    if (declared.has(entry.file)) {
      throw new Error(`Duplicate linuxOnlyTestFiles entry: ${entry.file}`);
    }
    if (!TEST_FILE_PATTERN.test(entry.file) || !existsSync(path.join(root, entry.file))) {
      throw new Error(
        `linuxOnlyTestFiles references a missing or unsupported test file: ${entry.file}`,
      );
    }
    declared.add(entry.file);
  }

  const linuxOnlyScripts = new Set(
    [...workflowCoverage.entriesByScript.values()]
      .filter((entry) => !entry.platforms.includes("darwin"))
      .map((entry) => entry.script),
  );

  const observed = new Set();
  const darwinBranching = [];
  for (const file of workflowCoverage.files) {
    if (sourceFiles.has(file) || !TEST_FILE_PATTERN.test(file)) continue;
    const owners = workflowCoverage.scriptsByFile.get(file);
    if (!owners || owners.size === 0) continue;
    if (![...owners].every((script) => linuxOnlyScripts.has(script))) continue;
    if (unitTestHasDarwinPlatformBranch(file, { readFile })) {
      darwinBranching.push(file);
      continue;
    }
    observed.add(file);
  }
  if (darwinBranching.length > 0) {
    throw new Error(
      `Linux-only workflow test files branch on darwin and must run on macOS (register in test:serial and lanes.macos): ${JSON.stringify(darwinBranching.sort())}`,
    );
  }

  const stale = [...declared].filter((file) => !observed.has(file)).sort();
  if (stale.length > 0) {
    throw new Error(
      `linuxOnlyTestFiles allowlist names files that are no longer Linux-only workflow tests: ${JSON.stringify(stale)}`,
    );
  }

  const missing = [...observed].filter((file) => !declared.has(file)).sort();
  if (missing.length > 0) {
    throw new Error(
      `Test files covered only by Linux-gated workflowScripts must be registered in test:serial or allowlisted in "linuxOnlyTestFiles" with a reason: ${JSON.stringify(missing)}`,
    );
  }

  return [...declared].sort();
}

function validateDarwinDivergentUnitAllowlist({ registry, root, readFile }) {
  const entries = registry.darwinDivergentUnitAllowlist ?? [];
  if (!Array.isArray(entries)) {
    throw new Error("darwinDivergentUnitAllowlist must be an array");
  }
  const nonMacLaneFiles = new Set(
    (registry.lanes ?? [])
      .filter((lane) => lane.name !== "macos")
      .flatMap((lane) => lane.files ?? []),
  );
  const allowed = new Set();
  for (const entry of entries) {
    if (
      !entry ||
      typeof entry.file !== "string" ||
      typeof entry.reason !== "string" ||
      entry.reason.trim().length === 0
    ) {
      throw new Error("Every darwinDivergentUnitAllowlist entry needs a file and reason");
    }
    if (allowed.has(entry.file)) {
      throw new Error(`Duplicate darwinDivergentUnitAllowlist entry: ${entry.file}`);
    }
    if (!TEST_FILE_PATTERN.test(entry.file) || !existsSync(path.join(root, entry.file))) {
      throw new Error(
        `darwinDivergentUnitAllowlist references a missing or unsupported test file: ${entry.file}`,
      );
    }
    if (!nonMacLaneFiles.has(entry.file)) {
      throw new Error(
        `darwinDivergentUnitAllowlist references a file not assigned to a non-macos unit lane: ${entry.file}`,
      );
    }
    if (!isDarwinDivergentUnitTest(entry.file, { readFile })) {
      throw new Error(
        `darwinDivergentUnitAllowlist names a file that is not Darwin-divergent: ${entry.file}`,
      );
    }
    allowed.add(entry.file);
  }
  return allowed;
}

export function validateRegistry({
  registry = readRegistry(),
  packageManifest = readPackageManifest(),
  cliManifest = readCliPackageManifest(),
  workflows = readWorkflows(),
  discoveredFiles = discoverTestFiles(),
  discoveredSmokeScripts = discoverSmokeScripts(),
  discoveredCliFiles = discoverCliTestFiles(),
  swiftPackages = discoverSwiftPackages(),
  discoveredIosUi = discoverIosUiTests(),
  helperScriptSources,
  readFile,
  root = PROJECT_ROOT,
} = {}) {
  if (registry.version !== 1)
    throw new Error(`Unsupported CI registry version: ${registry.version}`);
  // Sets and Maps below would silently collapse a repeated id, while the
  // runner would still schedule every copy.
  assertUniqueIds(registry.prerequisites, "prerequisite");
  assertUniqueIds(registry.preserved, "preserved");
  for (const hook of RUNNER_LIFECYCLE_HOOKS) {
    if (typeof packageManifest.scripts?.[hook] === "string") {
      throw new Error(
        `${hook} would bypass the CI registry; register its tests in pretest:serial or test:serial`,
      );
    }
  }
  const source = collectSourceTests({
    packageManifest,
    sourceScripts: registry.sourceScripts,
  });
  // File coverage alone cannot prove that native builds, browser execution,
  // coverage thresholds, Ruby checks or Rust checks are still executed.
  for (const script of [
    "test:browser",
    "test:generative-ui",
    "test:terminal:coverage",
    "test:ios-release",
    "test:computer-use:native",
    "test:cli",
  ]) {
    if (!source.visited.includes(script)) continue;
    if (
      !(registry.preserved ?? []).some(
        (entry) =>
          entry.sourceScripts?.includes(script) &&
          JSON.stringify(entry.command) === JSON.stringify(["npm", "run", script]),
      )
    ) {
      throw new Error(`Missing preserved execution mode: ${script}`);
    }
  }
  const prerequisites = new Set((registry.prerequisites ?? []).map((entry) => entry.id));
  const usedPrerequisites = new Set([
    ...(registry.lanes ?? []).flatMap((lane) => lane.prerequisites ?? []),
    ...(registry.preserved ?? []).flatMap((entry) => entry.requires ?? []),
  ]);
  for (const id of prerequisites)
    if (!usedPrerequisites.has(id)) throw new Error(`Unassigned build prerequisite: ${id}`);
  for (const id of usedPrerequisites)
    if (!prerequisites.has(id)) throw new Error(`Unknown build prerequisite: ${id}`);
  const registeredBuilds = new Set(
    (registry.prerequisites ?? []).flatMap((entry) => {
      const command = entry.command;
      return command?.[0] === "npm" && command[1] === "run" && command.length === 3
        ? tokenizeScript(packageManifest.scripts[command[2]] ?? "", command[2]).map((tokens) =>
            JSON.stringify(tokens),
          )
        : [JSON.stringify(command)];
    }),
  );
  for (const command of source.builds) {
    if (!registeredBuilds.has(JSON.stringify(command)))
      throw new Error(`Missing build prerequisite: ${command.join(" ")}`);
  }
  const unitFiles = flattenLaneFiles(registry);
  const preservedFiles = registryPreservedFiles(registry, packageManifest);
  const preservedIds = new Set((registry.preserved ?? []).map((entry) => entry.id));
  const lanePreserved = new Map();
  for (const lane of registry.lanes ?? []) {
    for (const id of lane.preserved ?? []) {
      if (!preservedIds.has(id))
        throw new Error(`Lane ${lane.name} references missing preserved command: ${id}`);
      const owners = lanePreserved.get(id) ?? [];
      owners.push(lane.name);
      lanePreserved.set(id, owners);
    }
  }
  const unassignedPreserved = [...preservedIds].filter((id) => !lanePreserved.has(id));
  const duplicatePreserved = [...lanePreserved].filter(([, owners]) => owners.length > 1);
  if (unassignedPreserved.length > 0 || duplicatePreserved.length > 0) {
    throw new Error(
      `Preserved CI commands must belong to exactly one lane; unassigned=${JSON.stringify(unassignedPreserved)}, duplicated=${JSON.stringify(duplicatePreserved)}`,
    );
  }
  const allAssigned = new Set([...unitFiles.keys(), ...preservedFiles.keys()]);
  const sourceFiles = new Set(source.files.keys());

  const missing = [...sourceFiles].filter((file) => !allAssigned.has(file)).sort();
  const unregistered = [...allAssigned].filter((file) => !sourceFiles.has(file)).sort();
  if (missing.length > 0 || unregistered.length > 0) {
    throw new Error(
      `CI registry/source mismatch; unassigned=${JSON.stringify(missing)}, not-in-source=${JSON.stringify(unregistered)}`,
    );
  }

  const duplicateUnit = [...unitFiles].filter(([, owners]) => owners.length > 1);
  const overlap = [...unitFiles].filter(([file]) => preservedFiles.has(file));
  if (duplicateUnit.length > 0) {
    throw new Error(
      `A unit test file is assigned to multiple lanes: ${duplicateUnit.map(([file]) => file).join(", ")}`,
    );
  }
  if (overlap.length > 0) {
    throw new Error(
      `A test file is both unit and preserved: ${overlap.map(([file]) => file).join(", ")}`,
    );
  }

  for (const file of allAssigned) {
    if (!TEST_FILE_PATTERN.test(file) || !existsSync(path.join(root, file))) {
      throw new Error(`CI registry references a missing or unsupported test file: ${file}`);
    }
  }

  // The serial graph only proves the files it reaches; a test file that no
  // script names would otherwise never run. Compare the files on disk instead.
  const workflowDocs = parseWorkflowDocuments(workflows);
  const invokedWorkflowScripts = collectInvokedWorkflowNpmScripts(workflowDocs);
  const workflowCoverage = collectWorkflowScriptCoverage(
    registry,
    packageManifest,
    invokedWorkflowScripts,
    root,
  );
  const workflowFiles = workflowCoverage.files;
  const manualFiles = manualTestFiles(registry, root);
  const staleManual = [...manualFiles]
    .filter((file) => sourceFiles.has(file) || workflowFiles.has(file))
    .sort();
  if (staleManual.length > 0) {
    throw new Error(
      `Manual test allowlist names files CI already runs: ${JSON.stringify(staleManual)}`,
    );
  }
  const rootReadFile =
    readFile ??
    (root === PROJECT_ROOT
      ? undefined
      : (relativePath) => readFileSync(path.join(root, relativePath), "utf8"));

  const darwinDivergentAllowlist = validateDarwinDivergentUnitAllowlist({
    registry,
    root,
    readFile: rootReadFile,
  });
  const misplacedDarwinUnitFiles = [];
  for (const lane of registry.lanes ?? []) {
    if (lane.name === "macos") continue;
    for (const file of lane.files ?? []) {
      if (darwinDivergentAllowlist.has(file)) continue;
      if (isDarwinDivergentUnitTest(file, { readFile: rootReadFile })) {
        misplacedDarwinUnitFiles.push(`${lane.name}:${file}`);
      }
    }
  }
  if (misplacedDarwinUnitFiles.length > 0) {
    throw new Error(
      `Darwin-divergent unit test files must belong to the "macos" lane: ${JSON.stringify(misplacedDarwinUnitFiles.sort())}`,
    );
  }

  // A macos-lane file may still assert linux behavior; keep those assertions
  // running on Linux through a linux-platform workflowScript.
  const linuxWorkflowFiles = new Set();
  for (const entry of workflowCoverage.entriesByScript.values()) {
    if (!entry.platforms.includes("linux")) continue;
    for (const file of workflowCoverage.filesByScript.get(entry.script) ?? []) {
      linuxWorkflowFiles.add(file);
    }
  }
  const macosLane = (registry.lanes ?? []).find((lane) => lane.name === "macos");
  const droppedLinuxBranchFiles = [];
  for (const file of macosLane?.files ?? []) {
    if (!TEST_FILE_PATTERN.test(file) || linuxWorkflowFiles.has(file)) continue;
    if (unitTestHasLinuxPlatformBranch(file, { readFile: rootReadFile })) {
      droppedLinuxBranchFiles.push(file);
    }
  }
  if (droppedLinuxBranchFiles.length > 0) {
    throw new Error(
      `macos-lane test files with Linux-only branches must also run on Linux via a linux-platform workflowScript or split the platform cases: ${JSON.stringify(droppedLinuxBranchFiles.sort())}`,
    );
  }

  const unrun = [...new Set([...discoveredFiles, ...discoveredSmokeScripts])]
    .filter((file) => !sourceFiles.has(file) && !workflowFiles.has(file) && !manualFiles.has(file))
    .sort();
  if (unrun.length > 0) {
    throw new Error(
      `Test files on disk never run in CI: ${JSON.stringify(unrun)}; register them in test:serial and a lane, wire them in workflowScripts, or allowlist them under "manual" with a reason`,
    );
  }

  const linuxOnlyTestFiles = validateLinuxOnlyTestFiles({
    registry,
    sourceFiles,
    workflowCoverage,
    root,
    readFile: rootReadFile,
  });

  const coveredTestFiles = new Set([...sourceFiles, ...workflowFiles]);
  const rootScripts = validateRootManifestScripts({
    registry,
    packageManifest,
    invokedWorkflowScripts,
    visitedScripts: new Set(source.visited),
    workflowCoverage,
    coveredTestFiles,
    root,
  });
  const swiftTargets = validateSwiftPackages({
    swiftPackages,
    workflowCoverage,
    registry,
    root,
    helperScriptSources,
  });
  const iosUi = validateIosUiTests({
    discoveredIosUi,
    workflowDocs,
    registry,
  });
  const cliFiles = validateCliInventory({
    cliManifest,
    discoveredCliFiles,
    workflowDocs,
  });

  return {
    sourceFiles: [...sourceFiles].sort(),
    workflowFiles: [...workflowFiles].sort(),
    smokeScripts: [...discoveredSmokeScripts].sort(),
    darwinDivergentUnitAllowlist: [...darwinDivergentAllowlist].sort(),
    linuxOnlyTestFiles,
    manualFiles: [...manualFiles].sort(),
    manualScripts: rootScripts.manualScripts,
    swiftTargets,
    workflowIosUiTests: iosUi.workflowIosUiTests,
    manualIosUiTests: iosUi.manualIosUiTests,
    cliFiles,
    unitFiles: [...unitFiles.keys()].sort(),
    preservedFiles: [...preservedFiles.keys()].sort(),
    visitedScripts: source.visited,
    laneCounts: Object.fromEntries(
      (registry.lanes ?? []).map((lane) => [lane.name, lane.files.length]),
    ),
  };
}

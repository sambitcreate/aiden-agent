import { Buffer } from "node:buffer";
import { spawnSync as defaultSpawnSync } from "node:child_process";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { resolve } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { appendGithubOutput, appendGithubSummary } from "./ci-github-output.mjs";

// Areas map to CI jobs:
// - desktop: static, verify, unit lanes, Electron E2E
// - apple: the macOS Swift helper packages (Apple Foundation Models and CUA-S1 form-fill)
// - ios / android: the native mobile clients
// - cli: the headless CLI container
// - linux: Linux packaging, Fedora RPM, and the Linux E2E gate (not required)
// - catalog: model catalog contracts plus the desktop unit lanes (the runtime
//   reads model limits from the catalog). Implied by desktop, and the only area
//   a bundled models.dev catalog refresh selects.
// - rust: the Rust/Rune port workspace (master plan 7.3, tests.md 3.8). A TS
//   test-file change only re-runs the cheap parity check through the
//   `rust-parity` decision; the rest of the Rust jobs stay on rust/**.
export const AREA_NAMES = Object.freeze(["desktop", "apple", "ios", "android", "cli", "linux", "catalog", "rust"]);

// Directories `cargo xtask parity` reads TS titles from (tests.md 3.6 step 1).
const PARITY_TS_ROOTS = Object.freeze(["main", "renderer", "scripts", "tests", "packages/cli/tests"]);
// A new or renamed TS test file is only visible to the parity checker, so the
// cheap rust-parity job runs for these paths without building the Rust crates.
export function isParityTestPath(path) {
  if (typeof path !== "string" || path.split("/").includes("node_modules")) {
    return false;
  }
  if (!/\.(?:test|spec)\.[cm]?[jt]sx?$/u.test(path)) {
    return false;
  }
  return PARITY_TS_ROOTS.some((root) => path.startsWith(`${root}/`));
}

export const MODEL_CATALOG_PATHS = Object.freeze(["resources/model-capabilities.json"]);

const SAFE_ROOT_DOCUMENT =
  /^(?:README|CHANGELOG|CONTRIBUTING|SECURITY|CODE_OF_CONDUCT|AGENTS|CLAUDE|PRODUCT|LICENSE|THIRD_PARTY_NOTICES)\.(?:md|markdown)$/u;
const SAFE_GITHUB_TEMPLATE =
  /^\.github\/(?:ISSUE_TEMPLATE\/[^/]+\.(?:ya?ml|md)|(?:pull_request_template|PULL_REQUEST_TEMPLATE)\.(?:md|markdown)|PULL_REQUEST_TEMPLATE\/[^/]+\.(?:md|markdown))$/u;
const SAFE_PAPERCUT_DOCUMENT = /^\.papercuts\/.+\.md$/u;
const SAFE_MEMORY_DOCUMENT = /^\.memory\/.+\.md$/u;
// Documents that tests or packaging read. Editing them must run their readers.
const DESKTOP_CONSUMED_DOCUMENTS = new Set(["AGENTS.md", "docs/design-guide.md"]);
const PACKAGED_DOCUMENTS = new Set(["THIRD_PARTY_NOTICES.md"]);
const LINUX_SPECIFIC = /(?:^|[/._-])linux(?:$|[/._-])/iu;
// The Remote server is the only main/ code whose behavior native clients
// consume. Its wire contract is also pinned by protocol/ fixtures.
const REMOTE_SERVER_PATH = /^main\/(?:services|handlers)\/(?:[^/]+\/)*aiden-remote[^/]*(?:\/.*)?$/u;
const LOCK_FILE = /(?:^|\/)(?:[^/]+\.(?:lock|lockfile)|package-lock\.json|npm-shrinkwrap\.json|pnpm-lock\.yaml|yarn\.lock|bun\.lock(?:b)?)$/u;
const CONFIG_FILE = /(?:^|\/)(?:[^/]*\.config\.[^/]+|(?:config|tsconfig)(?:\.[^/]+)?|\.eslintrc(?:\.[^/]+)?|\.prettierrc(?:\.[^/]+)?)$/u;
// Shared renderer files whose contract a native client mirrors by hand. Add a
// file here when a native client starts mirroring it. No mobile build or test
// reads renderer/shared/, and the wire contract is pinned by protocol/ fixtures,
// so this only keeps those jobs running beside a change to a mirrored contract.
const MOBILE_MIRRORED_SHARED_PATHS = new Set([
  "renderer/shared/background-jobs.ts",
  "renderer/shared/subagent-runs.ts",
  // Public Remote DTOs, parsers and limits are mirrored even when native
  // sources do not name their TypeScript paths in comments.
  "renderer/shared/aiden-remote.ts",
  "renderer/shared/app-controls.ts",
  "renderer/shared/attachment-contract.ts",
  "renderer/shared/assistant.ts",
  "renderer/shared/bot-access-requests.ts",
  "renderer/shared/bot-capabilities.ts",
  "renderer/shared/bot-connector-watches.ts",
  "renderer/shared/bot-connections.ts",
  "renderer/shared/bot-execution-resume.ts",
  "renderer/shared/bot-handoffs.ts",
  "renderer/shared/bot-issues.ts",
  "renderer/shared/bot-live.ts",
  "renderer/shared/bot-memory.ts",
  "renderer/shared/bot-messages.ts",
  "renderer/shared/bot-open-work.ts",
  "renderer/shared/bot-peers.ts",
  "renderer/shared/bot-plans.ts",
  "renderer/shared/bot-presets.ts",
  "renderer/shared/bot-routine-model-directory.ts",
  "renderer/shared/bot-routine-models.ts",
  "renderer/shared/bot-routine-proposals.ts",
  "renderer/shared/bot-routine-schedule.ts",
  "renderer/shared/chat-activity.ts",
  "renderer/shared/chat-artifacts.ts",
  "renderer/shared/chat-copy-contract.ts",
  "renderer/shared/chat-pending-attention.ts",
  "renderer/shared/chat-row-state.ts",
  "renderer/shared/chat-run-input.ts",
  "renderer/shared/chat-triage.ts",
  "renderer/shared/custom-model-options.ts",
  "renderer/shared/devices.ts",
  "renderer/shared/spending.ts",
  "renderer/shared/todo.ts",
  "renderer/shared/tool-approval-scope.ts",
  "renderer/shared/tts.ts",
  "renderer/shared/activity-marks.ts",
  "renderer/shared/aiden-ui/visual.ts",
  "renderer/shared/appearance.ts",
  "renderer/shared/ask-user-question.ts",
  "renderer/shared/bot-activity.ts",
  "renderer/shared/bots.ts",
  "renderer/shared/browser-recording.ts",
  "renderer/shared/generation-timeline.ts",
  "renderer/shared/image-generation/aspect-ratio.ts",
  "renderer/shared/image-generation/placeholder-spec.ts",
  "renderer/shared/inbox-state.ts",
  "renderer/shared/produced-file.ts",
  "renderer/shared/provider-failure.ts",
  "renderer/shared/visual-snapshots.ts",
  "renderer/shared/visual-viewer.ts",
  "renderer/shared/web-extract.ts",
]);
const HOST_AREAS = Object.freeze(["desktop", "cli", "linux"]);
// Only the unit lanes read the lane registry.
const TEST_REGISTRY_PATH = "scripts/ci-test-registry.json";
const ROOT_MANIFEST_PATH = "package.json";
// npm scripts the Apple and iOS jobs run. Android runs none.
const NATIVE_JOB_NPM_SCRIPTS = Object.freeze(["test:native", "test:form-fill:native", "test:ios-release"]);

function selectAreas(selected = []) {
  const areas = {};
  for (const area of AREA_NAMES) {
    areas[area] = selected.includes(area);
  }
  return areas;
}

function copyAreas(areas) {
  const copy = {};
  for (const area of AREA_NAMES) {
    copy[area] = Boolean(areas[area]);
  }
  return copy;
}

function fullAreas() {
  return selectAreas(AREA_NAMES);
}

function noAreas() {
  return selectAreas();
}

function mergeAreas(target, source) {
  for (const area of AREA_NAMES) {
    target[area] ||= Boolean(source[area]);
  }
  return target;
}

function withImpliedAreas(areas) {
  // Catalog contracts moved out of the macOS verify job, so every desktop
  // selection still runs them.
  if (areas.desktop) {
    areas.catalog = true;
  }
  return areas;
}

function isSafePath(path) {
  return (
    typeof path === "string" &&
    path.length > 0 &&
    !path.includes("\0") &&
    !path.startsWith("/") &&
    !path.startsWith("./") &&
    !path.includes("\\") &&
    !path.split("/").includes("..")
  );
}

export function isSafeDocumentationPath(path) {
  return (
    isSafePath(path) &&
    !DESKTOP_CONSUMED_DOCUMENTS.has(path) &&
    !PACKAGED_DOCUMENTS.has(path) &&
    ((path.startsWith("docs/") && /\.(?:md|markdown)$/u.test(path)) ||
      SAFE_ROOT_DOCUMENT.test(path) ||
      SAFE_GITHUB_TEMPLATE.test(path) ||
      SAFE_PAPERCUT_DOCUMENT.test(path) ||
      SAFE_MEMORY_DOCUMENT.test(path))
  );
}

function isInfrastructurePath(path) {
  const baseName = path.slice(path.lastIndexOf("/") + 1);
  return (
    path.startsWith("scripts/") ||
    path.startsWith(".githooks/") ||
    path.startsWith(".github/workflows/") ||
    path.startsWith("workflows/") ||
    path.startsWith("config/") ||
    path.startsWith(".config/") ||
    path.startsWith("package/") ||
    baseName === "package.json" ||
    baseName === "package-lock.json" ||
    baseName === "npm-shrinkwrap.json" ||
    LOCK_FILE.test(path) ||
    CONFIG_FILE.test(path)
  );
}

function scoped(kind, selected, path) {
  const areas = selectAreas(selected);
  if (LINUX_SPECIFIC.test(path)) {
    areas.linux = true;
  }
  return { areas: withImpliedAreas(areas), kind };
}

function classifyPath(path, { hostOnlyManifest = false } = {}) {
  if (!isSafePath(path)) {
    return { areas: fullAreas(), kind: "unknown" };
  }
  if (isSafeDocumentationPath(path)) {
    return { areas: noAreas(), kind: "documentation" };
  }
  // Marketing assets (the Rive character rig, its render tools and exported
  // media) are not built, packaged, or read by any test.
  if (path.startsWith("marketing/")) {
    return { areas: noAreas(), kind: "marketing" };
  }
  if (DESKTOP_CONSUMED_DOCUMENTS.has(path)) {
    return scoped("desktop", ["desktop"], path);
  }
  if (PACKAGED_DOCUMENTS.has(path)) {
    return scoped("packaging", ["desktop", "cli", "linux"], path);
  }
  if (MODEL_CATALOG_PATHS.includes(path)) {
    return { areas: selectAreas(["catalog"]), kind: "catalog" };
  }
  if (path.startsWith("docs/")) {
    // Non-markdown docs are linted (scripts) or read by desktop tests (HTML
    // specimens), so they keep the desktop checks.
    return scoped("desktop", ["desktop"], path);
  }

  // Shared renderer code must exercise every consumer, including the CLI
  // bundle and the files native clients mirror. Check this before the rest of
  // renderer/, which is desktop-only.
  if (MOBILE_MIRRORED_SHARED_PATHS.has(path)) {
    return { areas: fullAreas(), kind: "shared" };
  }
  if (path.startsWith("renderer/shared/")) {
    return scoped("shared", HOST_AREAS, path);
  }
  if (path.startsWith("renderer/") || path.startsWith("tests/e2e/")) {
    return scoped("desktop", ["desktop"], path);
  }
  if (path.startsWith("android/")) {
    return scoped("android", ["android"], path);
  }
  if (path.startsWith("ios/")) {
    return scoped("ios", ["ios"], path);
  }
  // Protocol fixtures are pinned by the desktop server, the CLI Remote code,
  // and both native clients' contract tests (and by the Rust server port).
  if (path.startsWith("protocol/")) {
    return scoped("protocol", ["desktop", "cli", "ios", "android", "rust"], path);
  }
  // The headless CLI is a self-contained package; the Rust CLI port spins it.
  if (path.startsWith("packages/cli/")) {
    return scoped("cli", ["desktop", "cli"], path);
  }
  // The reference-shot tooling runs Node against renderer/, so it selects the
  // desktop checks beside the Rust ones.
  if (path.startsWith("rust/tools/")) {
    return scoped("rust", ["rust", "desktop"], path);
  }
  // Everything else under rust/ (crates, features, apps, parity ledger,
  // reference shots, fixtures) only selects the Rust jobs.
  if (path.startsWith("rust/")) {
    return { areas: selectAreas(["rust"]), kind: "rust" };
  }
  if (path.startsWith("main/")) {
    const selected = ["desktop", "cli", "linux"];
    if (REMOTE_SERVER_PATH.test(path)) {
      selected.push("ios", "android");
    }
    return scoped("main", selected, path);
  }
  if (path.startsWith("native/apple-foundation-models/") || path.startsWith("native/cua-s1-forms/")) {
    return scoped("native", ["desktop", "apple"], path);
  }
  if (path.startsWith("native/")) {
    return scoped("native", HOST_AREAS, path);
  }
  if (path === TEST_REGISTRY_PATH) {
    return scoped("infrastructure", ["desktop"], path);
  }
  if (path === ROOT_MANIFEST_PATH && hostOnlyManifest) {
    return scoped("infrastructure", HOST_AREAS, path);
  }
  if (isInfrastructurePath(path)) {
    return { areas: fullAreas(), kind: "infrastructure" };
  }
  return { areas: fullAreas(), kind: "unknown" };
}

export function classifyChangedPath(path) {
  return copyAreas(classifyPath(path).areas);
}

function forceFullEnabled(value) {
  return value === true || value === "true";
}

function forceFullEvent(eventName) {
  return eventName === undefined || eventName === "push" || eventName === "merge_group";
}

function forceFullRequested(options) {
  return forceFullEnabled(options.forceFull) && forceFullEvent(options.eventName);
}

function validPathList(paths) {
  return Array.isArray(paths) && paths.length > 0 && paths.every((path) => typeof path === "string" && path.length > 0);
}

// Forced runs (main pushes and merge groups) are always full, even for a
// catalog-only models.dev refresh: CI cancels an older main run when a newer
// push lands, so a narrower run on the newest commit would leave main without
// a full baseline.
export function decideChangedAreas(paths, options = {}) {
  if (forceFullRequested(options)) {
    return fullAreas();
  }
  if (!validPathList(paths)) {
    return fullAreas();
  }

  const areas = noAreas();
  for (const path of paths) {
    mergeAreas(areas, classifyPath(path, options).areas);
    if (AREA_NAMES.every((area) => areas[area])) {
      return areas;
    }
  }
  return areas;
}

function decision(areas, changedCount, safeDocsOnly, reason) {
  return { ...areas, areas: copyAreas(areas), changedCount, safeDocsOnly, reason };
}

// The `rust-parity` decision (a plan decision beside `mac-e2e`): run the cheap
// `cargo xtask parity check --strict` job for a Rust change and for any TS test
// file the checker reads, so a renamed or new TS test is reported without
// building the Rust workspace. It never selects the heavier Rust jobs.
function withRustParity(result, paths) {
  return { ...result, "rust-parity": Boolean(result.rust) || paths.some(isParityTestPath) };
}

export function analyzeChangedPaths(paths, options = {}) {
  const changedCount = Array.isArray(paths) ? paths.length : 0;
  if (forceFullRequested(options)) {
    return decision(fullAreas(), changedCount, false, "forced-full");
  }
  if (!validPathList(paths)) {
    return decision(fullAreas(), changedCount, false, "invalid-path-list");
  }

  const areas = decideChangedAreas(paths, options);
  const classifications = paths.map((path) => classifyPath(path, options));
  const safeDocsOnly = classifications.every(({ kind }) => kind === "documentation");
  const hasUnknown = classifications.some(({ kind }) => kind === "unknown");
  const reason = safeDocsOnly
    ? "documentation-only"
    : hasUnknown
      ? "unknown-path"
      : classifications.every(({ kind }) => kind === "catalog")
        ? "catalog-only"
        : classifications.every(({ kind }) => kind === "documentation" || kind === "marketing")
          ? "marketing-only"
          : "changed-paths";
  return withRustParity(decision(areas, changedCount, safeDocsOnly, reason), paths);
}

export function parseChangedPaths(output) {
  if (output === undefined || output === null) {
    return [];
  }
  const bytes = Buffer.isBuffer(output) ? output : Buffer.from(String(output), "utf8");
  if (bytes.length === 0) {
    return [];
  }
  return bytes
    .toString("utf8")
    .split("\0")
    .filter((path) => path.length > 0);
}

function validGitRef(value) {
  return (
    typeof value === "string" &&
    value.length > 0 &&
    value === value.trim() &&
    !/^0+$/u.test(value) &&
    !value.startsWith("-") &&
    /^[A-Za-z0-9._/-]+$/u.test(value)
  );
}

export function buildDiffArgs({ eventName, baseSha, headSha }) {
  const separator = eventName === "pull_request" || eventName === "merge_group" ? "..." : "..";
  // Disable rename detection so a rename contributes both its deletion and
  // addition paths. This keeps cross-area moves fail-safe without parsing
  // human-readable status output.
  return ["diff", "--name-only", "--no-renames", "-z", `${baseSha}${separator}${headSha}`];
}

export const buildDiffArguments = buildDiffArgs;

function envValue(environment, optionValue, ...names) {
  if (optionValue !== undefined) {
    return optionValue;
  }
  for (const name of names) {
    if (environment[name] !== undefined) {
      return environment[name];
    }
  }
  return undefined;
}

function invokeGit(spawn, args, cwd) {
  try {
    return spawn("git", args, {
      cwd,
      encoding: "utf8",
      shell: false,
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch {
    return null;
  }
}

function commitExists(spawn, ref, cwd) {
  const result = invokeGit(spawn, ["cat-file", "-e", `${ref}^{commit}`], cwd);
  return Boolean(result && !result.error && result.status === 0);
}

function fullDetection(reason, changedCount = 0, changedPaths = []) {
  return { ...decision(fullAreas(), changedCount, false, reason), "rust-parity": true, changedPaths };
}

function readManifest(spawn, ref, cwd) {
  const result = invokeGit(spawn, ["show", `${ref}:${ROOT_MANIFEST_PATH}`], cwd);
  if (!result || result.error || result.status !== 0 || result.signal || typeof result.stdout !== "string") {
    return null;
  }
  try {
    const manifest = JSON.parse(result.stdout);
    return manifest !== null && typeof manifest === "object" && !Array.isArray(manifest) ? manifest : null;
  } catch {
    return null;
  }
}

// Everything `npm run` would execute for the native jobs: each script, its pre
// and post hooks, and any script reached through a nested `npm run` or
// `npm run-script`.
function nativeJobScriptNames(scripts) {
  const names = new Set();
  const visit = (name) => {
    if (names.has(name)) {
      return;
    }
    names.add(name);
    for (const [, nested] of String(scripts?.[name] ?? "").matchAll(/\bnpm (?:run-script|run)\s+(?:-\S+\s+)*([\w:.-]+)/gu)) {
      visitWithHooks(nested);
    }
  };
  const visitWithHooks = (name) => {
    visit(name);
    visit(`pre${name}`);
    visit(`post${name}`);
  };
  NATIVE_JOB_NPM_SCRIPTS.forEach(visitWithHooks);
  return names;
}

// True only when a pull request's root manifest differs in `scripts` alone and
// leaves what the native jobs execute untouched. Dependencies, overrides and
// the app version can reach every job, so anything unreadable stays full.
function manifestChangeIsHostOnly(spawn, baseSha, headSha, cwd) {
  const mergeBase = invokeGit(spawn, ["merge-base", baseSha, headSha], cwd);
  const resolved = typeof mergeBase?.stdout === "string" ? mergeBase.stdout.trim() : "";
  if (!mergeBase || mergeBase.error || mergeBase.status !== 0 || !validGitRef(resolved)) {
    return false;
  }
  const base = readManifest(spawn, resolved, cwd);
  const head = readManifest(spawn, headSha, cwd);
  if (!base || !head) {
    return false;
  }
  const { scripts: baseScripts, ...baseRest } = base;
  const { scripts: headScripts, ...headRest } = head;
  const nativeScripts = [...nativeJobScriptNames(baseScripts), ...nativeJobScriptNames(headScripts)];
  return (
    isDeepStrictEqual(baseRest, headRest) &&
    nativeScripts.every((name) => baseScripts?.[name] === headScripts?.[name])
  );
}

export function detectChangedAreas(options = {}) {
  const environment = options.env ?? process.env;
  const eventName = envValue(environment, options.eventName, "GITHUB_EVENT_NAME") ?? "push";
  let baseSha = envValue(
    environment,
    options.baseSha,
    "BASE_SHA",
  );
  const headSha = envValue(environment, options.headSha, "HEAD_SHA");
  const cwd = options.cwd ?? process.cwd();
  const spawn = options.spawn ?? defaultSpawnSync;
  // A push that creates a branch has no
  // previous tip. Classify it by everything it adds over main instead.
  if (eventName === "push" && typeof baseSha === "string" && /^0+$/u.test(baseSha) && validGitRef(headSha)) {
    const mergeBase = invokeGit(spawn, ["merge-base", "origin/main", headSha], cwd);
    const resolved = typeof mergeBase?.stdout === "string" ? mergeBase.stdout.trim() : "";
    if (mergeBase && !mergeBase.error && mergeBase.status === 0 && /^[0-9a-f]{40}$/u.test(resolved)) {
      baseSha = resolved;
    }
  }
  const forceFull =
    (eventName === "push" || eventName === "merge_group") &&
    forceFullEnabled(envValue(environment, options.forceFull, "FORCE_FULL"));

  // Forced pushes still read the diff so the test-selection summary can report
  // what changed; their areas are always full. Any failure to read it keeps
  // full validation too.
  if (
    (eventName !== "push" && eventName !== "pull_request" && eventName !== "merge_group") ||
    !validGitRef(baseSha) ||
    !validGitRef(headSha)
  ) {
    return fullDetection("invalid-git-input");
  }
  if (!commitExists(spawn, baseSha, cwd) || !commitExists(spawn, headSha, cwd)) {
    return fullDetection("git-ref-not-found");
  }

  const result = invokeGit(spawn, buildDiffArgs({ eventName, baseSha, headSha }), cwd);
  if (!result || result.error || result.status !== 0 || result.signal || result.stdout === undefined || result.stdout === null) {
    return fullDetection("git-diff-failed");
  }
  const paths = parseChangedPaths(result.stdout);
  const hostOnlyManifest =
    eventName === "pull_request" &&
    paths.includes(ROOT_MANIFEST_PATH) &&
    manifestChangeIsHostOnly(spawn, baseSha, headSha, cwd);
  return { ...analyzeChangedPaths(paths, { eventName, forceFull, hostOnlyManifest }), changedPaths: paths };
}

export const runChangedAreaDetection = detectChangedAreas;

function outputLines(result) {
  const summary =
    result.reason === "documentation-only" || result.reason === "marketing-only"
      ? `CI changed-area decision: ${result.reason} (${result.changedCount} changed paths).`
      : `CI changed-area decision: ${AREA_NAMES.every((area) => result[area]) ? "full checks" : result.reason === "catalog-only" ? "model catalog only" : "selected checks"} (${result.changedCount} changed paths).`;
  return [
    ...AREA_NAMES.map((area) => `${area}=${result[area] ? "true" : "false"}`),
    `rust-parity=${result["rust-parity"] ? "true" : "false"}`,
    `changed_count=${result.changedCount}`,
    `safe_docs_only=${result.safeDocsOnly ? "true" : "false"}`,
    `decision_reason=${result.reason}`,
    `summary=${summary}`,
  ];
}

export function writeChangedAreaOutputs(result, outputPath) {
  if (outputPath) appendGithubOutput(outputLines(result), outputPath);
}

export function writeChangedAreaSummary(result, summaryPath) {
  if (summaryPath) appendGithubSummary(outputLines(result), summaryPath);
}

function main() {
  const result = detectChangedAreas();
  writeChangedAreaOutputs(result, process.env.GITHUB_OUTPUT);
  writeChangedAreaSummary(result, process.env.GITHUB_STEP_SUMMARY);
  process.stdout.write(`CI changed-area decision recorded for ${result.changedCount} changed paths.\n`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}

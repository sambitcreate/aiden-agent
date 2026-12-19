// main/services/design-canvas/components/board-runner.ts
import fs3 from "node:fs";
import process2 from "node:process";

// main/services/design-canvas/components/board-runner-core.ts
import fs2 from "node:fs";
import { createRequire } from "node:module";
import path3 from "node:path";
import tls from "node:tls";
import { fileURLToPath, pathToFileURL } from "node:url";

// renderer/shared/design-canvas/component-card-id.ts
var COMPONENT_CANVAS_FILE_SUFFIX = /\.canvas\.(?:tsx|jsx)$/u;
var COMPONENT_EXPORT_NAME = /^[A-Z][A-Za-z0-9_$]{0,63}$/u;
var MAX_COMPONENT_FILE_CHARS = 256;
function isComponentCanvasFile(value) {
  if (typeof value !== "string" || value.length === 0 || value.length > MAX_COMPONENT_FILE_CHARS) return false;
  if (!COMPONENT_CANVAS_FILE_SUFFIX.test(value)) return false;
  if (/[\u0000-\u001f\u007f\\:?#]/u.test(value)) return false;
  if (value.startsWith("/") || /^[A-Za-z]:/u.test(value)) return false;
  const segments = value.split("/");
  return segments.every(
    (segment) => segment.length > 0 && !segment.startsWith(".") && segment.toLowerCase() !== "node_modules"
  );
}
function isComponentExportName(value) {
  return typeof value === "string" && COMPONENT_EXPORT_NAME.test(value);
}

// main/services/model-file-policy.ts
import * as path from "node:path";
var PROTECTED_CREDENTIAL_FILE_NAMES = /* @__PURE__ */ new Set([
  "auth.json",
  "credentials",
  "credentials.json",
  "id_dsa",
  "id_ecdsa",
  "id_ed25519",
  "id_rsa",
  "identity",
  "service-account.json",
  "service_account.json",
  ".git-credentials",
  ".gitconfig",
  ".bunfig.toml",
  ".netrc",
  ".npmrc",
  ".pnpmrc",
  ".pypirc",
  ".sentryclirc",
  ".terraformrc",
  ".vault-token",
  ".yarnrc",
  ".yarnrc.yml",
  "_netrc"
]);
var PROTECTED_CREDENTIAL_FILE_EXTENSIONS = /* @__PURE__ */ new Set([
  ".asc",
  ".der",
  ".jks",
  ".kdbx",
  ".key",
  ".keystore",
  ".p12",
  ".pem",
  ".pfx",
  ".ppk"
]);
var PROTECTED_CREDENTIAL_DATA_EXTENSIONS = /* @__PURE__ */ new Set([
  ".conf",
  ".config",
  ".ini",
  ".json",
  ".toml",
  ".txt",
  ".xml",
  ".yaml",
  ".yml"
]);
var SAFE_CREDENTIAL_FAMILY_SOURCE_EXTENSIONS = /* @__PURE__ */ new Set([
  ".c",
  ".cjs",
  ".cpp",
  ".cs",
  ".go",
  ".h",
  ".hpp",
  ".java",
  ".js",
  ".jsx",
  ".kt",
  ".kts",
  ".md",
  ".mjs",
  ".php",
  ".py",
  ".rb",
  ".rs",
  ".swift",
  ".ts",
  ".tsx"
]);
var CREDENTIAL_WRAPPER_EXTENSIONS = /* @__PURE__ */ new Set([
  ...PROTECTED_CREDENTIAL_DATA_EXTENSIONS,
  ".backup",
  ".bak",
  ".bz2",
  ".copy",
  ".gz",
  ".old",
  ".orig",
  ".original",
  ".save",
  ".saved",
  ".swp",
  ".temp",
  ".tar",
  ".tgz",
  ".tmp",
  ".7z",
  ".rar",
  ".xz",
  ".zip",
  ".zst"
]);
var PROTECTED_CREDENTIAL_DIRECTORY_NAMES = /* @__PURE__ */ new Set([
  ".aws",
  ".azure",
  ".bundle",
  ".cargo",
  ".dbt",
  ".docker",
  ".gem",
  ".git",
  ".gnupg",
  ".gradle",
  ".hex",
  ".kube",
  ".m2",
  ".nuget",
  ".password-store",
  ".ssh",
  ".terraform",
  ".terraform.d"
]);
var PROTECTED_CREDENTIAL_PATH_PREFIXES = [
  ".config/gcloud",
  ".config/composer",
  ".config/doctl",
  ".config/gh",
  ".config/heroku",
  ".config/hub",
  ".config/op",
  ".config/pypoetry",
  ".config/rclone",
  ".config/containers",
  ".local/share/keyrings"
];
var SAFE_HIDDEN_DIRECTORY_NAMES = /* @__PURE__ */ new Set([
  ".changeset",
  ".circleci",
  ".claude",
  ".devcontainer",
  ".github",
  ".husky",
  ".storybook",
  ".vscode"
]);
var SAFE_ENVIRONMENT_FILE_NAMES = /* @__PURE__ */ new Set([".env.example"]);
var SAFE_HIDDEN_FILE_NAMES = /* @__PURE__ */ new Set([
  ".browserslistrc",
  ".commitlintrc",
  ".dockerignore",
  ".editorconfig",
  ".env.example",
  ".eslintignore",
  ".eslintrc",
  ".gitattributes",
  ".gitignore",
  ".lintstagedrc",
  ".markdownlint",
  ".markdownlintignore",
  ".node-version",
  ".npmignore",
  ".nvmrc",
  ".prettierignore",
  ".prettierrc",
  ".python-version",
  ".ruby-version",
  ".swiftlint.yml",
  ".stylelintrc",
  ".tool-versions",
  ".watchmanconfig"
]);
var SAFE_HIDDEN_CONFIG_EXTENSIONS = [".cjs", ".js", ".json", ".mjs", ".yaml", ".yml"];
var SAFE_HIDDEN_CONFIG_BASES = [
  ".commitlintrc",
  ".eslintrc",
  ".lintstagedrc",
  ".markdownlint",
  ".prettierrc",
  ".stylelintrc"
];
function isSafeEnvironmentExample(segment) {
  return SAFE_ENVIRONMENT_FILE_NAMES.has(segment.toLocaleLowerCase("en-US"));
}
function isSafeHiddenFileName(segment) {
  if (SAFE_HIDDEN_FILE_NAMES.has(segment)) return true;
  return SAFE_HIDDEN_CONFIG_BASES.some(
    (base) => SAFE_HIDDEN_CONFIG_EXTENSIONS.some((extension) => segment === `${base}${extension}`)
  );
}
var CREDENTIAL_SEPARATORS = /[\p{Z}\p{Pd}\p{Pc}\u00b7\u2022\u2219]+/gu;
var CREDENTIAL_FAMILY_PATTERNS = [
  /(?:^|[._-])(?:auth|oauth|credentials?|creds?|passwords?|secrets?|tokens?)(?:[._-]|$)/u,
  /(?:^|[._-])(?:htpasswd|passwd|pw|pwd|shadow)(?:[._-]|$)/u,
  /(?:^|[._-])(?:(?:key|trust)[._-]?store|keychain|keyring|vault|wallet|logins?|kubeconfig|dockerconfigjson)(?:[._-]|$)/u,
  /(?:^|[._-])client[._-]?secret(?:[._-]|$)/u,
  /(?:^|[._-])service[._-]?account(?:[._-]|$)/u,
  /(?:^|[._-])(?:adc|sp|service[._-]?principal)(?:[._-]|$)/u,
  /(?:^|[._-])(?:pat|personal[._-]?access[._-]?tokens?)(?:[._-]|$)/u,
  /(?:^|[-_])(?:gpg|pgp|putty)(?:[-_]|$)/u,
  /(?:^|[._-])(?:(?:api|access|auth|bearer|consumer|private|refresh|secret)[._-]?)?(?:keys?|tokens?)(?:[._-]|$)/u
];
var CREDENTIAL_BACKUP_SUFFIX = /[._-](?:backup|bak|copy|old|orig|original|save|saved|swp|temp|tmp)(?=[._-]|$)/gu;
var PUBLIC_SSH_KEY = /^id_(?:dsa|ecdsa|ed25519|rsa)(?:_sk)?\.pub$/u;
var NUMBERED_EXTENSION = /^\.\d{1,14}$/u;
function containsCredentialFamily(value) {
  const candidate = value.normalize("NFKC").replace(CREDENTIAL_SEPARATORS, "_");
  return CREDENTIAL_FAMILY_PATTERNS.some((pattern2) => pattern2.test(candidate));
}
function isProtectedCredentialFileName(segment) {
  let candidate = segment.replace(/~/gu, "").replace(CREDENTIAL_BACKUP_SUFFIX, "");
  for (; ; ) {
    if (PROTECTED_CREDENTIAL_FILE_NAMES.has(candidate)) return true;
    const extension = path.extname(candidate);
    const stem = extension ? candidate.slice(0, -extension.length) : candidate;
    const credentialFamily = containsCredentialFamily(candidate) || containsCredentialFamily(stem);
    if (credentialFamily && (extension.length === 0 || extension === ".pub" || PROTECTED_CREDENTIAL_DATA_EXTENSIONS.has(extension) || !SAFE_CREDENTIAL_FAMILY_SOURCE_EXTENSIONS.has(extension))) {
      return true;
    }
    if (PUBLIC_SSH_KEY.test(candidate)) return false;
    if (PROTECTED_CREDENTIAL_FILE_EXTENSIONS.has(extension)) return true;
    if (!extension || !CREDENTIAL_WRAPPER_EXTENSIONS.has(extension) && !NUMBERED_EXTENSION.test(extension)) {
      return false;
    }
    candidate = stem;
  }
}
function isProtectedCredentialPath(relativePath, finalKind = "unknown") {
  const rawSegments = relativePath.split(/[\\/]/).filter((segment) => segment.length > 0 && segment !== "." && segment !== "..");
  const segments = rawSegments.map((segment) => segment.toLocaleLowerCase("en-US"));
  if (segments.some(
    (segment) => segment === ".env" || segment.startsWith(".env.") && !isSafeEnvironmentExample(segment) || segment === ".envrc" || segment.startsWith(".envrc.") || isProtectedCredentialFileName(segment) || PROTECTED_CREDENTIAL_DIRECTORY_NAMES.has(segment)
  )) {
    return true;
  }
  for (let index = 0; index < segments.length; index += 1) {
    const segment = segments[index] ?? "";
    if (!segment.startsWith(".")) continue;
    const isFinalSegment = index === segments.length - 1;
    if (SAFE_HIDDEN_DIRECTORY_NAMES.has(segment) && (!isFinalSegment || finalKind === "directory")) {
      continue;
    }
    if (isFinalSegment && finalKind === "file" && isSafeHiddenFileName(segment)) continue;
    return true;
  }
  const normalized = segments.join("/");
  return PROTECTED_CREDENTIAL_PATH_PREFIXES.some(
    (prefix) => `/${normalized}/`.includes(`/${prefix}/`)
  );
}
var pattern = (expression) => ({ source: expression.source, flags: expression.flags });
var PROTECTED_CREDENTIAL_RULE = Object.freeze({
  fileNames: [...PROTECTED_CREDENTIAL_FILE_NAMES],
  fileExtensions: [...PROTECTED_CREDENTIAL_FILE_EXTENSIONS],
  dataExtensions: [...PROTECTED_CREDENTIAL_DATA_EXTENSIONS],
  safeFamilySourceExtensions: [...SAFE_CREDENTIAL_FAMILY_SOURCE_EXTENSIONS],
  wrapperExtensions: [...CREDENTIAL_WRAPPER_EXTENSIONS],
  directoryNames: [...PROTECTED_CREDENTIAL_DIRECTORY_NAMES],
  pathPrefixes: [...PROTECTED_CREDENTIAL_PATH_PREFIXES],
  safeHiddenDirectoryNames: [...SAFE_HIDDEN_DIRECTORY_NAMES],
  safeEnvironmentFileNames: [...SAFE_ENVIRONMENT_FILE_NAMES],
  safeHiddenFileNames: [...SAFE_HIDDEN_FILE_NAMES],
  safeHiddenConfigBases: [...SAFE_HIDDEN_CONFIG_BASES],
  safeHiddenConfigExtensions: [...SAFE_HIDDEN_CONFIG_EXTENSIONS],
  separators: pattern(CREDENTIAL_SEPARATORS),
  familyPatterns: CREDENTIAL_FAMILY_PATTERNS.map(pattern),
  backupSuffix: pattern(CREDENTIAL_BACKUP_SUFFIX),
  publicSshKey: pattern(PUBLIC_SSH_KEY),
  numberedExtension: pattern(NUMBERED_EXTENSION)
});

// main/services/design-canvas/components/tsconfig-paths-core.ts
import fs from "node:fs";
import path2 from "node:path";
var TSCONFIG_MAX_BYTES = 512 * 1024;
var TSCONFIG_MAX_EXTENDS_DEPTH = 5;
function isInside(parent, child) {
  const rel = path2.relative(parent, child);
  return rel === "" || !rel.startsWith("..") && !path2.isAbsolute(rel);
}
function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}
function escapeReplacement(value) {
  return value.replace(/\$/g, "$$$$");
}
function stripJsonc(raw) {
  const withoutComments = [];
  let inString = false;
  let escaped = false;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i];
    if (inString) {
      withoutComments.push(ch);
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
      }
      continue;
    }
    if (ch === '"') {
      inString = true;
      withoutComments.push(ch);
      continue;
    }
    if (ch === "/" && raw[i + 1] === "/") {
      i += 2;
      while (i < raw.length && raw[i] !== "\n" && raw[i] !== "\r") {
        i += 1;
      }
      if (i < raw.length) {
        withoutComments.push(raw[i]);
      }
      continue;
    }
    if (ch === "/" && raw[i + 1] === "*") {
      i += 2;
      while (i < raw.length && !(raw[i] === "*" && raw[i + 1] === "/")) {
        i += 1;
      }
      if (i < raw.length) {
        i += 1;
      }
      withoutComments.push(" ");
      continue;
    }
    withoutComments.push(ch);
  }
  const pass1 = withoutComments.join("");
  const out = [];
  inString = false;
  escaped = false;
  let pendingCommaIndex = -1;
  for (let i = 0; i < pass1.length; i += 1) {
    const ch = pass1[i];
    if (inString) {
      out.push(ch);
      if (escaped) {
        escaped = false;
      } else if (ch === "\\") {
        escaped = true;
      } else if (ch === '"') {
        inString = false;
      }
      continue;
    }
    if (ch === '"') {
      inString = true;
      pendingCommaIndex = -1;
      out.push(ch);
      continue;
    }
    if (ch === " " || ch === "	" || ch === "\r" || ch === "\n") {
      out.push(ch);
      continue;
    }
    if (ch === ",") {
      pendingCommaIndex = out.length;
      out.push(ch);
      continue;
    }
    if (ch === "}" || ch === "]") {
      if (pendingCommaIndex !== -1) {
        out[pendingCommaIndex] = "";
        pendingCommaIndex = -1;
      }
      out.push(ch);
      continue;
    }
    pendingCommaIndex = -1;
    out.push(ch);
  }
  return out.join("");
}
function readConfinedJsoncFile(candidate, workspaceReal, refused) {
  let stat;
  try {
    stat = fs.lstatSync(candidate);
  } catch {
    return null;
  }
  if (!stat.isFile() || stat.isSymbolicLink() || stat.size > TSCONFIG_MAX_BYTES) {
    return null;
  }
  let realPath;
  try {
    realPath = fs.realpathSync(candidate);
  } catch {
    return null;
  }
  if (!isInside(workspaceReal, realPath) || refused(realPath)) {
    return null;
  }
  let raw;
  try {
    raw = fs.readFileSync(realPath, "utf8");
  } catch {
    return null;
  }
  if (Buffer.byteLength(raw, "utf8") > TSCONFIG_MAX_BYTES) {
    return null;
  }
  let parsed;
  try {
    parsed = JSON.parse(stripJsonc(raw));
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return null;
  }
  const obj = parsed;
  const extendsList = [];
  if (typeof obj.extends === "string") {
    extendsList.push(obj.extends);
  } else if (Array.isArray(obj.extends)) {
    for (const item of obj.extends) {
      if (typeof item === "string") extendsList.push(item);
    }
  }
  const co = obj.compilerOptions && typeof obj.compilerOptions === "object" && !Array.isArray(obj.compilerOptions) ? obj.compilerOptions : void 0;
  const baseUrl = typeof co?.baseUrl === "string" && co.baseUrl.trim() ? co.baseUrl.trim() : void 0;
  const paths = co?.paths && typeof co.paths === "object" && !Array.isArray(co.paths) ? co.paths : void 0;
  return {
    realPath,
    dir: path2.dirname(realPath),
    baseUrl,
    paths,
    extendsList
  };
}
function isRelativeExtends(spec) {
  return spec.startsWith("./") || spec.startsWith("../");
}
function resolveRelativeExtends(fromDir, spec) {
  const exact = path2.resolve(fromDir, spec);
  if (spec.endsWith(".json")) {
    return [exact];
  }
  return [exact, `${exact}.json`];
}
function readConfinedTsconfigChain(workspaceReal, appReal, refused) {
  const empty = { baseUrlDir: appReal, paths: {}, configFiles: [] };
  const tsconfigPath = path2.join(appReal, "tsconfig.json");
  const jsconfigPath = path2.join(appReal, "jsconfig.json");
  let entryPath = null;
  for (const candidate of [tsconfigPath, jsconfigPath]) {
    try {
      fs.lstatSync(candidate);
      entryPath = candidate;
      break;
    } catch {
    }
  }
  if (!entryPath) {
    return empty;
  }
  const visited = /* @__PURE__ */ new Set();
  const configFiles = [];
  const collectLayers = (filePath, depth) => {
    if (depth > TSCONFIG_MAX_EXTENDS_DEPTH) {
      return [];
    }
    const layer = readConfinedJsoncFile(filePath, workspaceReal, refused);
    if (!layer || visited.has(layer.realPath)) {
      return [];
    }
    visited.add(layer.realPath);
    configFiles.push(layer.realPath);
    const baseLayers = [];
    if (depth < TSCONFIG_MAX_EXTENDS_DEPTH) {
      for (const ext of layer.extendsList) {
        if (!isRelativeExtends(ext) || ext.includes("\0")) {
          continue;
        }
        for (const candidate of resolveRelativeExtends(layer.dir, ext)) {
          if (!isInside(workspaceReal, candidate)) {
            continue;
          }
          const loaded = collectLayers(candidate, depth + 1);
          if (loaded.length > 0) {
            baseLayers.push(...loaded);
            break;
          }
        }
      }
    }
    return [...baseLayers, layer];
  };
  const layers = collectLayers(entryPath, 0);
  if (layers.length === 0) {
    return empty;
  }
  let mergedBaseUrlDir;
  let pathsAnchorDir;
  let mergedPaths = {};
  for (const layer of layers) {
    if (layer.baseUrl !== void 0) {
      mergedBaseUrlDir = path2.resolve(layer.dir, layer.baseUrl);
    }
    if (layer.paths !== void 0) {
      mergedPaths = layer.paths;
      pathsAnchorDir = layer.dir;
    }
  }
  return {
    baseUrlDir: mergedBaseUrlDir ?? pathsAnchorDir ?? appReal,
    paths: mergedPaths,
    configFiles
  };
}
function isConfinedTargetPath(resolvedTarget, workspaceReal, refused) {
  if (!isInside(workspaceReal, resolvedTarget) || refused(resolvedTarget)) {
    return false;
  }
  let probe = resolvedTarget;
  while (true) {
    try {
      const existingReal = fs.realpathSync(probe);
      if (!isInside(workspaceReal, existingReal) || refused(existingReal)) {
        return false;
      }
      const tail = path2.relative(probe, resolvedTarget);
      const effectiveReal = tail ? path2.join(existingReal, tail) : existingReal;
      return isInside(workspaceReal, effectiveReal) && !refused(effectiveReal);
    } catch (err) {
      const code = err.code;
      if (code !== "ENOENT" && code !== "ENOTDIR") {
        return false;
      }
      const parent = path2.dirname(probe);
      if (parent === probe) {
        return false;
      }
      probe = parent;
    }
  }
}
var RESERVED_ALIAS_SPECIFIERS = [
  "react",
  "react/jsx-dev-runtime",
  "react-dom",
  "react-dom/client",
  "next",
  "next/link",
  "/@vite/client",
  "/@fs/a"
];
function matchesReservedSpecifier(find) {
  return RESERVED_ALIAS_SPECIFIERS.some((spec) => find.test(spec));
}
function loadConfinedTsconfigPaths(workspaceReal, appReal, refused) {
  const chain = readConfinedTsconfigChain(workspaceReal, appReal, refused);
  const dropped = [];
  const pending = [];
  for (const [pattern2, rawTargets] of Object.entries(chain.paths)) {
    if (!pattern2 || pattern2.includes("\0")) {
      dropped.push(pattern2);
      continue;
    }
    if (!Array.isArray(rawTargets) || typeof rawTargets[0] !== "string") {
      dropped.push(pattern2);
      continue;
    }
    const target = rawTargets[0].trim();
    if (!target || target.includes("\0")) {
      dropped.push(pattern2);
      continue;
    }
    const patternStar = pattern2.indexOf("*");
    if (patternStar !== -1 && pattern2.indexOf("*", patternStar + 1) !== -1) {
      dropped.push(pattern2);
      continue;
    }
    const targetStar = target.indexOf("*");
    if (targetStar !== -1 && target.indexOf("*", targetStar + 1) !== -1) {
      dropped.push(pattern2);
      continue;
    }
    if (patternStar === -1) {
      if (targetStar !== -1) {
        dropped.push(pattern2);
        continue;
      }
      const resolved = path2.resolve(chain.baseUrlDir, target);
      if (!isConfinedTargetPath(resolved, workspaceReal, refused)) {
        dropped.push(pattern2);
        continue;
      }
      const find2 = new RegExp(`^${escapeRegExp(pattern2)}$`);
      if (matchesReservedSpecifier(find2)) {
        dropped.push(pattern2);
        continue;
      }
      pending.push({
        find: find2,
        replacement: escapeReplacement(resolved),
        sortLength: pattern2.length,
        exact: true,
        pattern: pattern2
      });
      continue;
    }
    const prefix = pattern2.slice(0, patternStar);
    const suffix = pattern2.slice(patternStar + 1);
    if (prefix === "") {
      dropped.push(pattern2);
      continue;
    }
    const targetPrefix = targetStar === -1 ? target : target.slice(0, targetStar);
    const targetSuffix = targetStar === -1 ? "" : target.slice(targetStar + 1);
    if (targetSuffix.split(/[\\/]/).includes("..")) {
      dropped.push(pattern2);
      continue;
    }
    const resolvedBase = path2.resolve(chain.baseUrlDir, targetPrefix || ".");
    if (!isConfinedTargetPath(resolvedBase, workspaceReal, refused)) {
      dropped.push(pattern2);
      continue;
    }
    const find = new RegExp(`^${escapeRegExp(prefix)}(.*)${escapeRegExp(suffix)}$`);
    if (matchesReservedSpecifier(find)) {
      dropped.push(pattern2);
      continue;
    }
    const needsSlash = targetPrefix === "" || targetPrefix === "." || targetPrefix === ".." || targetPrefix.endsWith("/") || targetPrefix.endsWith(path2.sep);
    const escapedBase = escapeReplacement(resolvedBase);
    const escapedSuffix = escapeReplacement(targetSuffix);
    const replacement = targetStar === -1 ? escapedBase : `${escapedBase}${needsSlash ? path2.sep : ""}$1${escapedSuffix}`;
    pending.push({
      find,
      replacement,
      sortLength: prefix.length,
      exact: false,
      pattern: pattern2
    });
  }
  pending.sort((a, b) => {
    if (b.sortLength !== a.sortLength) return b.sortLength - a.sortLength;
    if (a.exact !== b.exact) return a.exact ? -1 : 1;
    return a.pattern.localeCompare(b.pattern);
  });
  return {
    aliases: pending.map(({ find, replacement }) => ({ find, replacement })),
    dropped,
    configFiles: chain.configFiles
  };
}

// main/services/design-canvas/components/board-runner-core.ts
var BOARD_FS_DENY = [
  ".env",
  ".env.*",
  "*.{crt,pem}",
  "**/.git/**",
  "**/.ssh/**",
  "**/.aws/**",
  "**/.gnupg/**",
  "**/.npmrc",
  "**/.netrc"
];
var CONFLICTING_PLUGIN_PREFIXES = [
  "tanstack-router",
  "tanstack-start",
  "react-router",
  "remix",
  "vike",
  "nitro",
  "astro",
  "sveltekit",
  "nuxt",
  "vite-plugin-ssr",
  "vite-plugin-pwa",
  "vite:legacy"
];
var REACT_PLUGIN_NAMES = [
  "vite:react-babel",
  "vite:react-swc",
  "vite:react-oxc",
  "vite:react-refresh"
];
function isInside2(parent, child) {
  const rel = path3.relative(parent, child);
  return rel === "" || !rel.startsWith("..") && !path3.isAbsolute(rel);
}
async function flattenVitePlugins(raw) {
  const out = [];
  const visit = async (item) => {
    const resolved = await item;
    if (!resolved) return;
    if (Array.isArray(resolved)) {
      for (const child of resolved) await visit(child);
      return;
    }
    if (typeof resolved === "object") out.push(resolved);
  };
  await visit(raw);
  return out;
}
function stripConflictingPlugins(plugins) {
  return plugins.filter((plugin) => {
    const name = typeof plugin.name === "string" ? plugin.name.toLowerCase() : "";
    if (!name) return true;
    return !CONFLICTING_PLUGIN_PREFIXES.some((prefix) => name.startsWith(prefix));
  });
}
function hasReactVitePlugin(plugins) {
  return plugins.some((plugin) => {
    const name = typeof plugin.name === "string" ? plugin.name : "";
    return REACT_PLUGIN_NAMES.some((match) => name === match || name.startsWith(`${match}:`));
  });
}
function createBoardServeGuard(input) {
  const { workspaces, served, unruled, canvasExemptDirs } = input;
  const within = (dirs, file) => dirs.some((dir) => isInside2(dir, file));
  const ruledAway = (file, kind) => {
    if (within(unruled, file)) return false;
    const exempt = canvasExemptDirs.find((dir) => isInside2(dir, file));
    if (exempt !== void 0) {
      const sub = path3.relative(exempt, file);
      if (sub === "") return false;
      return isProtectedCredentialPath(sub, kind);
    }
    const base = workspaces.find((dir) => isInside2(dir, file));
    return base !== void 0 && isProtectedCredentialPath(path3.relative(base, file), kind);
  };
  return (file) => {
    let real;
    let kind;
    try {
      real = fs2.realpathSync(file);
      kind = fs2.statSync(real).isDirectory() ? "directory" : "file";
    } catch {
      return false;
    }
    if (!within([...served, ...unruled], real)) return true;
    return ruledAway(path3.resolve(file), kind) || ruledAway(real, kind);
  };
}
function requestedFiles(url, root) {
  const pathname = url.split(/[?#]/u)[0] ?? "/";
  let decoded;
  try {
    decoded = decodeURIComponent(pathname);
  } catch {
    return null;
  }
  if (decoded.includes("\0")) return null;
  if (decoded.startsWith("/@fs/")) {
    const rest = decoded.slice("/@fs/".length);
    return [path3.resolve("/", rest)];
  }
  if (decoded.startsWith("/@vite/") || decoded.startsWith("/@id/") || decoded.startsWith("/@react-refresh") || decoded.startsWith("/__aiden/")) {
    return [];
  }
  return [path3.join(root, decoded), path3.join(root, "public", decoded)];
}
function collectWorkspaceNodeModules(workspaceReal, appReal) {
  const lexical = [];
  const reals = [];
  let current = appReal;
  for (let i = 0; i < 64; i += 1) {
    if (!isInside2(workspaceReal, current)) break;
    const nm = path3.join(current, "node_modules");
    if (fs2.existsSync(nm)) {
      lexical.push(nm);
      try {
        const real = fs2.realpathSync(nm);
        if (!reals.includes(real)) reals.push(real);
      } catch {
      }
    }
    if (current === workspaceReal) break;
    const parent = path3.dirname(current);
    if (parent === current) break;
    current = parent;
  }
  return { lexical, reals };
}
function isCandidateAllowed(candidate, allowedDirs, refused) {
  if (!allowedDirs.some((dir) => isInside2(dir, candidate))) return false;
  if (refused(candidate)) return false;
  try {
    const real = fs2.realpathSync(candidate);
    if (!allowedDirs.some((dir) => isInside2(dir, real))) return false;
    if (refused(real)) return false;
  } catch {
    let ancestor = path3.dirname(candidate);
    while (ancestor !== path3.dirname(ancestor)) {
      try {
        const ancReal = fs2.realpathSync(ancestor);
        if (!allowedDirs.some((dir) => isInside2(dir, ancReal))) return false;
        break;
      } catch {
        ancestor = path3.dirname(ancestor);
      }
    }
  }
  return true;
}
function resolveSafeAliasReplacement(replacement, ctx, isRegex = false) {
  if (typeof replacement !== "string") return { ok: false };
  const trimmed = replacement.trim();
  if (!trimmed) return { ok: true, replacement };
  const probe = isRegex ? trimmed.replace(/\$\$/gu, "$") : trimmed;
  if (probe.startsWith("file:")) {
    try {
      const candidate = fileURLToPath(probe);
      return isCandidateAllowed(candidate, ctx.fsAllow, ctx.refused) ? { ok: true, replacement } : { ok: false };
    } catch {
      return { ok: false };
    }
  }
  if (probe.startsWith("/@fs/")) {
    const candidate = path3.resolve("/", probe.slice("/@fs/".length));
    return isCandidateAllowed(candidate, ctx.fsAllow, ctx.refused) ? { ok: true, replacement } : { ok: false };
  }
  if (probe.startsWith(".")) {
    const candidate = path3.resolve(ctx.appReal, probe);
    return isCandidateAllowed(candidate, ctx.fsAllow, ctx.refused) ? { ok: true, replacement } : { ok: false };
  }
  if (path3.isAbsolute(probe)) {
    const direct = path3.resolve(probe);
    if (isCandidateAllowed(direct, ctx.fsAllow, ctx.refused)) {
      return { ok: true, replacement };
    }
    const rootRel = path3.resolve(ctx.appReal, probe.replace(/^\/+/u, ""));
    if (isInside2(ctx.workspaceReal, rootRel) && fs2.existsSync(rootRel) && isCandidateAllowed(rootRel, [ctx.workspaceReal], ctx.refused)) {
      return { ok: true, replacement: probe.endsWith("/") ? `${rootRel}${path3.sep}` : rootRel };
    }
    return { ok: false };
  }
  return { ok: true, replacement };
}
function isAliasReplacementSafe(replacement, ctx, isRegex = false) {
  return resolveSafeAliasReplacement(replacement, ctx, isRegex).ok;
}
function sanitizeResolveAlias(rawAlias, ctx) {
  if (!rawAlias) return rawAlias;
  if (Array.isArray(rawAlias)) {
    const out = [];
    for (const entry of rawAlias) {
      if (!entry || typeof entry !== "object") continue;
      const rec = entry;
      const checked = resolveSafeAliasReplacement(rec.replacement, ctx, rec.find instanceof RegExp);
      if (checked.ok) {
        out.push(checked.replacement === rec.replacement ? rec : { ...rec, replacement: checked.replacement });
      } else {
        process.stderr.write(`AIDEN_BOARD_WARN alias-dropped ${String(rec.find ?? "")}
`);
      }
    }
    return out;
  }
  if (typeof rawAlias === "object") {
    const out = {};
    for (const [k, v] of Object.entries(rawAlias)) {
      const checked = resolveSafeAliasReplacement(v, ctx);
      if (checked.ok) {
        out[k] = checked.replacement;
      } else {
        process.stderr.write(`AIDEN_BOARD_WARN alias-dropped ${k}
`);
      }
    }
    return out;
  }
  return void 0;
}
var DISABLED_ENV_PREFIX = "__AIDEN_DISABLED_ENV_PREFIX__";
var BUNDLED_PROCESS_ENV_DEFINE = JSON.stringify({ NODE_ENV: "development" });
function assertResolvedBoardConfig(cfg, expected) {
  const server = cfg.server ?? {};
  if (cfg.base !== "/") throw new Error(`board-config-refused: base=${String(cfg.base)}`);
  if (typeof cfg.cacheDir !== "string" || path3.resolve(cfg.cacheDir) !== path3.resolve(expected.cacheDir)) {
    throw new Error(`board-config-refused: cacheDir=${String(cfg.cacheDir)}`);
  }
  if (expected.publicDir !== void 0) {
    const pub = cfg.publicDir;
    const isOff = pub === false || pub === "";
    if (expected.publicDir === false) {
      if (!isOff) throw new Error(`board-config-refused: publicDir=${String(pub)}`);
    } else if (!isOff && (typeof pub !== "string" || path3.resolve(pub) !== path3.resolve(expected.publicDir))) {
      throw new Error(`board-config-refused: publicDir=${String(pub)}`);
    }
  }
  const expectedEnvDir = expected.envDir !== void 0 ? expected.envDir : expected.appReal;
  if (expectedEnvDir === false) {
    if (cfg.envDir !== false) {
      throw new Error(`board-config-refused: envDir=${String(cfg.envDir)}`);
    }
  } else if (expectedEnvDir !== void 0) {
    if (typeof cfg.envDir !== "string" || path3.resolve(cfg.envDir) !== path3.resolve(expectedEnvDir)) {
      throw new Error(`board-config-refused: envDir=${String(cfg.envDir)}`);
    }
  }
  if (expected.bundledVite === true) {
    const defineObj = cfg.define && typeof cfg.define === "object" ? cfg.define : null;
    if (!defineObj || defineObj["process.env"] !== BUNDLED_PROCESS_ENV_DEFINE) {
      throw new Error(`board-config-refused: define.process.env=${String(defineObj?.["process.env"])}`);
    }
    if (cfg.envPrefix !== DISABLED_ENV_PREFIX) {
      throw new Error(`board-config-refused: envPrefix=${String(cfg.envPrefix)}`);
    }
  }
  if (server.host !== "127.0.0.1") throw new Error(`board-config-refused: host=${String(server.host)}`);
  if (server.https) throw new Error("board-config-refused: https");
  const proxy = server.proxy;
  if (proxy && typeof proxy === "object" && Object.keys(proxy).length > 0) {
    throw new Error("board-config-refused: proxy");
  }
  if (server.open) throw new Error("board-config-refused: open");
  if (server.cors) throw new Error("board-config-refused: cors");
  if (server.allowedHosts === true) {
    throw new Error("board-config-refused: allowedHosts");
  }
  if (Array.isArray(server.allowedHosts)) {
    const loopbackHosts = /* @__PURE__ */ new Set(["127.0.0.1", "localhost", "::1", "[::1]"]);
    for (const host of server.allowedHosts) {
      if (typeof host !== "string" || !loopbackHosts.has(host.toLowerCase())) {
        throw new Error(`board-config-refused: allowedHosts=${String(host)}`);
      }
    }
  }
  if (server.headers && typeof server.headers === "object" && Object.keys(server.headers).length > 0) {
    throw new Error("board-config-refused: headers");
  }
  if (server.origin) {
    throw new Error(`board-config-refused: origin=${String(server.origin)}`);
  }
  const ws = server.ws;
  if (ws !== void 0 && ws !== false) {
    if (typeof ws !== "object" || ws === null || ws.host !== "127.0.0.1") {
      throw new Error("board-config-refused: ws");
    }
  }
  const hmr = server.hmr;
  if (hmr !== false && (!hmr || typeof hmr !== "object" || hmr.host !== "127.0.0.1")) {
    throw new Error("board-config-refused: hmr");
  }
  if (expected.fsAllow !== void 0) {
    const fsCfg = server.fs && typeof server.fs === "object" ? server.fs : null;
    if (!fsCfg || fsCfg.strict !== true) throw new Error("board-config-refused: fs.strict");
    if (!Array.isArray(fsCfg.allow)) throw new Error("board-config-refused: fs.allow");
    for (const entry of fsCfg.allow) {
      if (typeof entry !== "string") throw new Error("board-config-refused: fs.allow");
      const resolvedEntry = path3.resolve(entry);
      if (!expected.fsAllow.some((dir) => isInside2(dir, resolvedEntry))) {
        throw new Error(`board-config-refused: fs.allow=${resolvedEntry}`);
      }
    }
    if (!Array.isArray(fsCfg.deny)) throw new Error("board-config-refused: fs.deny");
    const denySet = new Set(fsCfg.deny.filter((d) => typeof d === "string"));
    for (const reqDeny of BOARD_FS_DENY) {
      if (!denySet.has(reqDeny)) throw new Error(`board-config-refused: fs.deny missing ${reqDeny}`);
    }
  }
  if (expected.appReal !== void 0 && expected.fsAllow !== void 0 && expected.refused !== void 0) {
    const resolveCfg = cfg.resolve && typeof cfg.resolve === "object" ? cfg.resolve : null;
    const rawAlias = resolveCfg?.alias;
    const ctx = {
      appReal: expected.appReal,
      workspaceReal: expected.workspaceReal ?? expected.appReal,
      fsAllow: expected.fsAllow,
      refused: expected.refused
    };
    if (Array.isArray(rawAlias)) {
      for (const entry of rawAlias) {
        if (!entry || typeof entry !== "object") continue;
        const rec = entry;
        if (!isAliasReplacementSafe(rec.replacement, ctx, rec.find instanceof RegExp)) {
          throw new Error(`board-config-refused: resolve.alias=${String(rec.replacement)}`);
        }
      }
    } else if (rawAlias && typeof rawAlias === "object") {
      for (const value of Object.values(rawAlias)) {
        if (!isAliasReplacementSafe(value, ctx)) {
          throw new Error(`board-config-refused: resolve.alias=${String(value)}`);
        }
      }
    }
  }
}
function assertListeningLoopback(httpServer, expectedPort) {
  if (!httpServer) throw new Error("board-config-refused: missing httpServer");
  if (httpServer instanceof tls.Server) throw new Error("board-config-refused: tls server");
  const addr = httpServer.address();
  if (!addr || typeof addr === "string") throw new Error("board-config-refused: non-tcp address");
  if (addr.address !== "127.0.0.1") throw new Error(`board-config-refused: non-loopback ${addr.address}`);
  if (expectedPort > 0 && addr.port !== expectedPort) {
    throw new Error(`board-config-refused: port ${addr.port} !== ${expectedPort}`);
  }
  return { host: "127.0.0.1", port: addr.port };
}
function escapeHtml(text) {
  return text.replace(/&/gu, "&amp;").replace(/</gu, "&lt;").replace(/>/gu, "&gt;").replace(/"/gu, "&quot;");
}
function buildCardEntryModule(input) {
  const compSpec = JSON.stringify(`/@fs/${input.componentAbs.replace(/^\/+/u, "")}`);
  const exportJson = JSON.stringify(input.exportName);
  const setupImport = input.setupAbs ? `import * as AidenSetupMod from ${JSON.stringify(`/@fs/${input.setupAbs.replace(/^\/+/u, "")}`)};` : "const AidenSetupMod = null;";
  return `import React from "react";
import { createRoot } from "react-dom/client";
import * as AidenCardMod from ${compSpec};
${setupImport}

const Card = AidenCardMod[${exportJson}];
const Setup = AidenSetupMod ? (AidenSetupMod.default ?? AidenSetupMod.CanvasSetup ?? AidenSetupMod.Setup ?? null) : null;

class CardErrorBoundary extends React.Component {
  constructor(props) { super(props); this.state = { error: null }; }
  static getDerivedStateFromError(error) { return { error }; }
  componentDidCatch(error) {
    const err = error instanceof Error ? error : new Error(String(error));
    const entry = { message: err.message || String(error), stack: err.stack || null, reported: false, reportedAfterReady: false };
    window.__aidenLastCardError = entry;
    queueMicrotask(() => {
      if (!entry.reported) throw err;
    });
  }
  render() {
    if (this.state.error) {
      return React.createElement(
        "div",
        { "data-aiden-card-error": "1", style: { padding: "12px", fontFamily: "system-ui, sans-serif", fontSize: "12px", color: "#b91c1c" } },
        String(this.state.error?.message || this.state.error),
      );
    }
    return this.props.children;
  }
}

function Mount() {
  const readScheme = () => {
    const root = document.documentElement;
    if (root && (root.classList.contains("dark") || root.getAttribute("data-theme") === "dark")) {
      return "dark";
    }
    return window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  };
  const [scheme, setScheme] = React.useState(readScheme);
  React.useEffect(() => {
    const sync = () => setScheme(readScheme());
    sync();
    const mq = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)");
    mq?.addEventListener?.("change", sync);
    const mo = typeof MutationObserver !== "undefined" ? new MutationObserver(sync) : null;
    if (mo && document.documentElement) {
      mo.observe(document.documentElement, { attributes: true, attributeFilter: ["class", "data-theme"] });
    }
    return () => {
      mq?.removeEventListener?.("change", sync);
      mo?.disconnect();
    };
  }, []);
  if (typeof Card !== "function") {
    throw new Error("Export " + ${exportJson} + " is not a React component function.");
  }
  const inner = React.createElement(Card, null);
  const wrapped = Setup ? React.createElement(Setup, { colorScheme: scheme }, inner) : inner;
  return React.createElement(CardErrorBoundary, null, wrapped);
}

const el = document.getElementById("aiden-card-root");
if (el) {
  const root = el.__aidenRoot || (el.__aidenRoot = createRoot(el));
  root.render(React.createElement(Mount, null));
}
if (import.meta.hot) {
  import.meta.hot.accept();
}
`;
}
async function tryResolveAppReactPlugin(workspaceReal, appReal) {
  const req = createRequire(path3.join(appReal, "package.json"));
  for (const pkg of ["@vitejs/plugin-react", "@vitejs/plugin-react-swc"]) {
    let resolved;
    try {
      resolved = req.resolve(pkg);
    } catch {
      continue;
    }
    if (!isInside2(workspaceReal, resolved)) {
      const { reals } = collectWorkspaceNodeModules(workspaceReal, appReal);
      if (!reals.some((r) => isInside2(r, resolved))) continue;
    }
    try {
      const mod = await import(pathToFileURL(resolved).href);
      if (typeof mod.default === "function") {
        return await flattenVitePlugins(mod.default());
      }
    } catch {
      continue;
    }
  }
  return null;
}
var SHIMMED_NEXT_MAP = {
  "next/link": "link.mjs",
  "next/image": "image.mjs",
  "next/navigation": "navigation.mjs",
  "next/router": "router.mjs",
  "next/head": "head.mjs",
  "next/dynamic": "dynamic.mjs",
  "next/script": "script.mjs",
  "next/font/local": "font.mjs",
  "next/font/google": "font.mjs"
};
var VIRTUAL_NEXT_UNSUPPORTED_PREFIX = "\0aiden-next-unsupported:";
function isIdentStart(ch) {
  const c = ch.charCodeAt(0);
  return c >= 65 && c <= 90 || c >= 97 && c <= 122 || c === 95 || c === 36;
}
function isIdentPart(ch) {
  const c = ch.charCodeAt(0);
  return isIdentStart(ch) || c >= 48 && c <= 57;
}
function isWs(ch) {
  return ch === " " || ch === "	" || ch === "\r" || ch === "\n" || ch === "\f" || ch === "\v";
}
function skipWsAndComments(code, start) {
  let i = start;
  while (i < code.length) {
    const ch = code[i];
    if (isWs(ch)) {
      i += 1;
      continue;
    }
    if (ch === "/" && code[i + 1] === "/") {
      i += 2;
      while (i < code.length && code[i] !== "\n" && code[i] !== "\r") i += 1;
      continue;
    }
    if (ch === "/" && code[i + 1] === "*") {
      i += 2;
      while (i < code.length && !(code[i] === "*" && code[i + 1] === "/")) i += 1;
      if (i < code.length) i += 2;
      continue;
    }
    break;
  }
  return i;
}
function readIdent(code, start) {
  if (start >= code.length || !isIdentStart(code[start])) return null;
  let i = start + 1;
  while (i < code.length && isIdentPart(code[i])) i += 1;
  return { value: code.slice(start, i), end: i };
}
function readQuotedString(code, start) {
  const quote = code[start];
  if (quote !== '"' && quote !== "'") return null;
  let i = start + 1;
  let value = "";
  while (i < code.length) {
    const ch = code[i];
    if (ch === "\\") {
      if (i + 1 < code.length) {
        value += code[i + 1];
        i += 2;
      } else {
        return null;
      }
      continue;
    }
    if (ch === quote) {
      return { value, end: i + 1 };
    }
    if (ch === "\n" || ch === "\r") return null;
    value += ch;
    i += 1;
  }
  return null;
}
function rewriteNextFontGoogleImports(code) {
  if (!code.includes("next/font/google")) return code;
  const out = [];
  let changed = false;
  let helperCounter = 0;
  let i = 0;
  while (i < code.length) {
    const ch = code[i];
    if (ch === "/" && code[i + 1] === "/") {
      const start = i;
      i += 2;
      while (i < code.length && code[i] !== "\n" && code[i] !== "\r") i += 1;
      out.push(code.slice(start, i));
      continue;
    }
    if (ch === "/" && code[i + 1] === "*") {
      const start = i;
      i += 2;
      while (i < code.length && !(code[i] === "*" && code[i + 1] === "/")) i += 1;
      if (i < code.length) i += 2;
      out.push(code.slice(start, i));
      continue;
    }
    if (ch === '"' || ch === "'") {
      const start = i;
      const quote = ch;
      i += 1;
      while (i < code.length) {
        const c = code[i];
        if (c === "\\") {
          i += Math.min(2, code.length - i);
          continue;
        }
        i += 1;
        if (c === quote) break;
      }
      out.push(code.slice(start, i));
      continue;
    }
    if (ch === "`") {
      const start = i;
      i += 1;
      while (i < code.length) {
        const c = code[i];
        if (c === "\\") {
          i += Math.min(2, code.length - i);
          continue;
        }
        i += 1;
        if (c === "`") break;
      }
      out.push(code.slice(start, i));
      continue;
    }
    if (ch === "i" && code.startsWith("import", i) && (i === 0 || !isIdentPart(code[i - 1]) && code[i - 1] !== ".") && (i + 6 >= code.length || !isIdentPart(code[i + 6]))) {
      const stmtStart = i;
      let pos = skipWsAndComments(code, i + 6);
      const maybeType = readIdent(code, pos);
      if (maybeType && maybeType.value === "type") {
        const afterType = skipWsAndComments(code, maybeType.end);
        if (code[afterType] === "{" || code[afterType] === "*") {
          out.push(code.slice(stmtStart, maybeType.end));
          i = maybeType.end;
          continue;
        }
      }
      if (code[pos] === "{") {
        pos += 1;
        const specifiers = [];
        let ok = true;
        while (pos < code.length) {
          pos = skipWsAndComments(code, pos);
          if (code[pos] === "}") {
            pos += 1;
            break;
          }
          const first = readIdent(code, pos);
          if (!first) {
            ok = false;
            break;
          }
          pos = skipWsAndComments(code, first.end);
          let isTypeSpec = false;
          let imported = first.value;
          if (first.value === "type" && pos < code.length && isIdentStart(code[pos])) {
            const actual = readIdent(code, pos);
            if (actual && actual.value !== "as") {
              isTypeSpec = true;
              imported = actual.value;
              pos = skipWsAndComments(code, actual.end);
            }
          }
          let local = imported;
          const maybeAs = readIdent(code, pos);
          if (maybeAs && maybeAs.value === "as") {
            pos = skipWsAndComments(code, maybeAs.end);
            const alias = readIdent(code, pos);
            if (!alias) {
              ok = false;
              break;
            }
            local = alias.value;
            pos = skipWsAndComments(code, alias.end);
          }
          if (!isTypeSpec) {
            specifiers.push({ imported, local });
          }
          if (code[pos] === ",") {
            pos += 1;
            continue;
          }
          if (code[pos] === "}") {
            pos += 1;
            break;
          }
          ok = false;
          break;
        }
        if (ok && specifiers.length > 0) {
          pos = skipWsAndComments(code, pos);
          const fromKw = readIdent(code, pos);
          if (fromKw && fromKw.value === "from") {
            pos = skipWsAndComments(code, fromKw.end);
            const modStr = readQuotedString(code, pos);
            if (modStr && (modStr.value === "next/font/google" || modStr.value === "next/font/google.js")) {
              pos = modStr.end;
              const afterSemi = skipWsAndComments(code, pos);
              if (code[afterSemi] === ";") pos = afterSemi + 1;
              const fnAlias = `__aidenGF_${helperCounter}`;
              helperCounter += 1;
              const decls = specifiers.map((s) => `const ${s.local} = ${fnAlias}(${JSON.stringify(s.imported)});`).join(" ");
              out.push(`import { __aidenCreateGoogleFont as ${fnAlias} } from "next/font/google"; ${decls}`);
              changed = true;
              i = pos;
              continue;
            }
          }
        }
        out.push(code.slice(stmtStart, Math.max(stmtStart + 6, pos)));
        i = Math.max(stmtStart + 6, pos);
        continue;
      }
      if (code[pos] === "*") {
        pos = skipWsAndComments(code, pos + 1);
        const asKw = readIdent(code, pos);
        if (asKw && asKw.value === "as") {
          pos = skipWsAndComments(code, asKw.end);
          const nsIdent = readIdent(code, pos);
          if (nsIdent) {
            pos = skipWsAndComments(code, nsIdent.end);
            const fromKw = readIdent(code, pos);
            if (fromKw && fromKw.value === "from") {
              pos = skipWsAndComments(code, fromKw.end);
              const modStr = readQuotedString(code, pos);
              if (modStr && (modStr.value === "next/font/google" || modStr.value === "next/font/google.js")) {
                pos = modStr.end;
                const afterSemi = skipWsAndComments(code, pos);
                if (code[afterSemi] === ";") pos = afterSemi + 1;
                out.push(`import { __aidenGoogleFontNamespace as ${nsIdent.value} } from "next/font/google";`);
                changed = true;
                i = pos;
                continue;
              }
            }
          }
        }
        out.push(code.slice(stmtStart, Math.max(stmtStart + 6, pos)));
        i = Math.max(stmtStart + 6, pos);
        continue;
      }
      out.push("import");
      i += 6;
      continue;
    }
    out.push(ch);
    i += 1;
  }
  return changed ? out.join("") : code;
}
async function startBoardViteServer(options) {
  const mode = options.mode ?? "app-vite";
  const isBundledVite = mode === "bundled-vite";
  const workspaceReal = fs2.realpathSync(options.workspaceRoot);
  const appReal = fs2.realpathSync(options.appRoot);
  const cacheReal = fs2.realpathSync(options.cacheDir);
  const viteEntryReal = fs2.realpathSync(options.viteEntry);
  let vitePkgDir = path3.dirname(viteEntryReal);
  for (let i = 0; i < 8; i += 1) {
    if (fs2.existsSync(path3.join(vitePkgDir, "package.json"))) break;
    const parent = path3.dirname(vitePkgDir);
    if (parent === vitePkgDir) break;
    vitePkgDir = parent;
  }
  const viteClientReal = path3.join(vitePkgDir, "dist", "client");
  let shimsReal;
  let reactPluginReal;
  let runtimeNodeModulesReal;
  if (isBundledVite) {
    if (!options.shimsDir || !options.reactPluginEntry || !options.runtimeNodeModulesDir) {
      throw new Error("board-config-refused: missing bundled-vite runtime paths");
    }
    shimsReal = fs2.realpathSync(options.shimsDir);
    runtimeNodeModulesReal = fs2.realpathSync(options.runtimeNodeModulesDir);
    reactPluginReal = fs2.realpathSync(options.reactPluginEntry);
    if (!isInside2(runtimeNodeModulesReal, reactPluginReal)) {
      throw new Error("board-config-refused: reactPluginEntry outside runtimeNodeModulesDir");
    }
  }
  const { lexical: nmLex, reals: nmReals } = collectWorkspaceNodeModules(workspaceReal, appReal);
  const canvasExemptDirs = [path3.join(appReal, ".aiden", "canvas")];
  if (appReal !== workspaceReal) canvasExemptDirs.push(path3.join(workspaceReal, ".aiden", "canvas"));
  const unruled = [cacheReal, ...nmLex, ...nmReals, viteClientReal];
  if (shimsReal) unruled.push(shimsReal);
  if (runtimeNodeModulesReal) unruled.push(runtimeNodeModulesReal);
  const refused = createBoardServeGuard({
    workspaces: [workspaceReal],
    served: [workspaceReal],
    unruled,
    canvasExemptDirs
  });
  let setupAbs;
  if (options.setupFile) {
    if (!path3.isAbsolute(options.setupFile)) {
      throw new Error(`board-config-refused: relative setupFile=${options.setupFile}`);
    }
    setupAbs = fs2.realpathSync(options.setupFile);
    if (!isInside2(workspaceReal, setupAbs) || refused(setupAbs)) {
      throw new Error(`board-config-refused: setupFile outside workspace`);
    }
  }
  const fsAllow = [
    .../* @__PURE__ */ new Set([
      workspaceReal,
      cacheReal,
      viteClientReal,
      ...nmReals,
      ...shimsReal ? [shimsReal] : [],
      ...runtimeNodeModulesReal ? [runtimeNodeModulesReal] : []
    ])
  ];
  const candidatePublicDir = path3.join(appReal, "public");
  let safePublicDir = false;
  try {
    if (fs2.existsSync(candidatePublicDir)) {
      const realPub = fs2.realpathSync(candidatePublicDir);
      if (isInside2(workspaceReal, realPub) && !refused(candidatePublicDir)) {
        safePublicDir = realPub;
      }
    }
  } catch {
    safePublicDir = false;
  }
  const aliasCtx = { appReal, workspaceReal, fsAllow, refused };
  const expectedConfig = {
    cacheDir: cacheReal,
    appReal,
    workspaceReal,
    publicDir: safePublicDir,
    envDir: isBundledVite ? false : appReal,
    bundledVite: isBundledVite,
    fsAllow,
    refused
  };
  const viteMod = await import(pathToFileURL(viteEntryReal).href);
  let loadedConfig = {};
  let userPlugins = [];
  let useBuiltinJsxTransform = false;
  let bundledTsconfigAliases = [];
  if (isBundledVite) {
    let reactMod;
    try {
      reactMod = await import(pathToFileURL(reactPluginReal).href);
    } catch (error) {
      throw new Error(`board-config-load-failed: ${String(error?.message ?? error)}`);
    }
    if (typeof reactMod.default !== "function") {
      throw new Error("board-config-load-failed: bundled @vitejs/plugin-react missing default export");
    }
    userPlugins = await flattenVitePlugins(reactMod.default());
    const tsconfigRes = loadConfinedTsconfigPaths(workspaceReal, appReal, refused);
    for (const droppedPattern of tsconfigRes.dropped) {
      process.stderr.write(`AIDEN_BOARD_WARN alias-dropped ${droppedPattern}
`);
    }
    bundledTsconfigAliases = tsconfigRes.aliases;
  } else {
    try {
      const loaded = await viteMod.loadConfigFromFile({ command: "serve", mode: "development" }, void 0, appReal);
      if (loaded?.config && typeof loaded.config === "object") {
        loadedConfig = loaded.config;
      }
    } catch (error) {
      throw new Error(`board-config-load-failed: ${String(error?.message ?? error)}`);
    }
    const rawPlugins = await flattenVitePlugins(loadedConfig.plugins);
    userPlugins = stripConflictingPlugins(rawPlugins);
    if (!hasReactVitePlugin(userPlugins)) {
      const resolvedReact = await tryResolveAppReactPlugin(workspaceReal, appReal);
      if (resolvedReact && resolvedReact.length > 0) {
        userPlugins = [...userPlugins, ...resolvedReact];
      } else {
        useBuiltinJsxTransform = true;
      }
    }
  }
  const guardHandle = (req, res, next) => {
    const files = requestedFiles(req.url ?? "/", appReal);
    if (files === null) {
      res.statusCode = 400;
      res.end();
      return;
    }
    if (files.some(refused)) {
      res.statusCode = 403;
      res.setHeader("Content-Type", "text/plain; charset=utf-8");
      res.end("Aiden's component board doesn't serve this file.");
      return;
    }
    next();
  };
  const aidenGuardPlugin = {
    name: "aiden-board-serve-guard",
    enforce: "pre",
    configureServer: {
      order: "pre",
      handler(server2) {
        server2.middlewares.stack.unshift({ route: "", handle: guardHandle });
      }
    },
    load: {
      order: "pre",
      handler(id) {
        if (id.startsWith("\0")) return null;
        let file = id.split("?")[0] ?? "";
        if (file.startsWith("/@fs/")) {
          file = path3.resolve("/", file.slice("/@fs/".length));
        }
        if (path3.isAbsolute(file) && refused(file)) {
          throw new Error("Aiden board server refuses to load this file.");
        }
        return null;
      }
    }
  };
  const VIRTUAL_ENTRY_PREFIX = "\0aiden-card-entry:";
  const aidenCardPlugin = {
    name: "aiden-board-card",
    enforce: "pre",
    configureServer(server2) {
      server2.middlewares.use(
        async (req, res, next) => {
          const url = req.url ?? "/";
          if (!url.startsWith("/__aiden/card?") && url !== "/__aiden/card") {
            next();
            return;
          }
          const parsed = new URL(url, "http://127.0.0.1");
          if (parsed.pathname !== "/__aiden/card") {
            next();
            return;
          }
          const file = parsed.searchParams.get("file");
          const exportName = parsed.searchParams.get("export");
          if (!isComponentCanvasFile(file) || !isComponentExportName(exportName)) {
            res.statusCode = 400;
            res.setHeader("Content-Type", "text/plain; charset=utf-8");
            res.end("Invalid component card parameters.");
            return;
          }
          const absFile = path3.join(appReal, ...file.split("/"));
          if (!fs2.existsSync(absFile)) {
            res.statusCode = 404;
            res.setHeader("Content-Type", "text/plain; charset=utf-8");
            res.end("Component canvas file not found.");
            return;
          }
          if (refused(absFile)) {
            res.statusCode = 403;
            res.setHeader("Content-Type", "text/plain; charset=utf-8");
            res.end("Aiden's component board doesn't serve this file.");
            return;
          }
          const entryUrl = `/__aiden/card-entry?file=${encodeURIComponent(file)}&export=${encodeURIComponent(exportName)}`;
          const rawHtml = `<!doctype html>
<html>
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>${escapeHtml(exportName)}</title>
    <style>html,body{margin:0;padding:0;}</style>
  </head>
  <body>
    <div id="aiden-card-root"></div>
    <script type="module" src="${escapeHtml(entryUrl)}"></script>
  </body>
</html>`;
          try {
            const html = await server2.transformIndexHtml(url, rawHtml);
            res.statusCode = 200;
            res.setHeader("Content-Type", "text/html; charset=utf-8");
            res.end(html);
          } catch (error) {
            res.statusCode = 500;
            res.setHeader("Content-Type", "text/plain; charset=utf-8");
            res.end(String(error?.message ?? error));
          }
        }
      );
    },
    resolveId(id) {
      if (!id.startsWith("/__aiden/card-entry?")) return null;
      const parsed = new URL(id, "http://127.0.0.1");
      const file = parsed.searchParams.get("file");
      const exportName = parsed.searchParams.get("export");
      if (!isComponentCanvasFile(file) || !isComponentExportName(exportName)) return null;
      return `${VIRTUAL_ENTRY_PREFIX}${encodeURIComponent(file)}:${encodeURIComponent(exportName)}`;
    },
    load(id) {
      if (!id.startsWith(VIRTUAL_ENTRY_PREFIX)) return null;
      const rest = id.slice(VIRTUAL_ENTRY_PREFIX.length);
      const sep = rest.indexOf(":");
      if (sep < 0) return null;
      const file = decodeURIComponent(rest.slice(0, sep));
      const exportName = decodeURIComponent(rest.slice(sep + 1));
      if (!isComponentCanvasFile(file) || !isComponentExportName(exportName)) return null;
      const absFile = path3.join(appReal, ...file.split("/"));
      if (refused(absFile)) throw new Error("Aiden board server refuses to load this file.");
      const componentAbs = fs2.realpathSync(absFile);
      return buildCardEntryModule({ componentAbs, exportName, setupAbs });
    }
  };
  const aidenNextShimsPlugin = isBundledVite ? {
    name: "aiden-next-shims",
    enforce: "pre",
    async resolveId(source, importer) {
      const clean = source.endsWith(".js") ? source.slice(0, -3) : source;
      const shimFile = SHIMMED_NEXT_MAP[clean];
      if (shimFile) {
        return path3.join(shimsReal, shimFile);
      }
      if (source === "next" || source.startsWith("next/")) {
        return `${VIRTUAL_NEXT_UNSUPPORTED_PREFIX}${source}`;
      }
      if (importer && (source === "react" || source.startsWith("react/") || source === "react-dom" || source.startsWith("react-dom/"))) {
        let importerClean = importer.split("?")[0] ?? "";
        if (importerClean.startsWith("/@fs/")) {
          importerClean = path3.resolve("/", importerClean.slice("/@fs/".length));
        }
        if (path3.isAbsolute(importerClean) && isInside2(shimsReal, importerClean) && typeof this.resolve === "function") {
          return await this.resolve(source, path3.join(appReal, "package.json"), { skipSelf: true });
        }
      }
      return null;
    },
    load(id) {
      if (!id.startsWith(VIRTUAL_NEXT_UNSUPPORTED_PREFIX)) return null;
      const spec = id.slice(VIRTUAL_NEXT_UNSUPPORTED_PREFIX.length);
      return `throw new Error(${JSON.stringify(`${spec} isn't available in component cards.`)});
`;
    },
    transform(code, id) {
      if (id.startsWith("\0") || !code.includes("next/font/google")) return null;
      let cleanId = id.split("?")[0] ?? "";
      if (cleanId.startsWith("/@fs/")) {
        cleanId = path3.resolve("/", cleanId.slice("/@fs/".length));
      }
      if (path3.isAbsolute(cleanId) && isInside2(shimsReal, cleanId)) return null;
      const rewritten = rewriteNextFontGoogleImports(code);
      if (rewritten === code) return null;
      return { code: rewritten, map: null };
    }
  } : null;
  const aidenEnforcePlugin = {
    name: "aiden-board-enforce",
    enforce: "post",
    config: {
      order: "post",
      handler(c) {
        c.base = "/";
        c.cacheDir = cacheReal;
        c.publicDir = safePublicDir;
        c.envDir = isBundledVite ? false : appReal;
        c.clearScreen = false;
        if (isBundledVite) {
          c.envPrefix = DISABLED_ENV_PREFIX;
          const existingDefine = c.define && typeof c.define === "object" ? c.define : {};
          c.define = {
            ...existingDefine,
            "process.env": BUNDLED_PROCESS_ENV_DEFINE
          };
          const resObj = c.resolve && typeof c.resolve === "object" ? c.resolve : {};
          c.resolve = {
            ...resObj,
            dedupe: ["react", "react-dom"]
          };
        }
        if (c.resolve && typeof c.resolve === "object") {
          const resObj = c.resolve;
          if (resObj.alias !== void 0) {
            resObj.alias = sanitizeResolveAlias(resObj.alias, aliasCtx);
          }
        }
        const srv = c.server && typeof c.server === "object" ? c.server : {};
        c.server = srv;
        srv.host = "127.0.0.1";
        srv.port = options.port;
        srv.strictPort = options.port > 0;
        srv.open = false;
        srv.cors = false;
        srv.allowedHosts = [];
        delete srv.https;
        delete srv.proxy;
        delete srv.headers;
        delete srv.origin;
        const loopbackWs = options.port > 0 ? { host: "127.0.0.1", port: options.port, protocol: "ws" } : { host: "127.0.0.1", protocol: "ws" };
        srv.hmr = { ...loopbackWs };
        if (srv.ws !== false) {
          if (options.viteMajor >= 8) srv.ws = { ...loopbackWs };
          else delete srv.ws;
        }
        srv.fs = {
          strict: true,
          allow: [...fsAllow],
          deny: [...BOARD_FS_DENY]
        };
        delete c.preview;
        const reqForDeps = createRequire(path3.join(appReal, "package.json"));
        const cardRuntimeDeps = ["react", "react-dom", "react-dom/client", "react/jsx-runtime", "react/jsx-dev-runtime"].filter((dep) => {
          try {
            reqForDeps.resolve(dep);
            return true;
          } catch {
            return false;
          }
        });
        const opt = c.optimizeDeps && typeof c.optimizeDeps === "object" ? c.optimizeDeps : {};
        const existingInclude = Array.isArray(opt.include) ? opt.include.filter((v) => typeof v === "string") : [];
        const mergedInclude = [.../* @__PURE__ */ new Set([...existingInclude, ...cardRuntimeDeps])];
        const existingExclude = Array.isArray(opt.exclude) ? opt.exclude.filter((v) => typeof v === "string") : [];
        const bundledExclude = isBundledVite ? ["next", ...Object.keys(SHIMMED_NEXT_MAP)] : [];
        const mergedExclude = [.../* @__PURE__ */ new Set([...existingExclude, ...bundledExclude])];
        c.optimizeDeps = {
          ...opt,
          ...options.entries && options.entries.length > 0 ? { entries: options.entries } : {},
          ...mergedInclude.length > 0 ? { include: mergedInclude } : {},
          ...mergedExclude.length > 0 ? { exclude: mergedExclude } : {}
        };
        if (useBuiltinJsxTransform) {
          if (options.viteMajor >= 8) {
            const oxc = c.oxc && typeof c.oxc === "object" ? c.oxc : {};
            c.oxc = { ...oxc, jsx: { runtime: "automatic", development: true } };
          } else {
            const esbuild = c.esbuild && typeof c.esbuild === "object" ? c.esbuild : {};
            c.esbuild = { ...esbuild, jsx: "automatic", jsxDev: true };
          }
        }
      }
    },
    configResolved: {
      order: "post",
      handler(cfg) {
        assertResolvedBoardConfig(cfg, expectedConfig);
      }
    }
  };
  const {
    plugins: _ignoredPlugins,
    preview: _ignoredPreview,
    publicDir: _ignoredPublicDir,
    envDir: _ignoredEnvDir,
    resolve: rawResolve,
    server: rawServer,
    ...restLoaded
  } = loadedConfig;
  const cleanedResolve = isBundledVite ? {
    alias: bundledTsconfigAliases,
    dedupe: ["react", "react-dom"]
  } : rawResolve && typeof rawResolve === "object" ? {
    ...rawResolve,
    ...rawResolve.alias !== void 0 ? { alias: sanitizeResolveAlias(rawResolve.alias, aliasCtx) } : {}
  } : void 0;
  const cleanedServer = rawServer && typeof rawServer === "object" ? { ...rawServer } : {};
  delete cleanedServer.https;
  delete cleanedServer.proxy;
  delete cleanedServer.open;
  delete cleanedServer.cors;
  delete cleanedServer.allowedHosts;
  delete cleanedServer.headers;
  delete cleanedServer.origin;
  delete cleanedServer.ws;
  delete cleanedServer.fs;
  const inlineLoopbackWs = options.port > 0 ? { host: "127.0.0.1", port: options.port, protocol: "ws" } : { host: "127.0.0.1", protocol: "ws" };
  const inlineConfig = {
    ...restLoaded,
    ...cleanedResolve ? { resolve: cleanedResolve } : {},
    configFile: false,
    root: appReal,
    base: "/",
    cacheDir: cacheReal,
    publicDir: safePublicDir,
    envDir: isBundledVite ? false : appReal,
    ...isBundledVite ? {
      envPrefix: DISABLED_ENV_PREFIX,
      define: { "process.env": BUNDLED_PROCESS_ENV_DEFINE }
    } : {},
    clearScreen: false,
    logLevel: "error",
    server: {
      ...cleanedServer,
      host: "127.0.0.1",
      port: options.port,
      strictPort: options.port > 0,
      open: false,
      cors: false,
      allowedHosts: [],
      hmr: { ...inlineLoopbackWs },
      ...options.viteMajor >= 8 ? { ws: { ...inlineLoopbackWs } } : {},
      fs: { strict: true, allow: [...fsAllow], deny: [...BOARD_FS_DENY] }
    },
    plugins: isBundledVite ? [aidenGuardPlugin, aidenCardPlugin, aidenNextShimsPlugin, ...userPlugins, aidenEnforcePlugin] : [aidenGuardPlugin, aidenCardPlugin, ...userPlugins, aidenEnforcePlugin]
  };
  const server = await viteMod.createServer(inlineConfig);
  try {
    assertResolvedBoardConfig(server.config, expectedConfig);
    const idx = server.middlewares.stack.findIndex((layer) => layer.handle === guardHandle);
    if (idx < 0) throw new Error("board-config-refused: guard middleware missing");
    if (idx > 0) {
      const [entry] = server.middlewares.stack.splice(idx, 1);
      server.middlewares.stack.unshift(entry);
    }
    if (server.middlewares.stack[0]?.handle !== guardHandle) {
      throw new Error("board-config-refused: guard middleware not at stack[0]");
    }
    await server.listen();
    const listening = assertListeningLoopback(server.httpServer, options.port);
    return {
      server,
      host: listening.host,
      port: listening.port,
      origin: `http://${listening.host}:${listening.port}`,
      close: async () => {
        server.httpServer?.closeAllConnections?.();
        await server.close();
      }
    };
  } catch (error) {
    server.httpServer?.closeAllConnections?.();
    await server.close().catch(() => void 0);
    throw error;
  }
}

// main/services/design-canvas/components/board-runner.ts
function parseConfigArg(argv) {
  const idx = argv.indexOf("--config");
  const file = idx >= 0 ? argv[idx + 1] : void 0;
  if (!file) throw new Error("Missing --config <path> argument.");
  return file;
}
async function main() {
  const configPath = parseConfigArg(process2.argv.slice(2));
  const raw = JSON.parse(fs3.readFileSync(configPath, "utf8"));
  const started = await startBoardViteServer(raw);
  const shutdown = () => {
    void started.close().finally(() => process2.exit(0));
  };
  process2.on("SIGTERM", shutdown);
  process2.on("SIGINT", shutdown);
  process2.stdout.write(`  \u279C  Local:   ${started.origin}/
`);
  process2.stdout.write(`AIDEN_BOARD_READY ${JSON.stringify({ origin: started.origin, port: started.port })}
`);
}
main().catch((error) => {
  const message = String(error?.message ?? error);
  if (message.startsWith("board-config-refused")) {
    process2.stderr.write(`AIDEN_BOARD_ERROR ${JSON.stringify({ problem: "board-config-refused", reason: message })}
`);
  } else if (message.startsWith("board-config-load-failed")) {
    process2.stderr.write(`AIDEN_BOARD_ERROR ${JSON.stringify({ problem: "board-config-load-failed", reason: message })}
`);
  } else {
    process2.stderr.write(`${message}
`);
  }
  process2.exit(1);
});

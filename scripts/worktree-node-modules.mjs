import { Buffer } from "node:buffer";
import fs from "node:fs";
import Module, { register, syncBuiltinESMExports } from "node:module";
import path from "node:path";
import process from "node:process";
import { fileURLToPath, pathToFileURL, URL } from "node:url";

const worktreeRoot = process.env.AIDEN_WORKTREE_ROOT
  ? path.resolve(process.env.AIDEN_WORKTREE_ROOT)
  : "";
const commonRoot = process.env.AIDEN_COMMON_ROOT ? path.resolve(process.env.AIDEN_COMMON_ROOT) : "";

const realExistsSync = fs.existsSync.bind(fs);

if (worktreeRoot && commonRoot && worktreeRoot !== commonRoot) {
  const mappings = [];
  for (const relativeNodeModules of [
    "node_modules",
    path.join("packages", "cli", "node_modules"),
  ]) {
    const worktreeDir = path.join(worktreeRoot, relativeNodeModules);
    const commonDir = path.join(commonRoot, relativeNodeModules);
    if (!realExistsSync(worktreeDir) && realExistsSync(commonDir)) {
      const worktreeScopeDir = path.dirname(worktreeDir);
      const commonScopeDir = path.dirname(commonDir);
      mappings.push({
        relativeNodeModules,
        worktreeDir,
        worktreePrefix: `${worktreeDir}${path.sep}`,
        commonDir,
        worktreeScopeURLPrefix: pathToFileURL(`${worktreeScopeDir}${path.sep}`).href,
        fallbackParentURL: pathToFileURL(path.join(commonScopeDir, "package.json")).href,
      });
    }
  }

  mappings.sort((a, b) => b.worktreeDir.length - a.worktreeDir.length);

  if (mappings.length > 0) {
    const rootMapping = mappings.find((entry) => entry.relativeNodeModules === "node_modules");
    if (rootMapping) {
      const existingNodePath = process.env.NODE_PATH
        ? process.env.NODE_PATH.split(path.delimiter)
        : [];
      if (!existingNodePath.includes(rootMapping.commonDir)) {
        process.env.NODE_PATH = [rootMapping.commonDir, ...existingNodePath]
          .filter(Boolean)
          .join(path.delimiter);
        Module._initPaths();
      }
    }

    const loaderSource = `
import path from "node:path";
import { fileURLToPath, pathToFileURL, URL } from "node:url";

let mappings = [];
export function initialize(data) {
  mappings = Array.isArray(data?.mappings) ? data.mappings : [];
}

function remapFilePath(filePath) {
  const resolved = path.resolve(filePath);
  for (const entry of mappings) {
    if (resolved === entry.worktreeDir) {
      return entry.commonDir;
    }
    if (resolved.startsWith(entry.worktreePrefix)) {
      return path.join(entry.commonDir, resolved.slice(entry.worktreePrefix.length));
    }
  }
  return filePath;
}

function remapSpecifier(specifier) {
  if (specifier.startsWith("/")) {
    return remapFilePath(specifier);
  }
  if (specifier.startsWith("file:")) {
    try {
      const filePath = fileURLToPath(specifier);
      const remapped = remapFilePath(filePath);
      return remapped === filePath ? specifier : pathToFileURL(remapped).href;
    } catch {
      return specifier;
    }
  }
  return specifier;
}

function fallbackParentURLsFor(parentURL) {
  const urls = [];
  if (typeof parentURL === "string") {
    for (const entry of mappings) {
      if (parentURL.startsWith(entry.worktreeScopeURLPrefix)) {
        urls.push(entry.fallbackParentURL);
      }
    }
  }
  for (const entry of mappings) {
    if (!urls.includes(entry.fallbackParentURL)) {
      urls.push(entry.fallbackParentURL);
    }
  }
  return urls;
}

export async function resolve(specifier, context, nextResolve) {
  const rewritten = remapSpecifier(specifier);
  try {
    return await nextResolve(rewritten, context);
  } catch (error) {
    if (error?.code === "ERR_MODULE_NOT_FOUND") {
      if (rewritten.startsWith(".") && context?.parentURL?.startsWith("file:")) {
        try {
          const candidateUrl = new URL(rewritten, context.parentURL).href;
          const remappedUrl = remapSpecifier(candidateUrl);
          if (remappedUrl !== candidateUrl) {
            return await nextResolve(remappedUrl, context);
          }
        } catch {
          // Fall through to original error.
        }
      }
      if (
        !rewritten.startsWith(".") &&
        !rewritten.startsWith("/") &&
        !rewritten.startsWith("file:") &&
        !rewritten.startsWith("node:") &&
        !rewritten.startsWith("data:")
      ) {
        for (const fallbackParentURL of fallbackParentURLsFor(context?.parentURL)) {
          try {
            return await nextResolve(rewritten, { ...context, parentURL: fallbackParentURL });
          } catch (fallbackError) {
            if (fallbackError?.code !== "ERR_MODULE_NOT_FOUND") {
              throw fallbackError;
            }
          }
        }
      }
    }
    throw error;
  }
}
`;
    const loaderUrl = `data:text/javascript;base64,${Buffer.from(loaderSource, "utf8").toString("base64")}`;
    register(loaderUrl, {
      parentURL: import.meta.url,
      data: { mappings },
    });

    const remapPath = (target) => {
      if (typeof target === "string") {
        const resolved = path.resolve(target);
        for (const entry of mappings) {
          if (resolved === entry.worktreeDir) {
            return entry.commonDir;
          }
          if (resolved.startsWith(entry.worktreePrefix)) {
            return path.join(entry.commonDir, resolved.slice(entry.worktreePrefix.length));
          }
        }
        return target;
      }
      if (target instanceof URL && target.protocol === "file:") {
        const filePath = fileURLToPath(target);
        const remapped = remapPath(filePath);
        return remapped === filePath ? target : pathToFileURL(remapped);
      }
      return target;
    };

    for (const method of [
      "existsSync",
      "statSync",
      "lstatSync",
      "readFileSync",
      "readdirSync",
      "accessSync",
    ]) {
      const original = fs[method].bind(fs);
      fs[method] = (target, ...rest) => original(remapPath(target), ...rest);
    }

    const originalRealpathSync = fs.realpathSync.bind(fs);
    const originalRealpathNative = fs.realpathSync.native.bind(fs.realpathSync);
    const patchedRealpathSync = (target, ...rest) =>
      originalRealpathSync(remapPath(target), ...rest);
    patchedRealpathSync.native = (target, ...rest) =>
      originalRealpathNative(remapPath(target), ...rest);
    fs.realpathSync = patchedRealpathSync;

    for (const method of ["stat", "lstat", "readFile", "readdir", "access", "realpath", "open"]) {
      const original = fs.promises[method].bind(fs.promises);
      fs.promises[method] = (target, ...rest) => original(remapPath(target), ...rest);
    }

    syncBuiltinESMExports();
  }
}

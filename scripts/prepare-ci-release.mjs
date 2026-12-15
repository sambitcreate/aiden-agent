/* global console, process */

import { execFile } from "node:child_process";
import { appendFile, readFile } from "node:fs/promises";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);
const modulePath = fileURLToPath(import.meta.url);
const repositoryRoot = path.resolve(path.dirname(modulePath), "..");
const RELEASE_NOT_FOUND_PATTERN = /HTTP (?:404|[0-9.]+ 404)|404 Not Found|^release not found$/mu;
const RELEASE_PERMISSION_DENIED_PATTERN =
  /HTTP (?:401|403)(?:\b|[^0-9])|Resource not accessible by integration|Bad credentials|Requires authentication|Must have push access/iu;

function parsePositiveInt(value, fallback, label) {
  if (value === undefined || value === "") return fallback;
  if (!/^[1-9][0-9]*$/u.test(String(value))) {
    throw new Error(`${label} must be a positive integer.`);
  }
  return Number(value);
}

function parseNonNegativeInt(value, fallback, label) {
  if (value === undefined || value === "") return fallback;
  if (!/^[0-9]+$/u.test(String(value))) {
    throw new Error(`${label} must be a non-negative integer.`);
  }
  return Number(value);
}

export function mainPushReleaseSelection(baseVersion, baseTagExists, releaseLookup) {
  if (!/^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/u.test(baseVersion)) {
    throw new Error(`Invalid declared release version: ${baseVersion}`);
  }
  if (typeof baseTagExists !== "boolean") {
    throw new Error("Declared tag existence must be a boolean");
  }
  const tag = `v${baseVersion}`;
  if (baseTagExists) {
    return Object.freeze({
      version: baseVersion,
      tag,
      publish: false,
    });
  }
  if (releaseLookup !== undefined) {
    if (!releaseLookup || typeof releaseLookup !== "object") {
      throw new Error("GitHub release lookup result must be an object");
    }
    if (releaseLookup.status === "missing") {
      return Object.freeze({
        version: baseVersion,
        tag,
        publish: true,
      });
    }
    if (releaseLookup.status === "found") {
      const { release, expectedSha } = releaseLookup;
      if (typeof expectedSha !== "string" || expectedSha.length === 0) {
        throw new Error("GITHUB_SHA must be set when validating an existing GitHub release");
      }
      if (!release || typeof release !== "object") {
        throw new Error(`GitHub release lookup for ${tag} returned invalid metadata`);
      }
      if (release.isDraft !== true) {
        throw new Error(
          `Release ${tag} already exists as a published GitHub release; refusing to publish.`,
        );
      }
      if (release.tagName !== tag || release.targetCommitish !== expectedSha) {
        throw new Error(
          `Draft release ${tag} targets ${release.targetCommitish || "unknown"} instead of ${expectedSha}; refusing to publish.`,
        );
      }
      return Object.freeze({
        version: baseVersion,
        tag,
        publish: true,
      });
    }
    throw new Error(`Invalid GitHub release lookup status: ${String(releaseLookup.status)}`);
  }
  return Object.freeze({
    version: baseVersion,
    tag,
    publish: true,
  });
}

export async function lookupGithubReleaseWithRetry({
  tag,
  repository,
  retryAttempts = 4,
  retryBaseMs = 2000,
  execFileFn = execFileAsync,
  sleepFn = delay,
}) {
  if (typeof tag !== "string" || tag.length === 0) {
    throw new Error("Release tag must be provided for GitHub release lookup");
  }
  if (typeof repository !== "string" || repository.length === 0) {
    throw new Error("GITHUB_REPOSITORY must be set when checking GitHub releases");
  }
  for (let attempt = 1; attempt <= retryAttempts; attempt += 1) {
    try {
      const { stdout } = await execFileFn("gh", [
        "release",
        "view",
        tag,
        "--repo",
        repository,
        "--json",
        "tagName,targetCommitish,isDraft",
      ]);
      const release = JSON.parse(stdout);
      if (!release || typeof release !== "object") {
        throw new Error("Empty GitHub release response");
      }
      return { status: "found", release };
    } catch (error) {
      const combinedOutput = [error?.stderr, error?.stdout, error?.message]
        .filter((part) => typeof part === "string" && part.length > 0)
        .join("\n");
      if (RELEASE_PERMISSION_DENIED_PATTERN.test(combinedOutput)) {
        const detail = combinedOutput.trim().replace(/\s+/gu, " ") || "unknown error";
        throw new Error(
          `GitHub release lookup for ${tag} was denied: ${detail}; the preflight token must be able to read draft releases.`,
          { cause: error },
        );
      }
      if (RELEASE_NOT_FOUND_PATTERN.test(combinedOutput)) {
        return { status: "missing" };
      }
      if (attempt === retryAttempts) {
        throw new Error(
          `GitHub release lookup for ${tag} did not settle after ${retryAttempts} attempts: ${combinedOutput.trim() || "unknown error"}`,
          { cause: error },
        );
      }
      const waitMs = retryBaseMs * attempt;
      if (waitMs > 0) {
        await sleepFn(waitMs);
      }
    }
  }
  throw new Error(`GitHub release lookup for ${tag} did not settle.`);
}

export async function writeReleaseSelectionGithubOutput(selection, outputPath) {
  if (typeof outputPath !== "string" || outputPath.length === 0) {
    throw new Error("GITHUB_OUTPUT must be set when using --github-output");
  }
  await appendFile(
    outputPath,
    `version=${selection.version}\ntag=${selection.tag}\npublish=${selection.publish}\n`,
    "utf8",
  );
}

if (process.argv[1] && path.resolve(process.argv[1]) === modulePath) {
  const packageJson = JSON.parse(await readFile(path.join(repositoryRoot, "package.json"), "utf8"));
  const baseTagExistsArgument = process.argv[2];
  if (baseTagExistsArgument !== "true" && baseTagExistsArgument !== "false") {
    throw new Error("Declared tag existence must be provided as true or false");
  }
  const flags = new Set(process.argv.slice(3));
  for (const flag of flags) {
    if (
      flag !== "--github-output" &&
      flag !== "--announce-existing" &&
      flag !== "--check-github-release"
    ) {
      throw new Error(`Unknown flag: ${flag}`);
    }
  }
  const baseTagExists = baseTagExistsArgument === "true";
  let releaseLookup;
  if (flags.has("--check-github-release") && !baseTagExists) {
    for (const requiredName of ["GH_TOKEN", "GITHUB_REPOSITORY", "GITHUB_SHA"]) {
      if (!process.env[requiredName]) {
        throw new Error(`Missing required release environment: ${requiredName}`);
      }
    }
    const retryAttempts = parsePositiveInt(
      process.env.AIDEN_RELEASE_RETRY_ATTEMPTS,
      4,
      "Release retry attempts",
    );
    const retryBaseSeconds = parseNonNegativeInt(
      process.env.AIDEN_RELEASE_RETRY_BASE_SECONDS,
      2,
      "Release retry delay",
    );
    const preliminary = mainPushReleaseSelection(packageJson.version, false);
    const lookupResult = await lookupGithubReleaseWithRetry({
      tag: preliminary.tag,
      repository: process.env.GITHUB_REPOSITORY,
      retryAttempts,
      retryBaseMs: retryBaseSeconds * 1000,
    });
    releaseLookup =
      lookupResult.status === "found"
        ? { ...lookupResult, expectedSha: process.env.GITHUB_SHA }
        : lookupResult;
  }
  const selection = mainPushReleaseSelection(packageJson.version, baseTagExists, releaseLookup);
  if (flags.has("--github-output")) {
    await writeReleaseSelectionGithubOutput(selection, process.env.GITHUB_OUTPUT);
    if (flags.has("--announce-existing") && !selection.publish) {
      console.log(
        `${selection.tag} already exists; skipping release without changing its version.`,
      );
    }
  } else {
    console.log(JSON.stringify(selection));
  }
}

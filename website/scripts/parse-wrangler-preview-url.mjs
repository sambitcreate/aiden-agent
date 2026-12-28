import { readFileSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { pathToFileURL } from "node:url";

function parseNdjsonEntries(ndjsonText) {
  if (typeof ndjsonText !== "string" || ndjsonText.trim().length === 0) {
    throw new Error("Wrangler output file is empty.");
  }

  const entries = [];
  for (const rawLine of ndjsonText.split(/\r?\n/u)) {
    const line = rawLine.trim();
    if (!line) continue;
    let entry;
    try {
      entry = JSON.parse(line);
    } catch (error) {
      throw new Error(
        `Invalid JSON line in Wrangler output: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
    if (entry && typeof entry === "object") {
      entries.push(entry);
    }
  }
  return entries;
}

/**
 * Extracts the primary Cloudflare Worker Preview URL from Wrangler's
 * WRANGLER_OUTPUT_FILE_PATH NDJSON output.
 */
export function parseWranglerPreviewUrl(ndjsonText) {
  let previewUrl = "";
  for (const entry of parseNdjsonEntries(ndjsonText)) {
    if (entry.type !== "preview") continue;
    const candidate =
      (Array.isArray(entry.preview_urls) ? entry.preview_urls[0] : undefined) ??
      (Array.isArray(entry.deployment_urls) ? entry.deployment_urls[0] : undefined);
    if (typeof candidate === "string" && /^https:\/\/[^\s]+$/u.test(candidate)) {
      previewUrl = candidate;
    }
  }

  if (!previewUrl) {
    throw new Error("No preview URL found in Wrangler preview output.");
  }
  return previewUrl;
}

/**
 * Extracts the primary deployed URL from Wrangler's deploy NDJSON output,
 * preferring a custom domain target when configured and falling back to the
 * workers.dev URL during staging.
 */
export function parseWranglerDeployUrl(ndjsonText) {
  let customDomainUrl = "";
  let fallbackUrl = "";
  for (const entry of parseNdjsonEntries(ndjsonText)) {
    if (entry.type !== "deploy" || !Array.isArray(entry.targets)) continue;
    for (const target of entry.targets) {
      if (typeof target !== "string") continue;
      const customMatch = target.match(/^([a-z0-9.-]+)\s+\(custom domain/iu);
      if (customMatch && !customDomainUrl) {
        customDomainUrl = `https://${customMatch[1]}`;
        continue;
      }
      if (/^https:\/\/[^\s]+$/u.test(target) && !fallbackUrl) {
        fallbackUrl = target;
      }
    }
  }

  const resolved = customDomainUrl || fallbackUrl;
  if (!resolved) {
    throw new Error("No deployment URL found in Wrangler deploy output.");
  }
  return resolved;
}

function main() {
  const args = process.argv.slice(2);
  const deployMode = args[0] === "--deploy";
  const filePath = deployMode ? args[1] : args[0];
  if (!filePath) {
    throw new Error("Usage: node scripts/parse-wrangler-preview-url.mjs [--deploy] <output-file>");
  }
  const content = readFileSync(filePath, "utf8");
  const url = deployMode ? parseWranglerDeployUrl(content) : parseWranglerPreviewUrl(content);
  process.stdout.write(url);
}

if (import.meta.url === pathToFileURL(path.resolve(process.argv[1] ?? "")).href) {
  main();
}

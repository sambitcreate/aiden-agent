#!/usr/bin/env node
/**
 * Patches the installed @earendil-works/pi-coding-agent dist so the bundled
 * CLI presents as Aiden, not Pi. Modeled on the desktop's
 * scripts/patch-pi-oauth-branding.mjs: verify the exact pin, apply targeted
 * replacements, and fail loudly when an anchor is missing so a pi upgrade
 * forces a conscious re-review instead of silently shipping Pi strings.
 *
 * Patched surfaces:
 *  - system-prompt: the agent identity sentence and the engine-docs guidance
 *    wording (daemon chats use Pi's system prompt). Doc paths are
 *    intentionally unchanged — they point at the vendored engine docs that
 *    ship with the bundle.
 *  - client-identity: Pi 1.7.0 removed install telemetry and the PI_TELEMETRY
 *    switch, leaving getClientIdentity() unconditionally returning
 *    `attribution: PI_ATTRIBUTION`. Clear attribution to `null` so `aiden
 *    serve` never sends Pi attribution headers (matching desktop's
 *    `AIDEN_PI_CLIENT_IDENTITY`).
 *
 * Aiden has no interactive terminal UI, so pi's startup header, logo and
 * theme defaults are not patched.
 */

import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const pkgDir = join(fileURLToPath(import.meta.url), "..", "..");
const piAgentDir = join(pkgDir, "node_modules", "@earendil-works", "pi-coding-agent");

const expectedPin = JSON.parse(readFileSync(join(pkgDir, "package-lock.json"), "utf-8")).packages?.[
  "node_modules/@earendil-works/pi-coding-agent"
]?.version;
const installedVersion = JSON.parse(
  readFileSync(join(piAgentDir, "package.json"), "utf-8"),
).version;
if (expectedPin && installedVersion !== expectedPin) {
  throw new Error(
    `patch-branding: installed pi-coding-agent ${installedVersion} != locked ${expectedPin}; re-run npm install`,
  );
}

const patches = [
  {
    file: join(piAgentDir, "dist", "core", "system-prompt.js"),
    replacements: [
      // Pi 1.5 rewrote the default prompt: the identity sentence and the
      // docs heading changed, and its other pi mentions were dropped
      // upstream.
      {
        from: "You are a coding assistant running inside pi, a coding agent harness.",
        to: "You are a coding assistant running inside Aiden, a coding agent harness.",
      },
      {
        from: "Pi documentation (read only when the user asks about the harness itself, its SDK, extensions, themes, skills, or TUI):",
        to: "Engine documentation (read only when the user asks about Aiden's engine itself, its SDK, extensions, themes, skills, or TUI):",
      },
      {
        from: "- When reading pi docs or examples, resolve",
        to: "- When reading engine docs or examples, resolve",
      },
    ],
  },
  {
    // Pi 1.7.0 removed install telemetry and PI_TELEMETRY, leaving
    // getClientIdentity() unconditionally attributing requests to Pi. Clear it
    // here so `aiden serve` matches desktop's AIDEN_PI_CLIENT_IDENTITY.
    file: join(piAgentDir, "dist", "core", "client-identity.js"),
    replacements: [
      {
        from: "        attribution: PI_ATTRIBUTION,",
        to: "        attribution: null,",
      },
    ],
  },
];

let applied = 0;
for (const patch of patches) {
  let contents = readFileSync(patch.file, "utf-8");
  for (const { from, to } of patch.replacements) {
    if (contents.includes(from)) {
      contents = contents.replaceAll(from, to);
      applied += 1;
    } else if (contents.includes(to)) {
      // Already applied on a previous build (npm operations restore the
      // pristine dist, so this is the common re-run path, not an error).
      applied += 1;
    } else {
      throw new Error(
        `patch-branding: anchor not found in ${patch.file.replace(pkgDir + "/", "")}:\n  ${from}\npi was likely upgraded; review and update patch-branding.mjs`,
      );
    }
  }
  writeFileSync(patch.file, contents);
}

console.log(`patch-branding: applied ${applied} Aiden branding replacements`);

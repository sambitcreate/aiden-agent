// The transcript-core fixtures' preflight. It runs the shared check (lib/preflight.mjs) and fails
// on every mismatch in what these generators read (tsx). A stale `@earendil-works/*` (Pi) package
// is reported but does not fail the run, because no transcript-core fixture input imports Pi at
// run time; a module hook enforces that: any attempt to load an `@earendil-works/*` module throws,
// so a later TS change that starts importing Pi fails the generator instead of silently pinning a
// stale Pi. Set AIDEN_FIXTURES_STRICT=1 to fail on a stale Pi too.
// Local reads only; no network, no npm commands.

/* global console, process */

import { registerHooks } from "node:module";
import { preflightProblems } from "../../lib/preflight.mjs";

export function transcriptCorePreflight() {
  const problems = preflightProblems(["tsx"]);
  const strict = process.env.AIDEN_FIXTURES_STRICT === "1";
  const blocking = strict ? problems : problems.filter((line) => !line.startsWith("@earendil-works/"));
  for (const line of problems.filter((entry) => !blocking.includes(entry))) {
    console.warn(`transcript-core preflight: ignoring ${line} (no fixture input imports Pi; enforced by a module hook)`);
  }
  if (blocking.length > 0) {
    console.error("transcript-core preflight failed: node_modules differs from package-lock.json. Run `npm ci` first.");
    for (const line of blocking) console.error(`  ${line}`);
    process.exit(1);
  }
  registerHooks({
    resolve(specifier, context, nextResolve) {
      if (specifier.startsWith("@earendil-works/")) {
        throw new Error(`transcript-core fixtures must not load Pi (${specifier}); add it to the strict preflight first`);
      }
      return nextResolve(specifier, context);
    },
  });
}

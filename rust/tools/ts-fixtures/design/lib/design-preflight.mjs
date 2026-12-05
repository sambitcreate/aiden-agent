/* global console, process */
// The design fixtures' preflight. It runs the shared check (lib/preflight.mjs) and fails on every
// mismatch in what design inputs read: lucide-react, sonner, playwright-core, tsx, vite and the
// renderer sources' own imports. A stale `@earendil-works/*` (Pi) package is reported but does not
// fail the run, because no design input imports it (appearance.ts, appearance-runtime.ts,
// styles.css, lucide-react and sonner); set AIDEN_FIXTURES_STRICT=1 to fail on it too.
// Local reads only; no network, no npm commands.

import { preflightProblems } from "../../lib/preflight.mjs";

const DESIGN_PACKAGES = ["lucide-react", "sonner", "playwright-core", "tsx", "vite"];

export function designPreflight(extra = []) {
  const problems = preflightProblems([...DESIGN_PACKAGES, ...extra]);
  const strict = process.env.AIDEN_FIXTURES_STRICT === "1";
  const blocking = strict ? problems : problems.filter((line) => !line.startsWith("@earendil-works/"));
  for (const line of problems.filter((entry) => !blocking.includes(entry))) {
    console.warn(`design preflight: ignoring ${line} (no design input imports it)`);
  }
  if (blocking.length > 0) {
    console.error("design preflight failed: node_modules differs from package-lock.json. Run `npm ci` first.");
    for (const line of blocking) console.error(`  ${line}`);
    process.exit(1);
  }
}

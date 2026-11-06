#!/usr/bin/env node
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { suppressSqliteExperimentalWarning } from "./sqlite-warning.ts";

// Set before evaluating pi. The parent supplies the private profile and a clean environment.
process.env.PI_SKIP_VERSION_CHECK = "1";
process.env.PI_TELEMETRY = "0";
process.env.AIDEN_ANALYTICS = "0";
process.env.AIDEN_CLI_ENTRY = join(dirname(fileURLToPath(import.meta.url)), "cli.js");
suppressSqliteExperimentalWarning();
try {
  if (process.argv.length > 2) {
    const expectedPid = process.argv.length === 4 && process.argv[2] === "--cleanup-owned-mcp" && /^[1-9][0-9]*$/u.test(process.argv[3]!) ? Number(process.argv[3]) : NaN;
    const agentDir = process.env.AIDEN_CODING_AGENT_DIR;
    const { cleanupOwnedEmbeddedMcp } = await import("./serve-lifecycle.ts");
    process.exitCode = agentDir && cleanupOwnedEmbeddedMcp(agentDir, expectedPid, fileURLToPath(import.meta.url)) ? 0 : 1;
  } else await (await import("./embedded-host-runtime.ts")).runEmbeddedHost();
}
catch { process.stderr.write("Rune host could not start.\n"); process.exitCode = 1; }

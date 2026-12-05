import { appendFileSync } from "node:fs";

// GitHub Actions step outputs: `key=value` lines whose last one is `summary=...`.

/** Appends every `key=value` line to the `$GITHUB_OUTPUT` file. */
export function appendGithubOutput(lines, outputPath) {
  appendFileSync(outputPath, `${lines.join("\n")}\n`, "utf8");
}

/** Appends the last line's `summary=` value to the `$GITHUB_STEP_SUMMARY` file. */
export function appendGithubSummary(lines, summaryPath) {
  appendFileSync(summaryPath, `${lines.at(-1).slice("summary=".length)}\n`, "utf8");
}

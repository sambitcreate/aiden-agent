// Standalone CLI entrypoint bundled to `build/main/design-board-runner.mjs`
// (unpacked via `asarUnpack`, run by the person's standalone `node`, S395, S412).
//
// Reads a private 0700 JSON config file passed via `--config <path>` and starts
// the app's own Vite dev server via `startBoardViteServer`.

import fs from "node:fs";
import process from "node:process";
import { startBoardViteServer, type BoardRunnerOptions } from "./board-runner-core.js";

function parseConfigArg(argv: readonly string[]): string {
  const idx = argv.indexOf("--config");
  const file = idx >= 0 ? argv[idx + 1] : undefined;
  if (!file) throw new Error("Missing --config <path> argument.");
  return file;
}

async function main(): Promise<void> {
  const configPath = parseConfigArg(process.argv.slice(2));
  const raw = JSON.parse(fs.readFileSync(configPath, "utf8")) as BoardRunnerOptions;
  const started = await startBoardViteServer(raw);

  const shutdown = () => {
    void started.close().finally(() => process.exit(0));
  };
  process.on("SIGTERM", shutdown);
  process.on("SIGINT", shutdown);

  process.stdout.write(`  ➜  Local:   ${started.origin}/\n`);
  process.stdout.write(
    `AIDEN_BOARD_READY ${JSON.stringify({ origin: started.origin, port: started.port })}\n`,
  );
}

main().catch((error) => {
  const message = String((error as Error)?.message ?? error);
  if (message.startsWith("board-config-refused")) {
    process.stderr.write(
      `AIDEN_BOARD_ERROR ${JSON.stringify({ problem: "board-config-refused", reason: message })}\n`,
    );
  } else if (message.startsWith("board-config-load-failed")) {
    process.stderr.write(
      `AIDEN_BOARD_ERROR ${JSON.stringify({ problem: "board-config-load-failed", reason: message })}\n`,
    );
  } else {
    process.stderr.write(`${message}\n`);
  }
  process.exit(1);
});

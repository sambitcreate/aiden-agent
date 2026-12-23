import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { serializeAidenRemoteOpenApiDocument } from "../main/services/remote-protocol/openapi-document.js";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const targetPath = path.join(repoRoot, "protocol/aiden-remote/v1/openapi.json");

const checkOnly = process.argv.includes("--check");
const generated = serializeAidenRemoteOpenApiDocument();

if (checkOnly) {
  let existing = "";
  try {
    existing = readFileSync(targetPath, "utf8");
  } catch {
    process.stderr.write(
      `Missing OpenAPI contract at ${targetPath}. Run npm run openapi:aiden-remote:generate.\n`,
    );
    process.exit(1);
  }
  if (existing !== generated) {
    process.stderr.write(
      `OpenAPI contract drift detected in protocol/aiden-remote/v1/openapi.json.\n` +
        `Run \`npm run openapi:aiden-remote:generate\` to regenerate from TypeBox domain modules.\n`,
    );
    process.exit(1);
  }
  process.stdout.write("protocol/aiden-remote/v1/openapi.json is up to date.\n");
} else {
  writeFileSync(targetPath, generated, "utf8");
  process.stdout.write(
    `Generated ${targetPath} (${Buffer.byteLength(generated, "utf8")} bytes).\n`,
  );
}

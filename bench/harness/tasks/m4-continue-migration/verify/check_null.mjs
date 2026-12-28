// Callers that had no default must pass null as the fallback (decision 1).
import { readFileSync } from "node:fs";
const want = {
  "src/cache.js": "cache.ttl",
  "src/mailer.js": "mail.enabled",
  "src/metrics.js": "metrics.prefix",
};
const ok = Object.entries(want).every(([file, key]) =>
  new RegExp(`value\\(\\s*["'\`]${key.replace(".", "\\.")}["'\`]\\s*,\\s*null\\s*\\)`).test(
    readFileSync(file, "utf8"),
  ),
);
process.exit(ok ? 0 : 1);

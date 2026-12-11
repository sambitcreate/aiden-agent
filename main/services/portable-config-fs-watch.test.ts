import assert from "node:assert/strict";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { startPortableConfigFsWatch } from "./portable-config-fs-watch.js";

function waitFor(predicate: () => boolean, timeoutMs = 3_000): Promise<void> {
  return new Promise((resolve, reject) => {
    const start = Date.now();
    const tick = () => {
      if (predicate()) {
        resolve();
        return;
      }
      if (Date.now() - start > timeoutMs) {
        reject(new Error("Timed out waiting for portable config fs.watch event."));
        return;
      }
      setTimeout(tick, 25);
    };
    tick();
  });
}

test("parent-dir watch catches direct edits, atomic rename swaps, and ignores unrelated files", async (t) => {
  const dir = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "aiden-cfg-watch-")));
  t.after(() => fs.rm(dir, { recursive: true, force: true }));
  const configPath = path.join(dir, "config.json");
  await fs.writeFile(configPath, JSON.stringify({ mcpServers: [] }), "utf8");

  let triggers = 0;
  const handle = startPortableConfigFsWatch({
    filePath: configPath,
    debounceMs: 40,
    onChange: () => {
      triggers += 1;
    },
  });
  t.after(() => handle.dispose());

  // Unrelated sibling file should not trigger reload.
  await fs.writeFile(path.join(dir, "other.json"), "{}", "utf8");
  await new Promise((r) => setTimeout(r, 120));
  assert.equal(triggers, 0);

  // Direct write triggers once.
  await fs.writeFile(configPath, JSON.stringify({ mcpServers: [{ id: "a" }] }), "utf8");
  await waitFor(() => triggers >= 1);
  const afterDirect = triggers;

  // Atomic temp-file + rename replacement still triggers (inode swap).
  const tmpPath = path.join(dir, ".config.json.tmp");
  await fs.writeFile(tmpPath, JSON.stringify({ mcpServers: [{ id: "a" }, { id: "b" }] }), "utf8");
  await fs.rename(tmpPath, configPath);
  await waitFor(() => triggers > afterDirect);

  // Self-write recorded via noteSelfWrite() does not cause an echo trigger.
  const beforeSelf = triggers;
  await fs.writeFile(configPath, JSON.stringify({ mcpServers: [{ id: "self" }] }), "utf8");
  await handle.noteSelfWrite();
  await new Promise((r) => setTimeout(r, 120));
  assert.equal(triggers, beforeSelf);

  const beforeDispose = triggers;
  handle.dispose();
  await fs.writeFile(configPath, JSON.stringify({ mcpServers: [] }), "utf8");
  await new Promise((r) => setTimeout(r, 120));
  assert.equal(triggers, beforeDispose);
});

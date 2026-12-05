// Helpers shared by the packaged-app acceptance runners (owner Mac only, never CI).

import { readdir } from "node:fs/promises";
import net from "node:net";
import path from "node:path";

/** Every `.app` bundle under `root`, searched recursively (bundles are not entered). */
export async function findApps(root) {
  const results = [];
  for (const entry of await readdir(root, { withFileTypes: true })) {
    const candidate = path.join(root, entry.name);
    if (entry.isDirectory() && entry.name.endsWith(".app")) results.push(candidate);
    else if (entry.isDirectory()) results.push(...(await findApps(candidate)));
  }
  return results;
}

/** A loopback port that was free a moment ago, for a DevTools remote-debugging port. */
export async function freePort() {
  const server = net.createServer();
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const address = server.address();
  if (!address || typeof address === "string")
    throw new Error("Could not reserve a DevTools port.");
  await new Promise((resolve, reject) =>
    server.close((error) => (error ? reject(error) : resolve())),
  );
  return address.port;
}

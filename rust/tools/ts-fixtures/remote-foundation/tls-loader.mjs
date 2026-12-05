// Acceptance check (master plan 8.1(6), review disposition 49): the Electron TS loader accepts a
// TLS identity the Rust port renewed, without reissuing anything and without calling openssl.
//
// 1. The real TS loadOrCreateAidenRemoteTlsIdentity creates an Electron identity with openssl.
// 2. The Rust implementation (example `renew_identity`) renews it: a new LAN name and a renewal
//    window longer than the CA's life, so the CA certificate and the leaf are both reissued.
// 3. The TS loader runs again with a fake opensslPath that records any call and fails. It must
//    not call it, must not change a file, and must report the original serverSpkiSha256; Node's
//    X509Certificate must accept the Rust certificates (hostnames, CA flag, chain).
//
// Run: node --import tsx rust/tools/ts-fixtures/remote-foundation/tls-loader.mjs
// Writes nothing under the repo; temp directories only. Needs cargo and /usr/bin/openssl.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { X509Certificate } from "node:crypto";
import { chmod, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { preflight, repoRoot } from "../lib/preflight.mjs";

if (!process.argv.includes("--skip-preflight")) preflight();

const { loadOrCreateAidenRemoteTlsIdentity } = await import("../../../../main/services/aiden-remote-tls-identity.ts");

const FILES = ["ca-key.pem", "ca-certificate.pem", "server-key.pem", "server-certificate.pem"];
const root = await mkdtemp(path.join(os.tmpdir(), "aiden-tls-loader-"));
try {
  const directory = path.join(root, "identity");
  const electron = await loadOrCreateAidenRemoteTlsIdentity({ directory, hostnames: ["studio"] });

  const output = execFileSync(
    "cargo",
    [
      "run", "--quiet", "--locked", "--manifest-path", path.join(repoRoot, "rust/Cargo.toml"),
      "-p", "aiden-remote-tls", "--example", "renew_identity", "--",
      directory, "--renew-before-days", "3651", "studio", "workshop",
    ],
    {
      encoding: "utf8",
      env: { ...process.env, CARGO_TARGET_DIR: process.env.CARGO_TARGET_DIR ?? path.join(repoRoot, "rust/target/headless") },
      stdio: ["ignore", "pipe", "inherit"],
    },
  );
  const rust = JSON.parse(output.trim().split("\n").at(-1));
  assert.equal(rust.serverSpkiSha256, electron.serverSpkiSha256, "Rust keeps the pin");
  assert.equal(rust.renewedCa, true, "the CA certificate was reissued by Rust");
  assert.equal(rust.reissuedLeaf, true, "the leaf was reissued by Rust");
  assert.equal(rust.createdCa || rust.createdServerKey, false, "Rust created no key");

  const before = await Promise.all(FILES.map((name) => readFile(path.join(directory, name), "utf8")));
  assert.notEqual(before[3], electron.certificate, "the leaf on disk is Rust's");
  assert.equal(before[2], electron.privateKey, "the server key is Electron's");

  const marker = path.join(root, "openssl-called");
  const fakeOpenssl = path.join(root, "fake-openssl");
  await writeFile(fakeOpenssl, `#!/bin/sh\necho called > '${marker}'\nexit 1\n`);
  await chmod(fakeOpenssl, 0o755);
  const reloaded = await loadOrCreateAidenRemoteTlsIdentity({
    directory,
    hostnames: ["studio", "workshop"],
    opensslPath: fakeOpenssl,
  });
  await assert.rejects(stat(marker), "the TS loader never called openssl");
  const after = await Promise.all(FILES.map((name) => readFile(path.join(directory, name), "utf8")));
  assert.deepEqual(after, before, "the TS loader reissued nothing");
  assert.equal(reloaded.serverSpkiSha256, electron.serverSpkiSha256);
  assert.equal(reloaded.certificate, before[3]);

  const leaf = new X509Certificate(reloaded.certificate);
  const ca = new X509Certificate(reloaded.caCertificate);
  assert.equal(leaf.checkHost("workshop.local", { subject: "never", wildcards: false }), "workshop.local");
  assert.equal(leaf.checkHost("studio.local", { subject: "never", wildcards: false }), "studio.local");
  assert.equal(leaf.checkIP("127.0.0.1"), "127.0.0.1");
  assert.equal(leaf.ca, false);
  assert.equal(ca.ca, true);
  assert.equal(leaf.checkIssued(ca), true);
  assert.equal(leaf.verify(ca.publicKey), true);
  assert.equal(leaf.subject, "CN=Aiden Agent Local");
  assert.equal(ca.subject, "CN=Aiden Agent Local CA");
  assert.match(leaf.keyUsage?.join(",") ?? "", /1\.3\.6\.1\.5\.5\.7\.3\.1/u);
  for (const name of FILES) assert.equal((await stat(path.join(directory, name))).mode & 0o777, 0o600);
  assert.equal((await stat(directory)).mode & 0o777, 0o700);
  console.log(`tls-loader: TS accepted the Rust-renewed identity (${electron.serverSpkiSha256}) without openssl`);
} finally {
  await rm(root, { recursive: true, force: true });
}

import assert from "node:assert/strict";
import { Buffer } from "node:buffer";
import { createHash } from "node:crypto";
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import {
  OPENCODE_PTY_PROTOCOL_VERSION,
  OPENCODE_PTY_TARGETS,
  OPENCODE_PTY_VERSION,
  assertOpencodePtyArtifactManifest,
  opencodePtyDownloadUrl,
  opencodePtyTargetSpec,
} from "./opencode-pty-pins.mjs";
import {
  assertSafeOpencodePtyArchiveListing,
  verifyVendoredOpencodePty,
} from "./vendor-opencode-pty.mjs";

test("opencode-pty pins cover darwin and linux arm64/x64 targets with valid SHA-256 digests", () => {
  const expectedKeys = ["darwin-arm64", "darwin-x64", "linux-x64", "linux-arm64"];
  for (const key of expectedKeys) {
    const [platform, arch] = key.split("-");
    const spec = opencodePtyTargetSpec(platform, arch);
    assert.ok(spec, `missing pin for ${key}`);
    assert.match(spec.binarySha256, /^[0-9a-f]{64}$/u);
    assert.match(spec.archiveSha256, /^[0-9a-f]{64}$/u);
    assert.ok(spec.binaryBytes > 0);
    assert.ok(spec.archiveBytes > 0);
    assert.ok(spec.archive.endsWith(".tar.gz"));
    assert.ok(opencodePtyDownloadUrl(spec).endsWith(`/${spec.archive}`));
  }
  assert.equal(Object.keys(OPENCODE_PTY_TARGETS).length, 4);
});

test("assertOpencodePtyArtifactManifest accepts the checked-in manifest and rejects tampered fields", async () => {
  const manifestPath = path.resolve("resources/terminal/opencode-pty-artifact.json");
  const manifest = JSON.parse(await readFile(manifestPath, "utf8"));
  assert.doesNotThrow(() => assertOpencodePtyArtifactManifest(manifest));
  assert.equal(manifest.version, OPENCODE_PTY_VERSION);
  assert.equal(manifest.protocol, OPENCODE_PTY_PROTOCOL_VERSION);

  assert.throws(
    () => assertOpencodePtyArtifactManifest({ ...manifest, version: "0.0.0" }),
    /does not match the pinned release/u,
  );
  assert.throws(
    () =>
      assertOpencodePtyArtifactManifest({
        ...manifest,
        protocol: OPENCODE_PTY_PROTOCOL_VERSION + 1,
      }),
    /does not match the pinned release/u,
  );
  assert.throws(
    () =>
      assertOpencodePtyArtifactManifest({
        ...manifest,
        license: "GPL-3.0",
      }),
    /does not match the pinned release/u,
  );
  assert.throws(
    () =>
      assertOpencodePtyArtifactManifest({
        ...manifest,
        targets: {
          ...manifest.targets,
          "linux-x64": {
            ...manifest.targets["linux-x64"],
            binarySha256: "0".repeat(64),
          },
        },
      }),
    /does not match pinned provenance/u,
  );
});

test("assertSafeOpencodePtyArchiveListing allows the expected binary entry and rejects traversal or missing binary", () => {
  const spec = opencodePtyTargetSpec("linux", "x64");
  assert.ok(spec);
  assert.doesNotThrow(() => assertSafeOpencodePtyArchiveListing(`${spec.binaryPath}\n`, spec));
  assert.throws(
    () => assertSafeOpencodePtyArchiveListing(`../${spec.binaryPath}\n`, spec),
    /unsafe/u,
  );
  assert.throws(
    () => assertSafeOpencodePtyArchiveListing(`/${spec.binaryPath}\n`, spec),
    /unsafe/u,
  );
  assert.throws(
    () => assertSafeOpencodePtyArchiveListing("other-file\n", spec),
    /Unexpected entry outside/u,
  );
  assert.throws(
    () =>
      assertSafeOpencodePtyArchiveListing(
        `${spec.binaryPath.replace(/opencode-pty$/u, "README.md")}\n`,
        spec,
      ),
    /does not contain/u,
  );
});

test("verifyVendoredOpencodePty validates SHA-256 and executable mode and rejects tampering", async (t) => {
  const dir = await mkdtemp(path.join(tmpdir(), "aiden-vendor-pty-"));
  t.after(() => rm(dir, { recursive: true, force: true }));

  const binaryPath = path.join(dir, "opencode-pty");
  // Minimal ELF header so ELF checks pass, but size/SHA-256 mismatch pinned linux-x64 binary.
  const elfPayload = Buffer.alloc(64);
  elfPayload[0] = 0x7f;
  elfPayload[1] = 0x45; // E
  elfPayload[2] = 0x4c; // L
  elfPayload[3] = 0x46; // F
  elfPayload[4] = 2; // 64-bit
  elfPayload[5] = 1; // little-endian
  elfPayload.writeUInt16LE(62, 18); // EM_X86_64
  await writeFile(binaryPath, elfPayload);
  await chmod(binaryPath, 0o755);

  assert.equal(await verifyVendoredOpencodePty(binaryPath, "linux", "x64"), false);
  assert.equal(
    await verifyVendoredOpencodePty(path.join(dir, "missing-binary"), "linux", "x64"),
    false,
  );

  const actualSha = createHash("sha256").update(elfPayload).digest("hex");
  assert.notEqual(actualSha, OPENCODE_PTY_TARGETS["linux-x64"].binarySha256);
});

/* global process */
/**
 * Pinned provenance and checksums for the MIT-licensed opencode-pty v0.6.1
 * process daemon binary bundled by Aiden Agent.
 */

export const OPENCODE_PTY_EXECUTABLE = "opencode-pty";
export const OPENCODE_PTY_VERSION = "0.6.1";
export const OPENCODE_PTY_PROTOCOL_VERSION = 9;
export const OPENCODE_PTY_RELEASE_TAG = "process-daemon-v0.6.1";
export const OPENCODE_PTY_DOWNLOAD_BASE_URL =
  "https://github.com/anomalyco/opencode/releases/download/process-daemon-v0.6.1";

export const OPENCODE_PTY_TARGETS = Object.freeze({
  "darwin-arm64": Object.freeze({
    triple: "aarch64-apple-darwin",
    archive: "opencode-pty-0.6.1-aarch64-apple-darwin.tar.gz",
    archiveSha256: "84bf700ef4ac743280b4a9ba27293391f50d829d5c3123f5d9fed0f84759006c",
    archiveBytes: 1_161_855,
    binaryPath: "opencode-pty-0.6.1-aarch64-apple-darwin/opencode-pty",
    binarySha256: "b1d093db7b4673a33c2e4e1c4887ea6559c86111033522ffec53620a2452ee09",
    binaryBytes: 2_714_368,
  }),
  "darwin-x64": Object.freeze({
    triple: "x86_64-apple-darwin",
    archive: "opencode-pty-0.6.1-x86_64-apple-darwin.tar.gz",
    archiveSha256: "d6ec23f1c66e2c0d30449e04945bb2ec61ece241590a52d7169cf00bada06e97",
    archiveBytes: 1_251_214,
    binaryPath: "opencode-pty-0.6.1-x86_64-apple-darwin/opencode-pty",
    binarySha256: "22d34498dd74d5eaec9e6bc4a20d17938fefaabb2442a91fe859872c58038ef4",
    binaryBytes: 2_984_556,
  }),
  "linux-x64": Object.freeze({
    triple: "x86_64-unknown-linux-gnu",
    archive: "opencode-pty-0.6.1-x86_64-unknown-linux-gnu.tar.gz",
    archiveSha256: "a94425f6beb295b627b70ac38b5398b066c62a4f7263b98cf6665106f1c52fb3",
    archiveBytes: 1_467_525,
    binaryPath: "opencode-pty-0.6.1-x86_64-unknown-linux-gnu/opencode-pty",
    binarySha256: "601fc891dd061e8737b2c1f23904db2f3648d8b245b5b5d01b19f6a158f0fd73",
    binaryBytes: 3_652_928,
  }),
  "linux-arm64": Object.freeze({
    triple: "aarch64-unknown-linux-gnu",
    archive: "opencode-pty-0.6.1-aarch64-unknown-linux-gnu.tar.gz",
    archiveSha256: "cd2b4b0473a5e6c0febfbdc4ef0c0d161723a53d4dd263109d83902d190459aa",
    archiveBytes: 1_349_532,
    binaryPath: "opencode-pty-0.6.1-aarch64-unknown-linux-gnu/opencode-pty",
    binarySha256: "65ea4185d320d0be77ee86cb5e78e0c3351d6b9affee9929b027b5de94f23966",
    binaryBytes: 3_217_200,
  }),
});

export function opencodePtyTargetKey(platform = process.platform, arch = process.arch) {
  const key = `${platform}-${arch}`;
  return Object.hasOwn(OPENCODE_PTY_TARGETS, key) ? key : undefined;
}

export function opencodePtyTargetSpec(platform = process.platform, arch = process.arch) {
  const key = opencodePtyTargetKey(platform, arch);
  return key ? OPENCODE_PTY_TARGETS[key] : undefined;
}

export function opencodePtyDownloadUrl(spec) {
  return `${OPENCODE_PTY_DOWNLOAD_BASE_URL}/${spec.archive}`;
}

export function assertOpencodePtyArtifactManifest(manifest) {
  if (!manifest || typeof manifest !== "object") {
    throw new Error("opencode-pty artifact manifest must be an object.");
  }
  if (
    manifest.schema !== 1 ||
    manifest.name !== OPENCODE_PTY_EXECUTABLE ||
    manifest.version !== OPENCODE_PTY_VERSION ||
    manifest.protocol !== OPENCODE_PTY_PROTOCOL_VERSION ||
    manifest.license !== "MIT" ||
    manifest.releaseTag !== OPENCODE_PTY_RELEASE_TAG
  ) {
    throw new Error("opencode-pty artifact manifest metadata does not match the pinned release.");
  }
  for (const [key, expected] of Object.entries(OPENCODE_PTY_TARGETS)) {
    const actual = manifest.targets?.[key];
    if (!actual || typeof actual !== "object") {
      throw new Error(`opencode-pty artifact manifest is missing target ${key}.`);
    }
    for (const field of [
      "triple",
      "archive",
      "archiveSha256",
      "archiveBytes",
      "binaryPath",
      "binarySha256",
      "binaryBytes",
    ]) {
      if (actual[field] !== expected[field]) {
        throw new Error(
          `opencode-pty artifact manifest target ${key}.${field} does not match pinned provenance.`,
        );
      }
    }
  }
  return manifest;
}

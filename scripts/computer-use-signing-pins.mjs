import path from "node:path";

export const AIDEN_APP_BUNDLE_ID = "com.sambitcreate.aiden-agent";
export const AIDEN_COMPUTER_USE_BUNDLE_ID = "com.sambitcreate.aiden-agent.cua-driver";
export const AIDEN_SIGNING_TEAM_ID = "5WP229CBB8";
export const CUA_DRIVER_HELPER_EXECUTABLE = "aiden-cua-broker";

// The checked-in JSON file is human-readable provenance only. These reviewed
// constants remain the authority for every byte that may be downloaded or
// executed during packaging.
export const CUA_DRIVER_ARTIFACT_PROVENANCE = Object.freeze({
  schemaVersion: 1,
  upstream: "https://github.com/trycua/cua",
  tag: "cua-driver-rs-v0.84.1",
  sourceCommit: "7146d0d8ae3869bc5ddff8738603231f3a50bcbc",
  version: "0.84.1",
  platform: "darwin",
  architecture: "universal",
  asset: "cua-driver-rs-0.84.1-darwin-universal-binary.tar.gz",
  url: "https://github.com/trycua/cua/releases/download/cua-driver-rs-v0.84.1/cua-driver-rs-0.84.1-darwin-universal-binary.tar.gz",
  archiveBytes: 46_761_587,
  sha256: "51da6089c180b22dece979ccb0c18601b3b5943835b7332ffaf562a5be12cf64",
  binaryBytes: 57_123_936,
  binarySha256: "000aa657665192698111adec176cd84f22cc46c29cf0feedab797609cd4756bf",
  upstreamSigningIdentifier: "cua-driver",
  upstreamSigningTeamId: "YCK386LBJ7",
  license: "MIT",
  releaseChannel: "pre-release",
});

export const CUA_DRIVER_ARTIFACT_KEYS = Object.freeze(Object.keys(CUA_DRIVER_ARTIFACT_PROVENANCE));
export const CUA_DRIVER_SHA256 = CUA_DRIVER_ARTIFACT_PROVENANCE.binarySha256;
export const CUA_DRIVER_SIGNING_IDENTIFIER =
  CUA_DRIVER_ARTIFACT_PROVENANCE.upstreamSigningIdentifier;
export const CUA_DRIVER_SIGNING_TEAM_ID = CUA_DRIVER_ARTIFACT_PROVENANCE.upstreamSigningTeamId;

// Linux arm64 guest driver pin for Bot computers (Debian 13 arm64 in Lume).
// Same upstream tag and source commit as the macOS universal artifact above.
export const CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE = Object.freeze({
  schemaVersion: 1,
  upstream: "https://github.com/trycua/cua",
  tag: "cua-driver-rs-v0.84.1",
  sourceCommit: "7146d0d8ae3869bc5ddff8738603231f3a50bcbc",
  version: "0.84.1",
  platform: "linux",
  architecture: "arm64",
  asset: "cua-driver-rs-0.84.1-linux-arm64-binary.tar.gz",
  url: "https://github.com/trycua/cua/releases/download/cua-driver-rs-v0.84.1/cua-driver-rs-0.84.1-linux-arm64-binary.tar.gz",
  archiveBytes: 29_594_397,
  sha256: "a78b0641a23af47b96608c13b7b1fe01635a0e5f6a9a1b6a5bb9340519a33769",
  binaryBytes: 34_385_040,
  binarySha256: "e4efa6c995d5d040758e21df2e2e11d6c2cd3cf8fea2c30aa96d3e83503df243",
  license: "MIT",
  releaseChannel: "pre-release",
});

export const CUA_DRIVER_LINUX_ARM64_ARTIFACT_KEYS = Object.freeze(
  Object.keys(CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE),
);
export const CUA_DRIVER_LINUX_ARM64_SHA256 =
  CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE.binarySha256;

// Per-slice SHA-256 CodeDirectory hashes (truncated to 20 bytes, as
// `codesign -dvvv --arch <arch>` prints `CDHash=`). The broker pins the slice
// it runs, and scripts/generate-cua-launch-requirement.mjs embeds both in the
// kernel launch constraint. Order is significant for byte-exact DER output.
export const CUA_DRIVER_CDHASHES = Object.freeze({
  arm64: "12d82e9efdbca7febe1a36a140946ed43f17947c",
  x86_64: "036e31e4a8d789b9f1a1323c0e1ab0d0a4701118",
});

// Upstream publishes a cosign (Sigstore) bundle next to each release asset.
// The archive SHA-256 above is the authority; this bundle is checked only by
// the explicit, optional `--verify-sigstore` vendor step (requires `cosign`).
export const CUA_DRIVER_SIGSTORE_BUNDLE = Object.freeze({
  url: `${CUA_DRIVER_ARTIFACT_PROVENANCE.url}.sigstore.json`,
  sha256: "73c490c5858b851dda69bc2fb74dc69e9abdc831e6216236d9fdd0261f863f1a",
  certificateIdentity: `https://github.com/trycua/cua/.github/workflows/cd-rust-cua-driver.yml@refs/tags/${CUA_DRIVER_ARTIFACT_PROVENANCE.tag}`,
  certificateOidcIssuer: "https://token.actions.githubusercontent.com",
});

export const CUA_DRIVER_LINUX_ARM64_SIGSTORE_BUNDLE = Object.freeze({
  url: `${CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE.url}.sigstore.json`,
  sha256: "bd5bf61016595c82ee71a4671812a6d6912e01e9a99cbe3eabd1d177b62e4b2b",
  certificateIdentity: `https://github.com/trycua/cua/.github/workflows/cd-rust-cua-driver.yml@refs/tags/${CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE.tag}`,
  certificateOidcIssuer: "https://token.actions.githubusercontent.com",
});

function assertProvenanceMatch(artifact, expected, keys, label) {
  if (!artifact || typeof artifact !== "object" || Array.isArray(artifact)) {
    throw new Error(`The ${label} provenance must be a JSON object.`);
  }
  const actualKeys = Object.keys(artifact).sort();
  const expectedKeys = [...keys].sort();
  if (JSON.stringify(actualKeys) !== JSON.stringify(expectedKeys)) {
    throw new Error(
      `The ${label} provenance keys differ from the compiled set: ${actualKeys.join(", ")}`,
    );
  }
  for (const field of keys) {
    if (artifact[field] !== expected[field]) {
      throw new Error(`The ${label} provenance field '${field}' differs from its compiled pin.`);
    }
  }
  return expected;
}

export function assertCuaDriverArtifactProvenance(artifact) {
  return assertProvenanceMatch(
    artifact,
    CUA_DRIVER_ARTIFACT_PROVENANCE,
    CUA_DRIVER_ARTIFACT_KEYS,
    "cua-driver",
  );
}

export function assertCuaDriverLinuxArm64ArtifactProvenance(artifact) {
  return assertProvenanceMatch(
    artifact,
    CUA_DRIVER_LINUX_ARM64_ARTIFACT_PROVENANCE,
    CUA_DRIVER_LINUX_ARM64_ARTIFACT_KEYS,
    "cua-driver linux-arm64",
  );
}

export function packagedComputerUsePaths(appPath) {
  const resolvedApp = path.resolve(appPath);
  const helperApp = path.join(resolvedApp, "Contents", "Helpers", "CuaDriver.app");
  return Object.freeze({
    app: resolvedApp,
    helperApp,
    helperInfoPlist: path.join(helperApp, "Contents", "Info.plist"),
    broker: path.join(helperApp, "Contents", "MacOS", CUA_DRIVER_HELPER_EXECUTABLE),
    driver: path.join(helperApp, "Contents", "MacOS", "cua-driver"),
    helperProvenance: path.join(helperApp, "Contents", "Resources", "cua-driver-artifact.json"),
    helperLicenseNotice: path.join(helperApp, "Contents", "Resources", "LICENSE.cua-driver.md"),
    outerProvenance: path.join(
      resolvedApp,
      "Contents",
      "Resources",
      "computer-use",
      "cua-driver-artifact.json",
    ),
    outerLicenseNotice: path.join(
      resolvedApp,
      "Contents",
      "Resources",
      "computer-use",
      "LICENSE.cua-driver.md",
    ),
    electronExecutable: path.join(resolvedApp, "Contents", "MacOS", "Aiden Agent"),
  });
}

export function packagedLinuxGuestDriverPaths(appPath) {
  const resolvedApp = path.resolve(appPath);
  const botComputersResources = path.join(resolvedApp, "Contents", "Resources", "bot-computers");
  const dir = path.join(botComputersResources, "cua-driver-linux-arm64");
  return Object.freeze({
    dir,
    driver: path.join(dir, "cua-driver"),
    provenance: path.join(botComputersResources, "cua-driver-linux-arm64-artifact.json"),
  });
}

export function appleRequirement({ identifier, teamId }) {
  const identifierClause = identifier ? ` and identifier "${identifier}"` : "";
  return `anchor apple generic${identifierClause} and certificate leaf[subject.OU] = "${teamId}"`;
}

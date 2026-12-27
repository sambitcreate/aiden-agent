import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { execFileSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { DataStore } from "./data-store.js";
import {
  readPersistedApprovedRoots,
  shouldRestoreAidenRemoteAtStartup,
} from "./aiden-remote-startup-restore.js";
import {
  AidenRemoteStateRegistry,
  createDefaultAidenRemoteState,
  defaultAidenRemoteDisplayName,
  normalizeAidenRemoteStateForRuntimeProfile,
  parseAidenRemoteStateDocument,
  type AidenRemoteStateDocument,
  type AidenRemoteStateStorage,
} from "./aiden-remote-state.js";
import {
  AIDEN_REMOTE_DEVELOPMENT_LAN_PORT,
  AIDEN_REMOTE_PRODUCTION_LAN_PORT,
} from "./aiden-remote-ports.js";

function fixture(initial?: unknown, botCapabilitiesSupported = true) {
  let stored = initial ?? createDefaultAidenRemoteState(() => Buffer.alloc(24, 7));
  const writes: AidenRemoteStateDocument[] = [];
  let failNextSave = false;
  const storage: AidenRemoteStateStorage = {
    load: async () => structuredClone(stored),
    save: async (document) => {
      if (failNextSave) {
        failNextSave = false;
        throw new Error("disk unavailable");
      }
      stored = structuredClone(document);
      writes.push(structuredClone(document));
    },
  };
  let randomCounter = 0;
  let now = 1_000;
  let deriveCalls = 0;
  const registry = new AidenRemoteStateRegistry(
    storage,
    {
      now: () => now,
      randomBytes: (size) => Buffer.alloc(size, ++randomCounter),
      deriveCredentialDigest: async (credential, salt) => {
        deriveCalls += 1;
        return createHash("sha256").update(credential).update(salt).digest();
      },
    },
    {
      botCapabilitiesSupported: () => botCapabilitiesSupported,
    },
  );
  return {
    registry,
    writes,
    stored: () => structuredClone(stored) as AidenRemoteStateDocument,
    deriveCalls: () => deriveCalls,
    setNow: (value: number) => {
      now = value;
    },
    failNextSave: () => {
      failNextSave = true;
    },
  };
}

test("desktop device records round-trip without changing existing mobile grants", async () => {
  const state = fixture();
  await state.registry.initialize();
  for (const type of ["mac", "linux"] as const) {
    await state.registry.issueDevice({ name: type, type, clientVersion: "1" });
  }
  const restored = fixture(state.stored());
  await restored.registry.initialize();
  assert.deepEqual(
    (await restored.registry.listDevices()).map((device) => device.type),
    ["mac", "linux"],
  );
  assert.ok(state.stored().devices.every((device) => !device.acceptsBotCapabilities));
});

test("remote device credentials persist only digests and authenticate with capability state", async () => {
  const state = fixture();
  await state.registry.initialize();
  const issued = await state.registry.issueDevice({
    name: "Sambit’s iPhone",
    type: "iphone",
    clientVersion: "1.0",
  });
  assert.match(issued.credential, /^[A-Za-z0-9_-]{43}$/u);
  const serialized = JSON.stringify(state.stored());
  assert.equal(serialized.includes(issued.credential), false);
  assert.equal(serialized.includes("credentialDigest"), true);
  assert.equal(serialized.includes("lookupDigest"), true);
  assert.equal(state.stored().devices[0]?.acceptsBotCapabilities, false);
  assert.equal(issued.device.lastSeenAt, 0);

  const authenticated = await state.registry.authenticate(issued.credential);
  assert.equal(authenticated?.id, issued.device.id);
  assert.equal(authenticated?.revoked, false);
  assert.equal(authenticated?.capabilities.has("workspace:manage"), true);
  assert.equal(authenticated?.capabilities.has("bot:read"), false);
  assert.equal(authenticated?.capabilities.has("bot:write"), false);
  assert.equal(authenticated?.acceptsBotCapabilities, false);
  assert.equal((await state.registry.listDevices())[0]?.lastSeenAt, 1_000);
  assert.equal(await state.registry.authenticate("x".repeat(43)), null);
});

test("paired device display names can refresh without changing device identity", async () => {
  const state = fixture();
  await state.registry.initialize();
  const issued = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1.0",
  });
  const writesAfterPairing = state.writes.length;

  const updated = await state.registry.updateDeviceName(issued.device.id, "  Sambit’s   iPhone  ");
  assert.equal(updated?.id, issued.device.id);
  assert.equal(updated?.name, "Sambit’s iPhone");
  assert.equal(state.stored().devices[0]?.name, "Sambit’s iPhone");
  assert.equal(state.writes.length, writesAfterPairing + 1);

  const unchanged = await state.registry.updateDeviceName(issued.device.id, "Sambit’s iPhone");
  assert.equal(unchanged?.name, "Sambit’s iPhone");
  assert.equal(state.writes.length, writesAfterPairing + 1);
  assert.equal(await state.registry.updateDeviceName("device_missing", "Other iPhone"), null);
  await assert.rejects(
    state.registry.updateDeviceName(issued.device.id, "Bad\u0000Name"),
    /visible characters/u,
  );
});

test("Bot vocabulary negotiation persists independently from device authority", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "Bot-aware iPhone",
    type: "iphone",
    clientVersion: "2.0",
    capabilities: ["server:read"],
    acceptsBotCapabilities: true,
  });

  assert.equal(state.stored().devices[0]?.acceptsBotCapabilities, true);
  const authenticated = await state.registry.authenticate(issued.credential);
  assert.equal(authenticated?.acceptsBotCapabilities, true);
  assert.deepEqual([...authenticated!.capabilities], ["server:read"]);
  assert.equal(authenticated?.capabilities.has("bot:read"), false);
  assert.equal(authenticated?.capabilities.has("bot:write"), false);
});

test("Bot-aware devices preserve only coherent explicitly negotiated Bot grants", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "Bot-authorized iPhone",
    type: "iphone",
    clientVersion: "2.0",
    capabilities: ["server:read", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
  });

  const authenticated = await state.registry.authenticate(issued.credential);
  assert.equal(authenticated?.acceptsBotCapabilities, true);
  assert.deepEqual([...authenticated!.capabilities], ["server:read", "bot:read", "bot:write"]);
});

test("post-pairing progress upgrades grant only the negotiated vocabulary", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1.0",
  });
  const writesAfterPairing = state.writes.length;

  const upgraded = await state.registry.upgradeDeviceCapabilities(issued.device.id, [
    "tasks:read",
    "agents:read",
  ]);
  assert.deepEqual(upgraded?.capabilities.slice(-2), ["tasks:read", "agents:read"]);
  assert.equal(state.stored().devices[0]?.acceptsProgressCapabilities, true);
  assert.equal(state.writes.length, writesAfterPairing + 1);

  const authenticated = await state.registry.authenticate(issued.credential);
  assert.equal(authenticated?.capabilities.has("tasks:read"), true);
  assert.equal(authenticated?.capabilities.has("agents:read"), true);
  assert.equal(authenticated?.capabilities.has("bot:read"), false);
  assert.equal(authenticated?.acceptsProgressCapabilities, true);
  assert.equal(authenticated?.acceptsBotCapabilities, false);

  const writesAfterFirstAuth = state.writes.length;
  const unchanged = await state.registry.upgradeDeviceCapabilities(issued.device.id, [
    "tasks:read",
  ]);
  assert.equal(unchanged?.id, issued.device.id);
  assert.equal(state.writes.length, writesAfterFirstAuth);
});

test("progress upgrades reject non-negotiable capabilities and revoked devices", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1.0",
  });
  const writesAfterPairing = state.writes.length;

  for (const accepts of [
    ["bot:read"],
    ["chat:write"],
    ["tasks:read", "bot:write"],
    ["tasks:read", "tasks:read"],
    ["tasks:read", "agents:read", "server:read"],
    ["unknown:read"],
  ]) {
    assert.equal(await state.registry.upgradeDeviceCapabilities(issued.device.id, accepts), null);
  }
  assert.equal(
    await state.registry.upgradeDeviceCapabilities("device_missing", ["tasks:read"]),
    null,
  );
  assert.equal(state.writes.length, writesAfterPairing);
  assert.equal(state.stored().devices[0]?.acceptsProgressCapabilities, false);

  await state.registry.revokeDevice(issued.device.id);
  assert.equal(
    await state.registry.upgradeDeviceCapabilities(issued.device.id, ["tasks:read"]),
    null,
  );
});

test("legacy devices cannot hold progress grants they never negotiated", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1.0",
  });
  const stored = state.stored();
  stored.devices[0]!.capabilities = [
    ...(stored.devices[0]!.capabilities as string[]),
    "tasks:read",
  ] as never;
  const restored = fixture(stored);
  await restored.registry.initialize();
  const authenticated = await restored.registry.authenticate(issued.credential);
  assert.equal(authenticated?.capabilities.has("tasks:read"), false);
});

test("Linux host policy removes persisted Bot negotiation and grants", async () => {
  const darwin = fixture();
  const issued = await darwin.registry.issueDevice({
    name: "Previously Bot-aware iPhone",
    type: "iphone",
    clientVersion: "2.0",
    capabilities: ["server:read", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
  });

  const linux = fixture(darwin.stored(), false);
  const initialized = await linux.registry.initialize();
  assert.equal(initialized.devices[0]?.acceptsBotCapabilities, false);
  assert.deepEqual(initialized.devices[0]?.capabilities, ["server:read"]);
  assert.equal(linux.writes.length, 1);

  const authenticated = await linux.registry.authenticate(issued.credential);
  assert.equal(authenticated?.acceptsBotCapabilities, false);
  assert.deepEqual([...authenticated!.capabilities], ["server:read"]);

  await assert.rejects(
    linux.registry.issueDevice({
      name: "New Bot-aware iPhone",
      type: "iphone",
      clientVersion: "2.0",
      capabilities: ["server:read", "bot:read", "bot:write"],
      acceptsBotCapabilities: true,
    }),
    /device capabilities/u,
  );
});

test("device issuance checks pairing authorization inside the durable mutation", async () => {
  const state = fixture();
  await assert.rejects(
    state.registry.issueDevice({
      name: "Invalid iPhone",
      type: "iphone",
      clientVersion: "1",
      acceptsBotCapabilities: "yes" as never,
    }),
    /device metadata/u,
  );
  await assert.rejects(
    state.registry.issueDevice({
      name: "Write-only Bot iPhone",
      type: "iphone",
      clientVersion: "2",
      capabilities: ["server:read", "bot:write"],
      acceptsBotCapabilities: true,
    }),
    /device capabilities/u,
  );
  await assert.rejects(
    state.registry.issueDevice({
      name: "Non-negotiating Bot iPhone",
      type: "iphone",
      clientVersion: "2",
      capabilities: ["server:read", "bot:read"],
      acceptsBotCapabilities: false,
    }),
    /device capabilities/u,
  );
  await assert.rejects(
    state.registry.issueDevice({
      name: "Cancelled iPhone",
      type: "iphone",
      clientVersion: "1",
      authorizeCommit: () => false,
    }),
    (error: unknown) => (error as { code?: string }).code === "pairing_closed",
  );
  assert.deepEqual(await state.registry.listDevices(), []);
  assert.equal(state.writes.length, 0);
});

test("revocation is durable and preserves the revoked classification", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "iPad",
    type: "ipad",
    clientVersion: "1",
  });
  assert.equal(await state.registry.revokeDevice(issued.device.id), true);
  assert.equal(await state.registry.revokeDevice(issued.device.id), false);
  assert.equal((await state.registry.authenticate(issued.credential))?.revoked, true);
  assert.equal((await state.registry.listDevices())[0]?.revokedAt, 1_000);
});

test("revocation fences new device work and waits for already-admitted work without blocking another device", async () => {
  const state = fixture();
  const first = await state.registry.issueDevice({
    name: "First iPhone",
    type: "iphone",
    clientVersion: "1",
  });
  const second = await state.registry.issueDevice({
    name: "Second iPhone",
    type: "iphone",
    clientVersion: "1",
  });
  const releaseFirst = state.registry.acquireDeviceAuthorization(first.device.id);
  let revocationSettled = false;
  const revocation = state.registry.revokeDevice(first.device.id).finally(() => {
    revocationSettled = true;
  });
  await Promise.resolve();
  assert.equal(revocationSettled, false);
  assert.ok(
    (await state.registry.snapshot()).devices.find(({ id }) => id === first.device.id)?.revokedAt,
  );
  assert.throws(
    () => state.registry.acquireDeviceAuthorization(first.device.id),
    (error: unknown) => (error as { code?: string }).code === "credential_revoked",
  );
  const releaseSecond = state.registry.acquireDeviceAuthorization(second.device.id);
  releaseSecond();

  releaseFirst();
  assert.equal(await revocation, true);
  assert.equal((await state.registry.authenticate(first.credential))?.revoked, true);
  assert.equal((await state.registry.authenticate(second.credential))?.revoked, false);
});

test("failed revocation persistence reopens authorization for the still-valid device", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1",
  });
  state.failNextSave();
  await assert.rejects(state.registry.revokeDevice(issued.device.id), /disk unavailable/u);
  const release = state.registry.acquireDeviceAuthorization(issued.device.id);
  release();
  assert.equal((await state.registry.authenticate(issued.credential))?.revoked, false);
});

test("state restore rejects excess keys, duplicate identities, and raw credentials", () => {
  const base = createDefaultAidenRemoteState(() => Buffer.alloc(24, 1));
  assert.throws(() => parseAidenRemoteStateDocument({ ...base, extra: true }), /state is invalid/u);
  assert.throws(
    () =>
      parseAidenRemoteStateDocument({
        ...base,
        devices: [
          {
            id: "device",
            name: "Phone",
            type: "iphone",
            clientVersion: "1",
            lookupDigest: "a".repeat(43),
            credentialSalt: "b".repeat(43),
            credentialDigest: "c".repeat(43),
            capabilities: ["server:read"],
            createdAt: 1,
            lastSeenAt: 1,
            credential: "must-not-be-retained",
          },
        ],
      }),
    /invalid device/u,
  );
});

test("remote access is off by default and persists an explicit listen mode", async () => {
  const state = fixture();
  const initial = await state.registry.initialize();
  assert.equal(initial.enabled, false);
  assert.equal(initial.lanPortCommitted, false);
  assert.equal((await state.registry.snapshot()).connectionMode, "lan");
  await state.registry.setConnectionMode("both");
  assert.equal((await state.registry.snapshot()).connectionMode, "both");
});

test("pending Tailscale outcomes are bounded and commit atomically with ownership", async () => {
  const state = fixture();
  const target = "http://127.0.0.1:49221/api/aiden/v1";
  const pending = {
    operation: "connect" as const,
    target,
    beforeFingerprint: "a".repeat(64),
    preservedFingerprint: "b".repeat(64),
    normalizeListenerScaffolding: true,
    createdAt: 1_000,
  };
  await state.registry.beginTailscalePendingOutcome(pending);
  assert.deepEqual((state.stored() as AidenRemoteStateDocument).tailscalePendingOutcome, pending);
  await assert.rejects(
    state.registry.beginTailscalePendingOutcome({ ...pending, operation: "disconnect" }),
    /tailscale_reconciliation_required/u,
  );
  await state.registry.commitTailscaleOutcome({ path: "/api/aiden/v1", target });
  assert.deepEqual((state.stored() as AidenRemoteStateDocument).tailscaleOwnership, {
    path: "/api/aiden/v1",
    target,
  });
  assert.equal((state.stored() as AidenRemoteStateDocument).tailscalePendingOutcome, undefined);
  assert.throws(
    () =>
      parseAidenRemoteStateDocument({
        ...state.stored(),
        tailscalePendingOutcome: { ...pending, beforeFingerprint: "not-a-digest" },
      }),
    /invalid pending Tailscale outcome/u,
  );
});

test("legacy endpoint commitment is inferred conservatively and persisted", async () => {
  const freshLegacy = createDefaultAidenRemoteState(() => Buffer.alloc(24, 2));
  delete (freshLegacy as Partial<AidenRemoteStateDocument>).lanPortCommitted;
  assert.equal(parseAidenRemoteStateDocument(freshLegacy).lanPortCommitted, false);

  const enabledLegacy = { ...freshLegacy, enabled: true };
  assert.equal(parseAidenRemoteStateDocument(enabledLegacy).lanPortCommitted, true);

  const pairedLegacy = createDefaultAidenRemoteState(() => Buffer.alloc(24, 3));
  delete (pairedLegacy as Partial<AidenRemoteStateDocument>).lanPortCommitted;
  const paired = fixture(pairedLegacy);
  await paired.registry.issueDevice({ name: "Phone", type: "iphone", clientVersion: "1" });
  const pairedDocument = paired.stored();
  delete (pairedDocument as Partial<AidenRemoteStateDocument>).lanPortCommitted;
  assert.equal(parseAidenRemoteStateDocument(pairedDocument).lanPortCommitted, true);

  const migrated = fixture(freshLegacy);
  const initialized = await migrated.registry.initialize();
  assert.equal(initialized.lanPortCommitted, false);
  assert.equal((migrated.stored() as AidenRemoteStateDocument).lanPortCommitted, false);
  assert.equal(migrated.writes.length, 1);
});

test("development migrates the listener while retaining live Serve ownership", () => {
  const legacy = createDefaultAidenRemoteState(() => Buffer.alloc(24, 4));
  legacy.lanPortCommitted = true;
  legacy.tailscaleOwnership = {
    path: "/api/aiden/v1",
    target: "http://127.0.0.1:49221/api/aiden/v1",
  };

  const migrated = normalizeAidenRemoteStateForRuntimeProfile(legacy, "development");
  assert.equal(migrated.lanPort, AIDEN_REMOTE_DEVELOPMENT_LAN_PORT);
  assert.equal(migrated.tailscaleOwnership?.target, "http://127.0.0.1:49221/api/aiden/v1");
  assert.equal(legacy.lanPort, AIDEN_REMOTE_PRODUCTION_LAN_PORT);
  assert.equal(
    normalizeAidenRemoteStateForRuntimeProfile(legacy, "production").lanPort,
    AIDEN_REMOTE_PRODUCTION_LAN_PORT,
  );

  const custom = { ...legacy, lanPort: 51_000 };
  assert.equal(normalizeAidenRemoteStateForRuntimeProfile(custom, "development").lanPort, 51_000);
  const secondProductionPair = { ...legacy, lanPort: 49_222 };
  assert.equal(
    normalizeAidenRemoteStateForRuntimeProfile(secondProductionPair, "development").lanPort,
    50_222,
  );
});

test("development defers port migration while a Tailscale route outcome is unresolved", () => {
  const legacy = createDefaultAidenRemoteState(() => Buffer.alloc(24, 5));
  legacy.tailscalePendingOutcome = {
    operation: "connect",
    target: "http://127.0.0.1:49221/api/aiden/v1",
    beforeFingerprint: "a".repeat(64),
    preservedFingerprint: "b".repeat(64),
    normalizeListenerScaffolding: false,
    createdAt: 1_000,
  };
  assert.equal(
    normalizeAidenRemoteStateForRuntimeProfile(legacy, "development").lanPort,
    AIDEN_REMOTE_PRODUCTION_LAN_PORT,
  );
});

test("legacy devices default Bot vocabulary negotiation to false and persist the migration", async () => {
  const source = fixture();
  const issued = await source.registry.issueDevice({
    name: "Legacy iPhone",
    type: "iphone",
    clientVersion: "1",
  });
  const legacy = source.stored();
  legacy.devices[0]!.capabilities.push("bot:write");
  delete (legacy.devices[0] as { acceptsBotCapabilities?: boolean }).acceptsBotCapabilities;

  const migrated = fixture(legacy);
  const initialized = await migrated.registry.initialize();
  assert.equal(initialized.devices[0]?.acceptsBotCapabilities, false);
  assert.equal(initialized.devices[0]?.capabilities.includes("bot:write"), false);
  assert.equal(migrated.stored().devices[0]?.acceptsBotCapabilities, false);
  assert.equal(migrated.stored().devices[0]?.capabilities.includes("bot:write"), false);
  assert.equal(migrated.writes.length, 1);
  const authenticated = await migrated.registry.authenticate(issued.credential);
  assert.equal(authenticated?.acceptsBotCapabilities, false);
  assert.equal(authenticated?.capabilities.has("bot:write"), false);

  const explicitLegacy = source.stored();
  explicitLegacy.devices[0]!.capabilities.push("bot:read", "bot:write");
  explicitLegacy.devices[0]!.acceptsBotCapabilities = false;
  const sanitized = fixture(explicitLegacy);
  await sanitized.registry.initialize();
  assert.equal(sanitized.writes.length, 1);
  assert.equal(sanitized.stored().devices[0]?.capabilities.includes("bot:read"), false);
  assert.equal(sanitized.stored().devices[0]?.capabilities.includes("bot:write"), false);

  const invalid = source.stored();
  (invalid.devices[0] as { acceptsBotCapabilities: unknown }).acceptsBotCapabilities = "yes";
  assert.throws(() => parseAidenRemoteStateDocument(invalid), /invalid device/u);

  const writeOnly = source.stored();
  writeOnly.devices[0]!.acceptsBotCapabilities = true;
  writeOnly.devices[0]!.capabilities = ["server:read", "bot:write"];
  assert.throws(() => parseAidenRemoteStateDocument(writeOnly), /invalid device/u);
});

test("legacy devices default progress vocabulary negotiation to false and persist the migration", async () => {
  const source = fixture();
  await source.registry.issueDevice({
    name: "Legacy iPhone",
    type: "iphone",
    clientVersion: "1",
  });
  const legacy = source.stored();
  legacy.devices[0]!.capabilities.push("tasks:read");
  delete (legacy.devices[0] as { acceptsProgressCapabilities?: boolean })
    .acceptsProgressCapabilities;

  const migrated = fixture(legacy);
  const initialized = await migrated.registry.initialize();
  assert.equal(initialized.devices[0]?.acceptsProgressCapabilities, false);
  assert.equal(initialized.devices[0]?.capabilities.includes("tasks:read"), false);
  assert.equal(migrated.stored().devices[0]?.acceptsProgressCapabilities, false);
  assert.equal(migrated.stored().devices[0]?.capabilities.includes("tasks:read"), false);
  assert.equal(migrated.writes.length, 1);

  const explicitLegacy = source.stored();
  explicitLegacy.devices[0]!.capabilities.push("tasks:read", "agents:read");
  explicitLegacy.devices[0]!.acceptsProgressCapabilities = false;
  const sanitized = fixture(explicitLegacy);
  await sanitized.registry.initialize();
  assert.equal(sanitized.writes.length, 1);
  assert.equal(sanitized.stored().devices[0]?.capabilities.includes("tasks:read"), false);
  assert.equal(sanitized.stored().devices[0]?.capabilities.includes("agents:read"), false);
});

test("authentication revalidates Bot negotiation and capability implication", async () => {
  const stripped = fixture();
  const strippedCredential = await stripped.registry.issueDevice({
    name: "Bot iPhone",
    type: "iphone",
    clientVersion: "2",
    capabilities: ["server:read", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
  });
  const strippedDocument = (stripped.registry as unknown as { document: AidenRemoteStateDocument })
    .document;
  strippedDocument.devices[0]!.acceptsBotCapabilities = false;
  const strippedAuthentication = await stripped.registry.authenticate(
    strippedCredential.credential,
  );
  assert.equal(strippedAuthentication?.acceptsBotCapabilities, false);
  assert.equal(strippedAuthentication?.capabilities.has("server:read"), true);
  assert.equal(strippedAuthentication?.capabilities.has("bot:read"), false);
  assert.equal(strippedAuthentication?.capabilities.has("bot:write"), false);

  const rejected = fixture();
  const rejectedCredential = await rejected.registry.issueDevice({
    name: "Bot iPad",
    type: "ipad",
    clientVersion: "2",
    capabilities: ["server:read", "bot:read", "bot:write"],
    acceptsBotCapabilities: true,
  });
  const rejectedDocument = (rejected.registry as unknown as { document: AidenRemoteStateDocument })
    .document;
  rejectedDocument.devices[0]!.capabilities = ["server:read", "bot:write"];
  assert.equal(await rejected.registry.authenticate(rejectedCredential.credential), null);
});

test("committing an endpoint is durable, idempotent, and validates complete port pairs", async () => {
  const state = fixture();
  await state.registry.initialize();
  await state.registry.commitLanPort(50_200);
  assert.equal((state.stored() as AidenRemoteStateDocument).lanPort, 50_200);
  assert.equal((state.stored() as AidenRemoteStateDocument).lanPortCommitted, true);
  const writesAfterCommit = state.writes.length;
  await state.registry.commitLanPort(50_200);
  assert.equal(state.writes.length, writesAfterCommit);
  await assert.rejects(state.registry.commitLanPort(65_535), /listener port/u);
  await assert.rejects(state.registry.commitLanPort(50_201), /listener port/u);
});

test("legacy state gains a bounded computer label without changing stable identity", async () => {
  const legacy = createDefaultAidenRemoteState(() => Buffer.alloc(24, 4));
  const instanceId = legacy.instanceId;
  delete (legacy as Partial<AidenRemoteStateDocument>).displayName;
  const migrated = parseAidenRemoteStateDocument(legacy, "Sambit’s Mac Studio.local");
  assert.equal(migrated.instanceId, instanceId);
  assert.equal(migrated.displayName, "Sambit’s Mac Studio");
  assert.equal(defaultAidenRemoteDisplayName("   "), "Aiden Agent");

  const persisted = fixture(legacy);
  const initialized = await persisted.registry.initialize();
  assert.equal(initialized.instanceId, instanceId);
  assert.equal(initialized.displayName, "Aiden Agent");
  assert.equal((persisted.stored() as AidenRemoteStateDocument).displayName, "Aiden Agent");
  assert.equal(
    persisted.writes.length,
    1,
    "initialization durably writes the normalized legacy document",
  );
});

test("current state initialization is read-only when no migration is needed", async () => {
  const current = createDefaultAidenRemoteState(() => Buffer.alloc(24, 5), "Current Mac");
  const state = fixture(current);
  const initialized = await state.registry.initialize();
  assert.equal(initialized.displayName, "Current Mac");
  assert.equal(state.writes.length, 0);
});

test("production-shaped storage durably seeds missing files and migrates legacy labels", async () => {
  const root = await mkdtemp(join(tmpdir(), "aiden-remote-state-storage-"));
  const filename = "aiden-remote-state.json";
  const makeRegistry = () => {
    const store = new DataStore<AidenRemoteStateDocument>(
      filename,
      createDefaultAidenRemoteState(() => Buffer.alloc(24, 9), "Studio Mac"),
      () => root,
      { normalize: (value) => parseAidenRemoteStateDocument(value, "Studio Mac") },
    );
    return new AidenRemoteStateRegistry({
      load: () => store.load(),
      needsSaveAfterLoad: async () => {
        const contents = await store.loadedDiskContents();
        if (contents === null) return true;
        const raw = JSON.parse(contents.toString("utf8")) as Record<string, unknown>;
        return !("displayName" in raw) || !("lanPortCommitted" in raw);
      },
      save: (document) => store.save(document),
    });
  };

  try {
    const seeded = await makeRegistry().initialize();
    const seededDisk = JSON.parse(
      await readFile(join(root, filename), "utf8"),
    ) as AidenRemoteStateDocument;
    assert.equal(seededDisk.instanceId, seeded.instanceId);
    assert.equal(seededDisk.displayName, "Studio Mac");
    assert.equal(seededDisk.lanPortCommitted, false);

    const legacy = createDefaultAidenRemoteState(() => Buffer.alloc(24, 3), "Old Name");
    delete (legacy as Partial<AidenRemoteStateDocument>).displayName;
    delete (legacy as Partial<AidenRemoteStateDocument>).lanPortCommitted;
    await writeFile(join(root, filename), JSON.stringify(legacy), { mode: 0o600 });
    const migrated = await makeRegistry().initialize();
    const migratedDisk = JSON.parse(
      await readFile(join(root, filename), "utf8"),
    ) as AidenRemoteStateDocument;
    assert.equal(migrated.instanceId, legacy.instanceId);
    assert.equal(migratedDisk.displayName, "Studio Mac");
    assert.equal(migratedDisk.lanPortCommitted, false);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("renaming a Mac label is durable and never rotates instance or device identity", async () => {
  const state = fixture();
  const before = await state.registry.initialize();
  const issued = await state.registry.issueDevice({
    name: "Phone",
    type: "iphone",
    clientVersion: "1",
  });
  await state.registry.setDisplayName("  Studio   Mac  ");
  const after = await state.registry.snapshot();
  assert.equal(after.displayName, "Studio Mac");
  assert.equal(after.instanceId, before.instanceId);
  assert.equal(after.devices[0]?.id, issued.device.id);
  await assert.rejects(state.registry.setDisplayName("\n"), /display name/u);
  await assert.rejects(state.registry.setDisplayName("x".repeat(81)), /display name/u);
});

test("first authentication is durable, later last-seen writes are throttled, and revocation wins", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "Phone",
    type: "iphone",
    clientVersion: "1",
  });
  const writesAfterIssue = state.writes.length;
  state.setNow(1_000 + 60_000);
  await state.registry.authenticate(issued.credential);
  assert.equal(state.writes.length, writesAfterIssue + 1);
  await state.registry.authenticate(issued.credential);
  assert.equal(state.writes.length, writesAfterIssue + 1);
  state.setNow(1_000 + 7 * 60_000);
  await state.registry.authenticate(issued.credential);
  assert.equal(state.writes.length, writesAfterIssue + 2);
  await state.registry.revokeDevice(issued.device.id);
  state.setNow(1_000 + 12 * 60_000);
  assert.equal((await state.registry.authenticate(issued.credential))?.revoked, true);
});

test("concurrent first authenticated requests produce one durable connection transition", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "Phone",
    type: "iphone",
    clientVersion: "1",
  });
  const writesAfterIssue = state.writes.length;
  state.setNow(2_000);

  const authenticated = await Promise.all(
    Array.from({ length: 8 }, () => state.registry.authenticate(issued.credential)),
  );

  assert.equal(
    authenticated.every((device) => device?.id === issued.device.id),
    true,
  );
  assert.equal(state.writes.length, writesAfterIssue + 1);
  assert.equal((await state.registry.listDevices())[0]?.lastSeenAt, 2_000);
});

test("a failed first-contact save remains pending and retries durably", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "Phone",
    type: "iphone",
    clientVersion: "1",
  });
  state.setNow(2_000);
  state.failNextSave();

  await assert.rejects(state.registry.authenticate(issued.credential), /disk unavailable/u);
  assert.equal((await state.registry.listDevices())[0]?.lastSeenAt, 0);
  assert.equal((await state.registry.authenticate(issued.credential))?.revoked, false);
  assert.equal((await state.registry.listDevices())[0]?.lastSeenAt, 2_000);
});

test("revocation completed during credential verification wins before authentication returns", async () => {
  let stored = createDefaultAidenRemoteState(() => Buffer.alloc(24, 5));
  let blockDigest = false;
  let releaseDigest: (() => void) | undefined;
  const digestGate = new Promise<void>((resolve) => {
    releaseDigest = resolve;
  });
  const registry = new AidenRemoteStateRegistry(
    {
      load: async () => structuredClone(stored),
      save: async (document) => {
        stored = structuredClone(document);
      },
    },
    {
      now: () => 3_000,
      randomBytes: (size) => Buffer.alloc(size, 9),
      deriveCredentialDigest: async (credential, salt) => {
        if (blockDigest) await digestGate;
        return createHash("sha256").update(credential).update(salt).digest();
      },
    },
  );
  const issued = await registry.issueDevice({
    name: "Phone",
    type: "iphone",
    clientVersion: "1",
  });
  blockDigest = true;
  const authentication = registry.authenticate(issued.credential);
  await Promise.resolve();
  assert.equal(await registry.revokeDevice(issued.device.id), true);
  releaseDigest?.();

  assert.equal((await authentication)?.revoked, true);
  assert.equal((await registry.listDevices())[0]?.lastSeenAt, 0);
});

test("simulator control is negotiable only by paired desktops and never implies progress grants", async () => {
  const state = fixture();
  const mac = await state.registry.issueDevice({ name: "Studio", type: "mac", clientVersion: "1" });
  const phone = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1",
  });
  const writesAfterPairing = state.writes.length;

  assert.equal(
    await state.registry.upgradeDeviceCapabilities(phone.device.id, ["simulators:control"]),
    null,
  );
  assert.equal(
    await state.registry.upgradeDeviceCapabilities(phone.device.id, [
      "tasks:read",
      "simulators:control",
    ]),
    null,
  );
  assert.equal(state.writes.length, writesAfterPairing);

  const upgraded = await state.registry.upgradeDeviceCapabilities(mac.device.id, [
    "simulators:control",
  ]);
  assert.equal(upgraded?.capabilities.includes("simulators:control"), true);
  const stored = state.stored().devices.find((device) => device.id === mac.device.id);
  assert.equal(stored?.acceptsProgressCapabilities, false);
  const authenticated = await state.registry.authenticate(mac.credential);
  assert.equal(authenticated?.type, "mac");
  assert.equal(authenticated?.capabilities.has("simulators:control"), true);
  assert.equal(authenticated?.capabilities.has("tasks:read"), false);

  const writes = state.writes.length;
  assert.ok(await state.registry.upgradeDeviceCapabilities(mac.device.id, ["simulators:control"]));
  assert.equal(state.writes.length, writes);
});

test("a persisted phone record can never hold simulator control", async () => {
  const state = fixture();
  const phone = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1",
  });
  const stored = state.stored();
  stored.devices[0]!.capabilities = [
    ...(stored.devices[0]!.capabilities as string[]),
    "simulators:control",
  ] as never;
  const restored = fixture(stored);
  await restored.registry.initialize();
  const authenticated = await restored.registry.authenticate(phone.credential);
  assert.ok(authenticated);
  assert.equal(authenticated.capabilities.has("simulators:control"), false);
});

test("phones negotiate only the phone run subset; the host feed stays desktop-only", async () => {
  const state = fixture();
  const desktop = await state.registry.issueDevice({
    name: "Studio",
    type: "linux",
    clientVersion: "1",
  });
  const phone = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1",
  });
  const writesAfterPairing = state.writes.length;

  // Pairing never issues run authority to a phone.
  await assert.rejects(
    state.registry.issueDevice({
      name: "iPad",
      type: "ipad",
      clientVersion: "1",
      capabilities: ["server:read", "runs:observe"],
    }),
  );
  for (const accepts of [
    ["host:events"],
    ["host:events", "runs:observe"],
    ["simulators:control", "runs:control"],
  ] as const) {
    assert.equal(
      await state.registry.upgradeDeviceCapabilities(phone.device.id, [...accepts]),
      null,
    );
  }
  assert.equal(state.writes.length, writesAfterPairing);

  const phoneUpgrade = await state.registry.upgradeDeviceCapabilities(phone.device.id, [
    "runs:observe",
    "runs:control",
  ]);
  assert.equal(phoneUpgrade?.capabilities.includes("runs:observe"), true);
  assert.equal(phoneUpgrade?.capabilities.includes("runs:control"), true);

  const upgraded = await state.registry.upgradeDeviceCapabilities(desktop.device.id, [
    "host:events",
    "runs:observe",
  ]);
  assert.equal(upgraded?.capabilities.includes("host:events"), true);
  assert.equal(upgraded?.capabilities.includes("runs:control"), false);
  const authenticated = await state.registry.authenticate(desktop.credential);
  assert.equal(authenticated?.capabilities.has("runs:observe"), true);

  const stored = state.stored();
  const storedPhone = stored.devices.find((device) => device.id === phone.device.id)!;
  storedPhone.capabilities = [...(storedPhone.capabilities as string[]), "host:events"] as never;
  const restored = fixture(stored);
  await restored.registry.initialize();
  const restoredPhone = await restored.registry.authenticate(phone.credential);
  assert.ok(restoredPhone);
  assert.equal(restoredPhone.capabilities.has("host:events"), false);
  assert.equal(restoredPhone.capabilities.has("runs:observe"), true);
  assert.equal(restoredPhone.capabilities.has("runs:control"), true);
  const restoredDesktop = await restored.registry.authenticate(desktop.credential);
  assert.equal(restoredDesktop?.capabilities.has("host:events"), true);
});

test("Android device identity survives restart without gaining desktop authority", async () => {
  const state = fixture();
  await state.registry.initialize();
  const issued = await state.registry.issueDevice({
    name: "Pixel",
    type: "android",
    clientVersion: "1",
  });
  const restored = fixture(state.stored());
  await restored.registry.initialize();
  const authenticated = await restored.registry.authenticate(issued.credential);
  assert.equal(authenticated?.type, "android");
  assert.equal(authenticated?.capabilities.has("chat:write"), true);
  assert.equal(authenticated?.capabilities.has("host:events"), false);
  assert.equal(authenticated?.capabilities.has("simulators:control"), false);
  assert.equal((await restored.registry.listDevices())[0]?.type, "android");
});

test("the phone simulator viewer grant is negotiated only by phones and never issued at pairing", async () => {
  const state = fixture();
  const mac = await state.registry.issueDevice({ name: "Studio", type: "mac", clientVersion: "1" });
  const phone = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1",
  });
  const tablet = await state.registry.issueDevice({
    name: "iPad",
    type: "ipad",
    clientVersion: "1",
  });
  const android = await state.registry.issueDevice({
    name: "Pixel",
    type: "android",
    clientVersion: "1",
  });
  const writesAfterPairing = state.writes.length;

  await assert.rejects(
    state.registry.issueDevice({
      name: "Phone",
      type: "iphone",
      clientVersion: "1",
      capabilities: ["server:read", "simulators:mobile"],
    }),
  );
  assert.equal(
    await state.registry.upgradeDeviceCapabilities(mac.device.id, ["simulators:mobile"]),
    null,
  );
  assert.equal(
    await state.registry.upgradeDeviceCapabilities(phone.device.id, [
      "simulators:mobile",
      "simulators:control",
    ]),
    null,
  );
  assert.equal(state.writes.length, writesAfterPairing);

  for (const device of [phone, tablet, android]) {
    const upgraded = await state.registry.upgradeDeviceCapabilities(device.device.id, [
      "simulators:mobile",
    ]);
    assert.equal(upgraded?.capabilities.includes("simulators:mobile"), true);
    const authenticated = await state.registry.authenticate(device.credential);
    assert.equal(authenticated?.capabilities.has("simulators:mobile"), true);
    assert.equal(authenticated?.capabilities.has("simulators:control"), false);
    // The viewer grant alone does not opt the phone into the progress vocabulary.
    assert.equal(
      state.stored().devices.find((stored) => stored.id === device.device.id)
        ?.acceptsProgressCapabilities,
      false,
    );
  }

  // A persisted desktop record holding the phone grant loses it on load.
  const stored = state.stored();
  const macRecord = stored.devices.find((device) => device.id === mac.device.id)!;
  macRecord.capabilities = [...(macRecord.capabilities as string[]), "simulators:mobile"] as never;
  const restored = fixture(stored);
  await restored.registry.initialize();
  assert.equal(
    (await restored.registry.authenticate(mac.credential))?.capabilities.has("simulators:mobile"),
    false,
  );
  assert.equal(
    (await restored.registry.authenticate(phone.credential))?.capabilities.has("simulators:mobile"),
    true,
  );
});

test("bot:activity is an opt-in any paired device may negotiate and keep", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1.0",
  });
  const upgraded = await state.registry.upgradeDeviceCapabilities(issued.device.id, [
    "bot:cards",
    "bot:activity",
  ]);
  assert.deepEqual(upgraded?.capabilities.slice(-2), ["bot:cards", "bot:activity"]);
  const authenticated = await state.registry.authenticate(issued.credential);
  assert.equal(authenticated?.capabilities.has("bot:activity"), true);
  assert.equal(
    authenticated?.acceptsProgressCapabilities,
    false,
    "an opt-in is not a progress grant",
  );
});

test("bot:handoffs, schedule:cards, chat:jobs, chat:new-worktree, chat:continue-in-new-chat, stream:snapshot-reasons, bot:needs-you, chat:agent-slider, live:voice, agents:worktrees, agents:background-v1, agents:control-v1, agents:questions-v1, agents:acceptance-v1, agents:custom-v1, agents:usage-v1, agents:watchdog-v1, agents:workflows-v1 and agents:workflow-resume-v1 are opt-ins pairing never issues and any paired device may negotiate and keep", async () => {
  for (const optIn of [
    "bot:handoffs",
    "schedule:cards",
    "chat:jobs",
    "chat:new-worktree",
    "chat:continue-in-new-chat",
    "stream:snapshot-reasons",
    "bot:needs-you",
    "chat:agent-slider",
    "live:voice",
    "agents:worktrees",
    "agents:background-v1",
    "agents:control-v1",
    "agents:questions-v1",
    "agents:acceptance-v1",
    "agents:custom-v1",
    "agents:usage-v1",
    "agents:watchdog-v1",
    "agents:workflows-v1",
    "agents:workflow-resume-v1",
  ] as const) {
    const state = fixture();
    const devices = [];
    for (const type of ["iphone", "android", "mac"] as const) {
      const issued = await state.registry.issueDevice({ name: type, type, clientVersion: "1.0" });
      assert.equal(
        issued.device.capabilities.includes(optIn),
        false,
        `${optIn} ${type}: pairing never issues it`,
      );
      const upgraded = await state.registry.upgradeDeviceCapabilities(issued.device.id, [optIn]);
      assert.equal(upgraded?.capabilities.includes(optIn), true, `${optIn} ${type}`);
      devices.push(issued);
    }
    const restored = fixture(state.stored());
    await restored.registry.initialize();
    for (const issued of devices) {
      const authenticated = await restored.registry.authenticate(issued.credential);
      assert.equal(
        authenticated?.capabilities.has(optIn),
        true,
        `${optIn}: the grant is persisted`,
      );
      assert.equal(
        authenticated?.acceptsProgressCapabilities,
        false,
        "an opt-in is not a progress grant",
      );
    }
  }
});

test("bot:activity survives a restart, dies with revocation, and an older stored state simply lacks it", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1.0",
  });
  await state.registry.upgradeDeviceCapabilities(issued.device.id, ["bot:activity"]);

  // The grant is persisted: a restored registry still honours it.
  const restored = fixture(state.stored());
  await restored.registry.initialize();
  assert.equal(
    (await restored.registry.authenticate(issued.credential))?.capabilities.has("bot:activity"),
    true,
  );

  // Revoking ends the credential; pairing again starts without the opt-in until it is negotiated anew.
  assert.equal(await state.registry.revokeDevice(issued.device.id), true);
  assert.equal((await state.registry.authenticate(issued.credential))?.revoked, true);
  const repaired = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1.0",
  });
  assert.equal(
    (await state.registry.authenticate(repaired.credential))?.capabilities.has("bot:activity"),
    false,
  );
  await state.registry.upgradeDeviceCapabilities(repaired.device.id, ["bot:activity"]);
  assert.equal(
    (await state.registry.authenticate(repaired.credential))?.capabilities.has("bot:activity"),
    true,
  );

  // A state written before revision 30 has no such grant, loads cleanly, and can still negotiate it.
  const older = fixture();
  const legacy = await older.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1.0",
  });
  const reloaded = fixture(older.stored());
  await reloaded.registry.initialize();
  assert.equal(
    (await reloaded.registry.authenticate(legacy.credential))?.capabilities.has("bot:activity"),
    false,
  );
  await reloaded.registry.upgradeDeviceCapabilities(legacy.device.id, ["bot:activity"]);
  assert.equal(
    (await reloaded.registry.authenticate(legacy.credential))?.capabilities.has("bot:activity"),
    true,
  );
});

test("outside apps get only chat capabilities, never approvals, even from a tampered state file", async () => {
  const state = fixture();
  await state.registry.initialize();
  const read = await state.registry.issueAgentApp({ name: "Codex", access: "read" });
  const supervised = await state.registry.issueAgentApp({
    name: "Claude Code",
    access: "supervised",
  });
  assert.deepEqual([...(await state.registry.authenticate(read.credential))!.capabilities].sort(), [
    "chat:read",
    "server:read",
  ]);
  assert.deepEqual(
    [...(await state.registry.authenticate(supervised.credential))!.capabilities].sort(),
    ["chat:read", "chat:write", "server:read"],
  );

  // Someone edits the state file to widen each app's grant.
  const tampered = state.stored();
  for (const device of tampered.devices) {
    device.capabilities = [
      ...device.capabilities,
      "approval:respond",
      "files:read",
      "files:write",
      "bots:write",
    ] as typeof device.capabilities;
    device.acceptsBotCapabilities = true;
  }
  const restored = fixture(tampered);
  await restored.registry.initialize();
  const allowed = new Set(["server:read", "chat:read", "chat:write"]);
  for (const credential of [read.credential, supervised.credential]) {
    const app = await restored.registry.authenticate(credential);
    assert.equal(app?.type, "agent");
    assert.equal(app.capabilities.has("approval:respond"), false);
    assert.ok([...app.capabilities].every((capability) => allowed.has(capability)));
  }
  assert.equal(
    (await restored.registry.authenticate(read.credential))!.capabilities.has("chat:write"),
    false,
  );
  // Capability negotiation can never add anything to an app either.
  assert.equal(
    await restored.registry.upgradeDeviceCapabilities(supervised.app.id, ["approval:respond"]),
    null,
  );
  assert.equal(
    await restored.registry.upgradeDeviceCapabilities(supervised.app.id, ["chat:progress"]),
    null,
  );
});

test("outside apps are connected only through their own call, listed apart from paired devices, with their own quota", async () => {
  const state = fixture();
  await state.registry.initialize();
  await assert.rejects(
    state.registry.issueDevice({ name: "Sneaky", type: "agent" as never, clientVersion: "1" }),
    /Invalid pairing device metadata/u,
  );
  await assert.rejects(
    state.registry.issueAgentApp({ name: "Wide", access: "full" as never }),
    /Invalid outside app metadata/u,
  );
  const phone = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1",
  });
  const issued: Array<Awaited<ReturnType<typeof state.registry.issueAgentApp>>> = [];
  for (let index = 0; index < 16; index += 1) {
    issued.push(await state.registry.issueAgentApp({ name: `App ${index}`, access: "read" }));
  }
  await assert.rejects(
    state.registry.issueAgentApp({ name: "One too many", access: "read" }),
    /outside app capacity/u,
  );
  // A full set of apps never blocks pairing a phone.
  await state.registry.issueDevice({ name: "iPad", type: "ipad", clientVersion: "1" });
  assert.deepEqual(
    (await state.registry.listDevices()).map((device) => device.type),
    ["iphone", "ipad"],
  );
  const apps = await state.registry.listAgentApps();
  assert.equal(apps.length, 16);
  assert.deepEqual(apps[0], {
    id: issued[0]!.app.id,
    name: "App 0",
    access: "read",
    capabilities: ["server:read", "chat:read"],
    createdAt: 1_000,
    lastSeenAt: 0,
  });
  assert.equal(
    apps.some((app) => app.id === phone.device.id),
    false,
  );

  // Revoking one frees its slot; the revoked app stays listed as revoked.
  await state.registry.revokeDevice(issued[3]!.app.id);
  await state.registry.issueAgentApp({ name: "Replacement", access: "supervised" });
  const after = await state.registry.listAgentApps();
  assert.equal(after.find((app) => app.id === issued[3]!.app.id)?.revokedAt, 1_000);
  assert.equal((await state.registry.authenticate(issued[3]!.credential))?.revoked, true);
});

test("the MCP server is off by default and keeps its switch and port across restarts", async () => {
  const state = fixture();
  await state.registry.initialize();
  assert.deepEqual(await state.registry.mcpServerSettings(), { enabled: false });
  await state.registry.setMcpServerEnabled(true);
  await state.registry.commitMcpServerPort(49_401);
  await assert.rejects(state.registry.commitMcpServerPort(80), /Invalid MCP server port/u);
  const restored = fixture(state.stored());
  await restored.registry.initialize();
  assert.deepEqual(await restored.registry.mcpServerSettings(), { enabled: true, port: 49_401 });
  await restored.registry.setMcpServerEnabled(false);
  const again = fixture(restored.stored());
  await again.registry.initialize();
  assert.deepEqual(await again.registry.mcpServerSettings(), { enabled: false, port: 49_401 });
});

test("startup restore reads the state document Remote Access actually writes", async () => {
  const userData = await mkdtemp(join(tmpdir(), "aiden-remote-restore-"));
  try {
    assert.equal(
      await shouldRestoreAidenRemoteAtStartup(userData),
      false,
      "no state file: nothing to restore",
    );
    // The service persists its state as aiden-remote-v1.json under userData.
    const statePath = join(userData, "aiden-remote-v1.json");
    const pristine = createDefaultAidenRemoteState();
    await writeFile(statePath, JSON.stringify(pristine));
    assert.equal(
      await shouldRestoreAidenRemoteAtStartup(userData),
      false,
      "pristine off state skips the service",
    );
    await writeFile(statePath, JSON.stringify({ ...pristine, enabled: true }));
    assert.equal(
      await shouldRestoreAidenRemoteAtStartup(userData),
      true,
      "enabled Remote Access restores at startup",
    );
    await writeFile(
      statePath,
      JSON.stringify({ ...pristine, mcpServer: { enabled: true, port: 47_100 } }),
    );
    assert.equal(
      await shouldRestoreAidenRemoteAtStartup(userData),
      true,
      "an enabled MCP server restores at startup",
    );
    await writeFile(statePath, "{not json");
    assert.equal(
      await shouldRestoreAidenRemoteAtStartup(userData),
      true,
      "a corrupt file restores so the service can log the repair",
    );
    // A pristine document padded past the store's bound is refused, not read whole.
    await writeFile(statePath, JSON.stringify(pristine) + " ".repeat(512 * 1_024));
    assert.equal(
      await shouldRestoreAidenRemoteAtStartup(userData),
      true,
      "an oversized file goes to the service's repair path",
    );
    // A link to a pristine document elsewhere is not followed.
    const elsewhere = join(userData, "elsewhere.json");
    await writeFile(elsewhere, JSON.stringify(pristine));
    await rm(statePath);
    await symlink(elsewhere, statePath);
    assert.equal(
      await shouldRestoreAidenRemoteAtStartup(userData),
      true,
      "a linked file goes to the service's repair path",
    );
    // A FIFO never blocks launch: no writer ever opens it.
    await rm(statePath);
    execFileSync("mkfifo", [statePath]);
    assert.equal(
      await shouldRestoreAidenRemoteAtStartup(userData),
      true,
      "a FIFO goes to the service's repair path without blocking",
    );
  } finally {
    await rm(userData, { recursive: true, force: true });
  }
});

test("readPersistedApprovedRoots reads approved roots directly and fails closed to null on corrupt or unsafe files", async () => {
  const userData = await mkdtemp(join(tmpdir(), "aiden-remote-roots-"));
  try {
    const statePath = join(userData, "aiden-remote-v1.json");
    assert.deepEqual(
      await readPersistedApprovedRoots(userData),
      [],
      "absent state returns an empty list",
    );

    const pristine = createDefaultAidenRemoteState(() => Buffer.alloc(24, 9));
    const root = {
      id: "root_1",
      label: "Projects",
      folderPath: "/Users/example/Projects",
      device: "42",
      inode: "1337",
      policyRevision: "rev_1",
      createdAt: 1000,
    };
    await writeFile(statePath, JSON.stringify({ ...pristine, approvedRoots: [root] }));
    assert.deepEqual(await readPersistedApprovedRoots(userData), [root]);

    await writeFile(
      statePath,
      JSON.stringify({ ...pristine, approvedRoots: [{ ...root, badKey: true }] }),
    );
    assert.equal(
      await readPersistedApprovedRoots(userData),
      null,
      "malformed approvedRoot entry returns null so Remote owns recovery",
    );

    await writeFile(statePath, "{corrupt");
    assert.equal(await readPersistedApprovedRoots(userData), null);

    const elsewhere = join(userData, "elsewhere.json");
    await writeFile(elsewhere, JSON.stringify({ ...pristine, approvedRoots: [root] }));
    await rm(statePath);
    await symlink(elsewhere, statePath);
    assert.equal(
      await readPersistedApprovedRoots(userData),
      null,
      "symlinked state file is refused",
    );
  } finally {
    await rm(userData, { recursive: true, force: true });
  }
});

test("device push registration persists across reload, skips desktops, and clears on revoke", async () => {
  const state = fixture();
  const phone = await state.registry.issueDevice({
    name: "iPhone",
    type: "iphone",
    clientVersion: "1.0",
  });
  const mac = await state.registry.issueDevice({
    name: "Mac",
    type: "mac",
    clientVersion: "1.0",
  });
  const push = {
    platform: "ios" as const,
    apnsEnvironment: "production" as const,
    token: "c".repeat(64),
    previewKey: Buffer.alloc(32, 3).toString("base64"),
    preferences: {
      needsAnswer: true,
      responseReady: true,
      runFailed: true,
      botNeedsMe: true,
      scheduledTasks: true,
      showMessageText: true,
    },
  };

  await assert.rejects(() => state.registry.setDevicePush(mac.device.id, push));
  const saved = await state.registry.setDevicePush(phone.device.id, push);
  assert.equal(saved.token, push.token);

  const restored = fixture(state.stored());
  await restored.registry.initialize();
  const listed = await restored.registry.listPushDevices();
  assert.equal(listed.length, 1);
  assert.equal(listed[0]?.deviceId, phone.device.id);
  assert.equal(listed[0]?.push.token, push.token);

  // Conditional clear ignores stale tokens and clears only when expectedToken matches.
  const rotatedToken = "d".repeat(64);
  await restored.registry.setDevicePush(phone.device.id, { ...push, token: rotatedToken });
  assert.equal(await restored.registry.clearDevicePush(phone.device.id, push.token), false);
  assert.equal((await restored.registry.listPushDevices())[0]?.push.token, rotatedToken);
  assert.equal(await restored.registry.clearDevicePush(phone.device.id, rotatedToken), true);
  assert.deepEqual(await restored.registry.listPushDevices(), []);

  await restored.registry.setDevicePush(phone.device.id, push);
  assert.equal(await restored.registry.revokeDevice(phone.device.id), true);
  assert.deepEqual(await restored.registry.listPushDevices(), []);
});

test("warm authentication caches verified HMAC tags without re-deriving and isolates returned capabilities", async () => {
  let stored = createDefaultAidenRemoteState(() => Buffer.alloc(24, 3));
  let now = 10_000;
  let randomCounter = 1;
  let deriveCalls = 0;
  const registry = new AidenRemoteStateRegistry(
    {
      load: async () => structuredClone(stored),
      save: async (document) => {
        stored = structuredClone(document);
      },
    },
    {
      now: () => now,
      randomBytes: (size) => Buffer.alloc(size, ++randomCounter),
      deriveCredentialDigest: async (credential, salt) => {
        deriveCalls += 1;
        return createHash("sha256").update(credential).update(salt).digest();
      },
    },
  );

  const issued = await registry.issueDevice({
    name: "Phone",
    type: "iphone",
    clientVersion: "1",
    capabilities: ["server:read", "chat:read"],
  });
  const derivesAfterIssue = deriveCalls;

  // Cold authentication verifies once and persists lastSeenAt.
  now = 20_000;
  const first = await registry.authenticate(issued.credential);
  assert.equal(first?.id, issued.device.id);
  assert.equal(first?.revoked, false);
  assert.equal(deriveCalls, derivesAfterIssue + 1);

  // Warm authentications within LAST_SEEN_WRITE_INTERVAL_MS reuse the cached tag without re-deriving.
  now = 30_000;
  const warm1 = await registry.authenticate(issued.credential);
  const warm2 = await registry.authenticate(issued.credential);
  assert.equal(warm1?.id, issued.device.id);
  assert.equal(warm2?.id, issued.device.id);
  assert.equal(deriveCalls, derivesAfterIssue + 1);

  // Mutating returned capabilities Set does not mutate internal state.
  (warm1!.capabilities as Set<string>).clear();
  const warm3 = await registry.authenticate(issued.credential);
  assert.equal(warm3?.capabilities.has("chat:read"), true);
  assert.equal(deriveCalls, derivesAfterIssue + 1);

  // Once LAST_SEEN_WRITE_INTERVAL_MS elapses, warm auth persists lastSeenAt without re-running scrypt.
  now = 20_000 + 6 * 60_000;
  const afterInterval = await registry.authenticate(issued.credential);
  assert.equal(afterInterval?.id, issued.device.id);
  assert.equal(deriveCalls, derivesAfterIssue + 1);
  assert.equal((await registry.getDevice(issued.device.id))?.lastSeenAt, now);

  // Revocation surfaces revoked: true on later authentication.
  assert.equal(await registry.revokeDevice(issued.device.id), true);
  const afterRevoke = await registry.authenticate(issued.credential);
  assert.equal(afterRevoke?.revoked, true);
  assert.equal(deriveCalls, derivesAfterIssue + 2);
});

test("failed revocation evicts the cached credential tag synchronously", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "Phone",
    type: "iphone",
    clientVersion: "1",
  });
  state.setNow(2_000);
  assert.equal((await state.registry.authenticate(issued.credential))?.id, issued.device.id);
  const derivesAfterCold = state.deriveCalls();

  // Within LAST_SEEN_WRITE_INTERVAL_MS the warm path uses the cached HMAC tag.
  state.setNow(3_000);
  assert.equal((await state.registry.authenticate(issued.credential))?.id, issued.device.id);
  assert.equal(state.deriveCalls(), derivesAfterCold);

  // A failed revocation leaves the device unrevoked, but still evicts its tag
  // before attempting persistence, so the next authentication must re-derive.
  state.failNextSave();
  await assert.rejects(state.registry.revokeDevice(issued.device.id), /disk unavailable/u);
  state.setNow(4_000);
  const afterFailedRevoke = await state.registry.authenticate(issued.credential);
  assert.equal(afterFailedRevoke?.revoked, false);
  assert.equal(state.deriveCalls(), derivesAfterCold + 1);
});

test("credential gate resolves devices from the live document rather than a separate index", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "Phone",
    type: "iphone",
    clientVersion: "1",
  });
  // Warm the cache so a stale secondary index could accept the credential
  // without ever consulting the document again.
  assert.equal((await state.registry.authenticate(issued.credential))?.id, issued.device.id);
  const internals = state.registry as unknown as { document: AidenRemoteStateDocument };
  const originalDocument = internals.document;
  try {
    const withoutDevice = structuredClone(originalDocument);
    withoutDevice.devices = withoutDevice.devices.filter(
      (device) => device.id !== issued.device.id,
    );
    internals.document = withoutDevice;
    assert.equal(await state.registry.authenticate(issued.credential), null);
    assert.equal(await state.registry.getDevice(issued.device.id), null);
    assert.equal(await state.registry.getAuthenticatedDevice(issued.device.id), null);

    const revokedDocument = structuredClone(originalDocument);
    revokedDocument.devices[0]!.revokedAt = 5_000;
    internals.document = revokedDocument;
    assert.equal((await state.registry.authenticate(issued.credential))?.revoked, true);
    assert.equal((await state.registry.getAuthenticatedDevice(issued.device.id))?.revoked, true);
  } finally {
    internals.document = originalDocument;
  }
  assert.equal((await state.registry.authenticate(issued.credential))?.revoked, false);
});

test("concurrent cold authentications with the same credential coalesce into one derivation", async () => {
  let stored = createDefaultAidenRemoteState(() => Buffer.alloc(24, 4));
  let randomCounter = 1;
  let deriveCalls = 0;
  let blockDerive = false;
  let releaseDerive: (() => void) | undefined;
  const gate = new Promise<void>((resolve) => {
    releaseDerive = resolve;
  });
  const registry = new AidenRemoteStateRegistry(
    {
      load: async () => structuredClone(stored),
      save: async (document) => {
        stored = structuredClone(document);
      },
    },
    {
      now: () => 5_000,
      randomBytes: (size) => Buffer.alloc(size, ++randomCounter),
      deriveCredentialDigest: async (credential, salt) => {
        deriveCalls += 1;
        if (blockDerive) await gate;
        return createHash("sha256").update(credential).update(salt).digest();
      },
    },
  );

  const issued = await registry.issueDevice({
    name: "Phone",
    type: "iphone",
    clientVersion: "1",
  });
  const derivesAfterIssue = deriveCalls;

  blockDerive = true;
  const pending = Promise.all(
    Array.from({ length: 6 }, () => registry.authenticate(issued.credential)),
  );
  await Promise.resolve();
  releaseDerive?.();
  const results = await pending;

  assert.equal(
    results.every((device) => device?.id === issued.device.id && device.revoked === false),
    true,
  );
  assert.equal(deriveCalls, derivesAfterIssue + 1);
});

test("narrow device and hostIdentity projections isolate internal state", async () => {
  const state = fixture();
  const issued = await state.registry.issueDevice({
    name: "Studio",
    type: "mac",
    clientVersion: "1",
    capabilities: ["server:read", "chat:read", "chat:write"],
  });

  const device = await state.registry.getDevice(issued.device.id);
  const authDevice = await state.registry.getAuthenticatedDevice(issued.device.id);
  const identity = await state.registry.hostIdentity();

  assert.equal(device?.id, issued.device.id);
  assert.equal(device?.type, "mac");
  assert.deepEqual(device?.capabilities, ["server:read", "chat:read", "chat:write"]);
  assert.equal(authDevice?.id, issued.device.id);
  assert.equal(authDevice?.revoked, false);
  assert.equal(authDevice?.capabilities.has("chat:write"), true);
  assert.equal(typeof identity.instanceId, "string");
  assert.equal(identity.instanceId.length > 0, true);
  assert.equal(typeof identity.displayName, "string");

  // Mutating returned projections never alters internal registry state.
  device!.name = "Tampered";
  device!.capabilities.push("bot:write");
  (authDevice!.capabilities as Set<string>).clear();
  identity.displayName = "Tampered Host";

  const deviceAgain = await state.registry.getDevice(issued.device.id);
  const authAgain = await state.registry.getAuthenticatedDevice(issued.device.id);
  const identityAgain = await state.registry.hostIdentity();
  assert.equal(deviceAgain?.name, "Studio");
  assert.deepEqual(deviceAgain?.capabilities, ["server:read", "chat:read", "chat:write"]);
  assert.equal(authAgain?.capabilities.has("chat:write"), true);
  assert.notEqual(identityAgain.displayName, "Tampered Host");
  assert.equal(await state.registry.getDevice("missing-device"), null);
  assert.equal(await state.registry.getAuthenticatedDevice("missing-device"), null);
});

test("a handled deriveCredentialDigest failure clears in-flight state without unhandledRejection", async () => {
  let stored = createDefaultAidenRemoteState(() => Buffer.alloc(24, 5));
  let randomCounter = 1;
  let failDerive = false;
  const registry = new AidenRemoteStateRegistry(
    {
      load: async () => structuredClone(stored),
      save: async (document) => {
        stored = structuredClone(document);
      },
    },
    {
      now: () => 1_700_000_000_000,
      randomBytes: (size) => Buffer.alloc(size, ++randomCounter),
      deriveCredentialDigest: (credential, salt) => {
        if (failDerive) return Promise.reject(new Error("scrypt failed"));
        return Promise.resolve(createHash("sha256").update(salt).update(credential).digest());
      },
    },
  );
  await registry.initialize();
  const issued = await registry.issueDevice({
    name: "Phone",
    type: "iphone",
    clientVersion: "1",
  });

  const unhandled: unknown[] = [];
  const onUnhandled = (reason: unknown) => {
    unhandled.push(reason);
  };
  process.on("unhandledRejection", onUnhandled);
  try {
    failDerive = true;
    await assert.rejects(() => registry.authenticate(issued.credential), /scrypt failed/);
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(unhandled, []);

    failDerive = false;
    const authenticated = await registry.authenticate(issued.credential);
    assert.equal(authenticated?.id, issued.device.id);
  } finally {
    process.off("unhandledRejection", onUnhandled);
  }
});

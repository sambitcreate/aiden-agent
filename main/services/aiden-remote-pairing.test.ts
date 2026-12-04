import assert from "node:assert/strict";
import { createDecipheriv, hkdfSync } from "node:crypto";
import test from "node:test";
import { analyticsSettled, captureAnalyticsEvents } from "./analytics/test-support.js";
import {
  AidenRemotePairingService,
  normalizeAidenManualPairingCode,
  parseAidenRemotePairingExchangeInput,
} from "./aiden-remote-pairing.js";
import { AidenRemoteServiceError } from "./aiden-remote-errors.js";
import {
  AIDEN_REMOTE_BOT_CAPABILITIES,
  AIDEN_REMOTE_CAPABILITIES,
  AIDEN_REMOTE_HOST_CAPABILITIES,
  AIDEN_REMOTE_LEGACY_CAPABILITIES,
  AIDEN_REMOTE_PROGRESS_CAPABILITIES,
  AIDEN_REMOTE_SIMULATOR_CAPABILITIES,
  AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES,
  AIDEN_REMOTE_OPT_IN_CAPABILITIES,
} from "./aiden-remote-protocol.js";

const endpoint = "https://aiden.example.test/api/aiden/v1";
const fingerprint = `sha256/${Buffer.alloc(32, 4).toString("base64")}`;

function fixture(
  options: {
    devices?: Array<{ type: string; revokedAt?: number }>;
    issueFails?: boolean;
    beforeDeviceList?: () => Promise<void>;
    botCapabilitiesSupported?: boolean;
    hostCapabilitiesSupported?: boolean;
    progressCapabilitySupported?: (capability: string) => boolean;
  } = {},
) {
  let now = 1_000;
  let issued = 0;
  let issuedAcceptsBotCapabilities: boolean | undefined;
  let issuedAcceptsProgressCapabilities: boolean | undefined;
  let randomCounter = 0;
  let statusChanges = 0;
  const service = new AidenRemotePairingService(
    "instance-1",
    {
      issueDevice: async (input) => {
        issued += 1;
        issuedAcceptsBotCapabilities = input.acceptsBotCapabilities;
        issuedAcceptsProgressCapabilities = input.acceptsProgressCapabilities;
        if (options.issueFails) throw new Error("disk failed");
        return {
          credential: Buffer.alloc(32, 8).toString("base64url"),
          device: {
            id: "device-1",
            name: input.name,
            type: input.type,
            clientVersion: input.clientVersion,
            capabilities: [...(input.capabilities ?? [])],
            createdAt: now,
            lastSeenAt: now,
          },
        };
      },
      revokeDevice: async () => true,
      listDevices: async () => {
        await options.beforeDeviceList?.();
        return (options.devices ?? []) as never;
      },
    },
    {
      now: () => now,
      randomBytes: (size) => Buffer.alloc(size, ++randomCounter),
    },
    () => {
      statusChanges += 1;
    },
    () => "Studio Mac",
    () => options.botCapabilitiesSupported ?? true,
    () => options.hostCapabilitiesSupported ?? false,
    ...(options.progressCapabilitySupported ? [options.progressCapabilitySupported] : []),
  );
  return {
    service,
    issued: () => issued,
    issuedAcceptsBotCapabilities: () => issuedAcceptsBotCapabilities,
    issuedAcceptsProgressCapabilities: () => issuedAcceptsProgressCapabilities,
    statusChanges: () => statusChanges,
    advance: (milliseconds: number) => {
      now += milliseconds;
    },
  };
}

function exchange(
  secret: string,
  acceptsDisplayName = true,
  acceptsBotCapabilities = false,
  acceptsProgressCapabilities = false,
) {
  return {
    secret,
    deviceName: "Sambit’s iPhone",
    deviceType: "iphone" as const,
    clientVersion: "1.0",
    ...(acceptsDisplayName ? { acceptsDisplayName: true } : {}),
    ...(acceptsBotCapabilities ? { acceptsBotCapabilities: true } : {}),
    ...(acceptsProgressCapabilities ? { acceptsProgressCapabilities: true } : {}),
  };
}

test("Mac and Linux pairing keep the existing grants without implicit host-wide authority", async () => {
  for (const deviceType of ["mac", "linux"] as const) {
    const pairing = fixture();
    const opened = pairing.service.begin(endpoint, fingerprint);
    const result = await pairing.service.exchange(
      { ...exchange(opened.bootstrap.secret), deviceType },
      "desktop",
    );
    assert.deepEqual(result.capabilities, AIDEN_REMOTE_LEGACY_CAPABILITIES);
  }
});

test("host-wide run authority is issued only to desktops that opt into progress on a capable host", async () => {
  const grantsFor = async (
    deviceType: "iphone" | "mac" | "linux",
    acceptsProgressCapabilities: boolean,
    hostCapabilitiesSupported: boolean,
  ) => {
    const pairing = fixture({ hostCapabilitiesSupported });
    const opened = pairing.service.begin(endpoint, fingerprint);
    const result = await pairing.service.exchange(
      { ...exchange(opened.bootstrap.secret, true, true, acceptsProgressCapabilities), deviceType },
      "host-grants",
    );
    return AIDEN_REMOTE_HOST_CAPABILITIES.filter((capability) =>
      (result.capabilities as readonly string[]).includes(capability),
    );
  };
  assert.deepEqual(await grantsFor("mac", true, true), [...AIDEN_REMOTE_HOST_CAPABILITIES]);
  assert.deepEqual(await grantsFor("linux", true, true), [...AIDEN_REMOTE_HOST_CAPABILITIES]);
  assert.deepEqual(await grantsFor("iphone", true, true), []);
  assert.deepEqual(await grantsFor("mac", false, true), []);
  assert.deepEqual(await grantsFor("mac", true, false), []);
});

test("pairing opens for exactly five minutes and consumes its 256-bit secret once", async () => {
  const pairing = fixture();
  const opened = pairing.service.begin(endpoint, fingerprint);
  const { bootstrap } = opened;
  assert.match(opened.sessionId, /^pairing_[A-Za-z0-9_-]{32}$/u);
  assert.equal(bootstrap.expiresAt, new Date(301_000).toISOString());
  assert.equal(bootstrap.secret.length, 43);
  assert.match(opened.manualCode, /^[0-9A-HJKMNP-TV-Z]{4}(?:-[0-9A-HJKMNP-TV-Z]{4}){4}$/u);
  const result = await pairing.service.exchange(exchange(bootstrap.secret), "lan:phone");
  assert.equal(result.deviceId, "device-1");
  assert.equal(result.endpoint, endpoint);
  assert.equal(result.displayName, "Studio Mac");
  assert.equal(result.capabilities.includes("workspace:manage"), true);
  assert.deepEqual(result.capabilities, AIDEN_REMOTE_LEGACY_CAPABILITIES);
  assert.deepEqual(pairing.service.status(), {
    sessionId: opened.sessionId,
    state: "finishing",
    deviceId: "device-1",
  });
  assert.equal(pairing.statusChanges(), 3);
  await assert.rejects(
    pairing.service.exchange(exchange(bootstrap.secret), "lan:phone"),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "pairing_already_used",
  );
  assert.equal(pairing.issued(), 1);
});

test("manual setup code decrypts the canonical payload without crossing the wire", () => {
  const pairing = fixture();
  const opened = pairing.service.begin(endpoint, fingerprint);
  const payload = JSON.stringify({
    kind: "aiden-pairing-v1",
    bootstrap: opened.bootstrap,
    trust: { mode: "system" },
  });
  pairing.service.sealManualPayload(opened.sessionId, payload);
  const sealed = pairing.service.manualBootstrap();
  const code = normalizeAidenManualPairingCode(opened.manualCode);
  const salt = Buffer.from(sealed.salt, "base64url");
  const nonce = Buffer.from(sealed.nonce, "base64url");
  const key = Buffer.from(
    hkdfSync(
      "sha256",
      Buffer.from(code, "ascii"),
      salt,
      Buffer.from(`aiden-manual-pairing-v1\n${sealed.sessionId}`, "utf8"),
      32,
    ),
  );
  const decipher = createDecipheriv("aes-256-gcm", key, nonce, { authTagLength: 16 });
  decipher.setAAD(
    Buffer.from(`aiden-manual-pairing-v1\n${sealed.sessionId}\n${sealed.expiresAt}`, "utf8"),
  );
  decipher.setAuthTag(Buffer.from(sealed.tag, "base64url"));
  const plaintext = Buffer.concat([
    decipher.update(Buffer.from(sealed.ciphertext, "base64url")),
    decipher.final(),
  ]).toString("utf8");

  assert.equal(plaintext, payload);
  assert.equal(JSON.stringify(sealed).includes(code), false);
  assert.equal(JSON.stringify(sealed).includes(opened.bootstrap.secret), false);
  assert.equal(Buffer.from(sealed.salt, "base64url").length, 16);
  assert.equal(Buffer.from(sealed.nonce, "base64url").length, 12);
  assert.equal(Buffer.from(sealed.tag, "base64url").length, 16);
});

test("manual bootstrap follows pairing expiry, replacement, consumption, and exact code grammar", async () => {
  assert.equal(normalizeAidenManualPairingCode("0123-4567-89AB-CDEF-GHJK"), "0123456789ABCDEFGHJK");
  for (const invalid of [
    "0123-4567-89AB-CDEF-GHJI",
    "0123-4567-89AB-CDEF-GHJＫ",
    "0123-4567-89AB-CDEF",
  ]) {
    assert.throws(
      () => normalizeAidenManualPairingCode(invalid),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "invalid_request",
    );
  }

  const pairing = fixture();
  assert.throws(
    () => pairing.service.manualBootstrap(),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "pairing_closed",
  );
  const first = pairing.service.begin(endpoint, fingerprint);
  pairing.service.sealManualPayload(first.sessionId, "first");
  const firstCiphertext = pairing.service.manualBootstrap().ciphertext;
  const second = pairing.service.begin(endpoint, fingerprint);
  pairing.service.sealManualPayload(second.sessionId, "second");
  assert.notEqual(pairing.service.manualBootstrap().ciphertext, firstCiphertext);
  await pairing.service.exchange(exchange(second.bootstrap.secret), "phone");
  assert.throws(
    () => pairing.service.manualBootstrap(),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "pairing_already_used",
  );

  const expiring = fixture();
  const expiringWindow = expiring.service.begin(endpoint, fingerprint);
  expiring.service.sealManualPayload(expiringWindow.sessionId, "payload");
  expiring.advance(5 * 60_000);
  assert.throws(
    () => expiring.service.manualBootstrap(),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "pairing_expired",
  );
});

test("pairing emits additive display metadata only to clients that opt in", async () => {
  const legacy = fixture();
  const legacyWindow = legacy.service.begin(endpoint, fingerprint);
  const legacyResult = await legacy.service.exchange(
    exchange(legacyWindow.bootstrap.secret, false),
    "legacy-client",
  );
  assert.equal("displayName" in legacyResult, false);

  const current = fixture();
  const currentWindow = current.service.begin(endpoint, fingerprint);
  const currentResult = await current.service.exchange(
    exchange(currentWindow.bootstrap.secret),
    "current-client",
  );
  assert.equal(currentResult.displayName, "Studio Mac");
});

test("pairing grants Bot authority only to clients that explicitly accept its vocabulary", async () => {
  const legacy = fixture();
  const legacyWindow = legacy.service.begin(endpoint, fingerprint);
  const legacyResult = await legacy.service.exchange(
    exchange(legacyWindow.bootstrap.secret),
    "legacy-client",
  );
  assert.deepEqual(legacyResult.capabilities, AIDEN_REMOTE_LEGACY_CAPABILITIES);
  assert.equal((legacyResult.capabilities as readonly string[]).includes("bot:read"), false);
  assert.equal((legacyResult.capabilities as readonly string[]).includes("bot:write"), false);
  assert.equal(legacy.issuedAcceptsBotCapabilities(), false);

  const current = fixture();
  const currentWindow = current.service.begin(endpoint, fingerprint);
  const currentResult = await current.service.exchange(
    exchange(currentWindow.bootstrap.secret, true, true),
    "bot-aware-client",
  );
  assert.deepEqual(currentResult.capabilities, [
    ...AIDEN_REMOTE_LEGACY_CAPABILITIES,
    ...AIDEN_REMOTE_BOT_CAPABILITIES,
  ]);
  assert.equal(currentResult.capabilities.includes("bot:read"), true);
  assert.equal(currentResult.capabilities.includes("bot:write"), true);
  assert.equal((currentResult.capabilities as readonly string[]).includes("tasks:read"), false);
  assert.equal(current.issuedAcceptsBotCapabilities(), true);
  assert.equal(current.issuedAcceptsProgressCapabilities(), false);
});

test("pairing grants progress authority only to clients that explicitly accept its vocabulary", async () => {
  const progress = fixture();
  const progressWindow = progress.service.begin(endpoint, fingerprint);
  const progressResult = await progress.service.exchange(
    exchange(progressWindow.bootstrap.secret, true, false, true),
    "progress-aware-client",
  );
  assert.deepEqual(progressResult.capabilities, [
    ...AIDEN_REMOTE_LEGACY_CAPABILITIES,
    ...AIDEN_REMOTE_PROGRESS_CAPABILITIES,
  ]);
  assert.equal((progressResult.capabilities as readonly string[]).includes("bot:read"), false);
  assert.equal(progress.issuedAcceptsProgressCapabilities(), true);
  assert.equal(progress.issuedAcceptsBotCapabilities(), false);

  const full = fixture();
  const fullWindow = full.service.begin(endpoint, fingerprint);
  const fullResult = await full.service.exchange(
    exchange(fullWindow.bootstrap.secret, true, true, true),
    "fully-aware-client",
  );
  // Simulator control is never granted by pairing: only a desktop peer can
  // negotiate it afterwards. Host-wide run authority is desktop-only.
  assert.deepEqual(
    fullResult.capabilities,
    AIDEN_REMOTE_CAPABILITIES.filter(
      (capability) =>
        !(AIDEN_REMOTE_SIMULATOR_CAPABILITIES as readonly string[]).includes(capability) &&
        !(AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES as readonly string[]).includes(capability) &&
        !(AIDEN_REMOTE_HOST_CAPABILITIES as readonly string[]).includes(capability) &&
        // bot:cards (revision 27), bot:activity (revision 30), bot:handoffs (revision 37) and schedule:cards (revision 39) are negotiated after pairing, never issued by it.
        !(AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes(capability),
    ),
  );
  assert.equal(
    (fullResult.capabilities as readonly string[]).includes("simulators:control"),
    false,
  );
});

test("pairing grants only the progress capabilities the host serves", async () => {
  // A host like `aiden serve`: no task, agent, question, app-control or skill surfaces.
  const served = new Set<string>();
  const narrow = fixture({ progressCapabilitySupported: (capability) => served.has(capability) });
  const opened = narrow.service.begin(endpoint, fingerprint);
  const result = await narrow.service.exchange(
    exchange(opened.bootstrap.secret, true, true, true),
    "cli-host",
  );
  assert.deepEqual(
    AIDEN_REMOTE_PROGRESS_CAPABILITIES.filter((capability) =>
      (result.capabilities as readonly string[]).includes(capability),
    ),
    [],
  );
  assert.equal(
    narrow.issuedAcceptsProgressCapabilities(),
    true,
    "the device still speaks the vocabulary and can ask later",
  );

  // The predicate is read at exchange time, so a surface wired later is granted then.
  served.add("questions:respond");
  const later = narrow.service.begin(endpoint, fingerprint);
  const next = await narrow.service.exchange(
    exchange(later.bootstrap.secret, true, true, true),
    "cli-host-later",
  );
  assert.deepEqual(
    AIDEN_REMOTE_PROGRESS_CAPABILITIES.filter((capability) =>
      (next.capabilities as readonly string[]).includes(capability),
    ),
    ["questions:respond"],
  );
});

test("Linux host policy narrows a Bot-aware pairing request to legacy authority", async () => {
  const linux = fixture({ botCapabilitiesSupported: false });
  const opened = linux.service.begin(endpoint, fingerprint);
  const result = await linux.service.exchange(
    exchange(opened.bootstrap.secret, true, true),
    "linux-bot-aware-client",
  );

  assert.deepEqual(result.capabilities, AIDEN_REMOTE_LEGACY_CAPABILITIES);
  assert.equal(result.capabilities.includes("bot:read"), false);
  assert.equal(result.capabilities.includes("bot:write"), false);
  assert.equal(linux.issuedAcceptsBotCapabilities(), false);
});

test("an expired, closed, or invalid pairing window fails with stable safe codes", async () => {
  const pairing = fixture();
  await assert.rejects(
    pairing.service.exchange(exchange("x".repeat(43)), "source"),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "pairing_closed",
  );
  const opened = pairing.service.begin(endpoint, fingerprint);
  const { bootstrap } = opened;
  await assert.rejects(
    pairing.service.exchange(exchange("x".repeat(43)), "source"),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "authentication_required",
  );
  pairing.advance(5 * 60_000);
  assert.equal(pairing.service.status()?.state, "expired");
  await assert.rejects(
    pairing.service.exchange(exchange(bootstrap.secret), "source"),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "pairing_expired",
  );
});

test("pairing persistence failure still burns the one-time secret", async () => {
  const pairing = fixture({ issueFails: true });
  const opened = pairing.service.begin(endpoint, fingerprint);
  const { bootstrap } = opened;
  await assert.rejects(
    pairing.service.exchange(exchange(bootstrap.secret), "source"),
    /disk failed/u,
  );
  await assert.rejects(
    pairing.service.exchange(exchange(bootstrap.secret), "source"),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "pairing_already_used",
  );
  assert.equal(pairing.issued(), 1);
  assert.equal(pairing.service.status()?.state, "failed");
});

test("pairing close is conditional on the exact main-owned session", () => {
  const pairing = fixture();
  const first = pairing.service.begin(endpoint, fingerprint);
  const second = pairing.service.begin(endpoint, fingerprint);
  assert.equal(pairing.service.close(first.sessionId), false);
  assert.equal(pairing.service.status()?.sessionId, second.sessionId);
  assert.equal(pairing.service.close(second.sessionId), true);
  assert.equal(pairing.service.status(), undefined);
});

test("closing or replacing a consumed window fences deferred credential issuance", async () => {
  for (const action of ["close", "replace"] as const) {
    let randomCounter = 0;
    let releaseIssuance: (() => void) | undefined;
    let issuanceStarted: (() => void) | undefined;
    const started = new Promise<void>((resolve) => {
      issuanceStarted = resolve;
    });
    const release = new Promise<void>((resolve) => {
      releaseIssuance = resolve;
    });
    let committed = 0;
    const service = new AidenRemotePairingService(
      "instance-1",
      {
        issueDevice: async (input) => {
          issuanceStarted?.();
          await release;
          if (!input.authorizeCommit?.()) {
            throw new AidenRemoteServiceError(
              "pairing_closed",
              "This pairing window was closed before the device was created.",
              403,
            );
          }
          committed += 1;
          return {
            credential: Buffer.alloc(32, 8).toString("base64url"),
            device: {
              id: "device-race",
              name: input.name,
              type: input.type,
              clientVersion: input.clientVersion,
              capabilities: [...(input.capabilities ?? [])],
              createdAt: 1_000,
              lastSeenAt: 0,
            },
          };
        },
        revokeDevice: async () => true,
      },
      {
        now: () => 1_000,
        randomBytes: (size) => Buffer.alloc(size, ++randomCounter),
      },
    );
    const opened = service.begin(endpoint, fingerprint);
    const pending = service.exchange(exchange(opened.bootstrap.secret), "phone");
    await started;
    assert.equal(service.status()?.state, "finishing");
    if (action === "close") {
      assert.equal(service.close(opened.sessionId), true);
    } else {
      service.begin(endpoint, fingerprint);
    }
    releaseIssuance?.();
    await assert.rejects(
      pending,
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "pairing_closed",
    );
    assert.equal(committed, 0);
    if (action === "close") assert.equal(service.status(), undefined);
    else assert.notEqual(service.status()?.sessionId, opened.sessionId);
  }
});

test("a window closed while the device record is being written leaves no working device", async () => {
  for (const action of ["close", "replace"] as const) {
    let randomCounter = 0;
    let onCommitted = () => {};
    const revoked: string[] = [];
    const service = new AidenRemotePairingService(
      "instance-1",
      {
        issueDevice: async (input) => {
          // The registry authorizes inside the write, which then has to land.
          assert.equal(input.authorizeCommit?.(), true);
          onCommitted();
          return {
            credential: Buffer.alloc(32, 8).toString("base64url"),
            device: {
              id: "device-late",
              name: input.name,
              type: input.type,
              clientVersion: input.clientVersion,
              capabilities: [...(input.capabilities ?? [])],
              createdAt: 1_000,
              lastSeenAt: 0,
            },
          };
        },
        revokeDevice: async (deviceId) => {
          revoked.push(deviceId);
          return true;
        },
      },
      { now: () => 1_000, randomBytes: (size) => Buffer.alloc(size, ++randomCounter) },
    );
    const opened = service.begin(endpoint, fingerprint);
    onCommitted = () => {
      if (action === "close") service.close(opened.sessionId);
      else service.begin(endpoint, fingerprint);
    };
    await assert.rejects(
      service.exchange(exchange(opened.bootstrap.secret), "phone"),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "pairing_closed",
    );
    assert.deepEqual(revoked, ["device-late"]);
  }
});

test("a revocation that fails after a closed window still reports the window as closed", async () => {
  let randomCounter = 0;
  let onCommitted = () => {};
  const service = new AidenRemotePairingService(
    "instance-1",
    {
      issueDevice: async (input) => {
        onCommitted();
        return {
          credential: Buffer.alloc(32, 8).toString("base64url"),
          device: {
            id: "device-late",
            name: input.name,
            type: input.type,
            clientVersion: input.clientVersion,
            capabilities: [...(input.capabilities ?? [])],
            createdAt: 1_000,
            lastSeenAt: 0,
          },
        };
      },
      revokeDevice: async () => {
        throw new Error("disk failed");
      },
    },
    { now: () => 1_000, randomBytes: (size) => Buffer.alloc(size, ++randomCounter) },
  );
  const opened = service.begin(endpoint, fingerprint);
  onCommitted = () => service.close(opened.sessionId);
  await assert.rejects(
    service.exchange(exchange(opened.bootstrap.secret), "phone"),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "pairing_closed",
  );
});

test("a credential issued before bootstrap expiry remains finishing after the scan deadline", async () => {
  const pairing = fixture();
  const opened = pairing.service.begin(endpoint, fingerprint);
  pairing.advance(5 * 60_000 - 1);
  await pairing.service.exchange(exchange(opened.bootstrap.secret), "source");
  pairing.advance(2);

  assert.deepEqual(pairing.service.status(), {
    sessionId: opened.sessionId,
    state: "finishing",
    deviceId: "device-1",
  });
});

test("pairing DTOs are exact and per-source attempts are rate limited", async () => {
  assert.throws(
    () => parseAidenRemotePairingExchangeInput({ ...exchange("x".repeat(43)), extra: true }),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "invalid_request",
  );
  assert.throws(
    () =>
      parseAidenRemotePairingExchangeInput({
        ...exchange("x".repeat(43)),
        acceptsBotCapabilities: "yes",
      }),
    (error: unknown) =>
      error instanceof AidenRemoteServiceError && error.code === "invalid_request",
  );
  const pairing = fixture();
  pairing.service.begin(endpoint, fingerprint);
  for (let index = 0; index < 10; index += 1) {
    await assert.rejects(pairing.service.exchange(exchange("x".repeat(43)), "attacker"));
  }
  await assert.rejects(
    pairing.service.exchange(exchange("x".repeat(43)), "attacker"),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "rate_limited",
  );
});

test("Android pairs as a phone without desktop authority", async () => {
  const pairing = fixture({ hostCapabilitiesSupported: true });
  const opened = pairing.service.begin(endpoint, fingerprint);
  const result = await pairing.service.exchange(
    { ...exchange(opened.bootstrap.secret, true, true, true), deviceType: "android" },
    "android",
  );
  assert.equal(result.capabilities.includes("host:events"), false);
  assert.equal(result.capabilities.includes("simulators:control"), false);
});

test("a paired phone counts once with its route and the phones in use; a desktop or a failed issue does not", async (t) => {
  const sent = captureAnalyticsEvents(t);
  const failed = fixture({ issueFails: true });
  await assert.rejects(
    failed.service.exchange(
      exchange(failed.service.begin(endpoint, fingerprint).bootstrap.secret),
      "phone",
    ),
  );

  const desktop = fixture();
  const opened = desktop.service.begin(endpoint, fingerprint);
  await desktop.service.exchange(
    { ...exchange(opened.bootstrap.secret), deviceType: "mac" },
    "desktop",
  );
  await analyticsSettled();
  assert.deepEqual(sent, []);

  const phone = fixture({
    devices: [
      { type: "iphone" },
      { type: "android" },
      { type: "ipad", revokedAt: 5 },
      { type: "mac" },
    ],
  });
  await phone.service.exchange(
    exchange(phone.service.begin(endpoint, fingerprint, "tailscale").bootstrap.secret),
    "phone",
  );
  await analyticsSettled();
  assert.deepEqual(sent, [
    { event: "phone_paired", props: { transport: "tailscale", device_count: "2-3" } },
  ]);
});

test("phone count metadata cannot move an earlier pairing to a new analytics sender", async (t) => {
  const previous = captureAnalyticsEvents(t);
  let release!: () => void;
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  const phone = fixture({ beforeDeviceList: () => held });
  await phone.service.exchange(
    exchange(phone.service.begin(endpoint, fingerprint).bootstrap.secret),
    "phone",
  );
  const current = captureAnalyticsEvents(t);
  release();
  await analyticsSettled();
  assert.deepEqual(previous, []);
  assert.deepEqual(
    current,
    [],
    "the earlier pairing cannot be attributed to the replacement sender",
  );
});

test("valid proof succeeds even after the same source hits the failed-attempt limit", async () => {
  const pairing = fixture();
  const opened = pairing.service.begin(endpoint, fingerprint);
  for (let index = 0; index < 10; index += 1) {
    await assert.rejects(
      pairing.service.exchange(exchange("x".repeat(43)), "shared-source"),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "authentication_required",
    );
  }
  await assert.rejects(
    pairing.service.exchange(exchange("x".repeat(43)), "shared-source"),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "rate_limited",
  );
  const paired = await pairing.service.exchange(exchange(opened.bootstrap.secret), "shared-source");
  assert.equal(paired.deviceId, "device-1");
  assert.equal(pairing.issued(), 1);
  // Once consumed, replaying the secret from the same exhausted source is rate-limited
  // and never issues a second credential.
  await assert.rejects(
    pairing.service.exchange(exchange(opened.bootstrap.secret), "shared-source"),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "rate_limited",
  );
  assert.equal(pairing.issued(), 1);
});

test("valid proof succeeds even after MAX_RATE_LIMIT_SOURCES distinct sources saturate the rate-limit table", async () => {
  const pairing = fixture();
  const opened = pairing.service.begin(endpoint, fingerprint);
  for (let index = 0; index < 1_024; index += 1) {
    await assert.rejects(
      pairing.service.exchange(exchange("x".repeat(43)), `source-${index}`),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "authentication_required",
    );
  }
  await assert.rejects(
    pairing.service.exchange(exchange("x".repeat(43)), "fresh-source"),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "rate_limited",
  );
  const paired = await pairing.service.exchange(exchange(opened.bootstrap.secret), "fresh-source");
  assert.equal(paired.deviceId, "device-1");
  assert.equal(pairing.issued(), 1);
  // Anonymous invalid traffic from new sources remains rate-limited while the table is saturated.
  await assert.rejects(
    pairing.service.exchange(exchange("x".repeat(43)), "another-source"),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "rate_limited",
  );
});

test("invalid, expired, and consumed proofs remain rate-limited normally", async () => {
  const expired = fixture();
  const expiredWindow = expired.service.begin(endpoint, fingerprint);
  expired.advance(5 * 60_000);
  for (let index = 0; index < 10; index += 1) {
    await assert.rejects(
      expired.service.exchange(exchange(expiredWindow.bootstrap.secret), "expired-source"),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "pairing_expired",
    );
  }
  await assert.rejects(
    expired.service.exchange(exchange(expiredWindow.bootstrap.secret), "expired-source"),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "rate_limited",
  );

  const consumed = fixture();
  const consumedWindow = consumed.service.begin(endpoint, fingerprint);
  await consumed.service.exchange(exchange(consumedWindow.bootstrap.secret), "consumed-source");
  for (let index = 0; index < 10; index += 1) {
    await assert.rejects(
      consumed.service.exchange(exchange(consumedWindow.bootstrap.secret), "consumed-source"),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "pairing_already_used",
    );
  }
  await assert.rejects(
    consumed.service.exchange(exchange(consumedWindow.bootstrap.secret), "consumed-source"),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "rate_limited",
  );
  assert.equal(consumed.issued(), 1);

  const malformed = fixture();
  malformed.service.begin(endpoint, fingerprint);
  for (let index = 0; index < 10; index += 1) {
    await assert.rejects(
      malformed.service.exchange({ invalid: true }, "malformed-source"),
      (error: unknown) =>
        error instanceof AidenRemoteServiceError && error.code === "invalid_request",
    );
  }
  await assert.rejects(
    malformed.service.exchange({ invalid: true }, "malformed-source"),
    (error: unknown) => error instanceof AidenRemoteServiceError && error.code === "rate_limited",
  );
});

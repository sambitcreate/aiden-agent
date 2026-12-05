// Byte vectors for aiden-remote-crypto, produced by the real TS code: the manual pairing window
// (setup code from fixed random bytes, HKDF key, sealed bootstrap) through
// AidenRemotePairingService, the credential digests the state registry stores (fast SHA-256
// lookup digest, scrypt N=32768 r=8 p=1) and Crockford Base32 edge cases.
// Read-only over the repo; writes rust/parity/fixtures/remote-foundation/crypto-vectors.json.
//
// Run: node --import tsx rust/tools/ts-fixtures/remote-foundation/crypto-vectors.mjs
// (`--skip-preflight` only when the stale packages are ones these modules never import.)

import { createHash, scryptSync } from "node:crypto";
import { fileURLToPath } from "node:url";
import { preflight } from "../lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

if (!process.argv.includes("--skip-preflight")) preflight();

const { AidenRemotePairingService, formatAidenManualPairingCode } = await import(
  "../../../../main/services/aiden-remote-pairing.ts"
);

/** A replayable random source: every call takes the next bytes of one counter stream. */
function stream(seed) {
  let next = seed;
  const calls = [];
  return {
    calls,
    randomBytes(size) {
      const bytes = Buffer.alloc(size);
      for (let index = 0; index < size; index += 1) {
        bytes[index] = next & 0xff;
        next = (next * 33 + 7) & 0xffff;
      }
      calls.push(bytes.toString("hex"));
      return bytes;
    },
  };
}

const devices = { issueDevice: async () => { throw new Error("unused"); }, revokeDevice: async () => false };
const manual = [];
for (const seed of [1, 4242, 65535]) {
  const random = stream(seed);
  const service = new AidenRemotePairingService(
    "instance_fixture_01",
    devices,
    { now: () => Date.UTC(2026, 7, 21, 17, 0, 0), randomBytes: (size) => random.randomBytes(size) },
  );
  const pairing = service.begin(
    "https://aiden-fixture.example.test/api/aiden/v1",
    "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
  );
  const payload = JSON.stringify({ kind: "aiden-pairing-v1", bootstrap: pairing.bootstrap, trust: { mode: "system" } });
  const bootstrap = service.sealManualPayload(pairing.sessionId, payload);
  manual.push({
    seed,
    // begin(): secret (32), setup code (13), session id (24), manual salt (16); seal: nonce (12).
    randomCalls: random.calls,
    manualCode: pairing.manualCode,
    sessionId: pairing.sessionId,
    payload,
    bootstrap,
  });
}

const credentials = [
  ["BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB", Buffer.alloc(32, 7)],
  ["credential-with-unicode-é", Buffer.from("00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff", "hex")],
].map(([credential, salt]) => ({
  credential,
  saltBase64Url: salt.toString("base64url"),
  lookupDigest: createHash("sha256").update(credential).digest("base64url"),
  credentialDigest: scryptSync(credential, salt, 32, { N: 32_768, r: 8, p: 1, maxmem: 64 * 1_024 * 1_024 })
    .toString("base64url"),
}));

const formatted = ["0123456789ABCDEFGHJK", "ABCD", "ABCDE", ""].map((code) => [code, formatAidenManualPairingCode(code)]);

const path = writeFixture("remote-foundation", "crypto-vectors.json", fileURLToPath(import.meta.url), {
  manual,
  credentials,
  formatted,
});
console.log(`wrote ${path}`);

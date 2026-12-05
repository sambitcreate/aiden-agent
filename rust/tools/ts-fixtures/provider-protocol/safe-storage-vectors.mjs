// Electron `safeStorage` (Chromium os_crypt) vectors from Node's OpenSSL, an implementation
// independent of the Rust port: v10 on macOS (PBKDF2-HMAC-SHA1, salt "saltysalt", 1003 rounds,
// AES-128-CBC, IV of 16 spaces, PKCS#7), v11 on Linux (1 round, the Secret Service password)
// and Linux v10 (1 round, the hard-coded "peanuts" password of the basic_text backend).
//
// Real Chromium-produced vectors need an Electron run (a Keychain item on macOS, or a Linux
// container with a Secret Service); until then these pin the algorithm byte for byte.
// Deterministic: fixed passwords and plaintexts; no network.

import { createCipheriv, pbkdf2Sync } from "node:crypto";
import { fileURLToPath } from "node:url";
import { writeFixture } from "../lib/fixture.mjs";

const SALT = Buffer.from("saltysalt");
const IV = Buffer.alloc(16, 0x20);

function encrypt(prefix, password, iterations, plaintext) {
  const key = pbkdf2Sync(Buffer.from(password, "utf8"), SALT, iterations, 16, "sha1");
  const cipher = createCipheriv("aes-128-cbc", key, IV);
  const body = Buffer.concat([cipher.update(Buffer.from(plaintext, "utf8")), cipher.final()]);
  return {
    prefix,
    password,
    iterations,
    plaintext,
    keyHex: key.toString("hex"),
    ciphertextBase64: Buffer.concat([Buffer.from(prefix), body]).toString("base64"),
  };
}

const plaintexts = [
  "",
  "sk-SENTINEL-provider-9f3c2a",
  "exactly sixteen!",
  '{"type":"oauth","access":"a","refresh":"r","expires":2000000000000}',
  "üñíçødé \u{1f600} keys",
];

const vectors = [];
for (const plaintext of plaintexts) {
  // macOS: the Keychain item "<appName> Safe Storage" holds a random base64 password.
  vectors.push({ platform: "darwin", ...encrypt("v10", "QUlERU4tVEVTVC1LRVlDSEFJTi1QVw==", 1003, plaintext) });
  // Linux libsecret/kwallet: the stored random password, one round.
  vectors.push({ platform: "linux", ...encrypt("v11", "bGludXgtdGVzdC1wYXNzd29yZA==", 1, plaintext) });
  // Linux basic_text (and v10 data written before a keyring existed).
  vectors.push({ platform: "linux", ...encrypt("v10", "peanuts", 1, plaintext) });
}

const written = writeFixture("provider-protocol", "safe-storage-vectors.json", fileURLToPath(import.meta.url), {
  source: "node:crypto (OpenSSL) following Chromium components/os_crypt",
  vectors,
});
console.log(`wrote ${written}`);

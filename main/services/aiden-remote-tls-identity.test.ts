import assert from "node:assert/strict";
import { X509Certificate } from "node:crypto";
import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { createServer, request } from "node:https";
import * as fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { loadOrCreateAidenRemoteTlsIdentity, classifyAidenRemoteTlsEndpointFailure, AidenRemoteTlsEndpointError, fetchTlsServerSpkiSha256 } from "./aiden-remote-tls-identity.js";

async function temporaryDirectory(): Promise<string> {
  return fs.mkdtemp(path.join(os.tmpdir(), "aiden-remote-tls-"));
}

test("TLS identity persists one P-256 server key and renews without changing its pin", async () => {
  const directory = await temporaryDirectory();
  try {
    const first = await loadOrCreateAidenRemoteTlsIdentity({
      directory,
      hostnames: ["Aiden-Studio"],
    });
    const restarted = await loadOrCreateAidenRemoteTlsIdentity({ directory });
    const renewed = await loadOrCreateAidenRemoteTlsIdentity({
      directory,
      renewBeforeMs: 20 * 365 * 24 * 60 * 60 * 1_000,
    });

    assert.equal(restarted.serverSpkiSha256, first.serverSpkiSha256);
    assert.equal(renewed.serverSpkiSha256, first.serverSpkiSha256);
    assert.equal(renewed.privateKey, first.privateKey);
    const certificate = new X509Certificate(first.certificate);
    assert.equal(certificate.checkHost("aiden-studio"), "aiden-studio");
    assert.equal(certificate.checkHost("aiden-studio.local"), "aiden-studio.local");
    assert.equal(certificate.checkIP("127.0.0.1"), "127.0.0.1");
    assert.equal(certificate.publicKey.asymmetricKeyType, "ec");
    assert.match(first.serverSpkiSha256, /^sha256\/[A-Za-z0-9+/]{43}=$/u);
  } finally {
    await fs.rm(directory, { force: true, recursive: true });
  }
});

test("TLS identity reissues its certificate for a new LAN name and keeps the pin", async () => {
  const directory = await temporaryDirectory();
  try {
    const first = await loadOrCreateAidenRemoteTlsIdentity({ directory, hostnames: ["Mac"] });
    assert.equal(new X509Certificate(first.certificate).checkHost("sambits-macbook-max.local"), undefined);

    const renamed = await loadOrCreateAidenRemoteTlsIdentity({
      directory,
      hostnames: ["sambits-macbook-max.local", "Mac"],
    });
    const certificate = new X509Certificate(renamed.certificate);
    assert.equal(certificate.checkHost("sambits-macbook-max.local"), "sambits-macbook-max.local");
    assert.equal(certificate.checkHost("mac.local"), "mac.local");
    assert.notEqual(renamed.certificate, first.certificate);
    assert.equal(renamed.serverSpkiSha256, first.serverSpkiSha256);
    assert.equal(renamed.caCertificate, first.caCertificate);

    const restarted = await loadOrCreateAidenRemoteTlsIdentity({
      directory,
      hostnames: ["sambits-macbook-max.local"],
    });
    assert.equal(restarted.certificate, renamed.certificate);
  } finally {
    await fs.rm(directory, { force: true, recursive: true });
  }
});

test("TLS identity directory and every persisted identity file are owner-only", async () => {
  const directory = await temporaryDirectory();
  try {
    await loadOrCreateAidenRemoteTlsIdentity({ directory });
    assert.equal((await fs.stat(directory)).mode & 0o777, 0o700);
    for (const name of [
      "ca-key.pem",
      "ca-certificate.pem",
      "server-key.pem",
      "server-certificate.pem",
    ]) {
      assert.equal((await fs.stat(path.join(directory, name))).mode & 0o777, 0o600);
    }
  } finally {
    await fs.rm(directory, { force: true, recursive: true });
  }
});

test("TLS identity fails closed instead of silently rotating an incomplete identity", async () => {
  const directory = await temporaryDirectory();
  try {
    await fs.writeFile(path.join(directory, "server-key.pem"), "partial", { mode: 0o600 });
    await assert.rejects(
      loadOrCreateAidenRemoteTlsIdentity({ directory }),
      /server identity is incomplete/u,
    );
  } finally {
    await fs.rm(directory, { force: true, recursive: true });
  }
});

test("TLS endpoint probe failures classify into stable pairing codes", () => {
  const timedOut = classifyAidenRemoteTlsEndpointFailure(
    new Error("Aiden Remote TLS endpoint timed out."),
  );
  assert.equal(timedOut.code, "timed_out");
  assert.match(timedOut.message, /did not respond/u);

  const refused = classifyAidenRemoteTlsEndpointFailure(
    Object.assign(new Error("connect ECONNREFUSED 127.0.0.1:443"), { code: "ECONNREFUSED" }),
  );
  assert.equal(refused.code, "unreachable");

  const untrusted = classifyAidenRemoteTlsEndpointFailure(
    Object.assign(new Error("unable to verify the first certificate"), {
      code: "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
    }),
  );
  assert.equal(untrusted.code, "untrusted");

  const invalid = classifyAidenRemoteTlsEndpointFailure(
    new Error("Aiden Remote TLS endpoint is invalid."),
  );
  assert.equal(invalid.code, "invalid_endpoint");

  const already = new AidenRemoteTlsEndpointError("timed_out", "kept");
  assert.equal(classifyAidenRemoteTlsEndpointFailure(already), already);
});

test("invalid TLS endpoints fail closed without opening a socket", async () => {
  await assert.rejects(
    fetchTlsServerSpkiSha256("not a host"),
    (error: unknown) => error instanceof AidenRemoteTlsEndpointError && error.code === "invalid_endpoint",
  );
  await assert.rejects(
    fetchTlsServerSpkiSha256("aiden.tailnet.ts.net", 0),
    (error: unknown) => error instanceof AidenRemoteTlsEndpointError && error.code === "invalid_endpoint",
  );
});


test("TLS identity repairs a wrong-issuer leaf without changing trusted CA or server pin", async () => {
  const directory = await temporaryDirectory(), exec = promisify(execFile);
  const leafFile = path.join(directory, "server-certificate.pem");
  let server: ReturnType<typeof createServer> | undefined;
  try {
    const original = await loadOrCreateAidenRemoteTlsIdentity({ directory });
    const foreign = path.join(directory, "foreign");
    await loadOrCreateAidenRemoteTlsIdentity({ directory: foreign });
    const csr = path.join(directory, "wrong-issuer.csr"), extensions = path.join(directory, "wrong-issuer.cnf");
    await fs.writeFile(extensions, "subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\n");
    await exec("/usr/bin/openssl", ["req", "-new", "-key", path.join(directory, "server-key.pem"), "-subj", "/CN=Wrong issuer fixture", "-out", csr]);
    await exec("/usr/bin/openssl", ["x509", "-req", "-in", csr, "-CA", path.join(foreign, "ca-certificate.pem"), "-CAkey", path.join(foreign, "ca-key.pem"), "-set_serial", "17", "-days", "90", "-sha256", "-extfile", extensions, "-out", leafFile]);
    const mismatched = await fs.readFile(leafFile, "utf8");
    assert.equal(new X509Certificate(mismatched).verify(new X509Certificate(original.caCertificate).publicKey), false);
    // An independent verifier confirms the deliberately broken chain before repair.
    await assert.rejects(exec("/usr/bin/openssl", ["verify", "-CAfile", path.join(directory, "ca-certificate.pem"), leafFile]));
    const restored = await loadOrCreateAidenRemoteTlsIdentity({ directory });
    assert.equal(restored.privateKey, original.privateKey);
    assert.equal(restored.serverSpkiSha256, original.serverSpkiSha256);
    assert.equal(restored.caCertificate, original.caCertificate);
    server = createServer({ key: restored.privateKey, cert: restored.certificateChain }, (_request, response) => { response.writeHead(200); response.end("trusted"); });
    await new Promise<void>(resolve => server!.listen(0, "127.0.0.1", resolve));
    const port = (server.address() as import("node:net").AddressInfo).port;
    const status = await new Promise<number | undefined>((resolve, reject) => {
      const req = request({ hostname: "127.0.0.1", port, ca: original.caCertificate, rejectUnauthorized: true }, response => { response.resume(); response.on("end", () => resolve(response.statusCode)); });
      req.on("error", reject); req.end();
    });
    assert.equal(status, 200);
    await exec("/usr/bin/openssl", ["verify", "-CAfile", path.join(directory, "ca-certificate.pem"), leafFile]);
  } catch (error) {
    const retained = path.resolve("build/rune-cli-gates/tls-wrong-issuer-failure");
    await fs.mkdir(retained, { recursive: true, mode: 0o700 });
    for (const name of ["server-certificate.pem", "ca-certificate.pem"]) await fs.copyFile(path.join(directory, name), path.join(retained, name)).catch(() => {});
    await fs.writeFile(path.join(retained, "failure.json"), JSON.stringify({ code: (error as NodeJS.ErrnoException).code, message: error instanceof Error ? error.message : String(error) }));
    throw error;
  } finally {
    if (server) { server.closeAllConnections(); await new Promise<void>(resolve => server!.close(() => resolve())); }
    await fs.rm(directory, { recursive: true, force: true });
  }
});


test("TLS identity refuses a tampered CA signature without replacing its trust or keys", async () => {
  const directory = await temporaryDirectory();
  try {
    await loadOrCreateAidenRemoteTlsIdentity({ directory });
    const caFile = path.join(directory, "ca-certificate.pem"), serverKey = path.join(directory, "server-key.pem"), caKey = path.join(directory, "ca-key.pem");
    const beforeServerKey = await fs.readFile(serverKey), beforeCaKey = await fs.readFile(caKey);
    const originalCa = await fs.readFile(caFile);
    const unrelated = path.join(directory, "unrelated");
    await loadOrCreateAidenRemoteTlsIdentity({ directory: unrelated });
    const mismatchedKey = await fs.readFile(path.join(unrelated, "ca-key.pem"));
    await fs.writeFile(caKey, mismatchedKey);
    await assert.rejects(loadOrCreateAidenRemoteTlsIdentity({ directory }), /certificate authority identity is invalid/u);
    assert.deepEqual(await fs.readFile(caKey), mismatchedKey, "a mismatched CA key must not be silently replaced");
    assert.deepEqual(await fs.readFile(caFile), originalCa);
    assert.deepEqual(await fs.readFile(serverKey), beforeServerKey);
    await fs.writeFile(caKey, beforeCaKey);
    const bytes = Buffer.from(new X509Certificate(await fs.readFile(caFile)).raw);
    bytes[bytes.length - 1] ^= 1;
    const tampered = `-----BEGIN CERTIFICATE-----\n${bytes.toString("base64").match(/.{1,64}/gu)!.join("\n")}\n-----END CERTIFICATE-----\n`;
    await fs.writeFile(caFile, tampered);
    await assert.rejects(loadOrCreateAidenRemoteTlsIdentity({ directory }), /certificate authority identity is invalid/u);
    assert.equal(await fs.readFile(caFile, "utf8"), tampered);
    assert.deepEqual(await fs.readFile(serverKey), beforeServerKey);
    assert.deepEqual(await fs.readFile(caKey), beforeCaKey);
  } finally { await fs.rm(directory, { recursive: true, force: true }); }
});

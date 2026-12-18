import { execFile } from "node:child_process";
import { constants as fsConstants } from "node:fs";
import { createHash, createPublicKey, randomBytes, X509Certificate } from "node:crypto";
import * as fs from "node:fs/promises";
import path from "node:path";
import tls from "node:tls";
import { promisify } from "node:util";
import type { AidenRemoteTlsEndpointErrorCode } from "../../renderer/shared/aiden-remote.js";

const execFileAsync = promisify(execFile);
const DEFAULT_OPENSSL_PATH = "/usr/bin/openssl";
const FALLBACK_OPENSSL_COMMAND = "openssl";

export async function resolveOpensslPath(
  explicitPath?: string,
  defaultPath = DEFAULT_OPENSSL_PATH,
): Promise<string> {
  if (explicitPath) return explicitPath;
  try {
    await fs.access(defaultPath, fsConstants.X_OK);
    return defaultPath;
  } catch {
    return FALLBACK_OPENSSL_COMMAND;
  }
}
const RENEW_BEFORE_MS = 7 * 24 * 60 * 60 * 1_000;
const CERTIFICATE_DAYS = 90;
const CA_CERTIFICATE_DAYS = 3_650;

export interface AidenRemoteTlsIdentity {
  privateKey: string;
  certificate: string;
  certificateChain: string;
  caCertificate: string;
  serverSpkiSha256: string;
  validUntil: string;
}

export interface AidenRemoteTlsIdentityOptions {
  directory: string;
  hostnames?: string[];
  now?: Date;
  renewBeforeMs?: number;
  opensslPath?: string;
}

interface IdentityPaths {
  caKey: string;
  caCertificate: string;
  serverKey: string;
  serverCertificate: string;
}

function identityPaths(directory: string): IdentityPaths {
  return {
    caKey: path.join(directory, "ca-key.pem"),
    caCertificate: path.join(directory, "ca-certificate.pem"),
    serverKey: path.join(directory, "server-key.pem"),
    serverCertificate: path.join(directory, "server-certificate.pem"),
  };
}

async function exists(target: string): Promise<boolean> {
  try {
    await fs.access(target);
    return true;
  } catch {
    return false;
  }
}

function validatedHostnames(values: string[]): string[] {
  const result = new Set(["localhost"]);
  for (const raw of values) {
    const value = raw.trim().replace(/\.$/u, "").toLowerCase();
    if (
      value.length === 0 ||
      value.length > 253 ||
      !/^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$/u.test(value) ||
      value.split(".").some((label) => label.length === 0 || label.length > 63)
    ) {
      continue;
    }
    result.add(value);
    if (!value.includes(".")) result.add(`${value}.local`);
  }
  return [...result];
}

function spkiDigest(value: string | Buffer): string {
  const certificate = new X509Certificate(value);
  const spki = certificate.publicKey.export({ type: "spki", format: "der" });
  return `sha256/${createHash("sha256").update(spki).digest("base64")}`;
}

const TLS_PROBE_TIMEOUT_MS = 5_000;
const UNREACHABLE_SYSTEM_CODES = new Set([
  "ECONNREFUSED",
  "ECONNRESET",
  "EHOSTUNREACH",
  "ENETUNREACH",
  "ENOTFOUND",
  "EPIPE",
  "ETIMEDOUT",
]);

export class AidenRemoteTlsEndpointError extends Error {
  readonly code: AidenRemoteTlsEndpointErrorCode;

  constructor(code: AidenRemoteTlsEndpointErrorCode, message: string) {
    super(message);
    this.name = "AidenRemoteTlsEndpointError";
    this.code = code;
  }
}

function errorCode(error: unknown): string {
  if (typeof error !== "object" || error === null || !("code" in error)) return "";
  return typeof error.code === "string" ? error.code : "";
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function classifyAidenRemoteTlsEndpointFailure(error: unknown): AidenRemoteTlsEndpointError {
  if (error instanceof AidenRemoteTlsEndpointError) return error;
  const code = errorCode(error);
  const message = errorMessage(error);
  if (code === "ERR_INVALID_ARG" || /TLS endpoint is invalid/u.test(message)) {
    return new AidenRemoteTlsEndpointError(
      "invalid_endpoint",
      "The Tailscale DNS name is invalid.",
    );
  }
  if (/timed out/iu.test(message) || code === "ETIMEDOUT") {
    return new AidenRemoteTlsEndpointError(
      "timed_out",
      "The Tailscale HTTPS endpoint did not respond. Confirm Serve still points at this Aiden profile, then try pairing again.",
    );
  }
  if (
    UNREACHABLE_SYSTEM_CODES.has(code) ||
    /ECONNREFUSED|ENOTFOUND|EHOSTUNREACH|ENETUNREACH|ECONNRESET/u.test(message)
  ) {
    return new AidenRemoteTlsEndpointError(
      "unreachable",
      "Aiden couldn't reach the Tailscale HTTPS endpoint. Confirm Tailscale is connected and the Serve route is current.",
    );
  }
  if (
    /certificate|UNABLE_TO_VERIFY|CERT_|ERR_TLS|altname|self[- ]signed/iu.test(
      `${code} ${message}`,
    ) ||
    /has no certificate/u.test(message)
  ) {
    return new AidenRemoteTlsEndpointError(
      "untrusted",
      "The Tailscale HTTPS certificate could not be verified. Check HTTPS on this Tailscale name, then try again.",
    );
  }
  return new AidenRemoteTlsEndpointError(
    "unreachable",
    "Aiden couldn't reach the Tailscale HTTPS endpoint. Confirm Tailscale is connected and the Serve route is current.",
  );
}

export async function fetchTlsServerSpkiSha256(hostname: string, port = 443): Promise<string> {
  if (
    !/^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$/u.test(hostname) ||
    !Number.isInteger(port) ||
    port < 1 ||
    port > 65_535
  ) {
    throw new AidenRemoteTlsEndpointError("invalid_endpoint", "The Tailscale DNS name is invalid.");
  }
  return new Promise<string>((resolve, reject) => {
    const fail = (error: unknown) => {
      reject(classifyAidenRemoteTlsEndpointFailure(error));
    };
    const socket = tls.connect({
      host: hostname,
      port,
      servername: hostname,
      rejectUnauthorized: true,
    });
    const timeout = setTimeout(() => {
      socket.destroy(
        new AidenRemoteTlsEndpointError(
          "timed_out",
          "The Tailscale HTTPS endpoint did not respond. Confirm Serve still points at this Aiden profile, then try pairing again.",
        ),
      );
    }, TLS_PROBE_TIMEOUT_MS);
    socket.once("secureConnect", () => {
      try {
        const certificate = socket.getPeerCertificate(true);
        if (!certificate.raw?.length) {
          throw new AidenRemoteTlsEndpointError(
            "untrusted",
            "The Tailscale HTTPS certificate could not be verified. Check HTTPS on this Tailscale name, then try again.",
          );
        }
        resolve(spkiDigest(certificate.raw));
      } catch (error) {
        fail(error);
      } finally {
        clearTimeout(timeout);
        socket.end();
      }
    });
    socket.once("error", (error) => {
      clearTimeout(timeout);
      fail(error);
    });
  });
}

function keySpkiDigest(privateKey: string): string {
  const spki = createPublicKey(privateKey).export({ type: "spki", format: "der" });
  return `sha256/${createHash("sha256").update(spki).digest("base64")}`;
}

function certificateNeedsRenewal(
  certificatePem: string,
  now: Date,
  renewBeforeMs: number,
): boolean {
  const certificate = new X509Certificate(certificatePem);
  const validFrom = new Date(certificate.validFrom).getTime();
  const validTo = new Date(certificate.validTo).getTime();
  const current = now.getTime();
  return current < validFrom || validTo - current <= renewBeforeMs;
}

/** True when the certificate is valid for every name, without wildcards. */
function certificateCoversHostnames(certificatePem: string, hostnames: string[]): boolean {
  const certificate = new X509Certificate(certificatePem);
  return hostnames.every(
    (hostname) =>
      certificate.checkHost(hostname, { subject: "never", wildcards: false }) !== undefined,
  );
}

async function secureFile(target: string): Promise<void> {
  await fs.chmod(target, 0o600);
}

async function assertPairCompleteness(
  first: string,
  second: string,
  label: string,
): Promise<boolean> {
  const [hasFirst, hasSecond] = await Promise.all([exists(first), exists(second)]);
  if (hasFirst !== hasSecond) {
    throw new Error(
      `Aiden Remote ${label} identity is incomplete; refusing to rotate it implicitly.`,
    );
  }
  return hasFirst;
}

async function createCertificateAuthority(
  paths: IdentityPaths,
  opensslPath: string,
): Promise<void> {
  await execFileAsync(opensslPath, [
    "ecparam",
    "-name",
    "prime256v1",
    "-genkey",
    "-noout",
    "-out",
    paths.caKey,
  ]);
  await secureFile(paths.caKey);
  await issueCertificateAuthorityCertificate(paths, opensslPath);
}

async function issueCertificateAuthorityCertificate(
  paths: IdentityPaths,
  opensslPath: string,
): Promise<void> {
  await execFileAsync(opensslPath, [
    "req",
    "-x509",
    "-new",
    "-key",
    paths.caKey,
    "-sha256",
    "-days",
    String(CA_CERTIFICATE_DAYS),
    "-subj",
    "/CN=Aiden Agent Local CA",
    "-addext",
    "basicConstraints=critical,CA:TRUE,pathlen:0",
    "-addext",
    "keyUsage=critical,keyCertSign,cRLSign",
    "-out",
    paths.caCertificate,
  ]);
  await secureFile(paths.caCertificate);
}

async function createServerKey(paths: IdentityPaths, opensslPath: string): Promise<void> {
  await execFileAsync(opensslPath, [
    "ecparam",
    "-name",
    "prime256v1",
    "-genkey",
    "-noout",
    "-out",
    paths.serverKey,
  ]);
  await secureFile(paths.serverKey);
}

async function issueServerCertificate(
  directory: string,
  paths: IdentityPaths,
  opensslPath: string,
  hostnames: string[],
): Promise<void> {
  const suffix = randomBytes(12).toString("hex");
  const requestPath = path.join(directory, `.server-${suffix}.csr.pem`);
  const certificatePath = path.join(directory, `.server-${suffix}.certificate.pem`);
  const extensionsPath = path.join(directory, `.server-${suffix}.extensions.cnf`);
  const subjectAltName = [
    "IP:127.0.0.1",
    "IP:::1",
    ...hostnames.map((hostname) => `DNS:${hostname}`),
  ].join(",");
  try {
    await fs.writeFile(
      extensionsPath,
      [
        "[server_ext]",
        `subjectAltName=${subjectAltName}`,
        "basicConstraints=critical,CA:FALSE",
        "keyUsage=critical,digitalSignature",
        "extendedKeyUsage=serverAuth",
        "",
      ].join("\n"),
      { encoding: "utf8", mode: 0o600 },
    );
    await execFileAsync(opensslPath, [
      "req",
      "-new",
      "-key",
      paths.serverKey,
      "-subj",
      "/CN=Aiden Agent Local",
      "-out",
      requestPath,
    ]);
    await execFileAsync(opensslPath, [
      "x509",
      "-req",
      "-in",
      requestPath,
      "-CA",
      paths.caCertificate,
      "-CAkey",
      paths.caKey,
      "-set_serial",
      `0x${randomBytes(16).toString("hex")}`,
      "-days",
      String(CERTIFICATE_DAYS),
      "-sha256",
      "-extfile",
      extensionsPath,
      "-extensions",
      "server_ext",
      "-out",
      certificatePath,
    ]);
    await secureFile(certificatePath);
    await fs.rename(certificatePath, paths.serverCertificate);
    await secureFile(paths.serverCertificate);
  } finally {
    await Promise.all([
      fs.rm(requestPath, { force: true }),
      fs.rm(certificatePath, { force: true }),
      fs.rm(extensionsPath, { force: true }),
    ]);
  }
}

export async function loadOrCreateAidenRemoteTlsIdentity(
  options: AidenRemoteTlsIdentityOptions,
): Promise<AidenRemoteTlsIdentity> {
  const opensslPath = await resolveOpensslPath(options.opensslPath);
  const now = options.now ?? new Date();
  const renewBeforeMs = options.renewBeforeMs ?? RENEW_BEFORE_MS;
  if (!path.isAbsolute(options.directory)) {
    throw new Error("Aiden Remote TLS identity directory must be absolute.");
  }
  await fs.mkdir(options.directory, { recursive: true, mode: 0o700 });
  await fs.chmod(options.directory, 0o700);
  const paths = identityPaths(options.directory);

  const hasCa = await assertPairCompleteness(
    paths.caKey,
    paths.caCertificate,
    "certificate authority",
  );
  if (!hasCa) await createCertificateAuthority(paths, opensslPath);

  const hasServer = await assertPairCompleteness(
    paths.serverKey,
    paths.serverCertificate,
    "server",
  );
  if (!hasServer) await createServerKey(paths, opensslPath);

  const [initialCaKey, initialCaCertificate, serverKey, existingServerCertificate] =
    await Promise.all([
      fs.readFile(paths.caKey, "utf8"),
      fs.readFile(paths.caCertificate, "utf8"),
      fs.readFile(paths.serverKey, "utf8"),
      hasServer ? fs.readFile(paths.serverCertificate, "utf8") : Promise.resolve(null),
    ]);
  let caKey = initialCaKey;
  let caCertificate = initialCaCertificate;
  const ca = new X509Certificate(caCertificate);
  if (!ca.ca || keySpkiDigest(caKey) !== spkiDigest(caCertificate)) {
    throw new Error("Aiden Remote certificate authority identity is invalid.");
  }
  if (certificateNeedsRenewal(caCertificate, now, renewBeforeMs)) {
    await issueCertificateAuthorityCertificate(paths, opensslPath);
    caCertificate = await fs.readFile(paths.caCertificate, "utf8");
    caKey = await fs.readFile(paths.caKey, "utf8");
  }

  let certificate = existingServerCertificate;
  if (certificate) {
    try {
      if (keySpkiDigest(serverKey) !== spkiDigest(certificate)) certificate = null;
    } catch {
      certificate = null;
    }
  }
  const hostnames = validatedHostnames(options.hostnames ?? []);
  // A renamed computer reissues the certificate for its new name. The server
  // key is kept, so the SPKI pin paired phones hold does not change.
  if (
    !certificate ||
    certificateNeedsRenewal(certificate, now, renewBeforeMs) ||
    !certificateCoversHostnames(certificate, hostnames)
  ) {
    await issueServerCertificate(options.directory, paths, opensslPath, hostnames);
    certificate = await fs.readFile(paths.serverCertificate, "utf8");
  }

  await Promise.all(Object.values(paths).map(secureFile));
  const parsedCertificate = new X509Certificate(certificate);
  return {
    privateKey: serverKey,
    certificate,
    certificateChain: `${certificate.trim()}\n${caCertificate.trim()}\n`,
    caCertificate,
    serverSpkiSha256: spkiDigest(certificate),
    validUntil: new Date(parsedCertificate.validTo).toISOString(),
  };
}

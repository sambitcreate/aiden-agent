import { closeSync, constants, fstatSync, mkdirSync, mkdtempSync, openSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createHash, X509Certificate } from "node:crypto";

const pkg = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
function readOwnedPublicCertificate(directory, name) {
  const fd = openSync(join(directory, name), constants.O_RDONLY | constants.O_NOFOLLOW);
  try {
    const stat = fstatSync(fd);
    if (!stat.isFile() || stat.size < 1 || stat.size > 65536) throw new Error("Public certificate exceeds diagnostic bounds.");
    return readFileSync(fd);
  } finally { closeSync(fd); }
}
/** Retain only the exact public trust/peer bytes of a failed fixture handshake. */
export function observeQuestionTls(request, ca, context = {}) {
  const requestCa = Buffer.from(ca);
  const evidence = [], result = { directory: null, error: null };
  let socketState = null;
  request.once("socket", socket => {
    const capture = () => {
      try {
        socketState = { reusedSocket: request.reusedSocket === true, sessionReused: socket.isSessionReused(),
          protocol: socket.getProtocol(), remoteAddress: socket.remoteAddress === "127.0.0.1" || socket.remoteAddress === "::1" ? socket.remoteAddress : null,
          remotePort: socket.remotePort };
        let peer = socket.getPeerCertificate(true), bytes = 0; const seen = new Set();
        while (peer?.raw && evidence.length < 8) {
          if (peer.raw.length > 65536 || bytes + peer.raw.length > 262144) break;
          const digest = createHash("sha256").update(peer.raw).digest("hex"); if (seen.has(digest)) break;
          seen.add(digest); evidence.push(Buffer.from(peer.raw)); bytes += peer.raw.length; peer = peer.issuerCertificate;
        }
      } catch { /* The original request error remains authoritative. */ }
    };
    if (socket.secureConnecting === false) capture();
    else socket.prependOnceListener("secure", capture);
  });
  request.on("error", error => {
    if (typeof error.code !== "string" || !/CERT|VERIFY|SSL|TLS/u.test(error.code)) return;
    result.error = error;
    try {
      if (requestCa.length > 65536) return;
      const base = join(pkg, "build/question-tls-failures"); mkdirSync(base, { recursive: true, mode: 0o700 });
      const kept = mkdtempSync(join(base, "request-"));
      writeFileSync(join(kept, "request-ca.pem"), requestCa, { mode: 0o600 });
      if (evidence.length) writeFileSync(join(kept, "request-peer-chain.pem"), evidence.map(raw => new X509Certificate(raw).toString()).join("\n"), { mode: 0o600 });
      const trusted = new X509Certificate(requestCa);
      let disk = null;
      if (typeof context.identityDirectory === "string") {
        try {
          const diskCa = readOwnedPublicCertificate(context.identityDirectory, "ca-certificate.pem");
          const diskLeaf = readOwnedPublicCertificate(context.identityDirectory, "server-certificate.pem");
          writeFileSync(join(kept, "disk-ca.pem"), diskCa, { flag: "wx", mode: 0o600 });
          writeFileSync(join(kept, "disk-leaf.pem"), diskLeaf, { flag: "wx", mode: 0o600 });
          const parsedCa = new X509Certificate(diskCa), parsedLeaf = new X509Certificate(diskLeaf);
          disk = { captured: true, caSha256: createHash("sha256").update(parsedCa.raw).digest("hex"), leafSha256: createHash("sha256").update(parsedLeaf.raw).digest("hex"),
            caSelfSignature: parsedCa.verify(parsedCa.publicKey), leafSignature: parsedLeaf.verify(parsedCa.publicKey) };
        } catch { disk = { captured: false }; }
      }
      const requestContext = {
        ordinal: Number.isSafeInteger(context.ordinal) && context.ordinal > 0 && context.ordinal <= 100000 ? context.ordinal : null,
        method: ["GET", "POST", "PUT", "PATCH", "DELETE"].includes(context.method) ? context.method : null,
        routeClass: ["workspaces", "chats", "chat", "attachments", "turns", "events", "server", "fork"].includes(context.routeClass) ? context.routeClass : null,
      };
      writeFileSync(join(kept, "failure.json"), JSON.stringify({ node: process.version, openssl: process.versions.openssl, code: error.code,
        request: requestContext, socket: socketState, disk,
        requestCaSha256: createHash("sha256").update(trusted.raw).digest("hex"), peerSha256: evidence.map(raw => createHash("sha256").update(raw).digest("hex")),
        caSelfSignature: trusted.verify(trusted.publicKey), leafSignatureWithRequestCa: evidence.length ? new X509Certificate(evidence[0]).verify(trusted.publicKey) : null,
      }, null, 2), { mode: 0o600 });
      result.directory = kept;
      process.stderr.write(`Synthetic question TLS evidence: ${kept}\n`);
    } catch { /* Evidence errors must not replace the handshake failure. */ }
  });
  return result;
}

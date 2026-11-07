import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { createHash, X509Certificate } from "node:crypto";

const pkg = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
/** Retain only the exact public trust/peer bytes of a failed fixture handshake. */
export function observeQuestionTls(request, ca) {
  const evidence = [];
  request.once("socket", socket => {
    const capture = () => {
      try {
        let peer = socket.getPeerCertificate(true); const seen = new Set();
        while (peer?.raw && evidence.length < 8) {
          const digest = createHash("sha256").update(peer.raw).digest("hex"); if (seen.has(digest)) break;
          seen.add(digest); evidence.push(Buffer.from(peer.raw)); peer = peer.issuerCertificate;
        }
      } catch { /* The original request error remains authoritative. */ }
    };
    if (socket.secureConnecting === false) capture();
    else socket.prependOnceListener("secure", capture);
  });
  request.on("error", error => {
    if (typeof error.code !== "string" || !/CERT|VERIFY|SSL|TLS/u.test(error.code)) return;
    try {
      const base = join(pkg, "build/question-tls-failures"); mkdirSync(base, { recursive: true, mode: 0o700 });
      const kept = mkdtempSync(join(base, "request-"));
      writeFileSync(join(kept, "request-ca.pem"), ca, { mode: 0o600 });
      if (evidence.length) writeFileSync(join(kept, "request-peer-chain.pem"), evidence.map(raw => new X509Certificate(raw).toString()).join("\n"), { mode: 0o600 });
      writeFileSync(join(kept, "failure.json"), JSON.stringify({ node: process.version, code: error.code, message: error.message,
        requestCaSha256: createHash("sha256").update(new X509Certificate(ca).raw).digest("hex"), peerSha256: evidence.map(raw => createHash("sha256").update(raw).digest("hex")) }, null, 2), { mode: 0o600 });
      process.stderr.write(`Synthetic question TLS evidence: ${kept}\n`);
    } catch { /* Evidence errors must not replace the handshake failure. */ }
  });
}

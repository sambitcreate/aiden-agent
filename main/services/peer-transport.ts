import https from "node:https";
import type { LookupFunction } from "node:net";
import { checkServerIdentity, type PeerCertificate } from "node:tls";
import { createHash, X509Certificate } from "node:crypto";
import { TextDecoder } from "node:util";
import { createGunzip, type Gunzip } from "node:zlib";
import {
  AIDEN_REMOTE_ERROR_CODES,
  assertAidenRemoteEndpoint,
  parseAidenRemoteJson,
} from "./aiden-remote-protocol.js";

export interface PeerTrust {
  endpoint: string;
  serverSpkiSha256: string;
  caCertificateDerBase64?: string;
}

export interface PeerRequest {
  method?: "GET" | "POST" | "PATCH" | "DELETE";
  path: string;
  credential?: string;
  body?: unknown;
  idempotencyKey?: string;
  revision?: string;
  signal?: AbortSignal;
  /** Overrides the 30 s JSON deadline, e.g. for a simulator boot. Capped at `MAX_PEER_TIMEOUT_MS`. */
  timeoutMs?: number;
  /**
   * Raises the 1 MiB JSON request cap for an endpoint that accepts more, such
   * as an attachment upload. Capped at `MAX_PEER_UPLOAD_BYTES`.
   */
  maxBodyBytes?: number;
  /**
   * Revision 50 (`attachments:raw`): a picture sent as its own bytes instead
   * of `body`, with its percent-encoded name in `Aiden-Attachment-Name`.
   */
  rawBody?: PeerRawBody;
  /** SSE resume cursor sent as `Last-Event-ID`. */
  lastEventId?: string;
  /** Conditional GET validator sent as `If-None-Match`. */
  ifNoneMatch?: string;
  runCheckpoint?: boolean;
  /**
   * Streams only: called once the host accepted the stream, before any frame.
   * A resumed feed may legitimately send nothing until something changes.
   */
  onOpen?(): void;
  /**
   * Streams only: called inside `frameBoundary` on every completed SSE frame
   * and heartbeat comment.
   */
  onActivity?(): void;
}

/** A picture upload's bytes (revision 50). */
export interface PeerRawBody {
  contentType: "image/png" | "image/jpeg";
  /** `encodeAidenRemoteAttachmentName` of the file name. */
  encodedName: string;
  data: Buffer;
}

/** How a stream ended without an error: the host closed it, or the 5-minute session cap fired. */
export interface PeerStreamEnd {
  reason: "eof" | "capped";
}

/** A bounded binary body, e.g. an attachment image. */
export interface PeerBinary {
  mimeType: string;
  data: Buffer;
}

/** Structured result for a JSON request, carrying ETag and 304 revalidation state. */
export type PeerJsonResponse =
  | { notModified: true; etag?: string }
  | { notModified: false; value: unknown; etag?: string; bytes: number };

const MAX_JSON_BYTES = 1_048_576;
const MAX_FRAME_BYTES = 1_048_576;
const MAX_ERROR_BYTES = 16_384;
const GUNZIP_CHUNK_BYTES = 16_384;
export const MAX_PEER_BINARY_BYTES = 8 * 1024 * 1024;
/** The largest request body any host endpoint accepts: an attachment upload. */
export const MAX_PEER_UPLOAD_BYTES = 12 * 1024 * 1024;
const DEADLINE_MS = 30_000;
export const MAX_PEER_TIMEOUT_MS = 240_000;
/** A single SSE connection never outlives this; callers resume from their cursor. */
export const PEER_STREAM_SESSION_MS = 300_000;
const PEER_IDENTITY_ERROR = "ERR_AIDEN_PEER_IDENTITY";
/** TLS failures that mean the peer presented a different identity, not that it was unreachable. */
const IDENTITY_TLS_CODES = new Set([
  PEER_IDENTITY_ERROR,
  "ERR_TLS_CERT_ALTNAME_INVALID",
  "UNABLE_TO_VERIFY_LEAF_SIGNATURE",
  "SELF_SIGNED_CERT_IN_CHAIN",
  "DEPTH_ZERO_SELF_SIGNED_CERT",
  "UNABLE_TO_GET_ISSUER_CERT",
  "UNABLE_TO_GET_ISSUER_CERT_LOCALLY",
  "CERT_SIGNATURE_FAILURE",
]);

/** True for TLS failures that mean a different identity, not an unreachable peer. */
export function isPeerIdentityTlsError(error: unknown): boolean {
  const code = (error as { code?: unknown } | null)?.code;
  return typeof code === "string" && IDENTITY_TLS_CODES.has(code);
}

/** The `sha256/<base64>` pin of a DER certificate's subject public key. */
export function peerSpkiFingerprint(certificateDer: Buffer): string {
  const key = new X509Certificate(certificateDer).publicKey.export({
    type: "spki",
    format: "der",
  });
  return `sha256/${createHash("sha256").update(key).digest("base64")}`;
}

export function identityError(message: string): Error {
  return Object.assign(new Error(message), { code: PEER_IDENTITY_ERROR });
}

const MAX_CA_PEM_CACHE_ENTRIES = 64;
const MAX_CA_DER_BASE64_LENGTH = 8192;
const caPemCache = new Map<string, string>();

function cacheCaPem(caCertificateDerBase64: string, pem: string): string {
  if (caCertificateDerBase64.length <= MAX_CA_DER_BASE64_LENGTH) {
    if (caPemCache.has(caCertificateDerBase64)) caPemCache.delete(caCertificateDerBase64);
    else if (caPemCache.size >= MAX_CA_PEM_CACHE_ENTRIES) {
      const oldest = caPemCache.keys().next().value;
      if (oldest !== undefined) caPemCache.delete(oldest);
    }
    caPemCache.set(caCertificateDerBase64, pem);
  }
  return pem;
}

function peerCaPem(caCertificateDerBase64: string): string {
  const cached = caPemCache.get(caCertificateDerBase64);
  if (cached !== undefined) {
    if (caPemCache.size > 1) {
      caPemCache.delete(caCertificateDerBase64);
      caPemCache.set(caCertificateDerBase64, cached);
    }
    return cached;
  }
  const pem = new X509Certificate(Buffer.from(caCertificateDerBase64, "base64")).toString();
  return cacheCaPem(caCertificateDerBase64, pem);
}

/** Pinned TLS for one paired installation: the CA when given, and always the SPKI fingerprint. */
export function peerTlsOptions(trust: PeerTrust): {
  rejectUnauthorized: true;
  ca?: string;
  checkServerIdentity(hostname: string, certificate: PeerCertificate): Error | undefined;
} {
  return {
    rejectUnauthorized: true,
    ...(trust.caCertificateDerBase64
      ? {
          ca: peerCaPem(trust.caCertificateDerBase64),
        }
      : {}),
    checkServerIdentity: (hostname, certificate) => {
      const invalid = checkServerIdentity(hostname, certificate);
      if (invalid) return invalid;
      try {
        if (peerSpkiFingerprint(certificate.raw) !== trust.serverSpkiSha256)
          return identityError("Server identity changed.");
      } catch {
        return identityError("Invalid server identity.");
      }
      return undefined;
    },
  };
}

const MAX_STREAM_BYTES = 16 * MAX_FRAME_BYTES;
const MAX_STREAM_FRAMES = 16_384;
const BYTE_LF = 10;
const BYTE_CR = 13;

/**
 * Linear byte scanner; each input byte is visited once, including one-byte trickles.
 *
 * The byte and frame budget is rolling: it bounds what arrives between two
 * frames that carry an SSE `id`, i.e. heartbeats and id-less partial snapshot
 * chunks a reader may have to hold. A committed frame releases it, so a
 * long-lived feed is limited by its session cap rather than its lifetime volume.
 */
export class PeerEventFrames {
  private buffer = Buffer.allocUnsafe(MAX_FRAME_BYTES + 4);
  private length = 0;
  private previousLf = false;
  private betweenCr = false;
  private total = 0;
  private frames = 0;
  private decoder = new TextDecoder("utf-8", { fatal: true });
  push(chunk: Buffer, onFrame: (frame: string) => void, onBoundary: () => void): void {
    const chunkLength = chunk.length;
    let offset = 0;
    while (offset < chunkLength) {
      const remaining = chunkLength - offset;
      const lfIndex =
        remaining === 1
          ? chunk[offset] === BYTE_LF
            ? offset
            : -1
          : chunk.indexOf(BYTE_LF, offset);
      if (lfIndex === -1) {
        const totalRoom = MAX_STREAM_BYTES - this.total;
        const frameRoom = this.buffer.length - this.length;
        if (remaining > totalRoom || remaining > frameRoom) {
          throw new Error(
            totalRoom <= frameRoom ? "Stream byte budget exceeded." : "Frame too large.",
          );
        }
        this.total += remaining;
        if (remaining === 1) {
          const byte = chunk[offset]!;
          this.buffer[this.length++] = byte;
          if (byte === BYTE_CR && this.previousLf && !this.betweenCr) {
            this.betweenCr = true;
          } else {
            this.previousLf = false;
            this.betweenCr = false;
          }
        } else {
          chunk.copy(this.buffer, this.length, offset, chunkLength);
          this.length += remaining;
          this.previousLf = false;
          this.betweenCr = false;
        }
        return;
      }

      const gap = lfIndex - offset;
      const span = gap + 1;
      const totalRoom = MAX_STREAM_BYTES - this.total;
      const frameRoom = this.buffer.length - this.length;
      if (span > totalRoom || span > frameRoom) {
        throw new Error(
          totalRoom <= frameRoom ? "Stream byte budget exceeded." : "Frame too large.",
        );
      }

      const isBoundary =
        gap === 0
          ? this.previousLf
          : gap === 1 && this.previousLf && !this.betweenCr && chunk[offset] === BYTE_CR;

      this.total += span;
      if (span === 1) {
        this.buffer[this.length++] = BYTE_LF;
      } else {
        chunk.copy(this.buffer, this.length, offset, lfIndex + 1);
        this.length += span;
      }
      offset = lfIndex + 1;

      if (isBoundary) {
        if (++this.frames > MAX_STREAM_FRAMES) throw new Error("Stream frame budget exceeded.");
        let frameEnd = this.length - 2;
        if (this.buffer[frameEnd] === BYTE_CR) frameEnd -= 1;
        if (frameEnd > 0 && this.buffer[frameEnd - 1] === BYTE_CR) frameEnd -= 1;
        const frame = frameEnd === 0 ? "" : this.decoder.decode(this.buffer.subarray(0, frameEnd));
        if (frameEnd > MAX_FRAME_BYTES && Buffer.byteLength(frame) > MAX_FRAME_BYTES) {
          throw new Error("Frame too large.");
        }
        this.length = 0;
        this.previousLf = false;
        this.betweenCr = false;
        onBoundary();
        if (frame) {
          let hasNonComment = false;
          let hasId = false;
          let lineStart = 0;
          while (true) {
            const first = frame.charCodeAt(lineStart);
            if (first !== 58) {
              hasNonComment = true;
              if (
                !hasId &&
                first === 105 &&
                frame.charCodeAt(lineStart + 1) === 100 &&
                frame.charCodeAt(lineStart + 2) === 58
              ) {
                hasId = true;
                break;
              }
            }
            const nextLf = frame.indexOf("\n", lineStart);
            if (nextLf === -1) break;
            lineStart = nextLf + 1;
          }
          if (hasNonComment) {
            onFrame(frame);
            if (hasId) {
              this.total = 0;
              this.frames = 0;
            }
          }
        }
      } else {
        this.previousLf = true;
        this.betweenCr = false;
      }
    }
  }
  end(): void {
    if (this.length) throw new Error("Incomplete SSE frame.");
  }
}

/** Sanitized fields of a host error envelope that callers may branch on. */
export interface PeerRemoteError {
  code: string;
  retryable: boolean;
  /** The host's own one-line explanation, bounded and stripped of control characters. */
  message?: string;
  details?: {
    decision?: "allow" | "deny";
    outcome?: "answered" | "expired";
    resolvedAt?: string;
    currentRevision?: string;
    /** A rate-limited host's hint, in whole seconds (1 to 3600). */
    retryAfterSeconds?: number;
  };
}

export type PeerTransportErrorCode =
  | "unavailable"
  | "invalid_response"
  | "authentication_required"
  | "request_failed"
  | "identity_changed"
  | "unsupported_protocol";

/** Only fixed categories leave the transport, never OS messages or endpoint text. */
export type PeerConnectionFailure =
  | "timeout"
  | "dns"
  | "refused"
  | "network"
  | "tls"
  | "unreachable"
  | "invalid_response";

export function peerConnectionFailure(error: unknown): PeerConnectionFailure {
  if (isPeerIdentityTlsError(error)) return "tls";
  const code = (error as { code?: unknown } | null)?.code;
  if (code === "ENOTFOUND" || code === "EAI_AGAIN") return "dns";
  if (code === "ECONNREFUSED") return "refused";
  if (code === "ETIMEDOUT" || code === "ESOCKETTIMEDOUT") return "timeout";
  if (code === "ENETUNREACH" || code === "EHOSTUNREACH" || code === "ENETDOWN") return "network";
  if (
    typeof code === "string" &&
    (code.startsWith("ERR_TLS_") || code.startsWith("ERR_SSL_") || code.startsWith("CERT_"))
  )
    return "tls";
  return "unreachable";
}

/** Main-process provenance for `identity_changed`: TLS handshake/pin vs authenticated `/server` `instanceId`. */
export type PeerIdentityErrorSource = "tls" | "instance";

export interface PeerTransportErrorOptions {
  identitySource?: PeerIdentityErrorSource;
  /**
   * Main-process recovery disposition set by `PeerHostRegistry` after checking
   * whether a `"tls"` identity failure occurred on a saved private-CA `.local` LAN route.
   */
  retryableIdentity?: boolean;
}

export class PeerTransportError extends Error {
  readonly identitySource?: PeerIdentityErrorSource;
  readonly retryableIdentity?: boolean;

  constructor(
    readonly code: PeerTransportErrorCode,
    readonly status?: number,
    readonly remote?: PeerRemoteError,
    readonly failure?: PeerConnectionFailure,
    options?: PeerTransportErrorOptions,
  ) {
    super(
      code === "authentication_required"
        ? "Pair this device again to reconnect."
        : code === "identity_changed"
          ? "The other device's identity changed. Pair it again."
          : code === "unsupported_protocol"
            ? "The other device runs an incompatible Aiden version."
            : code === "request_failed" && remote?.message
              ? remote.message
              : "The other device could not complete this request.",
    );
    if (options?.identitySource !== undefined) this.identitySource = options.identitySource;
    if (options?.retryableIdentity !== undefined)
      this.retryableIdentity = options.retryableIdentity;
  }

  withRetryableIdentity(retryable: boolean): PeerTransportError {
    if (this.retryableIdentity === retryable) return this;
    return new PeerTransportError(this.code, this.status, this.remote, this.failure, {
      ...(this.identitySource === undefined ? {} : { identitySource: this.identitySource }),
      retryableIdentity: retryable,
    });
  }
}

/** Parse a bounded `{error:{code,...}}` envelope; anything else yields no remote detail. */
export function parsePeerErrorEnvelope(text: string): PeerRemoteError | undefined {
  try {
    const value = parseAidenRemoteJson(text, "peer error") as {
      error?: Record<string, unknown>;
    };
    const error = value?.error;
    if (!error || typeof error !== "object") return undefined;
    const code = error.code;
    if (typeof code !== "string" || !(AIDEN_REMOTE_ERROR_CODES as readonly string[]).includes(code))
      return undefined;
    const raw =
      error.details && typeof error.details === "object"
        ? (error.details as Record<string, unknown>)
        : {};
    const details: NonNullable<PeerRemoteError["details"]> = {};
    if (raw.decision === "allow" || raw.decision === "deny") details.decision = raw.decision;
    if (raw.outcome === "answered" || raw.outcome === "expired") details.outcome = raw.outcome;
    for (const key of ["resolvedAt", "currentRevision"] as const) {
      const field = raw[key];
      if (typeof field === "string" && /^[\x21-\x7e]{1,128}$/u.test(field)) details[key] = field;
    }
    const retryAfter = raw.retryAfterSeconds;
    if (
      typeof retryAfter === "number" &&
      Number.isSafeInteger(retryAfter) &&
      retryAfter >= 1 &&
      retryAfter <= 3600
    )
      details.retryAfterSeconds = retryAfter;
    const message =
      typeof error.message === "string"
        ? error.message
            .replace(/[\p{Cc}\p{Cf}]+/gu, " ")
            .replace(/\s+/gu, " ")
            .trim()
        : "";
    return {
      code,
      retryable: error.retryable === true,
      ...(message && message.length <= 300 ? { message } : {}),
      ...(Object.keys(details).length ? { details } : {}),
    };
  } catch {
    return undefined;
  }
}

/** Map a non-2xx status and its parsed envelope to a typed transport error. */
export function peerStatusError(
  status: number,
  remote: PeerRemoteError | undefined,
): PeerTransportError {
  // A 403 for a single capability is an answer, not a lost credential.
  const authFailure =
    status === 401 ||
    (status === 403 &&
      remote?.code !== "capability_denied" &&
      remote?.code !== "git_capability_denied");
  return new PeerTransportError(
    authFailure ? "authentication_required" : "request_failed",
    status,
    remote,
  );
}

/** A pinned keep-alive agent for one paired installation. */
export function createPeerAgent(trust: PeerTrust): https.Agent {
  return new https.Agent({
    keepAlive: true,
    keepAliveMsecs: 15_000,
    maxSockets: 32,
    maxFreeSockets: 4,
    scheduling: "lifo",
    ...peerTlsOptions(trust),
  });
}

export function validatePeerTrust(trust: PeerTrust): PeerTrust {
  assertAidenRemoteEndpoint(trust.endpoint);
  if (!/^sha256\/[A-Za-z0-9+/]{43}=$/u.test(trust.serverSpkiSha256)) {
    throw new Error("Invalid server identity.");
  }
  if (trust.caCertificateDerBase64 !== undefined) {
    if (
      trust.caCertificateDerBase64.length > MAX_CA_DER_BASE64_LENGTH ||
      !/^[A-Za-z0-9+/]+={0,2}$/u.test(trust.caCertificateDerBase64)
    ) {
      throw new Error("Invalid server trust certificate.");
    }
    const cert = new X509Certificate(Buffer.from(trust.caCertificateDerBase64, "base64"));
    if (!cert.ca) throw new Error("Server trust certificate must be a CA.");
    cacheCaPem(trust.caCertificateDerBase64, cert.toString());
  }
  return { ...trust };
}

/** Route fragments must not escape the fixed API prefix or introduce another authority. */
export function peerRequestUrl(endpoint: string, route: string): URL {
  assertAidenRemoteEndpoint(endpoint);
  if (
    route.length > 4096 ||
    !route.startsWith("/") ||
    route.startsWith("//") ||
    /[\\#\r\n]/u.test(route)
  ) {
    throw new Error("Invalid peer operation path.");
  }
  const result = new URL(`${endpoint}${route}`);
  const base = new URL(endpoint);
  if (result.origin !== base.origin || !result.pathname.startsWith(`${base.pathname}/`)) {
    throw new Error("Peer operation escaped its API endpoint.");
  }
  return result;
}

type ReadMode = "json" | "events" | "binary";

function parseResponseEtag(header: string | undefined): string | undefined {
  const trimmed = header?.trim();
  if (!trimmed || trimmed.length > 256 || !/^[\x20-\x7e]+$/u.test(trimmed)) return undefined;
  return trimmed;
}

function headers(input: PeerRequest, mode: ReadMode): Record<string, string> {
  const result: Record<string, string> = {
    "Aiden-Protocol-Version": "1",
    Accept:
      mode === "events"
        ? "text/event-stream"
        : mode === "binary"
          ? "image/png, image/jpeg"
          : "application/json",
    "Accept-Encoding": mode === "json" ? "gzip" : "identity",
  };
  if (input.credential !== undefined) {
    if (!/^[A-Za-z0-9_-]{32,256}$/u.test(input.credential))
      throw new Error("Invalid peer credential.");
    result.Authorization = `Bearer ${input.credential}`;
  }
  if (input.runCheckpoint) result["Aiden-Run-Checkpoint"] = "1";
  for (const [name, value] of [
    ["Idempotency-Key", input.idempotencyKey],
    ["If-Match", input.revision],
    ["Last-Event-ID", input.lastEventId],
  ] as const) {
    if (value !== undefined) {
      if (!/^[\x21-\x7e]{1,128}$/u.test(value)) throw new Error("Invalid peer operation metadata.");
      result[name] = value;
    }
  }
  if (input.ifNoneMatch !== undefined) {
    if (!/^[\x20-\x7e]{1,256}$/u.test(input.ifNoneMatch) || input.ifNoneMatch.trim().length === 0)
      throw new Error("Invalid peer operation metadata.");
    result["If-None-Match"] = input.ifNoneMatch;
  }
  return result;
}

/** Main-process transport. Redirects are rejected; neither cookies nor default browser sessions are used. */
export class PeerTransport {
  readonly trust: PeerTrust;
  private readonly agent: https.Agent | undefined;
  private readonly lookup: LookupFunction | undefined;
  private readonly tlsOptions: ReturnType<typeof peerTlsOptions>;
  constructor(
    trust: PeerTrust,
    options: {
      agent?: https.Agent;
      /**
       * Resolves the endpoint's host for new connections. TLS still verifies
       * the endpoint's own name, so this changes only where a socket goes.
       */
      lookup?: LookupFunction;
    } = {},
  ) {
    this.trust = validatePeerTrust(trust);
    this.agent = options.agent;
    this.lookup = options.lookup;
    this.tlsOptions = peerTlsOptions(this.trust);
  }

  private async read(
    input: PeerRequest,
    mode: ReadMode,
    onFrame?: (frame: string) => void,
  ): Promise<unknown> {
    const streaming = mode === "events";
    const target = peerRequestUrl(this.trust.endpoint, input.path);
    const requestHeaders = headers(input, mode);
    const raw = input.rawBody;
    if (
      raw &&
      (input.body !== undefined ||
        (raw.contentType !== "image/png" && raw.contentType !== "image/jpeg") ||
        !/^[A-Za-z0-9%._~-]{1,2048}$/u.test(raw.encodedName) ||
        raw.data.length === 0)
    )
      throw new Error("Invalid peer picture upload.");
    const body = raw
      ? raw.data
      : input.body === undefined
        ? undefined
        : Buffer.from(JSON.stringify(input.body));
    const maxBodyBytes = Math.min(input.maxBodyBytes ?? MAX_JSON_BYTES, MAX_PEER_UPLOAD_BYTES);
    if (body && body.length > maxBodyBytes) throw new Error("Peer request is too large.");
    if (body) {
      requestHeaders["Content-Type"] = raw?.contentType ?? "application/json";
      requestHeaders["Content-Length"] = String(body.length);
    }
    if (raw) requestHeaders["Aiden-Attachment-Name"] = raw.encodedName;
    if (input.signal?.aborted) throw new PeerTransportError("unavailable");
    const deadlineMs =
      !streaming && input.timeoutMs !== undefined
        ? Math.min(Math.max(1, Math.floor(input.timeoutMs)), MAX_PEER_TIMEOUT_MS)
        : DEADLINE_MS;
    return new Promise((resolve, reject) => {
      let settled = false;
      let deadline: ReturnType<typeof setTimeout> | undefined;
      let sessionDeadline: ReturnType<typeof setTimeout> | undefined;
      let activeGunzip: Gunzip | undefined;
      const finish = (error?: Error, value?: unknown) => {
        if (settled) return;
        settled = true;
        clearTimeout(deadline);
        clearTimeout(sessionDeadline);
        input.signal?.removeEventListener("abort", abort);
        if (error) reject(error);
        else resolve(value);
      };
      const request = https.request(
        target,
        {
          method: input.method ?? "GET",
          headers: requestHeaders,
          ...(this.agent ? { agent: this.agent } : { agent: false }),
          ...(this.lookup ? { lookup: this.lookup } : {}),
          ...this.tlsOptions,
        },
        (response) => {
          const status = response.statusCode ?? 0;
          const destroyGunzip = () => {
            if (!activeGunzip) return;
            response.unpipe(activeGunzip);
            activeGunzip.destroy();
          };
          const fail = (error: Error) => {
            finish(error);
            destroyGunzip();
            response.destroy();
            request.destroy();
          };
          const mime = response.headers["content-type"]?.split(";")[0]?.trim();
          const rawEncoding = response.headers["content-encoding"]?.trim().toLowerCase();
          const gzipped = rawEncoding === "gzip" || rawEncoding === "x-gzip";
          if (rawEncoding && rawEncoding !== "identity" && (!gzipped || mode !== "json")) {
            fail(new PeerTransportError("invalid_response", status));
            return;
          }
          const etag = mode === "json" ? parseResponseEtag(response.headers.etag) : undefined;
          if (mode === "json" && status === 304) {
            if (input.ifNoneMatch === undefined) {
              fail(new PeerTransportError("invalid_response", 304));
              return;
            }
            response.resume();
            finish(undefined, {
              notModified: true,
              ...(etag === undefined ? {} : { etag }),
            } satisfies PeerJsonResponse);
            return;
          }
          if (status < 200 || status >= 300) {
            // Read a bounded JSON error envelope so callers can tell answered refusals apart.
            if (mime !== "application/json") {
              fail(peerStatusError(status, undefined));
              return;
            }
            // Node's streaming createGunzip ignores maxOutputLength; enforce MAX_ERROR_BYTES
            // per 16 KiB inflate chunk below and unpipe/destroy immediately on overflow.
            const errorSource = gzipped
              ? createGunzip({ chunkSize: GUNZIP_CHUNK_BYTES })
              : response;
            if (gzipped) {
              activeGunzip = errorSource as Gunzip;
              response.pipe(errorSource as Gunzip);
            }
            const chunks: Buffer[] = [];
            let size = 0;
            errorSource.on("data", (chunk: Buffer) => {
              if (settled) return;
              size += chunk.length;
              if (size > MAX_ERROR_BYTES) fail(peerStatusError(status, undefined));
              else chunks.push(chunk);
            });
            errorSource.on("end", () =>
              finish(
                peerStatusError(
                  status,
                  parsePeerErrorEnvelope(Buffer.concat(chunks).toString("utf8")),
                ),
              ),
            );
            if (gzipped) {
              errorSource.on("error", () => fail(peerStatusError(status, undefined)));
            }
            response.on("error", () => fail(peerStatusError(status, undefined)));
            response.once("close", () => {
              if (!response.complete) fail(peerStatusError(status, undefined));
            });
            return;
          }
          const binaryMime = mime === "image/png" || mime === "image/jpeg";
          if (
            status !== 204 &&
            (mode === "binary"
              ? !binaryMime
              : mime !== (streaming ? "text/event-stream" : "application/json"))
          ) {
            fail(new PeerTransportError("invalid_response", status));
            return;
          }
          const frames = streaming ? new PeerEventFrames() : undefined;
          const resetDeadline = () => {
            clearTimeout(deadline);
            deadline = setTimeout(timedOut, DEADLINE_MS);
          };
          const frameBoundary = () => {
            resetDeadline();
            try {
              input.onActivity?.();
            } catch {
              // An observer must not break the stream.
            }
          };
          if (streaming) {
            // The quiet time before the first frame starts once the stream is accepted,
            // so a slow connect does not shorten it.
            resetDeadline();
            try {
              input.onOpen?.();
            } catch {
              // An observer must not break the stream.
            }
          }
          // Node's streaming createGunzip ignores maxOutputLength; enforce MAX_JSON_BYTES
          // per 16 KiB inflate chunk below and unpipe/destroy immediately on overflow.
          const bodySource =
            gzipped && status !== 204 ? createGunzip({ chunkSize: GUNZIP_CHUNK_BYTES }) : response;
          if (gzipped && status !== 204) {
            activeGunzip = bodySource as Gunzip;
            response.pipe(bodySource as Gunzip);
          }
          const decoder = new TextDecoder("utf-8", { fatal: true });
          const binary: Buffer[] = [];
          let text = "";
          let bytes = 0;
          bodySource.on("data", (chunk: Buffer) => {
            if (settled) return;
            try {
              bytes += chunk.length;
              if (mode === "json" && bytes > MAX_JSON_BYTES) throw new Error("Response too large.");
              if (mode === "binary") {
                if (bytes > MAX_PEER_BINARY_BYTES) throw new Error("Response too large.");
                binary.push(chunk);
              } else if (frames && onFrame) {
                frames.push(chunk, onFrame, frameBoundary);
              } else text += decoder.decode(chunk, { stream: true });
            } catch {
              fail(new PeerTransportError("invalid_response", status));
            }
          });
          bodySource.on("end", () => {
            try {
              if (mode === "binary") {
                if (status === 204 || !mime) throw new Error("Empty binary body.");
                finish(undefined, {
                  mimeType: mime,
                  data: Buffer.concat(binary),
                } satisfies PeerBinary);
                return;
              }
              text += decoder.decode();
              frames?.end();
              finish(
                undefined,
                streaming
                  ? ({ reason: "eof" } satisfies PeerStreamEnd)
                  : ({
                      notModified: false,
                      value:
                        status === 204 ? undefined : parseAidenRemoteJson(text, "peer response"),
                      ...(etag === undefined ? {} : { etag }),
                      bytes,
                    } satisfies PeerJsonResponse),
              );
            } catch {
              fail(new PeerTransportError("invalid_response", status));
            }
          });
          if (gzipped && status !== 204) {
            bodySource.on("error", () => fail(new PeerTransportError("invalid_response", status)));
          }
          response.on("error", () => {
            destroyGunzip();
            finish(new PeerTransportError("unavailable"));
          });
          response.once("close", () => {
            if (!response.complete) {
              destroyGunzip();
              finish(new PeerTransportError("unavailable"));
            }
          });
        },
      );
      const abort = () => {
        finish(new PeerTransportError("unavailable"));
        activeGunzip?.destroy();
        request.destroy();
      };
      const capped = () => {
        // The cap is a scheduled end, not a failure: the caller resumes from its cursor.
        finish(undefined, { reason: "capped" } satisfies PeerStreamEnd);
        activeGunzip?.destroy();
        request.destroy();
      };
      input.signal?.addEventListener("abort", abort, { once: true });
      const timedOut = () => {
        finish(new PeerTransportError("unavailable", undefined, undefined, "timeout"));
        activeGunzip?.destroy();
        request.destroy();
      };
      request.on("error", (error: Error & { code?: unknown }) => {
        const identity = isPeerIdentityTlsError(error);
        finish(
          new PeerTransportError(
            identity ? "identity_changed" : "unavailable",
            undefined,
            undefined,
            peerConnectionFailure(error),
            identity ? { identitySource: "tls" } : undefined,
          ),
        );
      });
      request.setTimeout(streaming ? 60_000 : deadlineMs, timedOut);
      deadline = setTimeout(timedOut, deadlineMs);
      if (streaming) sessionDeadline = setTimeout(capped, PEER_STREAM_SESSION_MS);
      request.end(body);
    });
  }

  jsonResponse(input: PeerRequest): Promise<PeerJsonResponse> {
    return this.read(input, "json") as Promise<PeerJsonResponse>;
  }
  async json(input: PeerRequest): Promise<unknown> {
    const result = await this.jsonResponse(input);
    if (result.notModified) throw new PeerTransportError("invalid_response", 304);
    return result.value;
  }
  binary(input: PeerRequest): Promise<PeerBinary> {
    return this.read(input, "binary") as Promise<PeerBinary>;
  }
  events(input: PeerRequest, onFrame: (frame: string) => void): Promise<PeerStreamEnd> {
    return this.read(input, "events", onFrame) as Promise<PeerStreamEnd>;
  }
}

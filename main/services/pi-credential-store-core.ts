import * as fs from "fs/promises";
import type { BigIntStats } from "fs";
import * as path from "path";
import { createHash, randomUUID } from "crypto";
import type {
  AuthOperationOptions,
  Credential,
  CredentialInfo,
  CredentialStore,
} from "@earendil-works/pi-ai";
import { readRegularUtf8File } from "./regular-file-read.js";
import { syncDirectory } from "./durable-fs.js";

type MaybePromise<T> = T | Promise<T>;

export interface CredentialCipher {
  isEncryptionAvailable(): MaybePromise<boolean>;
  encryptString(value: string): MaybePromise<Buffer>;
  decryptString(value: Buffer): MaybePromise<string>;
}

interface StoredCredential {
  type: Credential["type"];
  ciphertext: string;
}

interface CredentialDocument {
  version: 1;
  entries: Record<string, StoredCredential>;
  /** Collision recovery only; never exposed as an active credential. */
  retiredAzureCredential?: StoredCredential;
}

interface EncryptedPiCredentialStoreOptions {
  filePath(): MaybePromise<string>;
  cipher: CredentialCipher;
  /** Optional diagnostics hook used to make lock-order tests deterministic. */
  onLockQueued?(scope: string): void;
  /** A committed write stays successful when directory fsync is unsupported. */
  onDurabilityWarning?(error: Error): void;
  syncDirectory?(directory: string): Promise<void>;
  /** Runs around every publication; `grantChanged` is false for an in-place OAuth refresh. */
  beforeWritePublish?(change: PiCredentialWriteChange): void;
  afterWritePublish?(change: PiCredentialWriteChange): void;
}

export interface PiCredentialWriteChange {
  readonly grantChanged: boolean;
  /** The stored id being written or deleted; null for whole-document migrations. */
  readonly providerId: string | null;
}

/**
 * Aiden-internal slots (image-generation keys, the Model Pad key, ...) never
 * authorize a Bot's inference provider, so writing them must not fence Bot
 * runtime authority.
 */
export const PI_CREDENTIAL_INTERNAL_PREFIX = "aiden-internal:";

/** True when a credential publication should invalidate running Bot turns. */
export function piCredentialChangeFencesBotAuthority(change: PiCredentialWriteChange): boolean {
  if (!change.grantChanged) return false;
  return !(change.providerId?.startsWith(PI_CREDENTIAL_INTERNAL_PREFIX) ?? false);
}

/**
 * OAuth fields that rotate on every refresh (or, for Copilot, are refreshed
 * catalog metadata) rather than describing the signed-in grant.
 */
const VOLATILE_OAUTH_FIELDS = new Set(["access", "refresh", "expires", "availableModelIds"]);

/**
 * The non-secret-bearing part of a stored credential that identifies the
 * grant. API keys are their whole credential. OAuth logins keep only stable
 * metadata (account id, enterprise URL, client id, scopes, ...), so a token
 * refresh keeps the same identity while signing out or into a different
 * account changes it.
 */
export function piCredentialGrantIdentity(credential: Credential): unknown {
  if (credential.type !== "oauth") return credential;
  return Object.fromEntries(
    Object.entries(credential)
      .filter(([key]) => !VOLATILE_OAUTH_FIELDS.has(key))
      .sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0)),
  );
}

/**
 * Aiden-owned id stamped on every explicit OAuth sign-in. Token-only OAuth
 * credentials (Anthropic, xAI, Kimi) carry no account field, so without it a
 * sign-in to a different account would look like the same grant.
 */
const AIDEN_GRANT_ID_FIELD = "aidenGrantId";

/** The credential an explicit sign-in commits: a fresh grant even if it looks like the old one. */
export function piCredentialWithFreshGrant(credential: Credential): Credential {
  if (credential.type !== "oauth") return credential;
  return { ...credential, [AIDEN_GRANT_ID_FIELD]: randomUUID() } as Credential;
}

/** A refresh rebuilds the credential from scratch; keep the grant id it replaced. */
function carryPiCredentialGrant(current: Credential | undefined, next: Credential): Credential {
  if (current?.type !== "oauth" || next.type !== "oauth") return next;
  const grantId = (current as Record<string, unknown>)[AIDEN_GRANT_ID_FIELD];
  if (typeof grantId !== "string" || AIDEN_GRANT_ID_FIELD in next) return next;
  return { ...next, [AIDEN_GRANT_ID_FIELD]: grantId } as Credential;
}

function samePiCredentialGrant(
  left: Credential | undefined,
  right: Credential | undefined,
): boolean {
  if (left === undefined || right === undefined) return left === right;
  return (
    JSON.stringify(piCredentialGrantIdentity(left)) ===
    JSON.stringify(piCredentialGrantIdentity(right))
  );
}

class AsyncMutex {
  private tail: Promise<void> = Promise.resolve();

  async run<T>(operation: () => Promise<T>, onQueued?: () => void): Promise<T> {
    const previous = this.tail;
    let release!: () => void;
    this.tail = new Promise<void>((resolve) => {
      release = resolve;
    });
    onQueued?.();
    await previous;
    try {
      return await operation();
    } finally {
      release();
    }
  }
}

/** Cancel callers promptly without releasing locks held by unfinished work. */
function credentialOperation<T>(
  options: AuthOperationOptions | undefined,
  operation: (beginPublication: () => void) => Promise<T>,
): Promise<T> {
  const signal = options?.signal;
  if (!signal) return operation(() => undefined);
  return new Promise<T>((resolve, reject) => {
    const abort = (): void => reject(signal.reason);
    if (signal.aborted) {
      abort();
      return;
    }
    signal.addEventListener("abort", abort, { once: true });
    const beginPublication = (): void => {
      signal.throwIfAborted();
      // Atomic rename is the point of no return. Its result, including any
      // persistence failure, must win over cancellation from this point on.
      signal.removeEventListener("abort", abort);
    };
    void Promise.resolve()
      .then(() => {
        signal.throwIfAborted();
        return operation(beginPublication);
      })
      .then(
        (value) => {
          signal.removeEventListener("abort", abort);
          resolve(value);
        },
        (error: unknown) => {
          signal.removeEventListener("abort", abort);
          reject(error);
        },
      );
  });
}

/** Aiden is single-instance; share locks across every store object in that process. */
const sharedMutexes = new Map<string, AsyncMutex>();

function sharedMutex(key: string): AsyncMutex {
  let mutex = sharedMutexes.get(key);
  if (!mutex) {
    mutex = new AsyncMutex();
    sharedMutexes.set(key, mutex);
  }
  return mutex;
}

function emptyDocument(): CredentialDocument {
  return { version: 1, entries: Object.create(null) as Record<string, StoredCredential> };
}

function validateProviderId(providerId: string): void {
  if (!/^[a-z0-9][a-z0-9._:-]{0,127}$/i.test(providerId)) {
    throw new Error("Invalid provider credential identifier.");
  }
}

function validateCredential(value: unknown): Credential {
  if (!value || typeof value !== "object")
    throw new Error("Stored provider credential is invalid.");
  const candidate = value as Record<string, unknown>;
  if (candidate.type === "api_key") {
    if (candidate.key !== undefined && typeof candidate.key !== "string") {
      throw new Error("Stored API-key credential is invalid.");
    }
    if (candidate.env !== undefined && (!candidate.env || typeof candidate.env !== "object")) {
      throw new Error("Stored API-key credential environment is invalid.");
    }
    return value as Credential;
  }
  if (
    candidate.type === "oauth" &&
    typeof candidate.access === "string" &&
    typeof candidate.refresh === "string" &&
    typeof candidate.expires === "number" &&
    Number.isFinite(candidate.expires)
  ) {
    return value as Credential;
  }
  throw new Error("Stored OAuth credential is invalid.");
}

function parseDocument(text: string): CredentialDocument {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    throw new Error("Provider credential store is not valid JSON.");
  }
  if (!value || typeof value !== "object") {
    throw new Error("Provider credential store has an invalid shape.");
  }
  const candidate = value as Record<string, unknown>;
  if (candidate.version !== 1 || !candidate.entries || typeof candidate.entries !== "object") {
    throw new Error("Provider credential store version is unsupported.");
  }

  const entries = Object.create(null) as Record<string, StoredCredential>;
  for (const [providerId, rawEntry] of Object.entries(candidate.entries)) {
    validateProviderId(providerId);
    if (!rawEntry || typeof rawEntry !== "object") {
      throw new Error("Provider credential store contains an invalid entry.");
    }
    const entry = rawEntry as Record<string, unknown>;
    if (
      (entry.type !== "api_key" && entry.type !== "oauth") ||
      typeof entry.ciphertext !== "string" ||
      entry.ciphertext.length === 0
    ) {
      throw new Error("Provider credential store contains an invalid entry.");
    }
    entries[providerId] = { type: entry.type, ciphertext: entry.ciphertext };
  }
  const retired = candidate.retiredAzureCredential;
  if (retired !== undefined) {
    // Reuse the entry validator so a restart cannot silently discard recovery data.
    const parsed = parseDocument(JSON.stringify({ version: 1, entries: { azure: retired } }));
    return { version: 1, entries, retiredAzureCredential: parsed.entries.azure };
  }
  return { version: 1, entries };
}

function cloneDocument(document: CredentialDocument): CredentialDocument {
  const entries = Object.assign(
    Object.create(null) as Record<string, StoredCredential>,
    document.entries,
  );
  return document.retiredAzureCredential
    ? { version: 1, entries, retiredAzureCredential: document.retiredAzureCredential }
    : { version: 1, entries };
}

interface DocumentStamp {
  readonly filePath: string;
  readonly stamp: string;
}

interface StampedDocument {
  readonly stamp: DocumentStamp | null;
  readonly document: CredentialDocument;
}

interface DecryptedCacheEntry {
  readonly filePath: string;
  readonly stamp: string;
  readonly type: Credential["type"];
  readonly ciphertextDigest: string;
  readonly credential: Credential;
}

function formatFileStamp(stat: BigIntStats): string {
  return `${stat.dev}:${stat.ino}:${stat.size}:${stat.mtimeNs}:${stat.ctimeNs}`;
}

function digestCiphertext(ciphertext: string): string {
  return createHash("sha256").update(ciphertext, "utf8").digest("hex");
}

export class EncryptedPiCredentialStore implements CredentialStore {
  private cachedDocument: { stamp: DocumentStamp; document: CredentialDocument } | null = null;
  private readonly decryptedCache = new Map<string, DecryptedCacheEntry>();

  constructor(private readonly options: EncryptedPiCredentialStoreOptions) {}

  /** Clears cached ciphertext documents and plaintext decrypted credentials. */
  clearCache(): void {
    this.cachedDocument = null;
    this.decryptedCache.clear();
  }

  private async resolvedFilePath(): Promise<string> {
    return path.resolve(await this.options.filePath());
  }

  private async mutex(scope: string): Promise<AsyncMutex> {
    const file = await this.resolvedFilePath();
    return sharedMutex(`${file}\0${scope}`);
  }

  private async readFileStamp(filePath: string): Promise<DocumentStamp | null> {
    let info: BigIntStats;
    try {
      info = await fs.lstat(filePath, { bigint: true });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
      throw error;
    }
    if (info.isSymbolicLink() || !info.isFile()) return null;
    return { filePath, stamp: formatFileStamp(info) };
  }

  private pruneObsoleteDecryptedEntries(stamp: DocumentStamp): void {
    for (const [key, cached] of this.decryptedCache) {
      if (cached.filePath !== stamp.filePath || cached.stamp !== stamp.stamp) {
        this.decryptedCache.delete(key);
      }
    }
  }

  private async readDocumentStamped(): Promise<StampedDocument> {
    const filePath = await this.resolvedFilePath();
    let info: BigIntStats;
    try {
      info = await fs.lstat(filePath, { bigint: true });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        this.clearCache();
        return { stamp: null, document: emptyDocument() };
      }
      throw error;
    }

    const beforeStamp = !info.isSymbolicLink() && info.isFile() ? formatFileStamp(info) : undefined;
    if (
      beforeStamp !== undefined &&
      this.cachedDocument &&
      this.cachedDocument.stamp.filePath === filePath &&
      this.cachedDocument.stamp.stamp === beforeStamp
    ) {
      return this.cachedDocument;
    }

    let text: string;
    try {
      text = await readRegularUtf8File(filePath);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        this.clearCache();
        return { stamp: null, document: emptyDocument() };
      }
      throw error;
    }
    const document = parseDocument(text);
    const stampAfter = beforeStamp !== undefined ? await this.readFileStamp(filePath) : null;
    if (stampAfter && stampAfter.stamp === beforeStamp) {
      this.pruneObsoleteDecryptedEntries(stampAfter);
      this.cachedDocument = { stamp: stampAfter, document };
      return this.cachedDocument;
    }
    this.clearCache();
    return { stamp: null, document };
  }

  private async writeDocument(
    document: CredentialDocument,
    beginPublication: () => void,
    change: PiCredentialWriteChange,
  ): Promise<void> {
    const destination = await this.resolvedFilePath();
    const directory = path.dirname(destination);
    await fs.mkdir(directory, { recursive: true, mode: 0o700 });
    const temporary = path.join(directory, `.${path.basename(destination)}.${randomUUID()}.tmp`);
    let handle: fs.FileHandle | undefined;
    try {
      handle = await fs.open(temporary, "wx", 0o600);
      await handle.writeFile(JSON.stringify(document, null, 2), "utf8");
      await handle.chmod(0o600);
      await handle.sync();
      await handle.close();
      handle = undefined;
      this.clearCache();
      this.options.beforeWritePublish?.(change);
      beginPublication();
      await fs.rename(temporary, destination);
      this.clearCache();
      this.options.afterWritePublish?.(change);
    } catch (error) {
      this.clearCache();
      await handle?.close().catch(() => undefined);
      await fs.rm(temporary, { force: true }).catch(() => undefined);
      throw error;
    }
    try {
      await (this.options.syncDirectory ?? syncDirectory)(directory);
    } catch (error) {
      try {
        this.options.onDurabilityWarning?.(
          error instanceof Error ? error : new Error(String(error)),
        );
      } catch {
        // The file is already committed. Diagnostics must not turn success into failure.
      }
    }
  }

  private async migrateAzureCredential(options?: AuthOperationOptions): Promise<StampedDocument> {
    // Serialize with refresh/delete publication across all store instances. The
    // ciphertext moves intact: OS encryption need not be unlocked for migration.
    const mutex = await this.mutex("document");
    return mutex.run(async () => {
      options?.signal?.throwIfAborted();
      const stamped = await this.readDocumentStamped();
      const legacy = stamped.document.entries["azure-openai-responses"];
      if (!legacy) return stamped;
      const document = cloneDocument(stamped.document);
      if (document.entries.azure) {
        if (
          document.retiredAzureCredential &&
          JSON.stringify(document.retiredAzureCredential) !== JSON.stringify(legacy)
        ) {
          throw new Error(
            "Azure credential migration has conflicting recovery data. Reconcile the credential store before continuing.",
          );
        }
        document.retiredAzureCredential = legacy;
      } else {
        document.entries.azure = legacy;
      }
      delete document.entries["azure-openai-responses"];
      await this.writeDocument(document, () => options?.signal?.throwIfAborted(), {
        grantChanged: true,
        providerId: null,
      });
      const stamp = await this.readFileStamp(await this.resolvedFilePath());
      if (stamp) {
        this.pruneObsoleteDecryptedEntries(stamp);
        this.cachedDocument = { stamp, document };
        return this.cachedDocument;
      }
      return { stamp: null, document };
    });
  }

  private async readDocumentEnsuringAzureMigration(
    options: AuthOperationOptions | undefined,
    migrateAzure: boolean,
  ): Promise<StampedDocument> {
    const initial = await this.readDocumentStamped();
    if (!migrateAzure || !initial.document.entries["azure-openai-responses"]) {
      return initial;
    }
    return this.migrateAzureCredential(options);
  }

  private async ensureEncryption(): Promise<void> {
    if (!(await this.options.cipher.isEncryptionAvailable())) {
      throw new Error("Secure storage is unavailable; provider credentials cannot be accessed.");
    }
  }

  private async decrypt(
    providerId: string,
    entry: StoredCredential,
    stamp: DocumentStamp | null,
  ): Promise<Credential> {
    await this.ensureEncryption();
    const ciphertextDigest = digestCiphertext(entry.ciphertext);
    if (stamp) {
      const cached = this.decryptedCache.get(providerId);
      if (
        cached &&
        cached.filePath === stamp.filePath &&
        cached.stamp === stamp.stamp &&
        cached.type === entry.type &&
        cached.ciphertextDigest === ciphertextDigest
      ) {
        return structuredClone(cached.credential);
      }
    }
    let plaintext: string;
    try {
      plaintext = await this.options.cipher.decryptString(Buffer.from(entry.ciphertext, "base64"));
    } catch {
      this.clearCache();
      throw new Error("Stored provider credential could not be decrypted.");
    }
    let credential: Credential;
    try {
      credential = validateCredential(JSON.parse(plaintext) as unknown);
    } catch {
      this.clearCache();
      throw new Error("Stored provider credential is invalid or corrupted.");
    }
    if (credential.type !== entry.type) {
      this.clearCache();
      throw new Error("Stored provider credential metadata does not match its encrypted value.");
    }
    if (stamp) {
      this.decryptedCache.set(providerId, {
        filePath: stamp.filePath,
        stamp: stamp.stamp,
        type: entry.type,
        ciphertextDigest,
        credential: structuredClone(credential),
      });
    }
    return structuredClone(credential);
  }

  private async encrypt(credential: Credential): Promise<StoredCredential> {
    await this.ensureEncryption();
    const validated = validateCredential(credential);
    const encrypted = await this.options.cipher.encryptString(JSON.stringify(validated));
    return { type: validated.type, ciphertext: Buffer.from(encrypted).toString("base64") };
  }

  async read(providerId: string, options?: AuthOperationOptions): Promise<Credential | undefined> {
    validateProviderId(providerId);
    return credentialOperation(options, async () => {
      const stamped = await this.readDocumentEnsuringAzureMigration(
        options,
        providerId === "azure",
      );
      const entry = stamped.document.entries[providerId];
      options?.signal?.throwIfAborted();
      return entry ? this.decrypt(providerId, entry, stamped.stamp) : undefined;
    });
  }

  async list(options?: AuthOperationOptions): Promise<readonly CredentialInfo[]> {
    return credentialOperation(options, async () => {
      const stamped = await this.readDocumentEnsuringAzureMigration(options, true);
      return Object.entries(stamped.document.entries)
        .map(([providerId, entry]) => ({ providerId, type: entry.type }))
        .sort((left, right) => left.providerId.localeCompare(right.providerId));
    });
  }

  async modify(
    providerId: string,
    modifier: (current: Credential | undefined) => Promise<Credential | undefined>,
    options?: AuthOperationOptions,
  ): Promise<Credential | undefined> {
    validateProviderId(providerId);
    return credentialOperation(options, async (beginPublication) => {
      const providerMutex = await this.mutex(`provider:${providerId}`);
      return providerMutex.run(
        async () => {
          options?.signal?.throwIfAborted();
          const current = await this.read(providerId, options);
          options?.signal?.throwIfAborted();
          const modified = await modifier(current);
          options?.signal?.throwIfAborted();
          if (modified === undefined) return current;
          const next = carryPiCredentialGrant(current, modified);
          const encrypted = await this.encrypt(next);
          options?.signal?.throwIfAborted();
          const documentMutex = await this.mutex("document");
          await documentMutex.run(async () => {
            options?.signal?.throwIfAborted();
            const document = cloneDocument((await this.readDocumentStamped()).document);
            options?.signal?.throwIfAborted();
            document.entries[providerId] = encrypted;
            await this.writeDocument(document, beginPublication, {
              grantChanged: !samePiCredentialGrant(current, next),
              providerId,
            });
          });
          return structuredClone(next);
        },
        () => this.options.onLockQueued?.(`provider:${providerId}`),
      );
    });
  }

  async delete(providerId: string, options?: AuthOperationOptions): Promise<void> {
    validateProviderId(providerId);
    if (providerId === "azure") {
      await this.readDocumentEnsuringAzureMigration(options, true);
    }
    return credentialOperation(options, async (beginPublication) => {
      const providerMutex = await this.mutex(`provider:${providerId}`);
      await providerMutex.run(
        async () => {
          options?.signal?.throwIfAborted();
          const documentMutex = await this.mutex("document");
          await documentMutex.run(async () => {
            options?.signal?.throwIfAborted();
            const stamped = await this.readDocumentStamped();
            options?.signal?.throwIfAborted();
            if (!stamped.document.entries[providerId]) return;
            const document = cloneDocument(stamped.document);
            delete document.entries[providerId];
            await this.writeDocument(document, beginPublication, {
              grantChanged: true,
              providerId,
            });
          });
        },
        () => this.options.onLockQueued?.(`provider:${providerId}`),
      );
    });
  }
}

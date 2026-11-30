// Native `.aiden-images` ZIP archive exporter and hardened importer.
// Uses pure-TS ZIP writing (Node `zlib`) and `yauzl` for reading — zero extra dependencies.
import { createHash } from "node:crypto";
import { deflateRawSync } from "node:zlib";
import yauzl, { type Entry, type ZipFile } from "yauzl";
import { IMAGE_IMPORT_MAX_BYTES } from "../../../renderer/shared/images/ipc-types.js";
import { validateWorkflowGraph } from "../../../renderer/shared/images/ports.js";
import type { ImageMediaType, OutputRef } from "../../../renderer/shared/images/run-types.js";
import {
  IMAGE_ASSET_ID_PATTERN,
  IMAGE_WORKFLOW_LIMITS,
  type WorkflowDocV1,
} from "../../../renderer/shared/images/schema.js";
import { hasExactKeys, isRecord } from "../../shared/guards.js";
import { validateStudioImage } from "../studio-assets/image-validation-core.js";
import type { StudioAssetStore } from "../studio-assets/store.js";
import { IMAGE_EXTENSIONS } from "./image-export.js";
import { parseWorkflowDocV1 } from "./workflow-schema.js";

export const AIDEN_IMAGES_ARCHIVE_FORMAT = "aiden-images" as const;
export const AIDEN_IMAGES_ARCHIVE_VERSION = 1 as const;
export const AIDEN_IMAGES_ARCHIVE_EXTENSION = "aiden-images" as const;

export const ARCHIVE_LIMITS = Object.freeze({
  maxArchiveBytes: 64 * 1024 * 1024,
  maxEntries: 256,
  maxTotalUncompressedBytes: 64 * 1024 * 1024,
  maxEntryUncompressedBytes: 32 * 1024 * 1024,
  maxManifestBytes: 256 * 1024,
  maxWorkflowBytes: IMAGE_WORKFLOW_LIMITS.maxDocumentBytes,
  maxAssetBytes: IMAGE_IMPORT_MAX_BYTES,
  /** Compression ratio threshold above which an entry (> 64 KiB) is rejected as a zip bomb. */
  maxCompressionRatio: 100,
  minRatioCheckBytes: 64 * 1024,
} as const);

export interface AidenImagesArchiveAssetEntry {
  assetId: string;
  path: string;
  mediaType: ImageMediaType;
  bytes: number;
  role: "input" | "annotation" | "output";
}

export interface AidenImagesArchiveManifestV1 {
  format: typeof AIDEN_IMAGES_ARCHIVE_FORMAT;
  version: typeof AIDEN_IMAGES_ARCHIVE_VERSION;
  exportedAt: number;
  workflowTitle: string;
  assets: AidenImagesArchiveAssetEntry[];
}

export interface ExportArchiveOptions {
  workflow: WorkflowDocV1;
  assets: Pick<StudioAssetStore, "read">;
  /** Optional latest generated outputs to bundle alongside input/annotation assets. */
  latestOutputs?: Readonly<Record<string, readonly OutputRef[]>>;
  includeOutputs?: boolean;
  now?: () => number;
}

export interface ExportArchiveResult {
  bytes: Uint8Array;
  manifest: AidenImagesArchiveManifestV1;
  assetCount: number;
}

export type ArchiveImportFailureReason =
  | "invalid-zip"
  | "unsafe-archive"
  | "invalid-manifest"
  | "invalid-workflow"
  | "invalid-asset";

export class ArchiveError extends Error {
  constructor(
    readonly reason: ArchiveImportFailureReason,
    message: string,
  ) {
    super(message);
    this.name = "ArchiveError";
  }
}

export interface ImportedArchivePayload {
  manifest: AidenImagesArchiveManifestV1;
  document: Omit<WorkflowDocV1, "id" | "revision" | "createdAt" | "updatedAt">;
  importedAssetIds: string[];
  warnings: string[];
}

// ---------------------------------------------------------------------------
// Minimal pure-TS ZIP writer (STORE + DEFLATE, UTF-8 names, IEEE CRC-32)
// ---------------------------------------------------------------------------

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i += 1) {
    let crc = i;
    for (let bit = 0; bit < 8; bit += 1) {
      crc = (crc & 1) !== 0 ? 0xedb88320 ^ (crc >>> 1) : crc >>> 1;
    }
    table[i] = crc >>> 0;
  }
  return table;
})();

function crc32(bytes: Uint8Array): number {
  let crc = 0xffffffff;
  for (let i = 0; i < bytes.length; i += 1) {
    crc = CRC32_TABLE[(crc ^ bytes[i]!) & 0xff]! ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

export interface ZipWriteEntry {
  name: string;
  data: Uint8Array;
  /** When true, attempts DEFLATE and uses it if smaller than STORE. */
  compress?: boolean;
}

/** Builds a valid standard ZIP archive buffer using only Node's built-in `zlib`. */
export function buildZipArchive(entries: readonly ZipWriteEntry[]): Buffer {
  const localParts: Buffer[] = [];
  const centralParts: Buffer[] = [];
  let offset = 0;

  for (const entry of entries) {
    const nameBytes = Buffer.from(entry.name, "utf8");
    const raw = Buffer.from(entry.data.buffer, entry.data.byteOffset, entry.data.byteLength);
    const checksum = crc32(raw);

    let method = 0; // STORE
    let payload: Buffer = raw;
    if (entry.compress && raw.byteLength > 0) {
      const deflated = deflateRawSync(raw, { level: 6 });
      if (deflated.byteLength < raw.byteLength) {
        method = 8; // DEFLATE
        payload = deflated;
      }
    }

    const localHeader = Buffer.alloc(30);
    localHeader.writeUInt32LE(0x04034b50, 0); // local file header signature
    localHeader.writeUInt16LE(20, 4); // version needed to extract (2.0)
    localHeader.writeUInt16LE(0x0800, 6); // UTF-8 filename flag
    localHeader.writeUInt16LE(method, 8);
    localHeader.writeUInt16LE(0, 10); // mod time
    localHeader.writeUInt16LE(0x5421, 12); // mod date (2022-01-01)
    localHeader.writeUInt32LE(checksum, 14);
    localHeader.writeUInt32LE(payload.byteLength, 18);
    localHeader.writeUInt32LE(raw.byteLength, 22);
    localHeader.writeUInt16LE(nameBytes.byteLength, 26);
    localHeader.writeUInt16LE(0, 28); // extra field length

    localParts.push(localHeader, nameBytes, payload);

    const centralHeader = Buffer.alloc(46);
    centralHeader.writeUInt32LE(0x02014b50, 0); // central file header signature
    centralHeader.writeUInt16LE((3 << 8) | 20, 4); // version made by: Unix + 2.0
    centralHeader.writeUInt16LE(20, 6); // version needed
    centralHeader.writeUInt16LE(0x0800, 8); // UTF-8 flag
    centralHeader.writeUInt16LE(method, 10);
    centralHeader.writeUInt16LE(0, 12); // mod time
    centralHeader.writeUInt16LE(0x5421, 14); // mod date
    centralHeader.writeUInt32LE(checksum, 16);
    centralHeader.writeUInt32LE(payload.byteLength, 20);
    centralHeader.writeUInt32LE(raw.byteLength, 24);
    centralHeader.writeUInt16LE(nameBytes.byteLength, 28);
    centralHeader.writeUInt16LE(0, 30); // extra length
    centralHeader.writeUInt16LE(0, 32); // comment length
    centralHeader.writeUInt16LE(0, 34); // disk start
    centralHeader.writeUInt16LE(0, 36); // internal attrs
    centralHeader.writeUInt32LE((0o100644 << 16) >>> 0, 38); // regular file -rw-r--r--
    centralHeader.writeUInt32LE(offset, 42); // local header offset

    centralParts.push(centralHeader, nameBytes);
    offset += localHeader.byteLength + nameBytes.byteLength + payload.byteLength;
  }

  const centralDirectory = Buffer.concat(centralParts);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0); // end of central dir signature
  eocd.writeUInt16LE(0, 4); // disk number
  eocd.writeUInt16LE(0, 6); // disk with central dir
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(centralDirectory.byteLength, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20); // comment length

  return Buffer.concat([...localParts, centralDirectory, eocd]);
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

/** Exports a workflow document and its referenced assets as a `.aiden-images` ZIP archive. */
export async function exportWorkflowArchive(options: ExportArchiveOptions): Promise<ExportArchiveResult> {
  const { workflow, assets } = options;
  const now = options.now ?? Date.now;
  const assetRoles = new Map<string, "input" | "annotation" | "output">();

  for (const node of workflow.nodes) {
    if (node.type === "image-input" && node.data.assetId) {
      assetRoles.set(node.data.assetId, "input");
    } else if (node.type === "annotation" && node.data.annotatedAssetId) {
      if (!assetRoles.has(node.data.annotatedAssetId)) {
        assetRoles.set(node.data.annotatedAssetId, "annotation");
      }
    }
  }
  if (options.includeOutputs && options.latestOutputs) {
    for (const refs of Object.values(options.latestOutputs)) {
      for (const ref of refs) {
        if (!assetRoles.has(ref.assetId)) {
          assetRoles.set(ref.assetId, "output");
        }
      }
    }
  }

  const manifestAssets: AidenImagesArchiveAssetEntry[] = [];
  const assetEntries: ZipWriteEntry[] = [];

  for (const [assetId, role] of assetRoles) {
    const { record, bytes } = await assets.read(assetId);
    const ext = IMAGE_EXTENSIONS[record.mediaType];
    const archivePath = `assets/${assetId}.${ext}`;
    manifestAssets.push({
      assetId,
      path: archivePath,
      mediaType: record.mediaType,
      bytes: bytes.byteLength,
      role,
    });
    assetEntries.push({ name: archivePath, data: bytes, compress: false });
  }

  const manifest: AidenImagesArchiveManifestV1 = {
    format: AIDEN_IMAGES_ARCHIVE_FORMAT,
    version: AIDEN_IMAGES_ARCHIVE_VERSION,
    exportedAt: now(),
    workflowTitle: workflow.title,
    assets: manifestAssets,
  };

  const zipEntries: ZipWriteEntry[] = [
    { name: "manifest.json", data: Buffer.from(JSON.stringify(manifest, null, 2), "utf8"), compress: true },
    { name: "workflow.json", data: Buffer.from(JSON.stringify(workflow, null, 2), "utf8"), compress: true },
    ...assetEntries,
  ];

  const bytes = buildZipArchive(zipEntries);
  return { bytes, manifest, assetCount: manifestAssets.length };
}

// ---------------------------------------------------------------------------
// Hardened Import (yauzl + strict security bounds + image validation)
// ---------------------------------------------------------------------------

const ALLOWED_ASSET_PATH = /^assets\/([0-9a-f]{64})\.(png|jpg|jpeg|webp)$/u;

function validateEntryName(name: string): void {
  if (name.length === 0 || name.length > 256) {
    throw new ArchiveError("unsafe-archive", "Archive contains an invalid entry path.");
  }
  if (name.includes("\\") || name.includes("\0") || name.startsWith("/") || /^[A-Za-z]:/u.test(name)) {
    throw new ArchiveError("unsafe-archive", "Archive contains an unsafe file path.");
  }
  const segments = name.split("/");
  for (const segment of segments) {
    if (segment === "" || segment === "." || segment === "..") {
      throw new ArchiveError("unsafe-archive", "Archive contains a path traversal segment.");
    }
  }
  if (name !== "manifest.json" && name !== "workflow.json" && !ALLOWED_ASSET_PATH.test(name)) {
    throw new ArchiveError("unsafe-archive", `Archive contains an unexpected entry "${name}".`);
  }
}

function assertSafeEntryMetadata(entry: Entry): void {
  const mode = (entry.externalFileAttributes >>> 16) & 0o170000;
  if (mode === 0o120000) {
    throw new ArchiveError("unsafe-archive", "Archive contains a symbolic link, which is not allowed.");
  }
  // If Unix file type bits are populated, require a regular file (0o100000).
  if (mode !== 0 && mode !== 0o100000) {
    throw new ArchiveError("unsafe-archive", "Archive contains a non-regular file entry.");
  }
  if (entry.fileName.endsWith("/")) {
    throw new ArchiveError("unsafe-archive", "Archive contains an unexpected directory entry.");
  }
  validateEntryName(entry.fileName);

  const entryLimit =
    entry.fileName === "manifest.json"
      ? ARCHIVE_LIMITS.maxManifestBytes
      : entry.fileName === "workflow.json"
        ? ARCHIVE_LIMITS.maxWorkflowBytes
        : ARCHIVE_LIMITS.maxAssetBytes;

  if (entry.uncompressedSize > Math.min(entryLimit, ARCHIVE_LIMITS.maxEntryUncompressedBytes)) {
    throw new ArchiveError("unsafe-archive", `Archive entry "${entry.fileName}" exceeds the size limit.`);
  }
  if (
    entry.uncompressedSize >= ARCHIVE_LIMITS.minRatioCheckBytes &&
    entry.compressedSize > 0 &&
    entry.uncompressedSize / entry.compressedSize > ARCHIVE_LIMITS.maxCompressionRatio
  ) {
    throw new ArchiveError("unsafe-archive", "Archive was rejected because its compression ratio exceeds safety limits.");
  }
}

function readZipEntryBounded(
  zip: ZipFile,
  entry: Entry,
  entryByteCap: number,
  remainingTotalBytes: number,
): Promise<Buffer> {
  const maxBytes = Math.min(entryByteCap, remainingTotalBytes);
  return new Promise((resolve, reject) => {
    zip.openReadStream(entry, (openError, stream) => {
      if (openError || !stream) {
        reject(new ArchiveError("invalid-zip", "Archive could not be decompressed."));
        return;
      }
      const chunks: Buffer[] = [];
      let total = 0;
      let finished = false;
      const fail = (error: ArchiveError) => {
        if (finished) return;
        finished = true;
        stream.destroy();
        reject(error);
      };
      stream.on("data", (chunk: Buffer) => {
        if (finished) return;
        total += chunk.byteLength;
        if (total > maxBytes) {
          fail(new ArchiveError("unsafe-archive", "Archive exceeded uncompressed size limits while reading."));
          return;
        }
        if (
          total >= ARCHIVE_LIMITS.minRatioCheckBytes &&
          entry.compressedSize > 0 &&
          total / entry.compressedSize > ARCHIVE_LIMITS.maxCompressionRatio
        ) {
          fail(new ArchiveError("unsafe-archive", "Archive was rejected because its decompressed ratio exceeded safety limits."));
          return;
        }
        chunks.push(chunk);
      });
      stream.on("error", () => fail(new ArchiveError("invalid-zip", "Archive stream was corrupted.")));
      stream.on("end", () => {
        if (finished) return;
        finished = true;
        resolve(Buffer.concat(chunks, total));
      });
    });
  });
}

function readAllZipEntries(buffer: Buffer): Promise<Map<string, Buffer>> {
  if (buffer.byteLength === 0 || buffer.byteLength > ARCHIVE_LIMITS.maxArchiveBytes) {
    return Promise.reject(new ArchiveError("unsafe-archive", "Archive file is empty or exceeds the 64 MiB limit."));
  }
  return new Promise((resolve, reject) => {
    yauzl.fromBuffer(buffer, { lazyEntries: true, decodeStrings: true, validateEntrySizes: true }, (openError, zip) => {
      if (openError || !zip) {
        reject(new ArchiveError("invalid-zip", "This file is not a valid .aiden-images archive."));
        return;
      }
      if (zip.entryCount > ARCHIVE_LIMITS.maxEntries) {
        zip.close();
        reject(new ArchiveError("unsafe-archive", `Archive has too many entries (limit ${ARCHIVE_LIMITS.maxEntries}).`));
        return;
      }
      const files = new Map<string, Buffer>();
      let entryCount = 0;
      let totalUncompressed = 0;
      let settled = false;
      const fail = (error: unknown) => {
        if (settled) return;
        settled = true;
        try {
          zip.close();
        } catch {
          // Ignore secondary close errors.
        }
        reject(error instanceof ArchiveError ? error : new ArchiveError("invalid-zip", "Archive could not be read."));
      };

      zip.on("error", (error) => fail(new ArchiveError("invalid-zip", error.message || "Invalid archive.")));
      zip.on("end", () => {
        if (settled) return;
        settled = true;
        resolve(files);
      });
      zip.on("entry", (entry: Entry) => {
        entryCount += 1;
        if (entryCount > ARCHIVE_LIMITS.maxEntries) {
          fail(new ArchiveError("unsafe-archive", `Archive has too many entries (limit ${ARCHIVE_LIMITS.maxEntries}).`));
          return;
        }
        try {
          assertSafeEntryMetadata(entry);
        } catch (error) {
          fail(error);
          return;
        }
        if (files.has(entry.fileName)) {
          fail(new ArchiveError("unsafe-archive", `Archive contains duplicate entry "${entry.fileName}".`));
          return;
        }
        const entryCap =
          entry.fileName === "manifest.json"
            ? ARCHIVE_LIMITS.maxManifestBytes
            : entry.fileName === "workflow.json"
              ? ARCHIVE_LIMITS.maxWorkflowBytes
              : ARCHIVE_LIMITS.maxAssetBytes;
        const remaining = ARCHIVE_LIMITS.maxTotalUncompressedBytes - totalUncompressed;
        if (remaining <= 0) {
          fail(new ArchiveError("unsafe-archive", "Archive exceeded the 64 MiB uncompressed total limit."));
          return;
        }
        void readZipEntryBounded(zip, entry, entryCap, remaining).then(
          (bytes) => {
            totalUncompressed += bytes.byteLength;
            if (totalUncompressed > ARCHIVE_LIMITS.maxTotalUncompressedBytes) {
              fail(new ArchiveError("unsafe-archive", "Archive exceeded the 64 MiB uncompressed total limit."));
              return;
            }
            files.set(entry.fileName, bytes);
            zip.readEntry();
          },
          (error) => fail(error),
        );
      });
      zip.readEntry();
    });
  });
}

function parseManifest(raw: unknown): AidenImagesArchiveManifestV1 {
  if (!isRecord(raw) || !hasExactKeys(raw, ["format", "version", "exportedAt", "workflowTitle", "assets"])) {
    throw new ArchiveError("invalid-manifest", "Archive manifest is missing required fields.");
  }
  if (raw.format !== AIDEN_IMAGES_ARCHIVE_FORMAT || raw.version !== AIDEN_IMAGES_ARCHIVE_VERSION) {
    throw new ArchiveError("invalid-manifest", "Unsupported .aiden-images archive format or version.");
  }
  if (!Number.isSafeInteger(raw.exportedAt) || (raw.exportedAt as number) < 0) {
    throw new ArchiveError("invalid-manifest", "Archive manifest timestamp is invalid.");
  }
  if (typeof raw.workflowTitle !== "string" || raw.workflowTitle.trim().length === 0) {
    throw new ArchiveError("invalid-manifest", "Archive manifest title is invalid.");
  }
  if (!Array.isArray(raw.assets) || raw.assets.length > ARCHIVE_LIMITS.maxEntries) {
    throw new ArchiveError("invalid-manifest", "Archive manifest asset list is invalid.");
  }
  const assets: AidenImagesArchiveAssetEntry[] = [];
  for (const item of raw.assets) {
    if (!isRecord(item) || !hasExactKeys(item, ["assetId", "path", "mediaType", "bytes", "role"])) {
      throw new ArchiveError("invalid-manifest", "Archive manifest contains an invalid asset entry.");
    }
    if (typeof item.assetId !== "string" || !IMAGE_ASSET_ID_PATTERN.test(item.assetId)) {
      throw new ArchiveError("invalid-manifest", "Archive manifest contains an invalid asset id.");
    }
    if (typeof item.path !== "string" || !ALLOWED_ASSET_PATH.test(item.path)) {
      throw new ArchiveError("invalid-manifest", "Archive manifest contains an invalid asset path.");
    }
    if (item.mediaType !== "image/png" && item.mediaType !== "image/jpeg" && item.mediaType !== "image/webp") {
      throw new ArchiveError("invalid-manifest", "Archive manifest contains an unsupported asset media type.");
    }
    if (!Number.isSafeInteger(item.bytes) || (item.bytes as number) < 1 || (item.bytes as number) > ARCHIVE_LIMITS.maxAssetBytes) {
      throw new ArchiveError("invalid-manifest", "Archive manifest contains an invalid asset size.");
    }
    if (item.role !== "input" && item.role !== "annotation" && item.role !== "output") {
      throw new ArchiveError("invalid-manifest", "Archive manifest contains an invalid asset role.");
    }
    assets.push({
      assetId: item.assetId,
      path: item.path,
      mediaType: item.mediaType,
      bytes: item.bytes as number,
      role: item.role,
    });
  }
  return {
    format: AIDEN_IMAGES_ARCHIVE_FORMAT,
    version: AIDEN_IMAGES_ARCHIVE_VERSION,
    exportedAt: raw.exportedAt as number,
    workflowTitle: raw.workflowTitle,
    assets,
  };
}

/**
 * Validates and imports a `.aiden-images` ZIP archive buffer, validating every embedded
 * image through `validateStudioImage`, verifying SHA-256 content addresses, importing
 * valid assets into `StudioAssetStore`, and returning the validated workflow document body.
 */
export async function importWorkflowArchive(
  archiveBytes: Uint8Array,
  assets: Pick<StudioAssetStore, "get" | "put">,
): Promise<ImportedArchivePayload> {
  const buffer = Buffer.from(archiveBytes.buffer, archiveBytes.byteOffset, archiveBytes.byteLength);
  const files = await readAllZipEntries(buffer);

  const manifestBytes = files.get("manifest.json");
  if (!manifestBytes) {
    throw new ArchiveError("invalid-manifest", "Archive is missing manifest.json.");
  }
  let manifestJson: unknown;
  try {
    manifestJson = JSON.parse(manifestBytes.toString("utf8"));
  } catch {
    throw new ArchiveError("invalid-manifest", "Archive manifest.json is not valid JSON.");
  }
  const manifest = parseManifest(manifestJson);

  const workflowBytes = files.get("workflow.json");
  if (!workflowBytes) {
    throw new ArchiveError("invalid-workflow", "Archive is missing workflow.json.");
  }
  let workflowJson: unknown;
  try {
    workflowJson = JSON.parse(workflowBytes.toString("utf8"));
  } catch {
    throw new ArchiveError("invalid-workflow", "Archive workflow.json is not valid JSON.");
  }
  const parsed = parseWorkflowDocV1(workflowJson);
  if (!parsed.ok) {
    throw new ArchiveError("invalid-workflow", parsed.issues[0] ?? "Archive workflow.json is invalid.");
  }
  const graphIssues = validateWorkflowGraph(parsed.value);
  if (graphIssues.length > 0) {
    throw new ArchiveError("invalid-workflow", graphIssues[0]!.message);
  }

  // Validate EVERY asset entry in the archive before putting any into the store.
  const validatedAssets = new Map<string, { bytes: Buffer; mediaType: ImageMediaType }>();
  for (const [entryPath, bytes] of files) {
    const match = ALLOWED_ASSET_PATH.exec(entryPath);
    if (!match) continue;
    const expectedAssetId = match[1]!;
    const ext = match[2]!.toLowerCase();
    const expectedMediaType: ImageMediaType =
      ext === "png" ? "image/png" : ext === "webp" ? "image/webp" : "image/jpeg";
    if (validatedAssets.has(expectedAssetId)) {
      throw new ArchiveError("unsafe-archive", `Archive contains duplicate asset entry for "${expectedAssetId}".`);
    }
    let validated: { mediaType: ImageMediaType; width: number; height: number };
    try {
      validated = validateStudioImage(bytes, expectedMediaType);
    } catch (error) {
      throw new ArchiveError(
        "invalid-asset",
        error instanceof Error ? error.message : `Archive image "${entryPath}" is corrupt or unsupported.`,
      );
    }
    const actualSha = createHash("sha256").update(bytes).digest("hex");
    if (actualSha !== expectedAssetId) {
      throw new ArchiveError("invalid-asset", `Archive image "${entryPath}" did not match its content hash.`);
    }
    validatedAssets.set(expectedAssetId, { bytes, mediaType: validated.mediaType });
  }

  // Put validated assets into the studio asset store.
  const importedAssetIds: string[] = [];
  for (const [assetId, entry] of validatedAssets) {
    const record = await assets.put({ bytes: entry.bytes, declaredMimeType: entry.mediaType });
    if (record.assetId !== assetId) {
      throw new ArchiveError("invalid-asset", "Imported asset content hash mismatch.");
    }
    importedAssetIds.push(record.assetId);
  }

  // Ensure every image-input and annotation assetId referenced by the workflow exists;
  // if a referenced asset wasn't bundled and isn't already in the store, clear it and warn.
  const warnings: string[] = [];
  const cloned = structuredClone(parsed.value);
  for (const node of cloned.nodes) {
    if (node.type === "image-input" && node.data.assetId) {
      if (!validatedAssets.has(node.data.assetId) && !assets.get(node.data.assetId)) {
        delete node.data.assetId;
        warnings.push(`Image Input "${node.title ?? node.id}" referenced an image that was not included in the archive.`);
      }
    } else if (node.type === "annotation" && node.data.annotatedAssetId) {
      if (!validatedAssets.has(node.data.annotatedAssetId) && !assets.get(node.data.annotatedAssetId)) {
        delete node.data.annotatedAssetId;
        warnings.push(`Annotation "${node.title ?? node.id}" referenced an annotated image that was not included in the archive.`);
      }
    }
  }

  const { id: _id, revision: _revision, createdAt: _createdAt, updatedAt: _updatedAt, ...body } = cloned;
  return {
    manifest,
    document: body,
    importedAssetIds,
    warnings,
  };
}

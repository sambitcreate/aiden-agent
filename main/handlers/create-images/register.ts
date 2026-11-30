// Create Images IPC. Every handler checks its renderer document first, parses
// an exact request shape second, and only then touches a store.
import * as fs from "node:fs/promises";
import { randomUUID } from "node:crypto";
import os from "node:os";
import path from "node:path";
import {
  GALLERY_MAX_ITEMS,
  IMAGE_IMPORT_MAX_BYTES,
  type CleanupResponse,
  type ExportArchiveResponse,
  type ExportWorkflowFormat,
  type GalleryResponse,
  type ImageActionRequest,
  type ImageActionResponse,
  type ImportImageResponse,
  type ImportWorkflowResponse,
  type ListLlmModelsResponse,
} from "../../../renderer/shared/images/ipc-types.js";
import { convertExternalWorkflowJson } from "../../../renderer/shared/images/workflow-json-import.js";
import { pickDefaultImageModel } from "../../../renderer/shared/images/port.js";
import type { ImageMediaType, OutputRef } from "../../../renderer/shared/images/run-types.js";
import {
  AIDEN_IMAGES_ARCHIVE_EXTENSION,
  ARCHIVE_LIMITS,
  ArchiveError,
  exportWorkflowArchive,
  importWorkflowArchive,
} from "../../services/create-images/archive.js";
import { selectGalleryImages, toGalleryItems } from "../../services/create-images/gallery-core.js";
import {
  CreateImagesExportUnavailableError,
  IMAGE_EXTENSIONS,
  replaceFile,
  writeUniqueFile,
} from "../../services/create-images/image-export.js";
import type { CreateImagesServices } from "../../services/create-images/runtime.js";
import { parseWorkflowDocV1 } from "../../services/create-images/workflow-schema.js";
import { ImageWorkflowLoadError } from "../../services/create-images/workflow-store.js";
import { StudioAssetError } from "../../services/studio-assets/contract.js";
import type { StudioAssetGrantOwner, StudioAssetGrants } from "../../services/studio-assets/delivery-core.js";
import { isRecord } from "../../shared/guards.js";
import {
  parseCleanupRequest,
  parseConsentRequest,
  parseCreateRequest,
  parseDirectRunRequest,
  parseEmptyRequest,
  parseExportArchiveRequest,
  parseGalleryRequest,
  parseGetRunRequest,
  parseImageActionRequest,
  parseImportRequest,
  parseListRunsRequest,
  parseMutateRequest,
  parsePrepareRequest,
  parseRunRequest,
  parseSaveRequest,
  parseWorkflowRequest,
} from "./parse.js";

export interface CreateImagesOwner {
  /** `${webContentsId}:${documentId}`: consents are bound to exactly this document. */
  key: string;
  grants: StudioAssetGrantOwner;
}

export interface CreateImagesHandlerDependencies<Event> {
  /** Retained for caller compatibility; Create Images handlers are always registered. */
  enabled?: boolean;
  handle(channel: string, listener: (event: Event, input: unknown) => unknown): void;
  owner(event: Event): CreateImagesOwner;
  /** May open storage again after an earlier failure, so it can be asynchronous. */
  services(): CreateImagesServices | Promise<CreateImagesServices>;
  grants: Pick<StudioAssetGrants, "issue">;
  pickImage(event: Event): Promise<Uint8Array | null>;
  files: CreateImagesFileActions<Event>;
}

/** The Electron side of image actions: dialogs, clipboard, file manager and native drag. */
export interface CreateImagesFileActions<Event> {
  /** A Save dialog; the chosen path, or null when cancelled. Overwrite is confirmed by the dialog. */
  chooseSavePath(event: Event, options: { defaultPath: string; mediaType: ImageMediaType }): Promise<string | null>;
  /** Where Save and Save All dialogs open: the person's Downloads folder. */
  downloadsFolder(): string;
  /** A folder picker; the chosen folder, or null when cancelled. */
  chooseFolder(event: Event, options: { defaultPath: string }): Promise<string | null>;
  /** Puts the image on the clipboard; false when the bytes cannot be decoded. */
  copyImage(bytes: Uint8Array): boolean | Promise<boolean>;
  showItemInFolder(file: string): void;
  openFolder(folder: string): Promise<void>;
  /** Starts a native drag of the file out of the sender's window. */
  startDrag(event: Event, file: string): void | Promise<void>;
  /** Optional temp directory for staging imported-image drag files (defaults to os.tmpdir()). */
  dragTempDirectory?(): string;
  /** Save dialog for `.aiden-images` workflow archives or plain `.json` workflow files. */
  chooseArchiveSavePath?(event: Event, options: { defaultPath: string; format?: ExportWorkflowFormat }): Promise<string | null>;
  /** Open dialog for `.aiden-images` archives or `.json` image workflow files. */
  pickWorkflowFile?(event: Event): Promise<{ fileName: string; bytes: Uint8Array } | null>;
}

const ACTION_FAILED = "Aiden couldn't finish that image action.";

/** Longest a gallery read waits for background auto-saves before answering. */
const GALLERY_AUTO_SAVE_WAIT_MS = 2_000;

/** Most saves this session remembers for "Show in Finder" after Save… or Save All. */
const SAVED_TARGETS_MAX = 50;

/** Most newly imported assets remembered per document before a workflow save holds them. */
const SESSION_IMPORTS_MAX = 512;

class SessionImports {
  private readonly byOwner = new Map<string, Set<string>>();

  remember(owner: CreateImagesOwner, assetId: string): void {
    let set = this.byOwner.get(owner.key);
    if (!set) {
      set = new Set();
      this.byOwner.set(owner.key, set);
      owner.grants.onInvalidated?.(() => {
        this.byOwner.delete(owner.key);
      });
    }
    set.delete(assetId);
    set.add(assetId);
    for (const oldest of set) {
      if (set.size <= SESSION_IMPORTS_MAX) break;
      set.delete(oldest);
    }
  }

  has(ownerKey: string, assetId: string): boolean {
    return this.byOwner.get(ownerKey)?.has(assetId) ?? false;
  }
}

/**
 * What Save… and Save All wrote, by an opaque id the renderer gets back, so a toast can show
 * the file or folder without a path crossing IPC. Session-only and bounded.
 */
class SavedTargets {
  private readonly targets = new Map<string, { kind: "file" | "folder"; path: string }>();

  remember(kind: "file" | "folder", target: string): string {
    const savedId = randomUUID();
    this.targets.set(savedId, { kind, path: target });
    for (const oldest of this.targets.keys()) {
      if (this.targets.size <= SAVED_TARGETS_MAX) break;
      this.targets.delete(oldest);
    }
    return savedId;
  }

  get(savedId: string): { kind: "file" | "folder"; path: string } | undefined {
    return this.targets.get(savedId);
  }
}

/** An image an action may touch: a Generate output the ledger knows, or an Image Input held by a workflow or session import. */
interface AuthorizedImage {
  ref: Pick<OutputRef, "assetId" | "mediaType">;
  source: "generated" | "imported";
  workflowTitle?: string;
}

const PICKED_IMAGE_REFUSED = "Choose a PNG, JPEG or WebP image of 8 MiB or less.";
const PICKED_WORKFLOW_REFUSED = "Choose a workflow archive or JSON file of 64 MiB or less.";

/**
 * Reads a file the person picked, never more than the import limit: the size is checked on the
 * opened handle and the read itself is bounded, so a file swapped or grown after the check
 * cannot make Aiden read an unbounded amount.
 */
export async function readPickedImage(file: string, limit = IMAGE_IMPORT_MAX_BYTES): Promise<Uint8Array> {
  return readPickedBoundedFile(file, limit, PICKED_IMAGE_REFUSED);
}

/** Reads a picked `.aiden-images` or `.json` workflow file safely through one bounded handle. */
export async function readPickedWorkflowFile(
  file: string,
  limit = ARCHIVE_LIMITS.maxArchiveBytes,
): Promise<{ fileName: string; bytes: Uint8Array }> {
  const bytes = await readPickedBoundedFile(file, limit, PICKED_WORKFLOW_REFUSED);
  return { fileName: path.basename(file), bytes };
}

async function readPickedBoundedFile(file: string, limit: number, refusedMessage: string): Promise<Uint8Array> {
  const handle = await fs.open(file, "r");
  try {
    const stat = await handle.stat();
    if (!stat.isFile() || stat.size > limit) throw new Error(refusedMessage);
    const buffer = new Uint8Array(limit + 1);
    let length = 0;
    while (length < buffer.byteLength) {
      const { bytesRead } = await handle.read(buffer, length, buffer.byteLength - length, length);
      if (bytesRead === 0) break;
      length += bytesRead;
    }
    if (length > limit) throw new Error(refusedMessage);
    return buffer.slice(0, length);
  } finally {
    await handle.close();
  }
}

function safeWorkflowExportFileName(title: string, extension: string): string {
  const stem = title
    .trim()
    .replace(/[^A-Za-z0-9._ -]+/gu, "")
    .replace(/\s+/gu, " ")
    .slice(0, 64)
    .trim();
  return `${stem || "workflow"}.${extension}`;
}

function isZipMagic(bytes: Uint8Array): boolean {
  return bytes.byteLength >= 4 && bytes[0] === 0x50 && bytes[1] === 0x4b && bytes[2] === 0x03 && bytes[3] === 0x04;
}

export function registerCreateImagesHandlers<Event>(deps: CreateImagesHandlerDependencies<Event>): number {
  let registered = 0;
  const handle = (channel: string, listener: (event: Event, input: unknown) => unknown) => {
    deps.handle(channel, listener);
    registered += 1;
  };
  const urls = (owner: CreateImagesOwner, assetIds: Iterable<string>): Record<string, string> => {
    const granted: Record<string, string> = {};
    for (const assetId of new Set(assetIds)) {
      try {
        granted[assetId] = deps.grants.issue(owner.grants, assetId, "thumb-512");
      } catch {
        // A collected or invalid asset simply has no URL; the UI shows its placeholder.
      }
    }
    return granted;
  };

  handle("imageWorkflows:list", async (event, input) => {
    deps.owner(event);
    parseEmptyRequest(input);
    const { workflows, coordinator } = await deps.services();
    return { workflows: workflows.list(), imageCounts: await coordinator.imageCounts() };
  });

  handle("imageWorkflows:create", async (event, input) => {
    deps.owner(event);
    const request = parseCreateRequest(input);
    const services = await deps.services();
    const model = pickDefaultImageModel(await services.port.listModels());
    const workflow = await services.workflows.create(request.template, {
      ...(request.title !== undefined ? { title: request.title } : {}),
      ...(model ? { model } : {}),
    });
    return { workflow };
  });

  handle("imageWorkflows:get", async (event, input) => {
    const owner = deps.owner(event);
    const { workflowId } = parseWorkflowRequest(input);
    const services = await deps.services();
    const workflow = await services.workflows.get(workflowId);
    if (!workflow) throw new Error("This workflow no longer exists.");
    const latestOutputs = services.coordinator.latestOutputs(workflowId);
    const assetIds = [
      ...workflow.nodes.flatMap((node) => {
        if (node.type === "image-input" && node.data.assetId) return [node.data.assetId];
        if (node.type === "annotation" && node.data.annotatedAssetId) return [node.data.annotatedAssetId];
        return [];
      }),
      ...Object.values(latestOutputs).flatMap((refs) => refs.map((ref) => ref.assetId)),
    ];
    return { workflow, latestOutputs, staleNodeIds: services.coordinator.staleNodeIds(workflow), assetUrls: urls(owner, assetIds) };
  });

  handle("imageWorkflows:save", async (event, input) => {
    deps.owner(event);
    const request = parseSaveRequest(input);
    return (await deps.services()).workflows.save(request.workflowId, request.baseRevision, request.document);
  });

  const sessionImports = new SessionImports();

  handle("imageWorkflows:mutate", async (event, input) => {
    deps.owner(event);
    const request = parseMutateRequest(input);
    const { workflows, coordinator } = await deps.services();
    if (request.op === "rename") {
      const result = await workflows.rename(request.workflowId, request.title);
      if (result.ok) return { ok: true };
      return result.reason === "not-found"
        ? { ok: false, reason: "not-found" }
        : { ok: false, error: result.reason };
    }
    if (request.op === "duplicate") {
      try {
        const copy = await workflows.duplicate(request.workflowId);
        return copy ? { ok: true, workflowId: copy.id } : { ok: false, reason: "not-found" };
      } catch (error) {
        if (error instanceof ImageWorkflowLoadError || error instanceof StudioAssetError) {
          return { ok: false, error: "invalid" };
        }
        if (error instanceof Error && error.message.includes("no longer available")) {
          return { ok: false, error: "invalid" };
        }
        throw error;
      }
    }
    // Refused while a run is starting or running; the coordinator also clears the workflow's run history and image holds.
    const outcome = await coordinator.deleteWorkflow(request.workflowId);
    return outcome === "deleted" ? { ok: true } : { ok: false, reason: outcome };
  });

  handle("imageWorkflows:list-models", async (event, input) => {
    deps.owner(event);
    parseEmptyRequest(input);
    const { port } = await deps.services();
    return { models: await port.listModels() };
  });

  handle("imageWorkflows:list-llm-models", async (event, input): Promise<ListLlmModelsResponse> => {
    deps.owner(event);
    parseEmptyRequest(input);
    const { llmPort } = await deps.services();
    return { models: llmPort ? [...(await llmPort.listModels())] : [] };
  });

  handle("imageWorkflows:import-image", async (event, input): Promise<ImportImageResponse> => {
    const owner = deps.owner(event);
    const request = parseImportRequest(input);
    const bytes = request.source === "dialog" ? await deps.pickImage(event) : request.data;
    if (!bytes) return { cancelled: true };
    if (bytes.byteLength > IMAGE_IMPORT_MAX_BYTES) throw new Error("Choose an image of 8 MiB or less.");
    // The store sniffs the content; a declared type must agree with it.
    const { assets, workflows } = await deps.services();
    const record = await assets.put({
      bytes,
      ...(request.source === "bytes" ? { declaredMimeType: request.mimeType } : {}),
    });
    if (request.workflowId && workflows.has(request.workflowId)) {
      assets.retain({ kind: "images-workflow", id: request.workflowId }, [record.assetId]);
    }
    sessionImports.remember(owner, record.assetId);
    return {
      assetId: record.assetId,
      mimeType: record.mediaType,
      width: record.width,
      height: record.height,
      bytes: record.bytes,
      url: deps.grants.issue(owner.grants, record.assetId, "thumb-512"),
    };
  });

  handle("imageWorkflows:prepare-run", async (event, input) => {
    const owner = deps.owner(event);
    return (await deps.services()).coordinator.prepare(owner.key, parsePrepareRequest(input));
  });

  handle("imageWorkflows:run-direct", async (event, input) => {
    deps.owner(event);
    return (await deps.services()).coordinator.startDirect(parseDirectRunRequest(input));
  });

  handle("imageWorkflows:start-run", async (event, input) => {
    const owner = deps.owner(event);
    return (await deps.services()).coordinator.start(owner.key, parseConsentRequest(input).consentId);
  });

  handle("imageWorkflows:cleanup", async (event, input): Promise<CleanupResponse> => {
    deps.owner(event);
    const request = parseCleanupRequest(input);
    const { coordinator } = await deps.services();
    if (request.op === "prune-runs") {
      return { ok: true, count: coordinator.pruneRuns(request.keep) };
    }
    return { ok: true, count: coordinator.clearRecoveredAssets() };
  });

  handle("imageWorkflows:cancel-run", async (event, input) => {
    // Any Aiden document may stop any run (ADR-CI, Cancel): stopping only reduces spend, and a
    // reloaded or second Images window has a new document id yet must still be able to stop it.
    deps.owner(event);
    return { ok: (await deps.services()).coordinator.cancel(parseRunRequest(input).runId) };
  });

  handle("imageWorkflows:get-run", async (event, input) => {
    const owner = deps.owner(event);
    const snapshot = (await deps.services()).coordinator.getRun(parseGetRunRequest(input));
    const assetIds = snapshot ? snapshot.attempts.flatMap((attempt) => attempt.output.map((ref) => ref.assetId)) : [];
    return { snapshot, assetUrls: urls(owner, assetIds) };
  });

  handle("imageWorkflows:list-runs", async (event, input) => {
    deps.owner(event);
    const request = parseListRunsRequest(input);
    return { runs: (await deps.services()).coordinator.listRuns(request.workflowId, request.limit) };
  });

  handle("imageWorkflows:gallery", async (event, input): Promise<GalleryResponse> => {
    const owner = deps.owner(event);
    const request = parseGalleryRequest(input);
    const { coordinator, workflows, assets, exports } = await deps.services();
    // A run's images are auto-saved in the background after it ends, and renderers re-read the
    // gallery the moment it ends; wait briefly for those local writes so `saved` is not stale.
    await exports.whenIdle(GALLERY_AUTO_SAVE_WAIT_MS);
    const titles = new Map(workflows.list().map((entry) => [entry.id, entry.title]));
    const images = selectGalleryImages(coordinator.generatedAttempts(request.workflowId, GALLERY_MAX_ITEMS), {
      exists: (assetId) => assets.get(assetId) !== undefined,
    });
    const assetIds = images.map((image) => image.ref.assetId);
    const saved = await exports.savedAssetIds(assetIds);
    const thumbs = new Map(Object.entries(urls(owner, assetIds)));
    return {
      items: toGalleryItems(images, {
        workflowTitle: (workflowId) => titles.get(workflowId),
        nodeTitle: (workflowId, nodeId) => workflows.generateNodeTitle(workflowId, nodeId),
        saved,
        thumbUrl: (assetId) => thumbs.get(assetId),
      }),
      saveFolderLabel: await exports.resolveFolderLabel(),
    };
  });

  const saved = new SavedTargets();
  handle("imageWorkflows:image-action", async (event, input): Promise<ImageActionResponse> => {
    const owner = deps.owner(event);
    const request = parseImageActionRequest(input);
    const services = await deps.services();
    try {
      return await imageAction(deps, event, owner, request, services, saved, sessionImports);
    } catch (error) {
      if (error instanceof CreateImagesExportUnavailableError) return { ok: false, reason: "unsupported", message: error.message };
      // File system details (paths, titles) stay in main.
      return { ok: false, reason: "failed", message: ACTION_FAILED };
    }
  });

  handle("imageWorkflows:export-archive", async (event, input): Promise<ExportArchiveResponse> => {
    deps.owner(event);
    const request = parseExportArchiveRequest(input);
    const services = await deps.services();
    if (!deps.files.chooseArchiveSavePath) {
      return { ok: false, reason: "failed", message: "Workflow archive export is not available." };
    }
    const workflow = await services.workflows.get(request.workflowId);
    if (!workflow) {
      return { ok: false, reason: "not-found", message: "This workflow no longer exists." };
    }
    const format: ExportWorkflowFormat = request.format ?? "archive";
    const extension = format === "json" ? "json" : AIDEN_IMAGES_ARCHIVE_EXTENSION;
    const chosen = await deps.files.chooseArchiveSavePath(event, {
      defaultPath: path.join(deps.files.downloadsFolder(), safeWorkflowExportFileName(workflow.title, extension)),
      ...(request.format !== undefined ? { format: request.format } : {}),
    });
    if (!chosen) return { ok: false, reason: "cancelled" };
    try {
      if (format === "json") {
        const bytes = new Uint8Array(Buffer.from(`${JSON.stringify(workflow, null, 2)}\n`, "utf8"));
        await replaceFile(services.exports.fileSystem(), chosen, bytes);
        return { ok: true, assetCount: 0, savedId: saved.remember("file", chosen) };
      }
      const exported = await exportWorkflowArchive({
        workflow,
        assets: services.assets,
        ...(request.includeOutputs
          ? { includeOutputs: true, latestOutputs: services.coordinator.latestOutputs(workflow.id) }
          : {}),
      });
      await replaceFile(services.exports.fileSystem(), chosen, exported.bytes);
      return { ok: true, assetCount: exported.assetCount, savedId: saved.remember("file", chosen) };
    } catch {
      return {
        ok: false,
        reason: "failed",
        message: format === "json" ? "Aiden couldn't export that workflow JSON." : "Aiden couldn't export that workflow archive.",
      };
    }
  });

  handle("imageWorkflows:import-workflow", async (event, input): Promise<ImportWorkflowResponse> => {
    deps.owner(event);
    parseEmptyRequest(input);
    if (!deps.files.pickWorkflowFile) {
      return { ok: false, reason: "failed", message: "Workflow import is not available." };
    }
    let picked: { fileName: string; bytes: Uint8Array } | null;
    try {
      picked = await deps.files.pickWorkflowFile(event);
    } catch (error) {
      return {
        ok: false,
        reason: "invalid",
        message: error instanceof Error && error.message ? error.message : PICKED_WORKFLOW_REFUSED,
      };
    }
    if (!picked) return { ok: false, reason: "cancelled" };
    const services = await deps.services();
    const isArchive =
      isZipMagic(picked.bytes) || picked.fileName.toLowerCase().endsWith(`.${AIDEN_IMAGES_ARCHIVE_EXTENSION}`);
    try {
      if (isArchive) {
        const imported = await importWorkflowArchive(picked.bytes, services.assets);
        const workflow = await services.workflows.importDocument(imported.document);
        return { ok: true, workflow, warnings: imported.warnings, source: "archive" };
      }
      if (picked.bytes.byteLength === 0 || picked.bytes.byteLength > 32 * 1024 * 1024) {
        return { ok: false, reason: "invalid", message: "Workflow JSON file is empty or exceeds the 32 MiB limit." };
      }
      let rawJson: unknown;
      try {
        rawJson = JSON.parse(Buffer.from(picked.bytes.buffer, picked.bytes.byteOffset, picked.bytes.byteLength).toString("utf8"));
      } catch {
        return { ok: false, reason: "invalid", message: "This file is not valid JSON." };
      }
      if (isRecord(rawJson) && rawJson.schemaVersion === 1) {
        const parsed = parseWorkflowDocV1(rawJson);
        if (!parsed.ok) {
          return { ok: false, reason: "invalid", message: parsed.issues[0] ?? "This Aiden workflow JSON is invalid." };
        }
        const warnings: string[] = [];
        const cloned = structuredClone(parsed.value);
        for (const node of cloned.nodes) {
          if (node.type === "image-input" && node.data.assetId && !services.assets.get(node.data.assetId)) {
            delete node.data.assetId;
            warnings.push(`Image Input "${node.title ?? node.id}" referenced an image that is not in this library.`);
          } else if (node.type === "annotation" && node.data.annotatedAssetId && !services.assets.get(node.data.annotatedAssetId)) {
            delete node.data.annotatedAssetId;
            warnings.push(`Annotation "${node.title ?? node.id}" referenced an annotated image that is not in this library.`);
          }
        }
        const { id: _id, revision: _revision, createdAt: _createdAt, updatedAt: _updatedAt, ...body } = cloned;
        const workflow = await services.workflows.importDocument(body);
        return { ok: true, workflow, warnings, source: "aiden-json" };
      }
      const defaultModel = pickDefaultImageModel(await services.port.listModels());
      const converted = convertExternalWorkflowJson(rawJson, { ...(defaultModel ? { defaultModel } : {}) });
      if (!converted.ok) {
        return { ok: false, reason: "invalid", message: converted.message };
      }
      const warnings = [...converted.warnings];
      const nodesById = new Map(converted.document.nodes.map((node) => [node.id, node]));
      for (const embedded of converted.embeddedImages) {
        try {
          const decoded = Buffer.from(embedded.base64, "base64");
          if (decoded.byteLength === 0 || decoded.byteLength > IMAGE_IMPORT_MAX_BYTES) {
            warnings.push(`Skipped an oversized or empty embedded image on node "${embedded.nodeId}".`);
            continue;
          }
          const stored = await services.assets.put({ bytes: decoded, declaredMimeType: embedded.mimeType });
          const target = nodesById.get(embedded.nodeId);
          if (target?.type === "image-input" && embedded.field === "assetId") {
            target.data.assetId = stored.assetId;
          } else if (target?.type === "annotation" && embedded.field === "annotatedAssetId") {
            target.data.annotatedAssetId = stored.assetId;
          }
        } catch {
          warnings.push(`Skipped an invalid embedded image on node "${embedded.nodeId}".`);
        }
      }
      const workflow = await services.workflows.importDocument(converted.document);
      return { ok: true, workflow, warnings, source: "workflow-json" };
    } catch (error) {
      if (error instanceof ArchiveError || error instanceof ImageWorkflowLoadError) {
        return { ok: false, reason: "invalid", message: error.message };
      }
      return { ok: false, reason: "failed", message: "Aiden couldn't import that workflow." };
    }
  });

  return registered;
}

function authorizeImage(
  services: CreateImagesServices,
  ownerKey: string,
  sessionImports: SessionImports,
  assetId: string,
): AuthorizedImage | undefined {
  return authorizeImages(services, ownerKey, sessionImports, [assetId])[0];
}

/**
 * Authorizes every asset in one pass over the ledger, in order; an entry is undefined for an
 * asset an action may not touch.
 */
function authorizeImages(
  services: CreateImagesServices,
  ownerKey: string,
  sessionImports: SessionImports,
  assetIds: readonly string[],
): (AuthorizedImage | undefined)[] {
  const records = new Map(assetIds.flatMap((assetId) => {
    const record = services.assets.get(assetId);
    return record ? [[assetId, record] as const] : [];
  }));
  // One asset (view, copy, reveal) takes the ledger's targeted lookup; Save All takes one pass.
  const [only] = records.keys();
  let generated: ReadonlyMap<string, { attempt: { workflowId: string } }>;
  if (records.size === 1 && only !== undefined) {
    const found = services.coordinator.generatedAsset(only);
    generated = new Map(found ? [[only, found]] : []);
  } else {
    generated = services.coordinator.generatedAssets(records.keys());
  }
  let titles: Map<string, string> | undefined;
  const title = (workflowId: string) => (titles ??= new Map(services.workflows.list().map((entry) => [entry.id, entry.title]))).get(workflowId);
  return assetIds.map((assetId) => {
    const record = records.get(assetId);
    if (!record) return undefined;
    const generatedWorkflowId = generated.get(assetId)?.attempt.workflowId;
    if (generatedWorkflowId !== undefined) {
      const workflowTitle = title(generatedWorkflowId);
      return {
        ref: { assetId, mediaType: record.mediaType },
        source: "generated",
        ...(workflowTitle !== undefined ? { workflowTitle } : {}),
      };
    }
    const heldWorkflowId = services.assets.holders(assetId).find((holder) => holder.kind === "images-workflow")?.id;
    if (heldWorkflowId !== undefined) {
      const workflowTitle = title(heldWorkflowId);
      return {
        ref: { assetId, mediaType: record.mediaType },
        source: "imported",
        ...(workflowTitle !== undefined ? { workflowTitle } : {}),
      };
    }
    if (sessionImports.has(ownerKey, assetId)) {
      return {
        ref: { assetId, mediaType: record.mediaType },
        source: "imported",
      };
    }
    return undefined;
  });
}

async function stageImportedDragFile(
  tempRoot: string,
  ref: Pick<OutputRef, "assetId" | "mediaType">,
  bytes: Uint8Array,
): Promise<string> {
  await fs.mkdir(tempRoot, { recursive: true, mode: 0o700 });
  const target = path.join(tempRoot, `image-${ref.assetId.slice(0, 12)}.${IMAGE_EXTENSIONS[ref.mediaType]}`);
  const staging = path.join(tempRoot, `.drag-${randomUUID()}.tmp`);
  const handle = await fs.open(staging, "wx", 0o600);
  try {
    await handle.writeFile(bytes);
  } finally {
    await handle.close();
  }
  try {
    await fs.rename(staging, target);
  } catch (error) {
    await fs.rm(staging, { force: true }).catch(() => undefined);
    throw error;
  }
  return target;
}

async function imageAction<Event>(
  deps: CreateImagesHandlerDependencies<Event>,
  event: Event,
  owner: CreateImagesOwner,
  request: ImageActionRequest,
  services: CreateImagesServices,
  saved: SavedTargets,
  sessionImports: SessionImports,
): Promise<ImageActionResponse> {
  const { exports, assets, coordinator } = services;
  const fileSystem = exports.fileSystem();
  if (request.op === "reveal-folder") {
    const folder = await exports.resolveFolder();
    await fileSystem.mkdir(folder, { recursive: true });
    await deps.files.openFolder(folder);
    return { ok: true };
  }
  if (request.op === "reveal-saved") {
    const target = saved.get(request.savedId);
    if (!target) return { ok: false, reason: "not-found" };
    if (target.kind === "file") deps.files.showItemInFolder(target.path);
    else await deps.files.openFolder(target.path);
    return { ok: true };
  }
  if (request.op === "save-all") {
    // Strict: one unknown image refuses the whole request before any dialog opens.
    const authorized = authorizeImages(services, owner.key, sessionImports, [...new Set(request.assetIds)]);
    const images = authorized.filter((image): image is AuthorizedImage => image !== undefined);
    if (images.length !== authorized.length) return { ok: false, reason: "not-found" };
    const folder = await deps.files.chooseFolder(event, { defaultPath: deps.files.downloadsFolder() });
    if (!folder) return { ok: false, reason: "cancelled" };
    let count = 0;
    for (const image of images) {
      try {
        const { bytes } = await assets.read(image.ref.assetId);
        await writeUniqueFile(fileSystem, folder, exports.target(image.ref, image.workflowTitle).fileName, bytes);
        count += 1;
      } catch {
        // Counted below; one unreadable image does not stop the rest.
      }
    }
    if (count === images.length) return { ok: true, count, savedId: saved.remember("folder", folder) };
    // Some files were written: the folder can still be shown.
    return {
      ok: false,
      reason: "failed",
      message: `Aiden saved ${count} of ${images.length} images.`,
      ...(count > 0 ? { savedId: saved.remember("folder", folder) } : {}),
    };
  }
  if (request.op === "delete") {
    const deleted = await coordinator.deleteAsset(request.assetId);
    return deleted ? { ok: true } : { ok: false, reason: "not-found" };
  }
  const image = authorizeImage(services, owner.key, sessionImports, request.assetId);
  if (!image) return { ok: false, reason: "not-found" };
  switch (request.op) {
    case "view":
      return { ok: true, url: deps.grants.issue(owner.grants, image.ref.assetId, "original") };
    case "read-bytes": {
      const { record, bytes } = await assets.read(image.ref.assetId);
      return { ok: true, bytes: new Uint8Array(bytes), mimeType: record.mediaType };
    }
    case "copy": {
      const { bytes } = await assets.read(image.ref.assetId);
      return (await deps.files.copyImage(bytes))
        ? { ok: true }
        : { ok: false, reason: "unsupported", message: "This image can't be copied." };
    }
    case "reveal":
      if (image.source !== "generated") {
        return { ok: false, reason: "unsupported", message: "Only generated images are auto-saved to the Pictures folder." };
      }
      deps.files.showItemInFolder(await exports.ensureExported(image.ref, image.workflowTitle));
      return { ok: true };
    case "drag": {
      if (image.source === "generated") {
        await deps.files.startDrag(event, await exports.ensureExported(image.ref, image.workflowTitle));
        return { ok: true };
      }
      const { bytes } = await assets.read(image.ref.assetId);
      const dragDir = deps.files.dragTempDirectory?.() ?? path.join(os.tmpdir(), "aiden-create-images-drag");
      const staged = await stageImportedDragFile(dragDir, image.ref, bytes);
      await deps.files.startDrag(event, staged);
      return { ok: true };
    }
    case "save-as": {
      // Offer the auto-saved copy's name, in Downloads: saving beside the auto-saved copy would
      // only duplicate it (or ask to replace it with the same bytes).
      const autoSaved = image.source === "generated" ? await exports.savedPath(image.ref.assetId) : undefined;
      const fileName = autoSaved ? path.basename(autoSaved) : exports.target(image.ref, image.workflowTitle).fileName;
      const chosen = await deps.files.chooseSavePath(event, {
        defaultPath: path.join(deps.files.downloadsFolder(), fileName),
        mediaType: image.ref.mediaType,
      });
      if (!chosen) return { ok: false, reason: "cancelled" };
      const { bytes } = await assets.read(image.ref.assetId);
      // The dialog already confirmed any overwrite; a failed write keeps the file it would replace.
      await replaceFile(fileSystem, chosen, bytes);
      return { ok: true, savedId: saved.remember("file", chosen) };
    }
  }
}

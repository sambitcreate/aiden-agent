// Exact-shape request parsers for the Create Images channels. Anything else is
// rejected with one generic message before any store is touched.
import { hasExactKeys, isRecord } from "../../shared/guards.js";
import {
  IMAGE_IMPORT_MAX_BYTES,
  SAVE_ALL_MAX_IMAGES,
  type CleanupRequest,
  type DirectRunRequest,
  type ExportArchiveRequest,
  type ExportWorkflowFormat,
  type ImageActionRequest,
  type PrepareRunRequest,
} from "../../../renderer/shared/images/ipc-types.js";
import type { RunScope } from "../../../renderer/shared/images/run-types.js";
import { IMAGE_WORKFLOW_ID_PATTERN, IMAGE_WORKFLOW_LIMITS } from "../../../renderer/shared/images/schema.js";
import { isImageWorkflowTemplate, type ImageWorkflowTemplate } from "../../../renderer/shared/images/templates.js";
import { hasControlCharacter } from "../../services/create-images/workflow-schema.js";
import { isStudioAssetId } from "../../services/studio-assets/contract.js";

const INVALID = "Invalid Create Images request.";
const CONSENT_ID = /^[A-Za-z0-9_-]{16,64}$/u;
const IMPORT_TYPES = new Set(["image/png", "image/jpeg", "image/webp"]);

function invalid(): never {
  throw new Error(INVALID);
}

/** A plain object (what IPC structured clone produces), never a Map, Date or class instance. */
function plain(value: unknown): value is Record<string, unknown> {
  if (!isRecord(value)) return false;
  const prototype: unknown = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}

function shape(value: unknown, required: readonly string[], optional: readonly string[] = []): Record<string, unknown> {
  if (!plain(value) || !hasExactKeys(value, required, optional)) invalid();
  return value;
}

/** Workflow and node ids share one opaque pattern: whitespace-only and empty ids never match it. */
function id(value: unknown): string {
  return typeof value === "string" && IMAGE_WORKFLOW_ID_PATTERN.test(value) ? value : invalid();
}

/** The schema's title rule (single line, no control characters, not blank), trimmed here in main. */
function title(value: unknown): string {
  if (typeof value !== "string" || hasControlCharacter(value)) invalid();
  const trimmed = value.trim();
  return trimmed.length > 0 && trimmed.length <= IMAGE_WORKFLOW_LIMITS.maxTitleLength ? trimmed : invalid();
}

function revision(value: unknown): number {
  return Number.isSafeInteger(value) && (value as number) >= 1 ? (value as number) : invalid();
}

export function parseEmptyRequest(value: unknown): void {
  if (value !== undefined) shape(value, []);
}

export function parseWorkflowRequest(value: unknown): { workflowId: string } {
  return { workflowId: id(shape(value, ["workflowId"]).workflowId) };
}

export function parseCreateRequest(value: unknown): { template: ImageWorkflowTemplate; title?: string } {
  const request = shape(value, ["template"], ["title"]);
  if (!isImageWorkflowTemplate(request.template)) invalid();
  return { template: request.template, ...(request.title !== undefined ? { title: title(request.title) } : {}) };
}

export function parseSaveRequest(value: unknown): { workflowId: string; baseRevision: number; document: unknown } {
  const request = shape(value, ["workflowId", "baseRevision", "document"]);
  return { workflowId: id(request.workflowId), baseRevision: revision(request.baseRevision), document: request.document };
}

export function parseMutateRequest(
  value: unknown,
): { op: "rename"; workflowId: string; title: string } | { op: "duplicate" | "delete"; workflowId: string } {
  if (!plain(value)) invalid();
  if (value.op === "rename") {
    const request = shape(value, ["op", "workflowId", "title"]);
    return { op: "rename", workflowId: id(request.workflowId), title: title(request.title) };
  }
  if (value.op === "duplicate" || value.op === "delete") {
    const request = shape(value, ["op", "workflowId"]);
    return { op: value.op, workflowId: id(request.workflowId) };
  }
  return invalid();
}

export function parseImportRequest(
  value: unknown,
): { source: "dialog"; workflowId?: string } | { source: "bytes"; name: string; mimeType: string; data: Uint8Array; workflowId?: string } {
  if (!plain(value)) invalid();
  if (value.source === "dialog") {
    const request = shape(value, ["source"], ["workflowId"]);
    return {
      source: "dialog",
      ...(request.workflowId !== undefined ? { workflowId: id(request.workflowId) } : {}),
    };
  }
  if (value.source !== "bytes") invalid();
  const request = shape(value, ["source", "name", "mimeType", "data"], ["workflowId"]);
  if (typeof request.name !== "string" || request.name.length > 255) invalid();
  if (typeof request.mimeType !== "string" || !IMPORT_TYPES.has(request.mimeType)) invalid();
  const data = request.data;
  if (!(data instanceof Uint8Array) || data.byteLength === 0 || data.byteLength > IMAGE_IMPORT_MAX_BYTES) invalid();
  return {
    source: "bytes",
    name: request.name,
    mimeType: request.mimeType,
    data,
    ...(request.workflowId !== undefined ? { workflowId: id(request.workflowId) } : {}),
  };
}

export function parseRunScope(value: unknown): RunScope {
  if (!plain(value)) invalid();
  if (value.kind === "all") {
    shape(value, ["kind"]);
    return { kind: "all" };
  }
  if (value.kind === "from-node" || value.kind === "node-only") {
    const scope = shape(value, ["kind", "nodeId"]);
    return { kind: value.kind, nodeId: id(scope.nodeId) };
  }
  if (value.kind === "group") {
    const scope = shape(value, ["kind", "groupId"]);
    return { kind: "group", groupId: id(scope.groupId) };
  }
  return invalid();
}

export function parseExportArchiveRequest(value: unknown): ExportArchiveRequest {
  const request = shape(value, ["workflowId"], ["includeOutputs", "format"]);
  if (request.includeOutputs !== undefined && typeof request.includeOutputs !== "boolean") invalid();
  if (request.format !== undefined && request.format !== "archive" && request.format !== "json") invalid();
  return {
    workflowId: id(request.workflowId),
    ...(request.includeOutputs !== undefined ? { includeOutputs: request.includeOutputs } : {}),
    ...(request.format !== undefined ? { format: request.format as ExportWorkflowFormat } : {}),
  };
}

export function parsePrepareRequest(value: unknown): PrepareRunRequest {
  const request = shape(value, ["workflowId", "revision", "scope"], ["skipUnchanged"]);
  if (request.skipUnchanged !== undefined && typeof request.skipUnchanged !== "boolean") invalid();
  return {
    workflowId: id(request.workflowId),
    revision: revision(request.revision),
    scope: parseRunScope(request.scope),
    ...(request.skipUnchanged !== undefined ? { skipUnchanged: request.skipUnchanged } : {}),
  };
}

export function parseDirectRunRequest(value: unknown): DirectRunRequest {
  const request = shape(value, ["workflowId", "scope"], ["revision", "skipUnchanged"]);
  if (request.skipUnchanged !== undefined && typeof request.skipUnchanged !== "boolean") invalid();
  return {
    workflowId: id(request.workflowId),
    ...(request.revision !== undefined ? { revision: revision(request.revision) } : {}),
    scope: parseRunScope(request.scope),
    ...(request.skipUnchanged !== undefined ? { skipUnchanged: request.skipUnchanged } : {}),
  };
}

export function parseCleanupRequest(value: unknown): CleanupRequest {
  if (!plain(value)) invalid();
  if (value.op === "prune-runs") {
    const request = shape(value, ["op"], ["keep"]);
    if (request.keep !== undefined) {
      if (!Number.isSafeInteger(request.keep) || (request.keep as number) < 0 || (request.keep as number) > 1_000) invalid();
      return { op: "prune-runs", keep: request.keep as number };
    }
    return { op: "prune-runs" };
  }
  if (value.op === "clear-recovered") {
    shape(value, ["op"]);
    return { op: "clear-recovered" };
  }
  return invalid();
}

export function parseConsentRequest(value: unknown): { consentId: string } {
  const consentId = shape(value, ["consentId"]).consentId;
  return typeof consentId === "string" && CONSENT_ID.test(consentId) ? { consentId } : invalid();
}

export function parseRunRequest(value: unknown): { runId: string } {
  return { runId: id(shape(value, ["runId"]).runId) };
}

export function parseGetRunRequest(value: unknown): { runId: string } | { workflowId: string } {
  return plain(value) && Object.prototype.hasOwnProperty.call(value, "runId")
    ? parseRunRequest(value)
    : parseWorkflowRequest(value);
}

export function parseListRunsRequest(value: unknown): { workflowId: string; limit: number } {
  const request = shape(value, ["workflowId", "limit"]);
  const limit = request.limit;
  if (!Number.isSafeInteger(limit) || (limit as number) < 1 || (limit as number) > 50) invalid();
  return { workflowId: id(request.workflowId), limit: limit as number };
}

export function parseGalleryRequest(value: unknown): { workflowId?: string } {
  if (value === undefined) return {};
  const request = shape(value, [], ["workflowId"]);
  return request.workflowId === undefined ? {} : { workflowId: id(request.workflowId) };
}

function assetId(value: unknown): string {
  return isStudioAssetId(value) ? value : invalid();
}

export function parseImageActionRequest(value: unknown): ImageActionRequest {
  if (!plain(value)) invalid();
  switch (value.op) {
    case "view":
    case "read-bytes":
    case "save-as":
    case "copy":
    case "reveal":
    case "drag":
    case "delete":
      return { op: value.op, assetId: assetId(shape(value, ["op", "assetId"]).assetId) };
    case "save-all": {
      const ids = shape(value, ["op", "assetIds"]).assetIds;
      if (!Array.isArray(ids) || ids.length === 0 || ids.length > SAVE_ALL_MAX_IMAGES) invalid();
      return { op: "save-all", assetIds: Array.from(ids, (entry) => assetId(entry)) };
    }
    case "reveal-saved": {
      const savedId = shape(value, ["op", "savedId"]).savedId;
      if (typeof savedId !== "string" || !/^[0-9a-f-]{36}$/u.test(savedId)) invalid();
      return { op: "reveal-saved", savedId };
    }
    case "reveal-folder":
      shape(value, ["op"]);
      return { op: "reveal-folder" };
    default:
      return invalid();
  }
}

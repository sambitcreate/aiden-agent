// Settings → Subagents → Watchdog & Verification IPC handlers (Slice B4).
//
// Validates every argument strictly, enforces main-window document ownership via
// `requireSender`, and submits the exact displayed SHA-256 digest to disk-backed
// TOCTOU verification before approving any workspace `WATCHDOG.md` file.

import type {
  SubagentWatchdogApproveRequest,
  SubagentWatchdogGuidanceListResponse,
  SubagentWatchdogRelativePath,
  SubagentWatchdogRevokeRequest,
} from "../../renderer/shared/subagent-watchdog.js";
import { hasExactKeys, isRecord } from "../shared/guards.js";
import {
  isWatchdogRelativePath,
  type SubagentWatchdogService,
} from "../services/subagents/watchdog/subagent-watchdog-trust.js";

const DIGEST_PATTERN = /^[0-9a-f]{64}$/u;
const MAX_WORKSPACE_ID_CHARS = 128;
// eslint-disable-next-line no-control-regex -- reject control characters in watchdog IPC payloads
const CONTROL_CHAR = /[\u0000-\u001f\u007f]/u;

function invalidRequest(): never {
  throw new Error("Invalid subagent watchdog guidance request.");
}

function parseWorkspaceId(value: unknown): string {
  if (
    typeof value !== "string" ||
    value.length === 0 ||
    value.length > MAX_WORKSPACE_ID_CHARS ||
    CONTROL_CHAR.test(value)
  ) {
    invalidRequest();
  }
  return value;
}

function parseRelativePath(value: unknown): SubagentWatchdogRelativePath {
  if (!isWatchdogRelativePath(value)) invalidRequest();
  return value;
}

function parseDigest(value: unknown): string {
  if (typeof value !== "string" || !DIGEST_PATTERN.test(value)) invalidRequest();
  return value;
}

export interface SubagentWatchdogHandlerDependencies<Event> {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  service(): SubagentWatchdogService;
  requireSender(event: Event): void;
}

export function registerSubagentWatchdogHandlers<Event>(
  dependencies: SubagentWatchdogHandlerDependencies<Event>,
): void {
  const handle = (
    channel: string,
    handler: (event: Event, ...args: unknown[]) => unknown,
  ): void => {
    dependencies.handle(channel, async (event, ...args) => {
      dependencies.requireSender(event);
      return handler(event, ...args);
    });
  };

  handle("subagents:watchdog:list", async (): Promise<SubagentWatchdogGuidanceListResponse> => {
    return dependencies.service().list();
  });

  handle(
    "subagents:watchdog:approve",
    async (_event, rawRequest: unknown): Promise<SubagentWatchdogGuidanceListResponse> => {
      if (
        !isRecord(rawRequest) ||
        !hasExactKeys(rawRequest, ["workspaceId", "relativePath", "expectedDigest"])
      ) {
        invalidRequest();
      }
      const request: SubagentWatchdogApproveRequest = {
        workspaceId: parseWorkspaceId(rawRequest.workspaceId),
        relativePath: parseRelativePath(rawRequest.relativePath),
        expectedDigest: parseDigest(rawRequest.expectedDigest),
      };
      return dependencies.service().approve(request);
    },
  );

  handle(
    "subagents:watchdog:revoke",
    async (_event, rawRequest: unknown): Promise<SubagentWatchdogGuidanceListResponse> => {
      if (
        !isRecord(rawRequest) ||
        !hasExactKeys(rawRequest, ["workspaceId", "relativePath"], ["digest"])
      ) {
        invalidRequest();
      }
      const digest = rawRequest.digest === undefined ? undefined : parseDigest(rawRequest.digest);
      const request: SubagentWatchdogRevokeRequest = {
        workspaceId: parseWorkspaceId(rawRequest.workspaceId),
        relativePath: parseRelativePath(rawRequest.relativePath),
        ...(digest ? { digest } : {}),
      };
      return dependencies.service().revoke(request);
    },
  );
}

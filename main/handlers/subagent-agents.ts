// Settings → Subagents (Agents tab) IPC handlers (Slice C1).
//
// Validates every argument strictly, enforces main-window document ownership via
// `requireSender`, and submits the exact displayed SHA-256 digest to disk-backed
// TOCTOU verification before approving any custom agent.

import type {
  SubagentAgentApproveRequest,
  SubagentAgentRevokeRequest,
  SubagentAgentsListResponse,
} from "../../renderer/shared/subagent-agents.js";
import { hasExactKeys, isRecord } from "../shared/guards.js";
import type { SubagentAgentsService } from "../services/subagents/subagent-agents-service.js";

const DIGEST_PATTERN = /^[0-9a-f]{64}$/u;
const MAX_REL_PATH_CHARS = 512;
const MAX_WORKSPACE_ID_CHARS = 128;
// eslint-disable-next-line no-control-regex
const CONTROL_CHAR = /[\u0000-\u001f\u007f]/u;

function invalidRequest(): never {
  throw new Error("Invalid custom subagent settings request.");
}

function parseSource(value: unknown): "user" | "project" {
  if (value !== "user" && value !== "project") invalidRequest();
  return value;
}

function parseRelativePath(value: unknown): string {
  if (
    typeof value !== "string" ||
    value.length === 0 ||
    value.length > MAX_REL_PATH_CHARS ||
    CONTROL_CHAR.test(value) ||
    !value.toLowerCase().endsWith(".md")
  ) {
    invalidRequest();
  }
  return value;
}

function parseDigest(value: unknown): string {
  if (typeof value !== "string" || !DIGEST_PATTERN.test(value)) invalidRequest();
  return value;
}

function parseOptionalWorkspaceId(value: unknown): string | undefined {
  if (value === undefined) return undefined;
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

export interface SubagentAgentHandlerDependencies<Event> {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  service(): SubagentAgentsService;
  requireSender(event: Event): void;
}

export function registerSubagentAgentHandlers<Event>(
  dependencies: SubagentAgentHandlerDependencies<Event>,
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

  handle("subagents:agents:list", async (): Promise<SubagentAgentsListResponse> => {
    return dependencies.service().list();
  });

  handle(
    "subagents:agents:approve",
    async (_event, rawRequest: unknown): Promise<SubagentAgentsListResponse> => {
      if (
        !isRecord(rawRequest) ||
        !hasExactKeys(
          rawRequest,
          ["source", "relativePath", "expectedDigest"],
          ["workspaceId"],
        )
      ) {
        invalidRequest();
      }
      const source = parseSource(rawRequest.source);
      const workspaceId = parseOptionalWorkspaceId(rawRequest.workspaceId);
      if (source === "project" && !workspaceId) invalidRequest();
      if (source === "user" && workspaceId !== undefined) invalidRequest();
      const request: SubagentAgentApproveRequest = {
        source,
        relativePath: parseRelativePath(rawRequest.relativePath),
        expectedDigest: parseDigest(rawRequest.expectedDigest),
        ...(workspaceId ? { workspaceId } : {}),
      };
      return dependencies.service().approve(request);
    },
  );

  handle(
    "subagents:agents:revoke",
    async (_event, rawRequest: unknown): Promise<SubagentAgentsListResponse> => {
      if (
        !isRecord(rawRequest) ||
        !hasExactKeys(
          rawRequest,
          ["source", "relativePath"],
          ["digest", "workspaceId"],
        )
      ) {
        invalidRequest();
      }
      const source = parseSource(rawRequest.source);
      const workspaceId = parseOptionalWorkspaceId(rawRequest.workspaceId);
      if (source === "project" && !workspaceId) invalidRequest();
      if (source === "user" && workspaceId !== undefined) invalidRequest();
      const digest =
        rawRequest.digest === undefined ? undefined : parseDigest(rawRequest.digest);
      const request: SubagentAgentRevokeRequest = {
        source,
        relativePath: parseRelativePath(rawRequest.relativePath),
        ...(digest ? { digest } : {}),
        ...(workspaceId ? { workspaceId } : {}),
      };
      return dependencies.service().revoke(request);
    },
  );
}

// Settings → Subagents (Agent detail sheet: Memory & Refinements) IPC handlers (Slice C2).
//
// Enforces main-window document ownership via `requireSender`, strict `hasExactKeys`
// payload validation, and bounded string/array limits on every channel.

import type {
  SubagentAgentProfileScope,
  SubagentMemoryEditRequest,
  SubagentMemoryEditResponse,
  SubagentMemoryView,
  SubagentRefinementMutationResponse,
  SubagentRefinementProposal,
  SubagentRefinementView,
} from "../../renderer/shared/subagent-agents.js";
import { hasExactKeys, isRecord } from "../shared/guards.js";
import { isValidCustomAgentName } from "../services/subagents/agent-definition-core.js";
import { SUBAGENT_MEMORY_MAX_ENTRIES } from "../services/subagents/agent-memory-store.js";
import { isValidRefinementRevisionId } from "../services/subagents/agent-refinement-store.js";
import type { SubagentMemoryRefinementsService } from "../services/subagents/agent-refinement-service.js";
import {
  MAX_SUBAGENT_REFINEMENT_CHARS,
  MAX_SUBAGENT_REFINEMENT_SUMMARY_CHARS,
} from "../services/subagents/agent-refinement-validator.js";

const MAX_WORKSPACE_ID_CHARS = 128;
const MAX_ENTRY_ID_CHARS = 64;
const MAX_MEMORY_CONTENT_CHARS = 1_000;
// eslint-disable-next-line no-control-regex -- reject control characters in memory refinement inputs
const CONTROL_CHAR = /[\u0000-\u001f\u007f]/u;

function invalidRequest(): never {
  throw new Error("Invalid subagent memory or refinement request.");
}

function parseAgentName(value: unknown): string {
  if (!isValidCustomAgentName(value)) invalidRequest();
  return value;
}

function parseScope(value: unknown): SubagentAgentProfileScope {
  if (!isRecord(value)) invalidRequest();
  if (value.kind === "user") {
    if (!hasExactKeys(value, ["kind"])) invalidRequest();
    return { kind: "user" };
  }
  if (value.kind === "workspace") {
    if (!hasExactKeys(value, ["kind", "workspaceId"])) invalidRequest();
    if (
      typeof value.workspaceId !== "string" ||
      value.workspaceId.length === 0 ||
      value.workspaceId.length > MAX_WORKSPACE_ID_CHARS ||
      CONTROL_CHAR.test(value.workspaceId)
    ) {
      invalidRequest();
    }
    return { kind: "workspace", workspaceId: value.workspaceId };
  }
  invalidRequest();
}

function parseEntryId(value: unknown): string {
  if (
    typeof value !== "string" ||
    value.length === 0 ||
    value.length > MAX_ENTRY_ID_CHARS ||
    !/^[0-9a-f]{16}$/u.test(value)
  ) {
    invalidRequest();
  }
  return value;
}

function parseMemoryContent(value: unknown): string {
  if (typeof value !== "string" || value.length > MAX_MEMORY_CONTENT_CHARS) {
    invalidRequest();
  }
  return value;
}

function parseMemoryEditRequest(raw: unknown): SubagentMemoryEditRequest {
  if (!isRecord(raw) || typeof raw.action !== "string") invalidRequest();
  const agentName = parseAgentName(raw.agentName);
  const scope = parseScope(raw.scope);

  switch (raw.action) {
    case "add": {
      if (!hasExactKeys(raw, ["agentName", "scope", "action", "content"])) invalidRequest();
      return { agentName, scope, action: "add", content: parseMemoryContent(raw.content) };
    }
    case "update": {
      if (!hasExactKeys(raw, ["agentName", "scope", "action", "id", "content"])) invalidRequest();
      return {
        agentName,
        scope,
        action: "update",
        id: parseEntryId(raw.id),
        content: parseMemoryContent(raw.content),
      };
    }
    case "delete": {
      if (!hasExactKeys(raw, ["agentName", "scope", "action", "id"])) invalidRequest();
      return { agentName, scope, action: "delete", id: parseEntryId(raw.id) };
    }
    case "clear": {
      if (!hasExactKeys(raw, ["agentName", "scope", "action"])) invalidRequest();
      return { agentName, scope, action: "clear" };
    }
    case "restore": {
      if (!hasExactKeys(raw, ["agentName", "scope", "action", "texts"])) invalidRequest();
      if (!Array.isArray(raw.texts) || raw.texts.length > SUBAGENT_MEMORY_MAX_ENTRIES) {
        invalidRequest();
      }
      const texts = raw.texts.map((item) => parseMemoryContent(item));
      return { agentName, scope, action: "restore", texts };
    }
    default:
      invalidRequest();
  }
}

export interface SubagentMemoryRefinementHandlerDependencies<Event> {
  handle(channel: string, handler: (event: Event, ...args: unknown[]) => unknown): void;
  service(): SubagentMemoryRefinementsService;
  requireSender(event: Event): void;
}

export function registerSubagentMemoryRefinementHandlers<Event>(
  dependencies: SubagentMemoryRefinementHandlerDependencies<Event>,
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

  handle(
    "subagents:memory:get",
    async (_event, rawRequest: unknown): Promise<SubagentMemoryView> => {
      if (!isRecord(rawRequest) || !hasExactKeys(rawRequest, ["agentName", "scope"])) {
        invalidRequest();
      }
      return dependencies
        .service()
        .getMemory(parseAgentName(rawRequest.agentName), parseScope(rawRequest.scope));
    },
  );

  handle(
    "subagents:memory:edit",
    async (_event, rawRequest: unknown): Promise<SubagentMemoryEditResponse> => {
      const parsed = parseMemoryEditRequest(rawRequest);
      return dependencies.service().editMemory(parsed);
    },
  );

  handle(
    "subagents:refinements:get",
    async (_event, rawRequest: unknown): Promise<SubagentRefinementView> => {
      if (!isRecord(rawRequest) || !hasExactKeys(rawRequest, ["agentName", "scope"])) {
        invalidRequest();
      }
      return dependencies
        .service()
        .getRefinement(parseAgentName(rawRequest.agentName), parseScope(rawRequest.scope));
    },
  );

  handle(
    "subagents:refinements:suggest",
    async (_event, rawRequest: unknown): Promise<SubagentRefinementProposal> => {
      if (!isRecord(rawRequest) || !hasExactKeys(rawRequest, ["agentName", "scope"])) {
        invalidRequest();
      }
      return dependencies
        .service()
        .suggestRefinement(parseAgentName(rawRequest.agentName), parseScope(rawRequest.scope));
    },
  );

  handle(
    "subagents:refinements:apply",
    async (_event, rawRequest: unknown): Promise<SubagentRefinementMutationResponse> => {
      if (
        !isRecord(rawRequest) ||
        !hasExactKeys(rawRequest, ["agentName", "scope", "text"], ["summary"])
      ) {
        invalidRequest();
      }
      if (
        typeof rawRequest.text !== "string" ||
        rawRequest.text.length > MAX_SUBAGENT_REFINEMENT_CHARS * 2
      ) {
        invalidRequest();
      }
      let summary: string | undefined;
      if (rawRequest.summary !== undefined) {
        if (
          typeof rawRequest.summary !== "string" ||
          rawRequest.summary.length > MAX_SUBAGENT_REFINEMENT_SUMMARY_CHARS * 2
        ) {
          invalidRequest();
        }
        summary = rawRequest.summary;
      }
      return dependencies
        .service()
        .applyRefinement(
          parseAgentName(rawRequest.agentName),
          parseScope(rawRequest.scope),
          rawRequest.text,
          summary,
        );
    },
  );

  handle(
    "subagents:refinements:rollback",
    async (_event, rawRequest: unknown): Promise<SubagentRefinementMutationResponse> => {
      if (
        !isRecord(rawRequest) ||
        !hasExactKeys(rawRequest, ["agentName", "scope", "revisionId"])
      ) {
        invalidRequest();
      }
      if (!isValidRefinementRevisionId(rawRequest.revisionId)) invalidRequest();
      return dependencies
        .service()
        .rollbackRefinement(
          parseAgentName(rawRequest.agentName),
          parseScope(rawRequest.scope),
          rawRequest.revisionId,
        );
    },
  );

  handle(
    "subagents:refinements:clear",
    async (_event, rawRequest: unknown): Promise<SubagentRefinementMutationResponse> => {
      if (!isRecord(rawRequest) || !hasExactKeys(rawRequest, ["agentName", "scope"])) {
        invalidRequest();
      }
      return dependencies
        .service()
        .clearRefinement(parseAgentName(rawRequest.agentName), parseScope(rawRequest.scope));
    },
  );
}

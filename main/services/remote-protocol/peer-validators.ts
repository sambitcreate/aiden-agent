import type { ValidateFunction } from "ajv/dist/2020.js";
import type { PeerOperation } from "../../../renderer/shared/peer-operation.js";
import { createRemoteAjv } from "./ajv.js";
import { AIDEN_REMOTE_OPENAPI_PATHS } from "./endpoints/index.js";
import { AIDEN_REMOTE_PEER_SCHEMAS } from "./schemas/index.js";

const PEER_SCHEMA_URN = "urn:aiden:peer" as const;

const operationIds: Record<PeerOperation["operation"], string> = {
  server: "getServer",
  summaries: "listChatSummaries",
  workspaces: "listWorkspaces",
  models: "listModels",
  chat: "getChat",
  roots: "listWorkspaceBrowserRoots",
  children: "listWorkspaceBrowserChildren",
  stream: "getStream",
  approval: "getStreamApproval",
  files: "listWorkspaceFiles",
  file: "readWorkspaceFile",
  git: "reviewGitWorkspace",
  createChat: "createChat",
  send: "startTurn",
  renameChat: "updateChat",
  deleteChat: "deleteChat",
  cancel: "cancelStream",
  respondApproval: "respondApproval",
  selectFolder: "createWorkspaceSelection",
  createWorkspace: "createWorkspace",
  cloneWorkspace: "createWorkspace",
  messagesWindow: "chatMessagesWindow",
  attachmentContent: "getChatAttachmentContent",
  skills: "getChatSkills",
  contextPressure: "getChatContextPressure",
  tasks: "getChatTasks",
  agents: "getChatAgents",
  streamQuestion: "getStreamQuestion",
  bots: "listBots",
  bot: "getBot",
  botConversations: "listBotConversations",
  botCapabilities: "getBotCapabilityCatalog",
  markRead: "markChatRead",
  setTriage: "setChatTriage",
  interruptAgent: "interruptChatAgent",
  respondQuestion: "respondQuestion",
  inputs: "submitStreamInput",
  runCancel: "cancelRun",
  runRespondApproval: "respondRunApproval",
  runRespondQuestion: "respondRunQuestion",
  runInputs: "submitRunInput",
  createBotChat: "createBotChat",
  uploadAttachment: "uploadChatAttachment",
  removeAttachment: "removeChatAttachment",
  forkChat: "forkChat",
  forkSummaryRetry: "chatForkSummaryAction",
  forkSummarySkip: "chatForkSummaryAction",
  forkSummaryCancel: "chatForkSummaryAction",
  botSession: "getBotSession",
  botSessionImage: "getBotSessionImage",
  botAvatar: "getBotAvatarContent",
  botSessionEntries: "getBotSessionEntries",
  botSend: "sendBotMessage",
  botResume: "resumeBotSession",
  botDismiss: "dismissBotSession",
  botStop: "stopBotSession",
  botAnswerQuestion: "answerBotQuestion",
  botAnswerHandoff: "answerBotHandoff",
  botHandoffOpenOnMac: "openBotHandoffOnMac",
  botPause: "pauseBot",
  botUnpause: "unpauseBot",
  botConnectionRequest: "requestBotConnection",
  botRespondPlan: "respondBotPlan",
  botAnswerAccessRequest: "answerBotAccessRequest",
  botRespondRoutineProposal: "respondBotRoutineProposal",
  botWithdrawQueued: "withdrawBotQueuedMessage",
  uploadBotAttachment: "uploadBotAttachment",
  removeBotAttachment: "removeBotAttachment",
};

interface PeerValidatorContext {
  ajv: ReturnType<typeof createRemoteAjv>;
  validators: Map<string, ValidateFunction | null>;
}

let peerContext: PeerValidatorContext | null = null;

function getPeerContext(): PeerValidatorContext {
  if (!peerContext) {
    const ajv = createRemoteAjv({
      schemaId: PEER_SCHEMA_URN,
      schemas: AIDEN_REMOTE_PEER_SCHEMAS,
    });
    peerContext = {
      ajv,
      validators: new Map(),
    };
  }
  return peerContext;
}

/**
 * Compile and cache an Ajv 2020-12 validator for a peer response operation
 * directly from the modular TypeBox schemas and endpoint definitions (no
 * runtime `openapi.json` import or in-memory `ChatSummary` monkey-patch).
 */
export function getPeerResponseValidator(operation: string): ValidateFunction | null {
  if (!Object.prototype.hasOwnProperty.call(operationIds, operation)) {
    throw new Error("Unsupported peer operation.");
  }
  const ctx = getPeerContext();
  if (ctx.validators.has(operation)) return ctx.validators.get(operation)!;

  const id = operationIds[operation as PeerOperation["operation"]];
  for (const methods of Object.values(AIDEN_REMOTE_OPENAPI_PATHS)) {
    for (const endpoint of Object.values(methods)) {
      if (
        !endpoint ||
        typeof endpoint !== "object" ||
        !("operationId" in endpoint) ||
        (endpoint as { operationId?: unknown }).operationId !== id
      ) {
        continue;
      }
      const responses = (endpoint as unknown as { responses: Record<string, unknown> }).responses;
      const status = Object.keys(responses).find((code) => /^2\d\d$/u.test(code));
      if (!status) break;
      if (status === "204") {
        ctx.validators.set(operation, null);
        return null;
      }
      const response = responses[status] as {
        content?: { "application/json"?: { schema?: Record<string, unknown> } };
      };
      const schema = response?.content?.["application/json"]?.schema;
      if (!schema) break;

      const resolvedSchema = rewriteRefs(schema, PEER_SCHEMA_URN);
      const compiled = ctx.ajv.compile(resolvedSchema);
      ctx.validators.set(operation, compiled);
      return compiled;
    }
  }
  throw new Error("Missing peer response contract.");
}

function rewriteRefs(node: unknown, urn: string): Record<string, unknown> {
  if (Array.isArray(node)) {
    return node.map((item) =>
      item && typeof item === "object" ? rewriteRefs(item, urn) : item,
    ) as unknown as Record<string, unknown>;
  }
  if (!node || typeof node !== "object") {
    return node as Record<string, unknown>;
  }
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(node)) {
    if (key === "$ref" && typeof value === "string" && value.startsWith("#/")) {
      out[key] = `${urn}${value}`;
    } else if (value && typeof value === "object") {
      out[key] = rewriteRefs(value, urn);
    } else {
      out[key] = value;
    }
  }
  return out;
}

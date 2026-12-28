// Chat ↔ pull request IPC. The renderer only ever sends a chat id plus small
// allowlisted inputs (URL, ref, create fields); every value is parsed here and
// all GitHub traffic stays in the main process through `gh`.

import { createTrustedIpc } from "../platform.js";
import { singleArg, tripleArgs, tupleArgs } from "../trusted-ipc-core.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { PULL_REQUEST_IPC_GROUP } from "./core-lazy-groups.js";
import {
  isSafeChatPullRequestChatId,
  normalizePullRequestRef,
  parseExpectedHeadSha,
  parsePullRequestRepository,
} from "../../renderer/shared/chat-pull-requests.js";
import { chatPullRequestService } from "../services/chat-pull-request-service-main.js";

function asChatId(value: unknown): string {
  if (!isSafeChatPullRequestChatId(value)) throw new Error("The chat identifier is invalid.");
  return value;
}

function asBoundedString(value: unknown, name: string, maxLength: number): string {
  if (typeof value !== "string") throw new Error(`${name} must be a string.`);
  const trimmed = value.replace(/\p{Cc}+/gu, " ").trim();
  if (!trimmed || trimmed.length > maxLength) {
    throw new Error(`${name} must be 1-${maxLength} characters.`);
  }
  return trimmed;
}

function asOptionalBoundedString(
  value: unknown,
  name: string,
  maxLength: number,
): string | undefined {
  if (value === undefined || value === null || value === "") return undefined;
  return asBoundedString(value, name, maxLength);
}

function asRecord(value: unknown, name: string): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error(`${name} must be an object.`);
  }
  return value as Record<string, unknown>;
}

function asPullRequestRef(value: unknown) {
  const ref = normalizePullRequestRef(value);
  if (!ref) throw new Error("The pull request reference is invalid.");
  return ref;
}

function asLinkInput(value: unknown): { url: string } {
  const input = asRecord(value, "input");
  return { url: asBoundedString(input.url, "url", 2_048) };
}

function asCreateInput(value: unknown) {
  const input = asRecord(value, "input");
  return {
    workspaceId: asBoundedString(input.workspaceId, "workspaceId", 128),
    title: asBoundedString(input.title, "title", 512),
    body: asOptionalBoundedString(input.body, "body", 64 * 1_024),
    baseBranch: asBoundedString(input.baseBranch, "baseBranch", 256),
    headBranch: asBoundedString(input.headBranch, "headBranch", 256),
    expectedHeadSha: parseExpectedHeadSha(input.expectedHeadSha),
    repository: parsePullRequestRepository(input.repository),
    draft: input.draft === true,
  };
}

function asDetectInput(value: unknown) {
  const input = asRecord(value, "input");
  return {
    workspaceId: asBoundedString(input.workspaceId, "workspaceId", 128),
    headBranch: asBoundedString(input.headBranch, "headBranch", 256),
    expectedHeadSha: parseExpectedHeadSha(input.expectedHeadSha),
    repository: parsePullRequestRepository(input.repository),
  };
}

export function registerPullRequestHandlers(): void {
  bindTrustedIpcGroup(PULL_REQUEST_IPC_GROUP, createTrustedIpc(), {
    "pullRequests:current": {
      decode: singleArg(asChatId),
      handle: async (_event, chatId) => chatPullRequestService.current(chatId),
    },
    "pullRequests:candidates": {
      decode: tupleArgs(asChatId, (workspaceId) =>
        asOptionalBoundedString(workspaceId, "workspaceId", 128),
      ),
      handle: async (_event, chatId, workspaceId) =>
        chatPullRequestService.candidates(chatId, workspaceId),
    },
    "pullRequests:link": {
      decode: tupleArgs(asChatId, asLinkInput),
      handle: async (_event, chatId, input) => chatPullRequestService.link(chatId, input),
    },
    "pullRequests:linkRef": {
      decode: tupleArgs(asChatId, (input) => {
        const record = asRecord(input, "input");
        return {
          ref: asPullRequestRef(record),
          source: (record.source === "branch-discovered" ? "branch-discovered" : "manual") as
            | "branch-discovered"
            | "manual",
        };
      }),
      handle: async (_event, chatId, input) =>
        chatPullRequestService.linkExisting(chatId, input.ref, input.source),
    },
    "pullRequests:unlink": {
      decode: tupleArgs(asChatId, asPullRequestRef),
      handle: async (_event, chatId, ref) => chatPullRequestService.unlink(chatId, ref),
    },
    "pullRequests:refresh": {
      decode: tupleArgs(asChatId, (ref) =>
        ref === undefined || ref === null ? undefined : asPullRequestRef(ref),
      ),
      handle: async (_event, chatId, ref) => chatPullRequestService.refresh(chatId, ref),
    },
    "pullRequests:detectAfterPush": {
      decode: tupleArgs(asChatId, asDetectInput),
      handle: async (_event, chatId, input) =>
        chatPullRequestService.detectAfterPush(chatId, input),
    },
    "pullRequests:create": {
      decode: tupleArgs(asChatId, asCreateInput),
      handle: async (_event, chatId, input) => chatPullRequestService.create(chatId, input),
    },
    "pullRequests:dismissPending": {
      decode: tupleArgs(asChatId, (operationId) => asBoundedString(operationId, "operationId", 64)),
      handle: async (_event, chatId, operationId) =>
        chatPullRequestService.dismissPending(chatId, operationId),
    },
    "pullRequests:pending": {
      decode: singleArg(asChatId),
      handle: async (_event, chatId) => chatPullRequestService.reconcilePending(chatId),
    },
    "pullRequests:adopt": {
      decode: tripleArgs(
        asChatId,
        (operationId) => asBoundedString(operationId, "operationId", 64),
        asPullRequestRef,
      ),
      handle: async (_event, chatId, operationId, ref) =>
        chatPullRequestService.adoptCandidate(chatId, operationId, ref),
    },
  });
}

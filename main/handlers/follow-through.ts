import { createTrustedIpc } from "../platform.js";
import { singleArg } from "../trusted-ipc-core.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { FOLLOW_THROUGH_IPC_GROUP } from "./core-lazy-groups.js";
import { isBackgroundJobId } from "../../renderer/shared/background-jobs.js";
import {
  normalizeGitHubHost,
  normalizeGitHubRepositoryIdentity,
} from "../../renderer/shared/chat-pull-requests.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { chatPullRequestService } from "../services/chat-pull-request-service-main.js";
import {
  cancelCheckBackForPerson,
  chatFollowThrough,
  followChatPullRequest,
  pullRequestFollows,
  readJobOutput,
  resolvePullRequestTarget,
  stopJobForPerson,
} from "../services/follow-through/follow-through-main.js";

function record(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value))
    throw new Error("Invalid request.");
  return value as Record<string, unknown>;
}

function chatId(value: unknown): string {
  if (typeof value !== "string" || !value || value.length > 200) throw new Error("Invalid chat.");
  return value;
}

function jobId(value: unknown): string {
  if (!isBackgroundJobId(value)) throw new Error("Invalid background job.");
  return value;
}

function activeDocument(event: Parameters<typeof rendererDocumentOwner>[0]): void {
  rendererDocumentOwner(
    event,
    () => new Error("Follow-through changes require the active application document."),
  );
}

export function registerFollowThroughHandlers(): void {
  bindTrustedIpcGroup(FOLLOW_THROUGH_IPC_GROUP, createTrustedIpc(), {
    "chats:followThrough": {
      decode: singleArg(chatId),
      handle: (_event, id) => chatFollowThrough(id),
    },
    "chats:followThroughJobOutput": {
      decode: singleArg((input) => {
        const value = record(input);
        return { chatId: chatId(value.chatId), jobId: jobId(value.jobId) };
      }),
      handle: (_event, input) => readJobOutput(input.chatId, input.jobId),
    },
    "chats:followThroughStopJob": {
      decode: singleArg((input) => {
        const value = record(input);
        return { chatId: chatId(value.chatId), jobId: jobId(value.jobId) };
      }),
      handle: async (event, input) => {
        activeDocument(event);
        await stopJobForPerson(input.chatId, input.jobId);
      },
    },
    "chats:followThroughFollowPullRequest": {
      decode: singleArg((input) => ({ chatId: chatId(record(input).chatId) })),
      handle: async (event, input) => {
        activeDocument(event);
        await followChatPullRequest(input.chatId, () =>
          resolvePullRequestTarget(input.chatId, undefined, (chat) =>
            chatPullRequestService.current(chat),
          ),
        );
      },
    },
    "chats:followThroughStopFollow": {
      decode: singleArg((input) => {
        const value = record(input);
        const host = normalizeGitHubHost(value.host);
        const repository = normalizeGitHubRepositoryIdentity(value.repository);
        const number =
          typeof value.number === "number" && Number.isSafeInteger(value.number) && value.number > 0
            ? value.number
            : undefined;
        if (!host || !repository || !number) throw new Error("Invalid pull request.");
        return { chatId: chatId(value.chatId), host, repository, number };
      }),
      handle: (event, input) => {
        activeDocument(event);
        pullRequestFollows.stop(
          input.chatId,
          { host: input.host, repository: input.repository, number: input.number },
          "person",
        );
      },
    },
    // The person opened a chat's followed pull requests, or the app came back
    // online: read them soon. Debounced and rate-capped in PullRequestFollows.
    "chats:followThroughNudgePullRequests": {
      decode: singleArg((input) => {
        const value = record(input);
        return value.chatId === undefined ? {} : { chatId: chatId(value.chatId) };
      }),
      handle: (event, input) => {
        activeDocument(event);
        if (input.chatId === undefined) {
          pullRequestFollows.nudgeAll("ambient");
          return;
        }
        pullRequestFollows.nudge(input.chatId, "action");
      },
    },
    "chats:followThroughCancelCheckBack": {
      decode: singleArg((input) => {
        const value = record(input);
        if (typeof value.id !== "string" || !value.id || value.id.length > 200)
          throw new Error("Invalid check-back.");
        return { chatId: chatId(value.chatId), id: value.id };
      }),
      handle: (event, input) => {
        activeDocument(event);
        return cancelCheckBackForPerson(input.chatId, input.id);
      },
    },
  });
}

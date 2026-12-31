import { createTrustedIpc } from "../platform.js";
import { noArgs, singleArg } from "../trusted-ipc-core.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { ASSISTANT_LIVE_IPC_GROUP } from "./feature-lazy-groups.js";
import {
  authorizeAidenLiveComputerUse,
  geminiLiveService,
  liveDisplaySourcesFor,
} from "../services/gemini-live/service-main.js";
import { rendererDocumentOwner } from "../services/renderer-document-owner.js";
import { bindGeminiLiveDisplayMediaDocument } from "../services/gemini-live/display-media-contract.js";
import {
  parseAssistantLiveStartIntent,
  parseAssistantLiveAudioIntent,
  parseAssistantLiveEmptyIntent,
  parseAssistantLiveFrameIntent,
  parseAssistantLiveDisplayBindIntent,
  parseAssistantLiveDisplayReleaseIntent,
  parseAssistantLiveStopIntent,
  parseAssistantLiveToolResultIntent,
  parseAssistantLiveNoteIntent,
} from "./assistant-live-parse.js";
import { invokeAssistantLiveStart } from "./assistant-live-start.js";
import { invokeAssistantLiveStatus } from "./assistant-live-status.js";

function owner(event: Electron.IpcMainInvokeEvent) {
  return rendererDocumentOwner(
    event,
    () => new Error("Assistant Live must be controlled by the active application document."),
  );
}

export function registerAssistantLiveHandlers(): void {
  bindTrustedIpcGroup(ASSISTANT_LIVE_IPC_GROUP, createTrustedIpc(), {
    "assistant-live:status": {
      decode: noArgs,
      handle: (event) => invokeAssistantLiveStatus(geminiLiveService, owner(event)),
    },
    "assistant-live:authorize-computer-use": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        parseAssistantLiveStopIntent(input);
        return authorizeAidenLiveComputerUse(owner(event));
      },
    },
    "assistant-live:start": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        const requestOwner = owner(event);
        const intent = parseAssistantLiveStartIntent(input);
        return invokeAssistantLiveStart(geminiLiveService, requestOwner, intent);
      },
    },
    "assistant-live:stop": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        parseAssistantLiveStopIntent(input);
        return geminiLiveService.stop(owner(event));
      },
    },
    "assistant-live:audio": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        const intent = parseAssistantLiveAudioIntent(input);
        return geminiLiveService.sendAudio(owner(event), intent.sessionId, intent.pcm);
      },
    },
    "assistant-live:display-sources": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        parseAssistantLiveEmptyIntent(input, "display-sources");
        return liveDisplaySourcesFor(owner(event));
      },
    },
    "assistant-live:display-bind": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        const intent = parseAssistantLiveDisplayBindIntent(input);
        const binding = bindGeminiLiveDisplayMediaDocument(event, intent.sourceId);
        return geminiLiveService.bindDisplayMedia(owner(event), binding);
      },
    },
    "assistant-live:display-release": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        const intent = parseAssistantLiveDisplayReleaseIntent(input);
        return geminiLiveService.releaseDisplayMedia(owner(event), intent.bindingId);
      },
    },
    "assistant-live:frame": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        const intent = parseAssistantLiveFrameIntent(input);
        return geminiLiveService.sendFrame(owner(event), intent.sessionId, intent.frame);
      },
    },
    "assistant-live:tool-result": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        const intent = parseAssistantLiveToolResultIntent(input);
        return geminiLiveService.rendererToolResult(
          owner(event),
          intent.sessionId,
          intent.requestId,
          intent.response,
        );
      },
    },
    "assistant-live:note": {
      decode: singleArg((input) => input),
      handle: (event, input) => {
        const intent = parseAssistantLiveNoteIntent(input);
        return intent.awaitDelivery
          ? geminiLiveService.deliverNote(owner(event), intent.sessionId, intent.text)
          : geminiLiveService.sendNote(owner(event), intent.sessionId, intent.text);
      },
    },
  });
}

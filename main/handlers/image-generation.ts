import { createTrustedIpc, logger } from "../platform.js";
import { noArgs, singleArg } from "../trusted-ipc-core.js";
import { runImageGenerationAction } from "../services/image-generation/action.js";
import { imageGeneration } from "../services/image-generation/runtime-main.js";
import { bindTrustedIpcGroup } from "./define-ipc-group.js";
import { IMAGE_GENERATION_IPC_GROUP } from "./core-lazy-groups.js";
import {
  parseAddCustomModelRequest,
  parseModelRef,
  parseProviderRequest,
  parseSetDefaultModelRequest,
  parseSetKeyRequest,
  parseSetModelEnabledRequest,
  parseSetModelsEnabledRequest,
} from "./image-generation-parse.js";

function unexpected(action: string) {
  return (error: unknown) =>
    logger.warn("image-generation", `Image Generation ${action} failed.`, {
      errorType: error instanceof Error ? error.name : typeof error,
    });
}

export function registerImageGenerationHandlers(): void {
  bindTrustedIpcGroup(IMAGE_GENERATION_IPC_GROUP, createTrustedIpc(), {
    "imageGeneration:state": {
      decode: noArgs,
      handle: async () => imageGeneration.getState(),
    },
    "imageGeneration:setKey": {
      decode: singleArg((input) => input),
      handle: async (_event, input) =>
        runImageGenerationAction(() => {
          const request = parseSetKeyRequest(input);
          return imageGeneration.setKey(request.provider, request.key);
        }, unexpected("key save")),
    },
    "imageGeneration:removeKey": {
      decode: singleArg((input) => input),
      handle: async (_event, input) =>
        runImageGenerationAction(
          () => imageGeneration.removeKey(parseProviderRequest(input).provider),
          unexpected("key removal"),
        ),
    },
    "imageGeneration:setModelEnabled": {
      decode: singleArg((input) => input),
      handle: async (_event, input) =>
        runImageGenerationAction(() => {
          const request = parseSetModelEnabledRequest(input);
          return imageGeneration.setModelEnabled(request.provider, request.id, request.enabled);
        }, unexpected("model toggle")),
    },
    "imageGeneration:setModelsEnabled": {
      decode: singleArg((input) => input),
      handle: async (_event, input) =>
        runImageGenerationAction(
          () => imageGeneration.setModelsEnabled(parseSetModelsEnabledRequest(input).changes),
          unexpected("bulk model toggle"),
        ),
    },
    "imageGeneration:setDefaultModel": {
      decode: singleArg((input) => input),
      handle: async (_event, input) =>
        runImageGenerationAction(
          () => imageGeneration.setDefaultModel(parseSetDefaultModelRequest(input)),
          unexpected("default model"),
        ),
    },
    "imageGeneration:addCustomModel": {
      decode: singleArg((input) => input),
      handle: async (_event, input) =>
        runImageGenerationAction(
          () => imageGeneration.addCustomModel(parseAddCustomModelRequest(input)),
          unexpected("custom model"),
        ),
    },
    "imageGeneration:removeCustomModel": {
      decode: singleArg((input) => input),
      handle: async (_event, input) =>
        runImageGenerationAction(
          () => imageGeneration.removeCustomModel(parseModelRef(input)),
          unexpected("custom model removal"),
        ),
    },
    "imageGeneration:fetchModels": {
      decode: singleArg((input) => input),
      handle: async (_event, input) =>
        runImageGenerationAction(
          () => imageGeneration.fetchModels(parseProviderRequest(input).provider),
          unexpected("model fetch"),
        ),
    },
  });
}

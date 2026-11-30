// Electron-free IPC handler registration for `imageGeneration:*` channels.
// Every channel validates its sender before touching parsers, credentials,
// settings, or the network.

import { runImageGenerationAction } from "../services/image-generation/action.js";
import type { ImageGenerationRuntime } from "../services/image-generation/runtime.js";
import {
  parseAddCustomModelRequest,
  parseModelRef,
  parseProviderRequest,
  parseSetDefaultModelRequest,
  parseSetKeyRequest,
  parseSetModelEnabledRequest,
  parseSetModelsEnabledRequest,
} from "./image-generation-parse.js";

export type ImageGenerationHandlerRuntime = Pick<
  ImageGenerationRuntime,
  | "getState"
  | "setKey"
  | "removeKey"
  | "setModelEnabled"
  | "setModelsEnabled"
  | "setDefaultModel"
  | "addCustomModel"
  | "removeCustomModel"
  | "fetchModels"
>;

export interface ImageGenerationHandlerDependencies<Event> {
  handle(channel: string, handler: (event: Event, input: unknown) => Promise<unknown>): void;
  /** Throws unless the request came from the active main application window/document. */
  requireSender(event: Event): void;
  runtime: ImageGenerationHandlerRuntime;
  onUnexpected?: (action: string, error: unknown) => void;
}

export function registerImageGenerationHandlersWithDeps<Event>(
  dependencies: ImageGenerationHandlerDependencies<Event>,
): void {
  const { runtime, requireSender } = dependencies;
  const unexpected = (action: string) => (error: unknown) => dependencies.onUnexpected?.(action, error);

  const handle = (
    channel: string,
    handler: (event: Event, input: unknown) => Promise<unknown>,
  ): void => {
    dependencies.handle(channel, async (event, input) => {
      requireSender(event);
      return handler(event, input);
    });
  };

  handle("imageGeneration:state", async () => runtime.getState());
  handle("imageGeneration:setKey", async (_event, input) =>
    runImageGenerationAction(() => {
      const request = parseSetKeyRequest(input);
      return runtime.setKey(request.provider, request.key);
    }, unexpected("key save")),
  );
  handle("imageGeneration:removeKey", async (_event, input) =>
    runImageGenerationAction(
      () => runtime.removeKey(parseProviderRequest(input).provider),
      unexpected("key removal"),
    ),
  );
  handle("imageGeneration:setModelEnabled", async (_event, input) =>
    runImageGenerationAction(() => {
      const request = parseSetModelEnabledRequest(input);
      return runtime.setModelEnabled(request.provider, request.id, request.enabled);
    }, unexpected("model toggle")),
  );
  handle("imageGeneration:setModelsEnabled", async (_event, input) =>
    runImageGenerationAction(
      () => runtime.setModelsEnabled(parseSetModelsEnabledRequest(input).changes),
      unexpected("bulk model toggle"),
    ),
  );
  handle("imageGeneration:setDefaultModel", async (_event, input) =>
    runImageGenerationAction(
      () => runtime.setDefaultModel(parseSetDefaultModelRequest(input)),
      unexpected("default model"),
    ),
  );
  handle("imageGeneration:addCustomModel", async (_event, input) =>
    runImageGenerationAction(
      () => runtime.addCustomModel(parseAddCustomModelRequest(input)),
      unexpected("custom model"),
    ),
  );
  handle("imageGeneration:removeCustomModel", async (_event, input) =>
    runImageGenerationAction(
      () => runtime.removeCustomModel(parseModelRef(input)),
      unexpected("custom model removal"),
    ),
  );
  handle("imageGeneration:fetchModels", async (_event, input) =>
    runImageGenerationAction(
      () => runtime.fetchModels(parseProviderRequest(input).provider),
      unexpected("model fetch"),
    ),
  );
}

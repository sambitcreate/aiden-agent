import { invoke } from "./ipc-bridge";
import type {
  ImageGenerationActionResult,
  ImageGenerationAddCustomModelRequest,
  ImageGenerationProviderId,
  ImageGenerationSetModelEnabledRequest,
  ImageGenerationState,
  ImageModelRef,
} from "../shared/image-generation/types";
import type { TranscriptImage } from "../shared/transcript-images";

/** Settings → Image Generation. Keys go in only; state is redacted. */
export const imageGenerationApi = {
  state: () => invoke<ImageGenerationState>("imageGeneration:state"),
  setKey: (provider: ImageGenerationProviderId, key: string) =>
    invoke<ImageGenerationActionResult>("imageGeneration:setKey", { provider, key }),
  removeKey: (provider: ImageGenerationProviderId) =>
    invoke<ImageGenerationActionResult>("imageGeneration:removeKey", { provider }),
  setModelEnabled: (provider: ImageGenerationProviderId, id: string, enabled: boolean) =>
    invoke<ImageGenerationActionResult>("imageGeneration:setModelEnabled", {
      provider,
      id,
      enabled,
    }),
  /** One write for many enable choices (Settings' bulk actions). */
  setModelsEnabled: (changes: ImageGenerationSetModelEnabledRequest[]) =>
    invoke<ImageGenerationActionResult>("imageGeneration:setModelsEnabled", { changes }),
  setDefaultModel: (model: ImageModelRef | null) =>
    invoke<ImageGenerationActionResult>("imageGeneration:setDefaultModel", model),
  addCustomModel: (request: ImageGenerationAddCustomModelRequest) =>
    invoke<ImageGenerationActionResult>("imageGeneration:addCustomModel", request),
  removeCustomModel: (model: ImageModelRef) =>
    invoke<ImageGenerationActionResult>("imageGeneration:removeCustomModel", model),
  /** User-initiated only: the one network path on this page. */
  fetchModels: (provider: ImageGenerationProviderId) =>
    invoke<ImageGenerationActionResult>("imageGeneration:fetchModels", { provider }),
};

export const transcriptImagesApi = {
  load: (url: string) => invoke<TranscriptImage>("chat:loadTranscriptImage", url),
};

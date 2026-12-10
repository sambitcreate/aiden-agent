import type { Api, Model } from "@earendil-works/pi-ai";
import { getBuiltinModels } from "@earendil-works/pi-ai/providers/all";
import {
  GOOGLE_PROVIDER_ID,
  isSelectableGoogleCatalogModel,
} from "../../renderer/shared/google-provider.js";
import {
  googleThinkingCanDisable,
  googleThinkingLevelsForModel,
  isGoogleThinkingLevel,
  type GoogleThinkingLevel,
} from "../../renderer/shared/google-thinking.js";
import type { ProviderModelMetadata, StoredProvider } from "./types.js";

export { GOOGLE_PROVIDER_ID };

export const GOOGLE_PROVIDER_LABEL = "Google Gemini";
export const GOOGLE_BASE_URL = "https://generativelanguage.googleapis.com/v1beta";
export const GOOGLE_DEFAULT_MODEL = "gemini-2.5-flash";

const builtinGoogleModels = getBuiltinModels("google");
const builtinGoogleModelIds = builtinGoogleModels.map((model) => model.id);
const builtinGoogleModelIdSet = new Set(builtinGoogleModelIds);

function googleModelMetadata(model: Model<Api>): ProviderModelMetadata {
  return {
    source: "provider",
    name: model.name,
    type: "llm",
    vision: model.input.includes("image"),
    reasoning: model.reasoning,
    thinkingLevels: googleThinkingLevelsForModel(model),
    thinkingCanDisable: googleThinkingCanDisable(model),
    contextLength: model.contextWindow,
  };
}

export function googleProviderModels(): readonly Model<Api>[] {
  // Keep the historical preset helpers intact for exact config migration matching.
  return builtinGoogleModels.filter((model) => isSelectableGoogleCatalogModel(model.id));
}

export function googleProviderModelIds(): string[] {
  return [...builtinGoogleModelIds];
}

export function googleProviderModelMetadata(): Record<string, ProviderModelMetadata> {
  return Object.fromEntries(
    builtinGoogleModels.map((model) => [model.id, googleModelMetadata(model)]),
  );
}

export function parseGoogleThinkingSelection(
  modelIdValue: unknown,
  levelValue: unknown,
  resolveModel: (
    modelId: string,
  ) => Pick<Model<Api>, "reasoning" | "thinkingLevelMap"> | undefined = (modelId) =>
    builtinGoogleModels.find((candidate) => candidate.id === modelId),
): { modelId: string; level: GoogleThinkingLevel } {
  if (typeof modelIdValue !== "string") throw new Error("Invalid Google model.");
  const model = resolveModel(modelIdValue);
  if (!model?.reasoning) throw new Error("This Google model does not support thinking.");
  if (
    !isGoogleThinkingLevel(levelValue) ||
    !googleThinkingLevelsForModel(model).includes(levelValue)
  ) {
    throw new Error("This thinking level is not supported by the selected Google model.");
  }
  return { modelId: modelIdValue, level: levelValue };
}

export function canonicalGoogleProvider(existing?: StoredProvider): StoredProvider {
  const existingNativeModels =
    existing?.id === GOOGLE_PROVIDER_ID
      ? existing.models.filter((modelId) => builtinGoogleModelIdSet.has(modelId))
      : undefined;
  const models = existingNativeModels ?? googleProviderModelIds();
  const defaultModel =
    existing?.defaultModel && models.includes(existing.defaultModel)
      ? existing.defaultModel
      : models.includes(GOOGLE_DEFAULT_MODEL)
        ? GOOGLE_DEFAULT_MODEL
        : models[0];
  const metadata = googleProviderModelMetadata();
  return {
    id: GOOGLE_PROVIDER_ID,
    kind: "openai",
    label: GOOGLE_PROVIDER_LABEL,
    baseUrl: GOOGLE_BASE_URL,
    models,
    modelMetadata: Object.fromEntries(models.map((modelId) => [modelId, metadata[modelId]])),
    defaultModel,
    needsKey: true,
    deployment: "hosted",
    isPreset: true,
  };
}

import type { Api, Model } from "@earendil-works/pi-ai";
import { getBuiltinModels } from "@earendil-works/pi-ai/providers/all";
import {
  anthropicThinkingLevelsForModel,
  isAnthropicThinkingLevel,
  type AnthropicThinkingLevel,
} from "../../renderer/shared/anthropic-thinking.js";

export const ANTHROPIC_PROVIDER_ID = "anthropic";

const builtinAnthropicModels = getBuiltinModels(ANTHROPIC_PROVIDER_ID);
const modelsById = new Map(builtinAnthropicModels.map((model) => [model.id, model]));

export function parseAnthropicThinkingSelection(
  modelIdValue: unknown,
  levelValue: unknown,
  resolveModel: (
    modelId: string,
  ) => Pick<Model<Api>, "reasoning" | "thinkingLevelMap"> | undefined = (modelId) =>
    modelsById.get(modelId),
): { modelId: string; level: AnthropicThinkingLevel } {
  if (typeof modelIdValue !== "string") {
    throw new Error("Invalid Anthropic model.");
  }
  const model = resolveModel(modelIdValue);
  if (!model?.reasoning) {
    throw new Error("This Anthropic model does not support thinking.");
  }
  if (
    !isAnthropicThinkingLevel(levelValue) ||
    !anthropicThinkingLevelsForModel(model).includes(levelValue)
  ) {
    throw new Error("This thinking level is not supported by the selected Anthropic model.");
  }
  return { modelId: modelIdValue, level: levelValue };
}

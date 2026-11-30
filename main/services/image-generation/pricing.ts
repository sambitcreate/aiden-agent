// Offline per-image USD baseline cost estimates for display and spending-budget
// accounting across Aiden's image providers. Never contacts the network and
// never orders, seeds, or routes models by price.

export interface EstimateImageRequestUsdInput {
  provider: string;
  model: string;
  count?: number;
  resolution?: string;
  quality?: string;
  size?: string;
}

type QualityTier = "low" | "medium" | "high";
type ResolutionTier = "1K" | "2K" | "4K" | undefined;

interface PricingContext {
  quality: QualityTier;
  resolution: ResolutionTier;
  wideOrTallDalle: boolean;
}

function normalizeQuality(value: string | undefined): QualityTier {
  const normalized = value?.trim().toLowerCase();
  if (normalized === "low") return "low";
  if (normalized === "high" || normalized === "hd") return "high";
  return "medium";
}

function normalizeResolution(value: string | undefined): ResolutionTier {
  const upper = value?.trim().toUpperCase();
  if (upper === "1K" || upper === "2K" || upper === "4K") return upper;
  return undefined;
}

function roundUsd(amount: number): number {
  return Math.round(amount * 1_000_000) / 1_000_000;
}

function directGooglePerImageUsd(model: string, ctx: PricingContext): number | undefined {
  if (model.startsWith("gemini-2.5-flash-image")) return 0.039;
  if (model.startsWith("gemini-3-pro-image")) return ctx.resolution === "4K" ? 0.24 : 0.134;
  if (model.startsWith("gemini-3.1-flash-image")) {
    if (ctx.resolution === "4K") return 0.15;
    if (ctx.resolution === "2K") return 0.1;
    return 0.067;
  }
  if (/^imagen-4.*ultra/u.test(model)) return 0.06;
  if (/^imagen-4.*fast/u.test(model)) return 0.02;
  if (model.startsWith("imagen-4")) return 0.04;
  if (model.startsWith("imagen-3")) return 0.03;
  return undefined;
}

function directOpenAIPerImageUsd(model: string, ctx: PricingContext): number | undefined {
  if (model.startsWith("gpt-image-1-mini")) {
    if (ctx.quality === "low") return 0.005;
    if (ctx.quality === "high") return 0.036;
    return 0.011;
  }
  if (model.startsWith("gpt-image-1") || model.startsWith("gpt-image-2")) {
    if (ctx.quality === "low") return 0.011;
    if (ctx.quality === "high") return 0.167;
    return 0.042;
  }
  if (model.startsWith("dall-e-3")) {
    if (ctx.quality === "high") return ctx.wideOrTallDalle ? 0.12 : 0.08;
    return ctx.wideOrTallDalle ? 0.08 : 0.04;
  }
  return undefined;
}

const HOSTED_MODEL_BASELINES: readonly (readonly [RegExp, number | ((ctx: PricingContext) => number)])[] = [
  [/flux.*schnell/u, 0.003],
  [/flux.*(?:dev|klein)/u, 0.025],
  [/flux.*kontext.*max/u, 0.08],
  [/flux.*kontext/u, 0.04],
  [/flux.*(?:1\.1[._/-]?pro[._/-]?ultra|ultra)/u, 0.06],
  [/flux[._/-]?3(?:[^0-9]|$)/u, 0.06],
  [/flux[._/-]?2[._/-]?max/u, 0.07],
  [/flux[._/-]?2[._/-]?flex/u, 0.04],
  [/flux[._/-]?2[._/-]?pro|flux[._/-]?1\.1[._/-]?pro|flux[._/-]?pro/u, 0.04],
  [/nano-banana-pro|gemini-3-pro-image/u, (ctx) => (ctx.resolution === "4K" ? 0.24 : 0.15)],
  [/nano-banana|gemini-2\.5-flash-image/u, (ctx) => (ctx.resolution === "4K" ? 0.078 : 0.039)],
  [
    /gemini-3\.1-flash-image/u,
    (ctx) => (ctx.resolution === "4K" ? 0.15 : ctx.resolution === "2K" ? 0.1 : 0.067),
  ],
  [/imagen-4.*ultra/u, 0.06],
  [/imagen-4.*fast/u, 0.02],
  [/imagen-4/u, 0.04],
  [/imagen-3/u, 0.03],
  [
    /gpt-image-1-mini|gpt-5-image-mini/u,
    (ctx) => (ctx.quality === "low" ? 0.005 : ctx.quality === "high" ? 0.036 : 0.011),
  ],
  [/gpt-image-2\.5/u, 0.06],
  [
    /gpt-image|gpt-5(?:\.\d+)?-image/u,
    (ctx) => (ctx.quality === "low" ? 0.011 : ctx.quality === "high" ? 0.167 : 0.042),
  ],
  [/dall-e-3/u, (ctx) => (ctx.quality === "high" ? (ctx.wideOrTallDalle ? 0.12 : 0.08) : ctx.wideOrTallDalle ? 0.08 : 0.04)],
  [/seedream.*flash/u, 0.02],
  [/seedream/u, 0.04],
  [/grok-imagine/u, 0.07],
  [/ideogram.*turbo/u, 0.03],
  [/ideogram/u, 0.06],
  [/recraft/u, 0.04],
  [/qwen-image/u, 0.03],
  [/mai-image/u, 0.04],
  [/muse-image/u, 0.04],
  [/krea/u, 0.05],
  [/hunyuan-image/u, 0.04],
  [/kling-image/u, 0.04],
  [/photon/u, 0.03],
  [/minimax.*image-01/u, 0.01],
  [/fibo/u, 0.04],
  [/stable-diffusion.*3\.?5|sd-?3\.?5/u, 0.065],
  [/(?:^|\/)sana(?:$|[-_])/u, 0.005],
];

function hostedPerImageUsd(model: string, ctx: PricingContext): number | undefined {
  for (const [pattern, rate] of HOSTED_MODEL_BASELINES) {
    if (pattern.test(model)) {
      return typeof rate === "function" ? rate(ctx) : rate;
    }
  }
  return undefined;
}

/**
 * Estimate the USD cost of an image-generation request from offline curated
 * per-image baselines. Returns undefined for unknown custom models or invalid
 * counts.
 */
export function estimateImageRequestUsd(input: EstimateImageRequestUsdInput): number | undefined {
  const provider = input.provider.trim().toLowerCase();
  const model = input.model.trim().toLowerCase();
  if (!provider || !model) return undefined;

  const count =
    input.count === undefined
      ? 1
      : typeof input.count === "number" && Number.isFinite(input.count) && input.count > 0
        ? Math.floor(input.count)
        : 0;
  if (count <= 0) return undefined;

  const size = input.size?.trim().toLowerCase() ?? input.resolution?.trim().toLowerCase();
  const ctx: PricingContext = {
    quality: normalizeQuality(input.quality),
    resolution: normalizeResolution(input.resolution ?? input.size),
    wideOrTallDalle: size === "1792x1024" || size === "1024x1792",
  };

  let perImage: number | undefined;
  if (provider === "google") {
    perImage = directGooglePerImageUsd(model, ctx);
  } else if (provider === "openai") {
    perImage = directOpenAIPerImageUsd(model, ctx);
  } else if (provider === "fal" || provider === "replicate" || provider === "openrouter") {
    perImage = hostedPerImageUsd(model, ctx);
  }

  return perImage !== undefined ? roundUsd(perImage * count) : undefined;
}

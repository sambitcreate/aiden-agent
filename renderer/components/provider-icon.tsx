import { resolveProviderIconSlug, type ProviderIconSlug } from "../lib/pi-provider-display";
import { cn } from "../lib/ui-utils";
import { providerArtworkDataUrl, type ProviderArtwork } from "../shared/provider-artwork";
import { MarkInitial, ThemedMark } from "./themed-mark";

const CLOUDFLARE_ICON_URL = new URL(
  "../assets/provider-logos/cloudflare-ai-gateway.svg",
  import.meta.url,
).href;
const GOOGLE_ICON_URL = new URL("../assets/provider-logos/google.svg", import.meta.url).href;
const KIMI_ICON_URL = new URL("../assets/provider-logos/kimi-coding.svg", import.meta.url).href;
const MINIMAX_ICON_URL = new URL("../assets/provider-logos/minimax.svg", import.meta.url).href;
const OPENAI_ICON_URL = new URL("../assets/provider-logos/openai.svg", import.meta.url).href;
const OPENCODE_ICON_URL = new URL("../assets/provider-logos/opencode.svg", import.meta.url).href;
const XIAOMI_ICON_URL = new URL("../assets/provider-logos/xiaomi.svg", import.meta.url).href;
const ZAI_ICON_URL = new URL("../assets/provider-logos/zai.svg", import.meta.url).href;

const PROVIDER_ICON_URLS: Readonly<Record<ProviderIconSlug, string>> = {
  "amazon-bedrock": new URL("../assets/provider-logos/amazon-bedrock.svg", import.meta.url).href,
  "ant-ling": new URL("../assets/provider-logos/ant-ling.svg", import.meta.url).href,
  anthropic: new URL("../assets/provider-logos/anthropic.svg", import.meta.url).href,
  "apple-foundation-models": new URL(
    "../assets/provider-logos/apple-foundation-models.svg",
    import.meta.url,
  ).href,
  "azure-openai-responses": new URL(
    "../assets/provider-logos/azure-openai-responses.svg",
    import.meta.url,
  ).href,
  cerebras: new URL("../assets/provider-logos/cerebras.svg", import.meta.url).href,
  claude: new URL("../assets/provider-logos/claude.svg", import.meta.url).href,
  "cloudflare-ai-gateway": CLOUDFLARE_ICON_URL,
  "cloudflare-workers-ai": CLOUDFLARE_ICON_URL,
  concentrate: new URL("../assets/provider-logos/concentrate.svg", import.meta.url).href,
  deepseek: new URL("../assets/provider-logos/deepseek.svg", import.meta.url).href,
  fireworks: new URL("../assets/provider-logos/fireworks.svg", import.meta.url).href,
  "github-copilot": new URL("../assets/provider-logos/github-copilot.svg", import.meta.url).href,
  antigravity: new URL("../assets/provider-logos/antigravity.svg", import.meta.url).href,
  google: GOOGLE_ICON_URL,
  "google-vertex": GOOGLE_ICON_URL,
  grok: new URL("../assets/provider-logos/grok.svg", import.meta.url).href,
  groq: new URL("../assets/provider-logos/groq.svg", import.meta.url).href,
  huggingface: new URL("../assets/provider-logos/huggingface.svg", import.meta.url).href,
  "kimi-coding": KIMI_ICON_URL,
  lmstudio: new URL("../assets/provider-logos/lmstudio.svg", import.meta.url).href,
  minimax: MINIMAX_ICON_URL,
  "minimax-cn": MINIMAX_ICON_URL,
  mistral: new URL("../assets/provider-logos/mistral.svg", import.meta.url).href,
  moonshotai: KIMI_ICON_URL,
  "moonshotai-cn": KIMI_ICON_URL,
  nvidia: new URL("../assets/provider-logos/nvidia.svg", import.meta.url).href,
  ollama: new URL("../assets/provider-logos/ollama.svg", import.meta.url).href,
  openai: OPENAI_ICON_URL,
  "openai-codex": OPENAI_ICON_URL,
  opencode: OPENCODE_ICON_URL,
  "opencode-go": OPENCODE_ICON_URL,
  openrouter: new URL("../assets/provider-logos/openrouter.svg", import.meta.url).href,
  tailscale: new URL("../assets/provider-logos/tailscale.svg", import.meta.url).href,
  together: new URL("../assets/provider-logos/together.svg", import.meta.url).href,
  "vercel-ai-gateway": new URL("../assets/provider-logos/vercel-ai-gateway.svg", import.meta.url)
    .href,
  xai: new URL("../assets/provider-logos/xai.svg", import.meta.url).href,
  xiaomi: XIAOMI_ICON_URL,
  "xiaomi-token-plan-ams": XIAOMI_ICON_URL,
  "xiaomi-token-plan-cn": XIAOMI_ICON_URL,
  "xiaomi-token-plan-sgp": XIAOMI_ICON_URL,
  zai: ZAI_ICON_URL,
  "zai-coding-cn": ZAI_ICON_URL,
};

const MULTICOLOR_PROVIDER_ICON_SLUGS = new Set<ProviderIconSlug>([
  "fireworks",
  "groq",
  "opencode",
  "opencode-go",
  "together",
  "zai",
  "zai-coding-cn",
]);

export function ProviderIcon({
  providerId,
  providerLabel,
  modelId,
  artwork,
  className,
}: {
  providerId: string;
  providerLabel: string;
  modelId?: string;
  artwork?: ProviderArtwork;
  className?: string;
}) {
  if (artwork) {
    return (
      <img
        alt=""
        aria-hidden="true"
        data-provider-icon="custom"
        draggable={false}
        src={providerArtworkDataUrl(artwork)}
        className={cn("shrink-0 object-contain", className)}
      />
    );
  }
  const slug = resolveProviderIconSlug(providerId, modelId);
  const iconUrl = slug ? PROVIDER_ICON_URLS[slug] : undefined;

  if (!slug || !iconUrl) {
    return (
      <MarkInitial
        label={providerLabel}
        data-provider-icon-fallback={providerId}
        className={className}
      />
    );
  }

  if (slug && MULTICOLOR_PROVIDER_ICON_SLUGS.has(slug)) {
    return (
      <img
        alt=""
        aria-hidden="true"
        data-provider-icon={slug}
        draggable={false}
        src={iconUrl}
        className={cn("shrink-0 object-contain", className)}
      />
    );
  }

  return <ThemedMark iconUrl={iconUrl} data-provider-icon={slug} className={className} />;
}

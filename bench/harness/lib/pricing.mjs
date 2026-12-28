// USD per million tokens, applied to every harness alike so costs compare.
// Values match Pi's model catalog (opencode-go / official providers); extend as needed
// or set HARNESS_BENCH_PRICE="input,output,cacheRead,cacheWrite".
export const PRICE_TABLE = {
  // opencode-go / bench defaults
  "deepseek-v4.1-flash": { input: 0.15, output: 0.6, cacheRead: 0.003, cacheWrite: 0 },
  "deepseek-flash": { input: 0.15, output: 0.6, cacheRead: 0.003, cacheWrite: 0 },
  "deepseek-v4-pro": { input: 0.66, output: 1.98, cacheRead: 0.022, cacheWrite: 0 },
  "glm-5.4": { input: 1.4, output: 4.4, cacheRead: 0.26, cacheWrite: 0 },
  "kimi-k3": { input: 3, output: 15, cacheRead: 0.3, cacheWrite: 3 },
  "qwen3.8-max": { input: 2, output: 6, cacheRead: 0.25, cacheWrite: 2.5 },
  "qwen3.8-flash": { input: 0.15, output: 0.47, cacheRead: 0.016, cacheWrite: 0.2 },
  "minimax-m4": { input: 0.8, output: 3.1, cacheRead: 0.05, cacheWrite: 0 },
  "hy4-flash": { input: 0.07, output: 0.281, cacheRead: 0.003, cacheWrite: 0 },
  "gpt-6-luna": { input: 0.1, output: 0.5, cacheRead: 0.01, cacheWrite: 0.125 },
  "glm-5.3-flash": { input: 0.15, output: 0.5, cacheRead: 0.03, cacheWrite: 0 },
  "mimo-v2.6-flash": { input: 0.14, output: 0.28, cacheRead: 0.0028, cacheWrite: 0 },
  "iceman-contributor-free": { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  "muse-ember-1.1-free": { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  "subq-savant-1.4-free": { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  "beam-contributor": { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  // opencode free tier
  "big-pickle": { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  "flint-v1.1-free": { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  "hy4-flash-free": { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  "iceman-free": { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  "mimo-v2.6-flash-free": { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  "nemotron-3.5-lightning-free": { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  "nemotron-3.5-super-vl-free": { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
  // Standard reference models
  "claude-sonnet-4-6": { input: 3, output: 15, cacheRead: 0.3, cacheWrite: 3.75 },
  "claude-opus-4-6": { input: 5, output: 25, cacheRead: 0.5, cacheWrite: 6.25 },
  "gpt-5.4": { input: 2.5, output: 15, cacheRead: 0.25, cacheWrite: 0 },
  "gemini-2.5-pro": { input: 0.75, output: 3.75, cacheRead: 0.075, cacheWrite: 0 },
  "gemini-3-flash": { input: 0.5, output: 3, cacheRead: 0.05, cacheWrite: 0 },
  "gemini-3-flash-preview": { input: 0.5, output: 3, cacheRead: 0.05, cacheWrite: 0 },
};

export function priceFor(model) {
  const override = process.env.HARNESS_BENCH_PRICE;
  if (override) {
    const parts = override.split(",").map((part) => Number(part.trim()));
    if (parts.length < 2 || parts.length > 4 || parts.some((n) => !Number.isFinite(n) || n < 0)) {
      throw new Error(`Invalid HARNESS_BENCH_PRICE: ${override}`);
    }
    const [input, output, cacheRead = 0, cacheWrite = 0] = parts;
    return { input, output, cacheRead, cacheWrite };
  }
  if (!model) return undefined;
  const slash = model.indexOf("/");
  const id = slash >= 0 ? model.slice(slash + 1) : model;
  const lastSlash = model.lastIndexOf("/");
  const leaf = lastSlash >= 0 ? model.slice(lastSlash + 1) : model;
  return PRICE_TABLE[id] ?? PRICE_TABLE[leaf] ?? PRICE_TABLE[model];
}

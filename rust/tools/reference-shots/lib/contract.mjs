/* global process */
// The golden render contract (rust/parity/reference/RENDER_CONTRACT.json) and the appearance
// each variant seeds into localStorage before the page loads.

import { readFileSync } from "node:fs";
import path from "node:path";

export const repoRoot = process.cwd();

export function readContract() {
  const file = path.join(repoRoot, "rust/parity/reference/RENDER_CONTRACT.json");
  const contract = JSON.parse(readFileSync(file, "utf8"));
  if (contract.deviceScaleFactor !== 2 || contract.translucentSidebar !== false || contract.reducedMotion !== true) {
    throw new Error(`${file}: unexpected render contract`);
  }
  return contract;
}

/** Every {theme × UI font size} variant, theme-major: `aiden-light-14`. */
export function variants(contract) {
  return contract.themes.flatMap((theme) =>
    contract.uiFontSizes.map((uiFontSize) => ({
      ...theme,
      uiFontSize,
      name: `${theme.name}-${uiFontSize}`,
      base: contract.base[theme.name],
    })),
  );
}

/**
 * The stored appearance for a variant: the sink reads it on mount (`readCachedAppearance`),
 * normalising everything not given to the defaults.
 */
export function appearanceSeed(variant) {
  return {
    version: 1,
    mode: variant.mode,
    light: { preset: variant.mode === "light" ? variant.preset : "aiden", translucentSidebar: false },
    dark: { preset: variant.mode === "dark" ? variant.preset : "aiden", translucentSidebar: false },
    uiFontSize: variant.uiFontSize,
    reduceMotion: "on",
  };
}

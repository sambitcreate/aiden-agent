/* global process */
// The golden render contract (rust/parity/reference/RENDER_CONTRACT.json) and the appearance
// each variant seeds into localStorage before the page loads.

import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const repoRoot = process.cwd();

/**
 * Chromium launch options for reference captures. On macOS, `-AppleShowScrollBars Always` forces
 * classic (always-visible) scrollbars with the 11px gutter regardless of the host's System Settings.
 * Playwright rejects non-flag tokens ("Always") in `args`, so on macOS we launch through a tiny
 * exec wrapper that prepends `-AppleShowScrollBars Always` before Chromium's flags.
 */
export function chromiumLaunchOptions(executablePath) {
  if (process.platform === "darwin") {
    return {
      headless: true,
      executablePath: path.join(path.dirname(fileURLToPath(import.meta.url)), "chromium-classic-scrollbars.sh"),
      env: { ...process.env, AIDEN_CHROMIUM_EXECUTABLE: executablePath },
    };
  }
  return { headless: true };
}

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

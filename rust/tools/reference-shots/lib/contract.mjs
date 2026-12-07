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

/**
 * The reference platform (`macos` by default, `linux` in the Linux container). Linux captures go
 * to `linux-<variant>` beside the macOS directory, because the two Chromium builds and their
 * pinned test fonts render text slightly differently; the Rust golden reads that directory when
 * it runs with `AIDEN_GOLDEN_PLATFORM=linux`.
 */
export function referencePlatform() {
  const value = process.env.AIDEN_REFERENCE_PLATFORM;
  if (value === undefined || value === "macos") return "macos";
  if (value === "linux") return "linux";
  throw new Error(`AIDEN_REFERENCE_PLATFORM must be macos or linux, not ${JSON.stringify(value)}`);
}

/** The reference directory name for a variant on the active platform. */
export function referenceVariantName(variantName, platform = referencePlatform()) {
  return platform === "linux" ? `linux-${variantName}` : variantName;
}

/**
 * The pinned test font of a Linux capture (`AIDEN_REFERENCE_FONT_SANS`/`_MONO`), or null for the
 * host's system fonts. The Rust side registers the same files through `AIDEN_GOLDEN_FONT`.
 */
export function pinnedTestFont() {
  const sans = process.env.AIDEN_REFERENCE_FONT_SANS;
  if (!sans) return null;
  return { sans, mono: process.env.AIDEN_REFERENCE_FONT_MONO ?? sans };
}


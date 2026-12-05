import "../styles.css";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { AidenUiBlock } from "../components/aiden-ui/aiden-ui-block";
import {
  codeFontStack,
  createDefaultAppearanceConfig,
  getPresetVariant,
  resolveThemeTokens,
  uiFontStack,
} from "../shared/appearance";
import { parseChatUiVisualV1 } from "../shared/aiden-ui/visual";

/**
 * Offscreen renderer for native visual snapshots. Main loads this page in a
 * hidden window, hands it one visual and the images it shows as JSON, and
 * captures the result. It
 * draws with the app's default light tokens and has no preload or IPC.
 */

/** The message images a visual shows, as `<Image attachment>` resolves them on the desktop. */
interface SnapshotPayload {
  visual: unknown;
  attachments?: { id: string; mimeType: string; data: string }[];
}

declare global {
  interface Window {
    __aidenSnapshot?: (json: string, width: number, padding: number) => Promise<number | null>;
  }
}

function applySnapshotTheme(): void {
  const defaults = createDefaultAppearanceConfig();
  const variant = getPresetVariant("aiden", "light");
  const root = document.documentElement;
  root.classList.remove("dark");
  root.style.colorScheme = "light";
  root.dataset.appearanceScheme = "light";
  root.dataset.theme = variant.preset;
  // Snapshots are static captures: disable all motion and transitions deterministically.
  root.dataset.reduceMotion = "true";
  root.style.setProperty("--font-ui-family", uiFontStack(variant.uiFont));
  root.style.setProperty("--font-code-family", codeFontStack(variant.codeFont));
  root.style.setProperty("--ui-font-size", `${defaults.uiFontSize}px`);
  root.style.setProperty("--code-font-size", `${defaults.codeFontSize}px`);
  for (const [name, token] of Object.entries(resolveThemeTokens(variant, "light"))) {
    root.style.setProperty(name, token);
  }
  root.style.background = "var(--theme-canvas)";
}

const CHART_WAIT_MS = 2500;
const container = document.getElementById("root")!;
const root = createRoot(container);
applySnapshotTheme();

function frames(): Promise<void> {
  return new Promise((resolve) =>
    requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
  );
}

async function chartsDrawn(): Promise<void> {
  const deadline = Date.now() + CHART_WAIT_MS;
  while (Date.now() < deadline) {
    const canvases = [...document.querySelectorAll<HTMLCanvasElement>("canvas[role='img']")];
    if (canvases.every((canvas) => canvas.dataset.chartReady === "true")) return;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

window.__aidenSnapshot = async (json, width, padding) => {
  const payload = JSON.parse(json) as SnapshotPayload;
  const visual = parseChatUiVisualV1(payload.visual);
  if (!visual) return null;
  flushSync(() => {
    root.render(
      <div
        id="snapshot"
        style={{ width, padding, boxSizing: "content-box", background: "var(--theme-canvas)" }}
      >
        <AidenUiBlock visual={visual} attachments={payload.attachments} hideCaption />
      </div>,
    );
  });
  await frames();
  await chartsDrawn();
  await document.fonts.ready;
  const element = document.getElementById("snapshot");
  if (!element) return null;
  // Measure only once every picture has decoded, so their space is final.
  await Promise.all(
    Array.from(element.querySelectorAll("img"), (image) => image.decode().catch(() => undefined)),
  );
  await frames();
  // The capture adds the padding back on each side.
  return Math.ceil(element.getBoundingClientRect().height - padding * 2);
};

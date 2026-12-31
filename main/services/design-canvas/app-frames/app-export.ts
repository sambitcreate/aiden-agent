// Draws a live app frame for Download (design mode v2 Phase 3a, D18, S73):
// a hidden window on the default session, so cookies and storage match the
// canvas, registered as an export window for its whole life. Production
// wiring only; what it decides is in app-export-core.ts, the registry, the
// network policy (the CSP `sandbox` header), the frame guard and the
// dispatchers, all tested, plus the E2E.

import { BrowserWindow } from "../../../platform.js";
import { markAuxiliaryWindow } from "../../../windows/auxiliary-windows.js";
import {
  DESIGN_EXPORT_MAX_HEIGHT,
  designPdfLayout,
} from "../../../../renderer/shared/design-canvas/frame-export.js";
import type { DesignAppRenderRequest } from "../../../handlers/design-canvas.js";
import { designFrameZoomGate } from "../frame-render.js";
import type { AppFrameRegistry } from "./app-frame-registry.js";
import {
  APP_EXPORT_DARK_SCRIPT,
  APP_EXPORT_SETTLE_SCRIPT as SETTLE_SCRIPT,
  AppExportTimeout,
  COMPONENT_SNAPSHOT_MAX_BYTES,
  COMPONENT_SNAPSHOT_QUIET_MS,
  COMPONENT_SNAPSHOT_READY_SCRIPT,
  COMPONENT_SNAPSHOT_SETTLE_CAP_MS,
  COMPONENT_SNAPSHOT_TIMEOUT_MS,
  abortableSleep,
  appExportPixels,
  appExportWindowOptions,
  encodeBoundedSnapshotPng,
  guardAppExportContents,
  waitForQuietNetwork,
  withAppExportRegistration,
} from "./app-export-core.js";

const HEIGHT_SCRIPT =
  "Math.ceil(Math.max(document.documentElement ? document.documentElement.scrollHeight : 0, document.body ? document.body.scrollHeight : 0))";

export async function renderAppFrame(
  request: DesignAppRenderRequest,
  registry: () => Pick<AppFrameRegistry, "addExportContents" | "lastExportRequest"> | null,
): Promise<Uint8Array> {
  const leave = await designFrameZoomGate.enter(1);
  try {
    const live = registry();
    const viewport = { width: request.width, height: request.height };
    const window = new BrowserWindow(appExportWindowOptions(viewport));
    markAuxiliaryWindow(window);
    try {
      const contents = window.webContents;
      const guard = guardAppExportContents(contents as never, request.origin);
      return await withAppExportRegistration(live, contents.id, async (signal) => {
        const startedAt = Date.now();
        await window.loadURL(request.url);
        guard.markLoaded();
        if (request.colorScheme === "dark")
          await contents.executeJavaScript(APP_EXPORT_DARK_SCRIPT);
        await waitForQuietNetwork({
          lastRequestAt: () => live?.lastExportRequest(contents.id),
          now: Date.now,
          sleep: abortableSleep,
          startedAt,
          signal,
        });
        await contents.executeJavaScript(SETTLE_SCRIPT);
        if (request.format === "pdf") {
          const layout = designPdfLayout({ width: request.width });
          return contents.printToPDF({
            pageSize: layout.pageSize,
            printBackground: true,
            scale: layout.scale,
            margins: {
              top: layout.marginInches,
              bottom: layout.marginInches,
              left: layout.marginInches,
              right: layout.marginInches,
            },
          });
        }
        const pixels = appExportPixels(
          viewport,
          Number(await contents.executeJavaScript(HEIGHT_SCRIPT)),
          DESIGN_EXPORT_MAX_HEIGHT,
        );
        window.setContentSize(pixels.width, pixels.height);
        await contents.executeJavaScript(SETTLE_SCRIPT);
        for (let attempt = 0; attempt < 3; attempt += 1) {
          let image = await contents.capturePage({ x: 0, y: 0, ...pixels }, { stayHidden: true });
          if (!image.isEmpty()) {
            // A high-density display captures more pixels than asked for; the file is 1× (S73).
            const size = image.getSize();
            if (size.width !== pixels.width || size.height !== pixels.height)
              image = image.resize({ ...pixels, quality: "best" });
            return image.toPNG();
          }
          await new Promise((resolve) => setTimeout(resolve, 150));
        }
        throw new Error("The app could not be drawn.");
      });
    } finally {
      if (!window.isDestroyed()) window.destroy();
    }
  } finally {
    leave();
  }
}

export interface ComponentSnapshotRenderRequest {
  url: string;
  origin: string;
  width: number;
  height: number;
  /** Authoritative effective Aiden appearance scheme (`prefers-color-scheme`, B1). */
  appScheme: "light" | "dark";
  /** Per-card Dark toggle (`APP_EXPORT_DARK_SCRIPT`, B1). */
  colorScheme?: "light" | "dark";
}

export type ComponentSnapshotRenderResult =
  | { ok: true; dataUrl: string; width: number; height: number; bytes: number }
  | { ok: false; reason: "too-large" | "empty" | "timeout" | "failed" };

function isAbortError(error: unknown): boolean {
  return error instanceof Error && error.name === "AbortError";
}

/**
 * Renders one off-live component card at its exact viewport through the hardened
 * export-window pipeline (Phase 6c, S440–S442). Enters `designFrameZoomGate`
 * strictly for this single capture, applies post-load CDP `prefers-color-scheme`
 * emulation (failing closed if CDP fails) + post-load `setContentSize` (Probe 5
 * Linux/X11 invariants), verifies mount readiness, and caps PNG size at 512 KiB.
 */
export async function renderComponentSnapshot(
  request: ComponentSnapshotRenderRequest,
  registry: () => Pick<AppFrameRegistry, "addExportContents" | "lastExportRequest"> | null,
  signal?: AbortSignal,
): Promise<ComponentSnapshotRenderResult> {
  const leave = await designFrameZoomGate.enter(1, signal);
  try {
    if (signal?.aborted) {
      const err = new Error("The operation was aborted.");
      err.name = "AbortError";
      throw err;
    }
    const live = registry();
    const viewport = { width: request.width, height: request.height };
    const window = new BrowserWindow(appExportWindowOptions(viewport));
    markAuxiliaryWindow(window);
    try {
      const contents = window.webContents;
      const guard = guardAppExportContents(contents as never, request.origin);
      try {
        return await withAppExportRegistration(
          live,
          contents.id,
          async (inner) => {
            const onAbort = () => {
              if (!window.isDestroyed()) window.destroy();
            };
            if (inner.aborted) {
              onAbort();
              const err = new Error("The operation was aborted.");
              err.name = "AbortError";
              throw err;
            }
            inner.addEventListener("abort", onAbort, { once: true });
            let cdpAttached = false;
            try {
              const startedAt = Date.now();
              await window.loadURL(request.url);
              guard.markLoaded();
              if (inner.aborted) {
                const err = new Error("The operation was aborted.");
                err.name = "AbortError";
                throw err;
              }
              // Probe 5 invariant 1 & B1/m7: attach CDP & emulate effective appScheme POST-loadURL; fail closed on error.
              try {
                contents.debugger.attach("1.3");
                cdpAttached = true;
                await contents.debugger.sendCommand("Emulation.setEmulatedMedia", {
                  features: [{ name: "prefers-color-scheme", value: request.appScheme }],
                });
              } catch (error) {
                if (inner.aborted || isAbortError(error)) throw error;
                return { ok: false, reason: "failed" };
              }
              // B1: per-card Dark toggle applies the same three DOM flags as live bridge `set-scheme`.
              if (request.colorScheme === "dark") {
                await contents.executeJavaScript(APP_EXPORT_DARK_SCRIPT);
              }
              // Probe 5 invariant 2: post-load setContentSize bypasses Linux/X11's screen-bound creation clamp.
              window.setContentSize(viewport.width, viewport.height);
              await waitForQuietNetwork({
                lastRequestAt: () => live?.lastExportRequest(contents.id),
                now: Date.now,
                sleep: abortableSleep,
                startedAt,
                quietMs: COMPONENT_SNAPSHOT_QUIET_MS,
                capMs: COMPONENT_SNAPSHOT_SETTLE_CAP_MS,
                signal: inner,
              });
              await contents.executeJavaScript(SETTLE_SCRIPT);
              // m3: refuse blank cold-compile frames or CardErrorBoundary renders.
              const ready = Boolean(
                await contents.executeJavaScript(COMPONENT_SNAPSHOT_READY_SCRIPT),
              );
              if (!ready) return { ok: false, reason: "empty" };
              let image: Electron.NativeImage | null = null;
              for (let attempt = 0; attempt < 3; attempt += 1) {
                if (inner.aborted) {
                  const err = new Error("The operation was aborted.");
                  err.name = "AbortError";
                  throw err;
                }
                const shot = await contents.capturePage(
                  { x: 0, y: 0, width: viewport.width, height: viewport.height },
                  { stayHidden: true },
                );
                if (!shot.isEmpty()) {
                  image = shot;
                  break;
                }
                await abortableSleep(150, inner);
              }
              if (!image) return { ok: false, reason: "empty" };
              // Downscale high-DPI (>1×) captures back to 1× viewport; never upscale OS-clamped bitmaps.
              const got = image.getSize();
              if (got.width > viewport.width || got.height > viewport.height) {
                image = image.resize({
                  width: viewport.width,
                  height: viewport.height,
                  quality: "good",
                });
              }
              const encoded = encodeBoundedSnapshotPng(image, COMPONENT_SNAPSHOT_MAX_BYTES);
              if (!encoded.ok) return { ok: false, reason: encoded.reason };
              return {
                ok: true,
                dataUrl: `data:image/png;base64,${encoded.png.toString("base64")}`,
                width: encoded.width,
                height: encoded.height,
                bytes: encoded.bytes,
              };
            } finally {
              inner.removeEventListener("abort", onAbort);
              if (cdpAttached && !contents.isDestroyed()) {
                try {
                  contents.debugger.detach();
                } catch {
                  // Already detached or destroyed.
                }
              }
            }
          },
          { timeoutMs: COMPONENT_SNAPSHOT_TIMEOUT_MS, ...(signal ? { signal } : {}) },
        );
      } catch (error) {
        if (error instanceof AppExportTimeout) return { ok: false, reason: "timeout" };
        throw error;
      }
    } finally {
      if (!window.isDestroyed()) window.destroy();
    }
  } finally {
    leave();
  }
}

// Shared host lifecycle and canvas shell for the 3D device viewports.
import * as React from "react";
import { devicesApi } from "../lib/ipc-devices";
import type { PhoneInteraction, Point } from "../lib/device-3d/interaction";
import {
  bindPhoneTrackpad,
  type PhoneTrackpad,
  type TrackpadPinch,
} from "../lib/device-3d/trackpad";

/** The bundled model URLs; a module that cannot load leaves the procedural bodies. */
const loadModelAssets = () => import("../lib/device-3d/device-model-assets").catch(() => null);
export type DeviceModelAssets = Awaited<ReturnType<typeof loadModelAssets>>;

export interface DeviceViewportViewer {
  readonly resize: (width: number, height: number, pixelRatio: number) => void;
  readonly resetPose: () => void;
  readonly capture: () => Promise<Blob | null>;
  readonly dispose: () => void;
  readonly cancelInput?: () => void;
}

export interface DeviceViewportMountContext<TModule> {
  readonly module: TModule;
  readonly assets: DeviceModelAssets;
  readonly canvas: HTMLCanvasElement;
  readonly decoded: HTMLCanvasElement;
  readonly onUnavailable: () => void;
}

export interface DeviceViewportMountResult<TViewer extends DeviceViewportViewer> {
  readonly viewer: TViewer;
  readonly interaction: PhoneInteraction;
  readonly frameListener: () => void;
  readonly trackpadPinch?: TrackpadPinch;
  readonly onAfterResize?: () => void;
  readonly dispose?: () => void;
}

export interface UseDeviceViewportHostOptions<TModule, TViewer extends DeviceViewportViewer> {
  readonly source: React.RefObject<HTMLCanvasElement | null>;
  readonly loadViewer: () => Promise<TModule>;
  readonly loadAssets?: () => Promise<DeviceModelAssets>;
  readonly mount: (
    context: DeviceViewportMountContext<TModule>,
  ) => DeviceViewportMountResult<TViewer>;
  readonly onFrameListener: (listener: (() => void) | null) => void;
  readonly onResetReady: (reset: (() => void) | null) => void;
  readonly onCaptureReady?: (capture: (() => Promise<Blob | null>) | null) => void;
  readonly onInputCancel?: (cancel: (() => void) | null) => void;
  readonly onUnavailable: () => void;
}

export interface DeviceViewportHost<TViewer extends DeviceViewportViewer> {
  readonly hostRef: React.RefObject<HTMLDivElement | null>;
  readonly canvasRef: React.RefObject<HTMLCanvasElement | null>;
  readonly viewerRef: React.RefObject<TViewer | null>;
  readonly interactionRef: React.RefObject<PhoneInteraction | null>;
  readonly trackpadRef: React.RefObject<PhoneTrackpad | null>;
}

/**
 * Owns the shared 3D viewport host lifecycle: lazy viewer/asset loading,
 * ResizeObserver sizing, cross-display pixel-ratio tracking, trackpad + IPC
 * scroll-end wiring, window blur/input cancellation, and ordered teardown.
 */
export function useDeviceViewportHost<TModule, TViewer extends DeviceViewportViewer>({
  source,
  loadViewer,
  loadAssets = loadModelAssets,
  mount,
  onFrameListener,
  onResetReady,
  onCaptureReady,
  onInputCancel,
  onUnavailable,
}: UseDeviceViewportHostOptions<TModule, TViewer>): DeviceViewportHost<TViewer> {
  const hostRef = React.useRef<HTMLDivElement | null>(null);
  const canvasRef = React.useRef<HTMLCanvasElement | null>(null);
  const viewerRef = React.useRef<TViewer | null>(null);
  const interactionRef = React.useRef<PhoneInteraction | null>(null);
  const trackpadRef = React.useRef<PhoneTrackpad | null>(null);

  React.useEffect(() => {
    const host = hostRef.current;
    const canvas = canvasRef.current;
    const decoded = source.current;
    if (!host || !canvas || !decoded) return;

    let disposed = false;
    let trackpad: PhoneTrackpad | null = null;
    let stopTrackpadEnd: (() => void) | undefined;
    let cleanupMount: (() => void) | undefined;

    const resize = () => {
      const { width, height } = host.getBoundingClientRect();
      viewerRef.current?.resize(width, height, window.devicePixelRatio);
    };
    // eslint-disable-next-line no-restricted-syntax -- Imperative 3D canvas resize; avoids unnecessary flushSync.
    const observer = new ResizeObserver(resize);
    observer.observe(host);

    // Moving between Retina and standard displays changes the pixel ratio without a resize.
    let ratioQuery: MediaQueryList | null = null;
    const watchRatio = () => {
      ratioQuery?.removeEventListener("change", ratioChanged);
      ratioQuery = window.matchMedia?.(`(resolution: ${window.devicePixelRatio}dppx)`) ?? null;
      ratioQuery?.addEventListener("change", ratioChanged);
    };
    function ratioChanged() {
      resize();
      watchRatio();
    }
    watchRatio();

    const blur = () => {
      interactionRef.current?.end();
      trackpad?.cancel();
      viewerRef.current?.cancelInput?.();
    };
    onInputCancel?.(blur);
    window.addEventListener("blur", blur);

    void Promise.all([loadViewer(), loadAssets()])
      .then(([module, assets]) => {
        if (disposed) return;
        const mounted = mount({ module, assets, canvas, decoded, onUnavailable });
        if (disposed) {
          mounted.dispose?.();
          mounted.viewer.dispose();
          return;
        }
        viewerRef.current = mounted.viewer;
        interactionRef.current = mounted.interaction;
        cleanupMount = mounted.dispose;
        trackpad = bindPhoneTrackpad(canvas, mounted.interaction, mounted.trackpadPinch);
        trackpadRef.current = trackpad;
        stopTrackpadEnd = devicesApi.onTrackpadScrollEnd(() => trackpad?.endOrbit());
        onResetReady(mounted.viewer.resetPose);
        onCaptureReady?.(mounted.viewer.capture);
        onFrameListener(mounted.frameListener);
        resize();
        mounted.onAfterResize?.();
      })
      .catch(() => {
        if (!disposed) onUnavailable();
      });

    return () => {
      disposed = true;
      stopTrackpadEnd?.();
      trackpad?.dispose();
      trackpadRef.current = null;
      interactionRef.current?.end();
      interactionRef.current = null;
      onInputCancel?.(null);
      onResetReady(null);
      onCaptureReady?.(null);
      onFrameListener(null);
      cleanupMount?.();
      cleanupMount = undefined;
      observer.disconnect();
      ratioQuery?.removeEventListener("change", ratioChanged);
      ratioQuery = null;
      window.removeEventListener("blur", blur);
      viewerRef.current?.dispose();
      viewerRef.current = null;
    };
  }, [
    source,
    loadViewer,
    loadAssets,
    mount,
    onFrameListener,
    onResetReady,
    onCaptureReady,
    onInputCancel,
    onUnavailable,
  ]);

  return { hostRef, canvasRef, viewerRef, interactionRef, trackpadRef };
}

export interface DeviceViewportCanvasProps {
  readonly hostRef: React.RefObject<HTMLDivElement | null>;
  readonly canvasRef: React.RefObject<HTMLCanvasElement | null>;
  readonly interactionRef: React.RefObject<PhoneInteraction | null>;
}

function viewportPoint(event: React.PointerEvent<HTMLCanvasElement>): Point {
  const rect = event.currentTarget.getBoundingClientRect();
  return {
    x: (event.clientX - rect.left) / Math.max(1, rect.width),
    y: (event.clientY - rect.top) / Math.max(1, rect.height),
  };
}

/** Shared canvas shell with normalized pointer math, pointer capture, and application focus. */
export function DeviceViewportCanvas({
  hostRef,
  canvasRef,
  interactionRef,
}: DeviceViewportCanvasProps) {
  return (
    <div ref={hostRef} className="device-phone-viewport">
      <canvas
        ref={canvasRef}
        aria-hidden
        onPointerDown={(event) => {
          if (event.pointerType === "mouse" && event.button !== 0) return;
          if (!interactionRef.current?.begin(event.pointerId, viewportPoint(event), event.altKey))
            return;
          event.preventDefault();
          event.currentTarget.setPointerCapture(event.pointerId);
          (event.currentTarget.closest('[role="application"]') as HTMLElement | null)?.focus({
            preventScroll: true,
          });
        }}
        onPointerMove={(event) =>
          interactionRef.current?.move(event.pointerId, viewportPoint(event))
        }
        onPointerUp={(event) => {
          interactionRef.current?.move(event.pointerId, viewportPoint(event));
          interactionRef.current?.end(event.pointerId);
        }}
        onPointerCancel={(event) => interactionRef.current?.end(event.pointerId)}
        onLostPointerCapture={(event) => interactionRef.current?.end(event.pointerId)}
        onContextMenu={(event) => event.preventDefault()}
      />
    </div>
  );
}

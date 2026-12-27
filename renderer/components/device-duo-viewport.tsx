// Adapted from t3code apps/web/src/components/device/DeviceDuoViewport.tsx @ a6ec88f7 (MIT).
import * as React from "react";
import {
  createCanvasFrameSink,
  type DeviceScreenSize,
  type DeviceStreamClient,
  type DuoPanelSinks,
} from "../lib/device-stream";
import { createDuoPinch, type DuoPinch } from "../lib/device-duo-control";
import { createPhoneInteraction } from "../lib/device-3d/interaction";
import type { DuoViewer } from "../lib/device-3d/duo-viewer";
import {
  DeviceViewportCanvas,
  useDeviceViewportHost,
  type DeviceViewportMountContext,
} from "./device-viewport-canvas";

/** three.js loads only when a 3D view is first shown. */
const loadDuoViewer = () => import("../lib/device-3d/duo-viewer");
type DuoViewerModule = Awaited<ReturnType<typeof loadDuoViewer>>;

export interface DeviceDuoViewportProps {
  /** The hidden canvas the stream client decodes the active display into. */
  source: React.RefObject<HTMLCanvasElement | null>;
  client: React.RefObject<DeviceStreamClient | null>;
  screen: DeviceScreenSize | null;
  /** The hinge angle a pending fold command asked for; the model moves before the device confirms. */
  hingePreview: number | null;
  controlError: string | null;
  onFrameListener(listener: (() => void) | null): void;
  onResetReady(reset: (() => void) | null): void;
  onCaptureReady?(capture: (() => Promise<Blob | null>) | null): void;
  /** Receives a canceller for captured input, for callers that send commands. */
  onInputCancel(cancel: (() => void) | null): void;
  onUnavailable(): void;
}

/** Web shell for the framework-independent Duo viewer. The decoded screen and input connection stay with DeviceViewer. */
export function DeviceDuoViewport({
  source,
  client,
  screen,
  hingePreview,
  controlError,
  onFrameListener,
  onResetReady,
  onCaptureReady,
  onInputCancel,
  onUnavailable,
}: DeviceDuoViewportProps) {
  const pinchRef = React.useRef<DuoPinch | null>(null);
  const panelsRef = React.useRef<DuoPanelSinks | null>(null);
  const screenRef = React.useRef(screen);
  const previewRef = React.useRef(hingePreview);

  const mount = React.useCallback(
    ({
      module: { createDuoViewer },
      assets,
      canvas,
      decoded,
      onUnavailable: unavailable,
    }: DeviceViewportMountContext<DuoViewerModule>) => {
      const sources = {
        1: document.createElement("canvas"),
        3: document.createElement("canvas"),
      };
      const viewer = createDuoViewer({
        canvas,
        sources,
        onUnavailable: unavailable,
        // Every hinge-reporting iOS simulator is an iPhone Duo, so it gets the Duo's own body.
        asset: assets?.deviceModelSource("iphone-duo") ?? null,
        // A model that cannot load keeps the procedural body; the 3D view stays up.
        onModelError: (cause) => console.warn("iPhone Duo 3D model could not load", cause),
        // Snapping to the other display turns the device over; the hub confirms or the view rolls back.
        onPanelRequested: (panel) =>
          client.current?.controlDuo({
            control: "physical",
            value: panel === 1 ? "facedown" : "faceup",
          }),
        onOrientationRequested: (value) =>
          client.current?.controlDuo({ control: "orientation", value }),
      });
      viewer.setScreen(screenRef.current);
      const primaryFrame = () => {
        const panel = screenRef.current?.screenId;
        if (panel === 1 || panel === 3) viewer.frameUpdated(panel, decoded);
      };
      primaryFrame();
      viewer.setHingePreview(previewRef.current);
      const interaction = createPhoneInteraction({
        screenPoint: (point, captured) => viewer.screenPoint(point.x, point.y, captured),
        touch: (phase, point) => client.current?.sendRawTouch(phase, point.x, point.y),
        orbit: viewer.orbit,
        // A pinch over the Duo folds its hinge; it never zooms.
        zoomBy: () => undefined,
        onInteractionActive: viewer.setInteractionActive,
      });
      const panelSink = (panel: 1 | 3) => {
        const sink = createCanvasFrameSink(sources[panel]);
        return {
          present(frame: CanvasImageSource, width: number, height: number) {
            const presented = sink.present(frame, width, height);
            if (presented) viewer.frameUpdated(panel);
            return presented;
          },
        };
      };
      panelsRef.current = {
        onScreen(next) {
          screenRef.current = next;
          interaction.end();
          viewer.setScreen(next);
        },
        cover: panelSink(1),
        inner: panelSink(3),
      };
      client.current?.setDuoPanels(panelsRef.current);
      const pinch = createDuoPinch({
        angle: () =>
          previewRef.current ??
          screenRef.current?.hingeAngle ??
          (screenRef.current?.screenId === 1 ? 0 : 180),
        contains: (x, y) => Boolean(screenRef.current) && viewer.beginHinge(x, y),
        change: (angle) => {
          // The model follows the fingers at once; the device confirms each angle in turn.
          viewer.setHingePreview(angle ?? previewRef.current, true);
          if (angle !== null) client.current?.controlDuo({ control: "angle", value: angle });
        },
      });
      pinchRef.current = pinch;
      return {
        viewer,
        interaction,
        frameListener: primaryFrame,
        trackpadPinch: {
          begin(x: number, y: number) {
            interaction.end();
            return pinch.begin(x, y);
          },
          move: pinch.move,
          end: pinch.end,
        },
        dispose() {
          pinchRef.current = null;
          panelsRef.current = null;
          client.current?.setDuoPanels(null);
        },
      };
    },
    [client],
  );

  const { hostRef, canvasRef, viewerRef, interactionRef, trackpadRef } = useDeviceViewportHost<
    DuoViewerModule,
    DuoViewer
  >({
    source,
    loadViewer: loadDuoViewer,
    mount,
    onFrameListener,
    onResetReady,
    onCaptureReady,
    onInputCancel,
    onUnavailable,
  });

  React.useEffect(() => {
    screenRef.current = screen;
    interactionRef.current?.end();
    viewerRef.current?.setScreen(screen);
    // Panels attach once the device reports its hinge, and again to a stream client
    // replaced by a reconnect. Attaching the same sinks twice is a no-op.
    if (panelsRef.current) client.current?.setDuoPanels(panelsRef.current);
  }, [screen, client, interactionRef, viewerRef]);

  // A refused command or a lost screen abandons any view the device did not confirm.
  React.useEffect(() => {
    if (controlError || !screen) {
      trackpadRef.current?.cancel();
      viewerRef.current?.rejectOrientation();
    }
  }, [controlError, screen, trackpadRef, viewerRef]);

  React.useEffect(() => {
    previewRef.current = hingePreview;
    if (!pinchRef.current?.active) viewerRef.current?.setHingePreview(hingePreview);
  }, [hingePreview, viewerRef]);

  return (
    <DeviceViewportCanvas hostRef={hostRef} canvasRef={canvasRef} interactionRef={interactionRef} />
  );
}

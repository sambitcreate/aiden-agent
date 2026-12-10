// Adapted from t3code apps/web/src/components/device/DevicePhoneViewport.tsx @ a6ec88f7 (MIT).
import * as React from "react";
import type { DeviceScreenSize } from "../lib/device-stream";
import { createPhoneInteraction, type Point } from "../lib/device-3d/interaction";
import type { DeviceModelId } from "../lib/device-3d/model-registry";
import type { DeviceAssetModelId } from "../lib/device-3d/model-source";
import type { PhoneViewer } from "../lib/device-3d/phone-viewer";
import type { DeviceShapeProfile } from "../lib/device-3d/shape-profile";
import {
  DeviceViewportCanvas,
  useDeviceViewportHost,
  type DeviceModelAssets,
  type DeviceViewportMountContext,
} from "./device-viewport-canvas";

/** three.js loads only when a 3D view is first shown. */
const loadPhoneViewer = () => import("../lib/device-3d/phone-viewer");
type PhoneViewerModule = Awaited<ReturnType<typeof loadPhoneViewer>>;

export interface DevicePhoneViewportProps {
  /** The hidden canvas the stream client decodes into. */
  source: React.RefObject<HTMLCanvasElement | null>;
  screen: DeviceScreenSize | null;
  profile: DeviceShapeProfile;
  /** A hardware model by exact simulator name, or null for the family body. */
  model: DeviceModelId | null;
  /** T3's bundled GLB for this exact device, which replaces the procedural body once loaded. */
  asset: DeviceAssetModelId | null;
  /** Shows the Magic Keyboard with a bundled iPad Pro body. */
  keyboardAttached: boolean;
  /**
   * Android foldables: the hinge angle (0 closed, 180 open), or null for a slab
   * phone. Fed by the Android fold controls' state.
   */
  foldAngle: number | null;
  onFrameListener(listener: (() => void) | null): void;
  onResetReady(reset: (() => void) | null): void;
  /** Receives a capture of the framed device while the 3D view is mounted. */
  onCaptureReady?(capture: (() => Promise<Blob | null>) | null): void;
  touch(phase: "begin" | "move" | "end", point: Point): void;
  onUnavailable(): void;
}

/** Web shell for the framework-independent viewer. The decoded screen and input connection stay with DeviceViewer. */
export function DevicePhoneViewport({
  source,
  screen,
  profile,
  model,
  asset,
  keyboardAttached,
  foldAngle,
  onFrameListener,
  onResetReady,
  onCaptureReady,
  touch,
  onUnavailable,
}: DevicePhoneViewportProps) {
  const screenRef = React.useRef(screen);
  const profileRef = React.useRef(profile);
  const modelRef = React.useRef(model);
  const foldAngleRef = React.useRef(foldAngle);
  const assetRef = React.useRef({ asset, keyboardAttached });
  const assetsRef = React.useRef<DeviceModelAssets>(null);
  const touchRef = React.useRef(touch);
  touchRef.current = touch;

  const mount = React.useCallback(
    ({
      module: { createPhoneViewer },
      assets,
      canvas,
      decoded,
      onUnavailable: unavailable,
    }: DeviceViewportMountContext<PhoneViewerModule>) => {
      assetsRef.current = assets;
      const wanted = assetRef.current;
      const viewer = createPhoneViewer({
        canvas,
        source: decoded,
        onUnavailable: unavailable,
        profile: profileRef.current,
        model: modelRef.current,
        asset: assets?.deviceModelSource(wanted.asset) ?? null,
        accessory: wanted.keyboardAttached
          ? (assets?.deviceKeyboardSource(wanted.asset) ?? null)
          : null,
        // A model that cannot load keeps the procedural body; the 3D view stays up.
        onModelError: (cause) => console.warn("Device 3D model could not load", cause),
        foldAngle: foldAngleRef.current,
      });
      viewer.setScreen(screenRef.current, profileRef.current);
      const interaction = createPhoneInteraction({
        screenPoint: (point, captured) => viewer.screenPoint(point.x, point.y, captured),
        touch: (phase, point) => touchRef.current(phase, point),
        orbit: viewer.orbit,
        zoomBy: viewer.zoomBy,
        onInteractionActive: viewer.setInteractionActive,
      });
      return {
        viewer,
        interaction,
        frameListener: viewer.frameUpdated,
        onAfterResize: viewer.frameUpdated,
      };
    },
    [],
  );

  const { hostRef, canvasRef, viewerRef, interactionRef } = useDeviceViewportHost<
    PhoneViewerModule,
    PhoneViewer
  >({
    source,
    loadViewer: loadPhoneViewer,
    mount,
    onFrameListener,
    onResetReady,
    onCaptureReady,
    onUnavailable,
  });

  React.useEffect(() => {
    foldAngleRef.current = foldAngle;
    viewerRef.current?.setFoldAngle(foldAngle);
  }, [foldAngle, viewerRef]);

  React.useEffect(() => {
    assetRef.current = { asset, keyboardAttached };
    const assets = assetsRef.current;
    if (!assets) return;
    viewerRef.current?.setAsset(assets.deviceModelSource(asset));
    viewerRef.current?.setAccessory(keyboardAttached ? assets.deviceKeyboardSource(asset) : null);
  }, [asset, keyboardAttached, viewerRef]);

  React.useEffect(() => {
    screenRef.current = screen;
    profileRef.current = profile;
    modelRef.current = model;
    // A new screen shape or orientation invalidates any captured touch.
    interactionRef.current?.end();
    viewerRef.current?.setModel(model);
    viewerRef.current?.setScreen(screen, profile);
  }, [screen, profile, model, interactionRef, viewerRef]);

  return (
    <DeviceViewportCanvas hostRef={hostRef} canvasRef={canvasRef} interactionRef={interactionRef} />
  );
}

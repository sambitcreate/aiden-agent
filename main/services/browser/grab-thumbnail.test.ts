import assert from "node:assert/strict";
import test from "node:test";
import { MAX_GRABBED_ELEMENT_THUMBNAIL_BYTES } from "../../../renderer/shared/browser-element-grab.js";
import { CREDENTIAL_MASK_GRAY } from "./credential-mask.js";
import { browserCaptureCssViewport, browserPageCaptureBounds } from "./core.js";
import {
  computeGrabCropPlan,
  computeThumbnailResizeTarget,
  finalizeGrabThumbnail,
  maskSensitiveFieldsInCroppedBitmap,
  type NativeImageFactory,
  type NativeImageLike,
} from "./grab-thumbnail.js";

test("computeGrabCropPlan pads by 8px CSS, clamps to viewport, scales for responsive letterbox/zoom, and omits off-screen elements", () => {
  // Element near top-left edge under 0.5x responsive scaling (pageBounds 640x360 for 1280x720 viewport).
  const plan = computeGrabCropPlan(
    { x: 2, y: 4, width: 100, height: 50 },
    { width: 1280, height: 720 },
    { x: 0, y: 0, width: 640, height: 360 },
  );
  assert.ok(plan);
  assert.deepEqual(plan.cssCrop, { x: 0, y: 0, width: 110, height: 62 });
  assert.deepEqual(plan.captureRect, { x: 0, y: 0, width: 55, height: 31 });

  // Off-screen element returns null cleanly rather than throwing.
  const offScreen = computeGrabCropPlan(
    { x: 2000, y: 2000, width: 100, height: 40 },
    { width: 1280, height: 720 },
    { x: 0, y: 0, width: 1280, height: 720 },
  );
  assert.equal(offScreen, null);

  // Collapsed 0x0 element near edge still respects 8px padding if visible; far negative returns null.
  const farNegative = computeGrabCropPlan(
    { x: -500, y: -500, width: 10, height: 10 },
    { width: 1280, height: 720 },
    { x: 0, y: 0, width: 1280, height: 720 },
  );
  assert.equal(farNegative, null);
});

test("fill-mode Grab crops cover the element when the page has not laid out a native resize yet", () => {
  // The native slot has grown to 912x520 while the page still reports its earlier 400x400 layout.
  const page = browserPageCaptureBounds({ width: 912, height: 520 }, { mode: "fill", width: 400, height: 400 });
  const element = { x: 300, y: 100, width: 200, height: 80 };
  const plan = computeGrabCropPlan(element, browserCaptureCssViewport(page, "fill", 1, { width: 400, height: 400 })!, page);
  assert.ok(plan);
  // At zoom 1 the element's CSS box, padded by 8px, is its native box, and the 400px stale width does not cut it.
  assert.deepEqual(plan.cssCrop, { x: 292, y: 92, width: 216, height: 96 });
  assert.deepEqual(plan.captureRect, { x: 292, y: 92, width: 216, height: 96 });

  // Guest zoom maps CSS to native pixels; the edge clamps to the slot, not the reading.
  const zoomed = computeGrabCropPlan(
    { x: 3900, y: 100, width: 200, height: 80 },
    browserCaptureCssViewport({ width: 1000, height: 700 }, "fill", 0.25, { width: 3000, height: 2000 })!,
    { x: 0, y: 0, width: 1000, height: 700 },
  );
  assert.ok(zoomed);
  assert.deepEqual(zoomed.cssCrop, { x: 3892, y: 92, width: 108, height: 96 });
  assert.deepEqual(zoomed.captureRect, { x: 973, y: 23, width: 27, height: 24 });
});

test("Grab crops follow the emulated layout in responsive mode and need a trusted reading", () => {
  const page = browserPageCaptureBounds({ width: 400, height: 500 }, { mode: "responsive", width: 1280, height: 720 });
  const viewport = browserCaptureCssViewport(page, "responsive", 1, { width: 1280, height: 720 });
  assert.deepEqual(viewport, { width: 1280, height: 720 });
  assert.deepEqual(computeGrabCropPlan({ x: 640, y: 360, width: 320, height: 160 }, viewport!, page)?.captureRect, {
    x: 197, y: 110, width: 106, height: 55,
  });
  for (const measured of [undefined, { width: 0, height: 720 }, { width: 1280, height: Infinity }])
    assert.equal(browserCaptureCssViewport(page, "fill", 1, measured), undefined);
  for (const zoom of [0, NaN, -1])
    assert.equal(browserCaptureCssViewport(page, "fill", zoom, { width: 1280, height: 720 }), undefined);
});

test("maskSensitiveFieldsInCroppedBitmap paints neutral gray over password fields inside Retina crops", () => {
  // Crop covers CSS (100, 100, 100, 100) rendered at 2x Retina (200x200 bitmap).
  const width = 200;
  const height = 200;
  const data = new Uint8Array(width * height * 4).fill(0x11);
  const masked = maskSensitiveFieldsInCroppedBitmap(
    { width, height, data },
    [
      // Inside crop at local CSS (20..60, 30..50) -> Retina pixels (40..120, 60..100) +/- 4px CSS padding.
      { x: 120, y: 130, width: 40, height: 20 },
      // Completely outside crop: ignored.
      { x: 500, y: 500, width: 80, height: 20 },
    ],
    { x: 100, y: 100, width: 100, height: 100 },
  );
  assert.equal(masked, 1);

  // Pixel at center of password field (x=80, y=80) is masked to CREDENTIAL_MASK_GRAY.
  const maskedAt = (80 * width + 80) * 4;
  assert.equal(data[maskedAt], CREDENTIAL_MASK_GRAY);
  assert.equal(data[maskedAt + 1], CREDENTIAL_MASK_GRAY);
  assert.equal(data[maskedAt + 2], CREDENTIAL_MASK_GRAY);
  assert.equal(data[maskedAt + 3], 0xff);

  // Pixel outside password field (x=4, y=4) stays untouched.
  const clearAt = (4 * width + 4) * 4;
  assert.equal(data[clearAt], 0x11);
});

test("computeThumbnailResizeTarget and finalizeGrabThumbnail cap longest edge at 640px and fall back to JPEG when PNG exceeds 512 KiB", () => {
  assert.deepEqual(computeThumbnailResizeTarget(1280, 640), { width: 640, height: 320 });
  assert.deepEqual(computeThumbnailResizeTarget(320, 1280), { width: 160, height: 640 });
  assert.equal(computeThumbnailResizeTarget(400, 300), null);

  let resizeCalledWith: { width?: number; height?: number } | null = null;
  let bitmapRecreated = false;

  const makeMockImage = (
    w: number,
    h: number,
    pngBytes: Buffer,
    jpegBytes: Buffer,
  ): NativeImageLike => ({
    isEmpty: () => false,
    getSize: () => ({ width: w, height: h }),
    toBitmap: () => Buffer.alloc(w * h * 4, 0x22),
    resize: (opts) => {
      resizeCalledWith = opts;
      return makeMockImage(opts.width ?? w, opts.height ?? h, pngBytes, jpegBytes);
    },
    toPNG: () => pngBytes,
    toJPEG: () => jpegBytes,
  });

  const factory: NativeImageFactory = {
    createFromBitmap: (_buf, opts) => {
      bitmapRecreated = true;
      return makeMockImage(opts.width, opts.height, Buffer.alloc(MAX_GRABBED_ELEMENT_THUMBNAIL_BYTES + 100), Buffer.from("/9j/small"));
    },
  };

  const hugePng = Buffer.alloc(MAX_GRABBED_ELEMENT_THUMBNAIL_BYTES + 100);
  const smallJpeg = Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10]);
  const initial = makeMockImage(1280, 800, hugePng, smallJpeg);

  const result = finalizeGrabThumbnail(
    initial,
    factory,
    [{ x: 10, y: 10, width: 50, height: 20 }],
    { x: 0, y: 0, width: 640, height: 400 },
  );

  assert.equal(bitmapRecreated, true);
  assert.deepEqual(resizeCalledWith, { width: 640, height: 400 });
  assert.ok(result);
  assert.equal(result.mimeType, "image/jpeg");
  assert.equal(result.width, 640);
  assert.equal(result.height, 400);
});

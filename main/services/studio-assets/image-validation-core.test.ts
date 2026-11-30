import assert from "node:assert/strict";
import test from "node:test";
import { holderKey, parseHolderKey, StudioAssetError } from "./contract.js";
import { sniffStudioImageType, validateStudioImage } from "./image-validation-core.js";
import { jpegBytes, pngBytes, webpBytes, webpContainerBytes } from "./test-fixture.js";

const code = (expected: StudioAssetError["code"]) => (error: unknown) =>
  error instanceof StudioAssetError && error.code === expected;

test("magic bytes decide the type; a mismatched declaration is rejected", () => {
  const png = pngBytes(640, 480);
  assert.equal(sniffStudioImageType(png), "image/png");
  assert.deepEqual(validateStudioImage(png, "image/png"), { mediaType: "image/png", width: 640, height: 480 });
  assert.deepEqual(validateStudioImage(png, undefined), { mediaType: "image/png", width: 640, height: 480 });
  assert.throws(() => validateStudioImage(png, "image/jpeg"), code("invalid_image"));
  assert.equal(sniffStudioImageType(new TextEncoder().encode("<svg xmlns='http://www.w3.org/2000/svg'/>")), undefined);
  assert.throws(() => validateStudioImage(new TextEncoder().encode("GIF89a"), "image/gif"), code("invalid_image"));
});

test("valid JPEG and WebP images report their media type and dimensions", () => {
  assert.deepEqual(validateStudioImage(jpegBytes(320, 200), "image/jpeg"), {
    mediaType: "image/jpeg",
    width: 320,
    height: 200,
  });
  assert.deepEqual(validateStudioImage(webpBytes(640, 360, "VP8L"), "image/webp"), {
    mediaType: "image/webp",
    width: 640,
    height: 360,
  });
  assert.deepEqual(validateStudioImage(webpBytes(480, 270, "VP8"), undefined), {
    mediaType: "image/webp",
    width: 480,
    height: 270,
  });
});

test("a WebP container with no image chunk is rejected", () => {
  const noImage = webpContainerBytes([{ type: "EXIF", data: Buffer.alloc(8) }]);
  assert.equal(sniffStudioImageType(noImage), "image/webp");
  assert.throws(() => validateStudioImage(noImage, "image/webp"), code("invalid_image"));
});

test("a recognized signature with broken structure is rejected", () => {
  const truncated = pngBytes(10, 10).slice(0, 40);
  assert.throws(() => validateStudioImage(truncated, "image/png"), code("invalid_image"));
  const fakeWebp = new Uint8Array([...new TextEncoder().encode("RIFF"), 4, 0, 0, 0, ...new TextEncoder().encode("WEBPVP8 ")]);
  assert.equal(sniffStudioImageType(fakeWebp), "image/webp");
  assert.throws(() => validateStudioImage(fakeWebp, "image/webp"), code("invalid_image"));
});

test("oversize dimensions are rejected before any decode", () => {
  assert.throws(() => validateStudioImage(pngBytes(20_000, 2), "image/png"), code("too_large"));
  assert.throws(() => validateStudioImage(pngBytes(5_000, 5_000), "image/png"), code("too_large"));
  assert.throws(
    () => validateStudioImage(pngBytes(300, 300), "image/png", { maxEdge: 256, maxPixels: 1_000_000 }),
    code("too_large"),
  );
});

test("holder keys round-trip the ADR strings and reject unsafe holders", () => {
  assert.equal(holderKey({ kind: "design", id: "project-1" }), "design:project-1");
  assert.equal(holderKey({ kind: "images-run", id: "run_42" }), "images-run:run_42");
  assert.deepEqual(parseHolderKey("images-workflow:wf.1"), { kind: "images-workflow", id: "wf.1" });
  for (const holder of [
    { kind: "bot", id: "b" },
    { kind: "design", id: "../escape" },
    { kind: "design", id: "" },
    { kind: "design", id: "a:b" },
  ]) {
    assert.throws(() => holderKey(holder as never), code("invalid_holder"), JSON.stringify(holder));
  }
});

test("valid JPEGs with trailing null padding, MPF secondary JPEG, or Motion Photo trailers and PNGs with trailing null padding are accepted", () => {
  const baseJpeg = Buffer.from(jpegBytes(320, 200));
  // Trailing null padding after EOI
  const paddedJpeg = new Uint8Array(Buffer.concat([baseJpeg, Buffer.alloc(16, 0x00)]));
  assert.deepEqual(validateStudioImage(paddedJpeg, "image/jpeg"), { mediaType: "image/jpeg", width: 320, height: 200 });

  // MPF / embedded secondary JPEG after EOI
  const mpfJpeg = new Uint8Array(Buffer.concat([baseJpeg, Buffer.from(jpegBytes(80, 60))]));
  assert.deepEqual(validateStudioImage(mpfJpeg, "image/jpeg"), { mediaType: "image/jpeg", width: 320, height: 200 });

  // Motion Photo MP4 ftyp box appended after EOI
  const ftyp = Buffer.alloc(24);
  ftyp.writeUInt32BE(24, 0);
  ftyp.write("ftypmp42", 4, "ascii");
  const motionPhoto = new Uint8Array(Buffer.concat([baseJpeg, ftyp]));
  assert.deepEqual(validateStudioImage(motionPhoto, "image/jpeg"), { mediaType: "image/jpeg", width: 320, height: 200 });

  // Random non-image garbage trailing EOI is still rejected
  const garbageJpeg = new Uint8Array(Buffer.concat([baseJpeg, Buffer.from("<script>alert(1)</script>")]));
  assert.throws(() => validateStudioImage(garbageJpeg, "image/jpeg"), code("invalid_image"));

  // Truncated JPEG missing EOI is rejected
  const truncatedJpeg = new Uint8Array(baseJpeg.subarray(0, baseJpeg.length - 2));
  assert.throws(() => validateStudioImage(truncatedJpeg, "image/jpeg"), code("invalid_image"));

  // Valid PNG with benign trailing null padding after IEND
  const basePng = Buffer.from(pngBytes(128, 96));
  const paddedPng = new Uint8Array(Buffer.concat([basePng, Buffer.alloc(8, 0x00)]));
  assert.deepEqual(validateStudioImage(paddedPng, "image/png"), { mediaType: "image/png", width: 128, height: 96 });

  // Non-null bytes after PNG IEND are still rejected
  const garbagePng = new Uint8Array(Buffer.concat([basePng, Buffer.from("JUNK")]));
  assert.throws(() => validateStudioImage(garbagePng, "image/png"), code("invalid_image"));
});

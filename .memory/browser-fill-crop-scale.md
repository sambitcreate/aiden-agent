# Browser fill-mode region crop scale

Found through a flake on PR #1016 (run 46300515344, Linux E2E 2/3): `tests/e2e/browser-trust.spec.ts` "fill dimensions and region crops ignore hostile page viewport globals" got a 137×52 image for a 60×40 `screenshot` region.

Cause: `capturePage` scaled fill crops by `slot.getBounds() / innerWidth`. The slot is current; `innerWidth` is the renderer's last committed layout. When the panel's rAF `present()` grows the slot before the page lays out the resize (912×520 slot against a stale 400×400 layout), each axis gets a different, wrong scale, and the clamp turns that into a plausible-looking wrong crop.

Fix: `browserCropBounds` in `main/services/browser/core.ts`. Fill crops scale by `webContents.getZoomFactor()` only (CSS px → native DIP), and the slot and zoom are read after the isolated-world measurement. The measurement is still required and validated (fail-closed "cannot be measured safely"), but it no longer feeds the fill scale. Responsive crops still use `pageBounds / measured`, because the device-metrics override fixes that layout and it does not lag a slot resize.

Still open: `applyEmulation` stores `tab.state.viewport` from a fill measurement that `present()` does not await, so a `viewport` command response can carry a size the page has not reached yet. Fill crops do not read `state.viewport`, so that cannot skew a crop.

Same PR: the first 5× E2E repeat also caught `tests/e2e/browser.spec.ts:21`, where innerWidth read 560×550 instead of the iPhone 12 Pro preset (390×844). That race is the one described above. A `present()`-started fill `applyEmulation` finished after the queued `viewport` command switched to responsive, wrote the fill size into the new preset object, and the next `present()` emulated 560×550. `browserStoreFillMeasurement` now stores a fill measurement only on the viewport object it was taken for.

The Grab thumbnail had the same bug, also fixed in this PR. `captureGrabThumbnail` passed the grab-time (main-world, page-reported) viewport straight to `computeGrabCropPlan`, so a stale width both misscaled the crop and clamped it short. It now passes `browserCaptureCssViewport(pageBounds, mode, getZoomFactor(), measured)`: for fill that is native slot ÷ zoom, with the reading only validated; for responsive it is the reading. The slot and zoom are read after the awaits.

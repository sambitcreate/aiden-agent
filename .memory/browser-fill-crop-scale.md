# Browser fill-mode region crop scale

Found through a flake on PR #1016 (run 46300515344, Linux E2E 2/3): `tests/e2e/browser-trust.spec.ts` "fill dimensions and region crops ignore hostile page viewport globals" got a 137×52 image for a 60×40 `screenshot` region.

Cause: `capturePage` scaled fill crops by `slot.getBounds() / innerWidth`. The slot is current; `innerWidth` is the renderer's last committed layout. When the panel's rAF `present()` grows the slot before the page lays out the resize (912×520 slot against a stale 400×400 layout), each axis gets a different, wrong scale, and the clamp turns that into a plausible-looking wrong crop.

Fix: `browserCropBounds` in `main/services/browser/core.ts`. Fill crops scale by `webContents.getZoomFactor()` only (CSS px → native DIP), and the slot and zoom are read after the isolated-world measurement. The measurement is still required and validated (fail-closed "cannot be measured safely"), but it no longer feeds the fill scale. Responsive crops still use `pageBounds / measured`, because the device-metrics override fixes that layout and it does not lag a slot resize.

Still open: `applyEmulation` stores `tab.state.viewport` from a fill measurement that `present()` does not await, so a `viewport` command response can carry a size the page has not reached yet. Fill crops do not read `state.viewport`, so that cannot skew a crop.

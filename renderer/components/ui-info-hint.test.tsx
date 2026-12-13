import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, mock, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { returnFocus } from "../lib/focus-return";
import { InfoHint } from "./ui-info-hint";
import { DismissHoverSurfaces, SurfaceCovered } from "./ui-overlay-core";

afterEach(() => {
  mock.timers.reset();
  cleanup();
});

function renderHint() {
  render(
    <>
      <InfoHint topic="markers">
        <p>Solid means you placed it.</p>
      </InfoHint>
      <button type="button">Elsewhere</button>
    </>,
  );
  return screen.getByRole("button", { name: "About markers" });
}

const hintText = () => screen.queryByText("Solid means you placed it.");

test("the hint button is named after its topic, meets 24px target size, and starts closed", () => {
  const button = renderHint();
  assert.equal(button.getAttribute("aria-expanded"), null);
  assert.equal(button.getAttribute("data-state"), "closed");
  assert.equal(button.getAttribute("aria-describedby"), null);
  assert.ok(button.classList.contains("size-6"));
  assert.ok(!hintText());
});

test("a click opens the hint, describes the button, and a second click closes it", async () => {
  const button = renderHint();
  fireEvent.click(button);
  const content = await screen.findByRole("tooltip");
  assert.match(content.textContent ?? "", /Solid means you placed it/u);
  assert.equal(button.getAttribute("aria-expanded"), null);
  assert.equal(button.getAttribute("data-state"), "open");
  assert.equal(button.getAttribute("aria-describedby"), content.id);
  assert.equal(content.getAttribute("aria-live"), "polite");
  assert.equal(content.getAttribute("aria-atomic"), "true");

  fireEvent.click(button);
  await waitFor(() => assert.ok(!hintText()));
  assert.equal(button.getAttribute("data-state"), "closed");
  assert.equal(button.getAttribute("aria-describedby"), null);
});

test("Enter and Space open the hint and Escape closes it, leaving focus on the button", async () => {
  const button = renderHint();
  for (const key of ["Enter", " "]) {
    fireEvent.keyDown(button, { key });
    await screen.findByRole("tooltip");
    fireEvent.keyDown(document.activeElement ?? button, { key: "Escape" });
    await waitFor(() => assert.ok(!hintText(), `${JSON.stringify(key)} then Escape`));
  }
});

test("keyboard focus shows the hint without moving focus, and blur hides it", async () => {
  const button = renderHint();
  act(() => button.focus());
  await screen.findByRole("tooltip");
  assert.ok(document.activeElement === button, "focus stays on the button");

  act(() => screen.getByRole("button", { name: "Elsewhere" }).focus());
  await waitFor(() => assert.ok(!hintText()));
});

test("programmatic focus restoration does not open the hint", () => {
  const button = renderHint();
  act(() => {
    returnFocus([button], { region: null });
  });
  assert.ok(document.activeElement === button, "focus landed on the button");
  assert.equal(button.getAttribute("data-state"), "closed");
  assert.ok(!hintText(), "restoring focus does not open the hint");
});

test("pressing inside a clicked hint keeps it open, and moving elsewhere closes it", async () => {
  const button = renderHint();
  act(() => button.focus());
  fireEvent.click(button);
  const tooltip = await screen.findByRole("tooltip");
  act(() => tooltip.focus());
  assert.ok(document.activeElement === tooltip, "the press moved focus into the hint");
  assert.ok(hintText());

  act(() => screen.getByRole("button", { name: "Elsewhere" }).focus());
  await waitFor(() => assert.ok(!hintText()));
});

for (const key of ["Escape", "Tab"]) {
  test(`${key} from inside a pressed hint closes it and returns focus to its button`, async () => {
    const button = renderHint();
    act(() => button.focus());
    fireEvent.click(button);
    const tooltip = await screen.findByRole("tooltip");
    act(() => tooltip.focus());

    const notCancelled = fireEvent.keyDown(tooltip, { key });
    await waitFor(() => assert.ok(!hintText()));
    assert.ok(document.activeElement === button);
    assert.equal(button.getAttribute("data-state"), "closed");
    if (key === "Tab") assert.ok(notCancelled, "Tab carries on to the next control");
  });
}

test("hovering opens the hint after a short delay and leaving closes an unpinned hint after grace", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  const button = renderHint();
  fireEvent.pointerEnter(button, { pointerType: "mouse" });
  act(() => mock.timers.tick(200));
  assert.ok(!hintText(), "no hint before the delay");
  act(() => mock.timers.tick(100));
  assert.ok(screen.getByRole("tooltip"));

  fireEvent.pointerLeave(button, { pointerType: "mouse" });
  act(() => mock.timers.tick(200));
  assert.ok(hintText(), "stays open during the 300ms hover-traversal grace window");
  act(() => mock.timers.tick(150));
  assert.ok(!hintText());
});

test("touch pointerEnter does not open the hint on hover", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  const button = renderHint();
  fireEvent.pointerEnter(button, { pointerType: "touch" });
  act(() => mock.timers.tick(500));
  assert.ok(!hintText());
});

test("moving the pointer from the trigger into the tooltip content keeps it open until leaving content", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  const button = renderHint();
  fireEvent.pointerEnter(button, { pointerType: "mouse" });
  act(() => mock.timers.tick(250));
  const tooltip = screen.getByRole("tooltip");

  fireEvent.pointerLeave(button, { pointerType: "mouse" });
  act(() => mock.timers.tick(200));
  fireEvent.pointerEnter(tooltip, { pointerType: "mouse" });
  act(() => mock.timers.tick(500));
  assert.ok(hintText(), "hint remains open while pointer is over tooltip content");

  fireEvent.pointerLeave(tooltip, { pointerType: "mouse" });
  act(() => mock.timers.tick(200));
  assert.ok(hintText(), "waits for close grace after leaving tooltip content");
  act(() => mock.timers.tick(150));
  assert.ok(!hintText());
});

test("a clicked hint stays open when the pointer leaves", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  const button = renderHint();
  fireEvent.pointerEnter(button, { pointerType: "mouse" });
  fireEvent.click(button);
  assert.ok(screen.getByRole("tooltip"));
  fireEvent.pointerLeave(button, { pointerType: "mouse" });
  act(() => mock.timers.tick(1_000));
  assert.ok(hintText());
});

test("SurfaceCovered suppresses the hint portal and resets pinned state so it does not reappear stale", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  const tree = (covered: boolean) => (
    <SurfaceCovered covered={covered}>
      <InfoHint topic="markers">
        <p>Solid means you placed it.</p>
      </InfoHint>
    </SurfaceCovered>
  );
  const view = render(tree(false));
  const button = screen.getByRole("button", { name: "About markers" });
  fireEvent.click(button);
  assert.ok(screen.getByRole("tooltip"));

  view.rerender(tree(true));
  assert.ok(!hintText(), "portal is suppressed when covered");
  assert.equal(button.getAttribute("data-state"), "closed");
  assert.equal(button.getAttribute("aria-describedby"), null);

  fireEvent.pointerEnter(button, { pointerType: "mouse" });
  act(() => mock.timers.tick(500));
  assert.ok(!hintText(), "hovering while covered does not open the hint");

  view.rerender(tree(false));
  assert.ok(!hintText(), "hint does not reappear stale after surface is uncovered");
  assert.equal(button.getAttribute("data-state"), "closed");
});

test("DismissHoverSurfaces closes an open pinned hint, clears pinned state, and allows reopening", () => {
  mock.timers.enable({ apis: ["setTimeout"] });
  const tree = (dismiss: boolean) => (
    <DismissHoverSurfaces when={dismiss}>
      <InfoHint topic="markers">
        <p>Solid means you placed it.</p>
      </InfoHint>
    </DismissHoverSurfaces>
  );
  const view = render(tree(false));
  const button = screen.getByRole("button", { name: "About markers" });
  fireEvent.click(button);
  assert.ok(screen.getByRole("tooltip"));

  view.rerender(tree(true));
  assert.ok(!hintText(), "DismissHoverSurfaces closes the hint");
  assert.equal(button.getAttribute("data-state"), "closed");

  // Hovering again works normally and is no longer stuck pinned.
  fireEvent.pointerEnter(button, { pointerType: "mouse" });
  act(() => mock.timers.tick(250));
  assert.ok(screen.getByRole("tooltip"));
  fireEvent.pointerLeave(button, { pointerType: "mouse" });
  act(() => mock.timers.tick(350));
  assert.ok(!hintText(), "pinnedRef was cleared on dismissal so pointer leave closes it");
});

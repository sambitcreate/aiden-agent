import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { PillErrorNotice } from "./pill-error-notice";

afterEach(cleanup);

const longReason =
  "The on-device model stopped responding while transcribing this recording. Aiden kept the audio so you can try again.";

test("a retryable failure offers Retry and Dismiss with the keys that also work", () => {
  const pressed: string[] = [];
  render(
    <PillErrorNotice
      message="The on-device model crashed."
      savedToHistory
      retryable
      onRetry={() => pressed.push("retry")}
      onDismiss={() => pressed.push("dismiss")}
    />,
  );
  screen.getByText("Saved to History");
  const retry = screen.getByRole("button", { name: "Retry" });
  const dismiss = screen.getByRole("button", { name: "Dismiss" });
  assert.equal(retry.getAttribute("aria-keyshortcuts"), "Enter");
  assert.equal(dismiss.getAttribute("aria-keyshortcuts"), "Escape");
  fireEvent.click(retry);
  fireEvent.click(dismiss);
  assert.deepEqual(pressed, ["retry", "dismiss"]);
});

test("a long reason the pill shortens stays whole for hover and assistive technology", () => {
  render(
    <PillErrorNotice
      message={longReason}
      savedToHistory
      retryable
      onRetry={() => {}}
      onDismiss={() => {}}
    />,
  );
  // The visible text is the full reason (CSS shortens it), and hovering shows all of it.
  const reason = screen.getByText(longReason);
  assert.equal(reason.closest("[title]")?.getAttribute("title"), longReason);
});

test("a failure the pill can't re-run shows only its reason", () => {
  render(
    <PillErrorNotice
      message="No speech detected."
      savedToHistory={false}
      retryable={false}
      onRetry={() => {}}
      onDismiss={() => {}}
    />,
  );
  screen.getByText("No speech detected.");
  assert.equal(screen.queryByRole("button"), null);
  assert.equal(screen.queryByText("Saved to History"), null);
});

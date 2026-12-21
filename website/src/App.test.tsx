import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "./App";
import { act, cleanup, render } from "./test/render";

describe("App navigation accessibility", () => {
  beforeEach(() => {
    window.history.replaceState(null, "", "/privacy");
    Element.prototype.scrollIntoView = vi.fn();
  });

  afterEach(() => {
    cleanup();
    window.history.replaceState(null, "", "/");
    vi.restoreAllMocks();
  });

  it("moves focus to main content when the skip link is activated", () => {
    render(<App initialPath="/privacy" />);

    const skipLink = document.querySelector<HTMLAnchorElement>(".skip-link");
    expect(skipLink).not.toBeNull();

    act(() => {
      skipLink?.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    });

    expect(window.location.hash).toBe("#main-content");
    expect(document.activeElement).toBe(document.getElementById("main-content"));
  });

  it("marks the active nav link and closes mobile menu on Escape and outside pointerdown", () => {
    render(<App initialPath="/privacy" />);

    const currentLink = document.querySelector('.nav-links a[aria-current="page"]');
    expect(currentLink?.getAttribute("href")).toBe("/privacy");

    const toggle = document.querySelector<HTMLButtonElement>(".menu-toggle");
    expect(toggle).not.toBeNull();
    act(() => {
      toggle?.click();
    });
    expect(toggle?.getAttribute("aria-expanded")).toBe("true");

    act(() => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    expect(toggle?.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(toggle);

    // Reopen and verify outside pointerdown closes the menu
    act(() => {
      toggle?.click();
    });
    expect(toggle?.getAttribute("aria-expanded")).toBe("true");

    act(() => {
      document.body.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    });
    expect(toggle?.getAttribute("aria-expanded")).toBe("false");
  });
});

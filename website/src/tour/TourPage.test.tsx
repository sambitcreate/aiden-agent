import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render } from "../test/render";
import { MotionContext, Stream } from "./motion";
import { TourPage } from "./TourPage";

function advance(ms: number) {
  // Step in small slices so chained timers (phases, streamed words) all run.
  for (let elapsed = 0; elapsed < ms; elapsed += 50) {
    act(() => {
      vi.advanceTimersByTime(50);
    });
  }
}

function click(element: Element | null | undefined) {
  expect(element).toBeTruthy();
  act(() => {
    (element as HTMLElement).click();
  });
}

function buttonByText(container: HTMLElement, text: string) {
  return Array.from(container.querySelectorAll("button")).find((button) =>
    button.textContent?.includes(text),
  );
}

function currentStop(container: HTMLElement) {
  return container.querySelector('.tp-stop[aria-current="step"] b')?.textContent;
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("A day with Aiden tour", () => {
  it("waits for the visitor to accept the routine, then moves on to the next showcase", () => {
    const { container } = render(<TourPage />);
    expect(currentStop(container)).toBe("Your morning brief");

    advance(5000);
    expect(container.textContent).not.toContain("Routine added");
    expect(currentStop(container)).toBe("Your morning brief");

    click(buttonByText(container, "Yes, at 8:00 AM"));
    advance(2000);
    expect(container.textContent).toContain("Routine added");
    expect(container.querySelector(".tp-next")?.textContent).toContain("10:15");

    advance(4500);
    expect(currentStop(container)).toBe("Fix a slow page");
  });

  it("changes nothing when the edit is denied, and opens the diff once it is allowed", () => {
    const { container } = render(<TourPage />);
    click(buttonByText(container, "Fix a slow page"));

    advance(3000);
    click(container.querySelector('button[aria-label="Send message"]'));
    advance(3000);

    click(buttonByText(container, "Deny"));
    expect(container.textContent).toContain("I didn’t change anything");
    expect(container.querySelector('[aria-label="Changes"]')).toBeNull();

    click(buttonByText(container, "Show the change again"));
    click(container.querySelector('button[aria-label="More ways to allow"]'));
    click(buttonByText(container, "Allow for this chat"));

    expect(container.textContent).toContain("Allowed for this chat");
    expect(container.querySelector('[aria-label="Changes"]')).not.toBeNull();
  });

  it("jumps to a stop when its chat is picked in the app sidebar", () => {
    const { container } = render(<TourPage />);

    click(buttonByText(container, "Release notes for 0.63"));
    expect(currentStop(container)).toBe("A usage limit hits");

    advance(2500);
    click(buttonByText(container, "Retry now"));
    expect(container.textContent).toContain("continuing with the same model");
  });

  it("runs helpers and PR follow-through to completion", () => {
    const { container } = render(<TourPage />);
    click(buttonByText(container, "Three helpers, one bigger job"));

    advance(6000);
    click(buttonByText(container, "Follow until checks pass"));
    advance(6000);

    expect(container.textContent).toContain("All 3 checks passed.");
  });

  it("ends the day on the phone, offers the download, and dismisses cleanly on Escape", () => {
    const { container } = render(<TourPage />);
    click(buttonByText(container, "Away from your desk"));

    click(buttonByText(container, "Researcher needs you"));
    click(buttonByText(container, "Allow $10 more"));
    advance(2500);

    const finale = container.querySelector('[role="dialog"]');
    expect(finale?.textContent).toContain("That’s a day with Aiden.");
    expect(finale?.querySelector("a[download]")).not.toBeNull();
    expect(finale?.querySelector('button[aria-label="Dismiss summary"]')).not.toBeNull();

    act(() => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    advance(50);
    expect(document.activeElement?.textContent).toContain("Replay the day");
  });

  it("keeps the AidenWindow shell mounted across stop transitions with no stale ghost elements on replay", () => {
    const { container } = render(<TourPage />);
    const initialWindow = container.querySelector(".aw");
    expect(initialWindow).not.toBeNull();

    // Advance morning to phase 3 where .aw-question is mounted, then immediately replay morning
    advance(4000);
    expect(container.querySelector(".aw-question")).not.toBeNull();
    click(buttonByText(container, "Your morning brief"));
    expect(container.querySelector(".aw-question")).toBeNull();
    expect(container.querySelector(".aw")).toBe(initialWindow);

    click(buttonByText(container, "Fix a slow page"));
    expect(container.querySelector(".aw")).toBe(initialWindow);

    click(buttonByText(container, "Away from your desk"));
    expect(container.querySelector(".aw")).toBe(initialWindow);
  });

  it("supports keyboard navigation, Escape, outside click, and Deny reset on the split-button menu", () => {
    const { container } = render(<TourPage />);
    click(buttonByText(container, "Fix a slow page"));
    advance(3000);
    click(container.querySelector('button[aria-label="Send message"]'));
    advance(3000);

    const toggle = container.querySelector<HTMLButtonElement>(
      'button[aria-label="More ways to allow"]',
    );
    click(toggle);
    const menu = container.querySelector<HTMLDivElement>('[role="menu"]');
    expect(menu).not.toBeNull();
    const items = menu?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]') ?? [];
    expect(document.activeElement).toBe(items[0]);

    act(() => {
      menu?.dispatchEvent(
        new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }),
      );
    });
    expect(document.activeElement).toBe(items[1]);

    act(() => {
      document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
      );
    });
    expect(document.activeElement).toBe(toggle);
    advance(150);
    expect(container.querySelector('[role="menu"]')).toBeNull();

    // Reopen and verify Deny resets menuOpen
    click(toggle);
    expect(container.querySelector('[role="menu"]')).not.toBeNull();
    click(buttonByText(container, "Deny"));
    advance(150);
    click(buttonByText(container, "Show the change again"));
    expect(container.querySelector('[role="menu"]')).toBeNull();
  });

  it("pauses auto-advance while hovering the story card and preserves remaining time", () => {
    const { container } = render(<TourPage />);
    advance(5000);
    click(buttonByText(container, "Yes, at 8:00 AM"));
    advance(1650);
    expect(container.querySelector(".tp-next-bar")).not.toBeNull();

    // Let 1500ms elapse, then hover story to pause (~2500ms left)
    advance(1500);
    const story = container.querySelector(".tp-story");
    act(() => {
      story?.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
    });
    expect(container.querySelector(".tp-next-bar")?.classList.contains("is-paused")).toBe(true);

    advance(6000);
    expect(currentStop(container)).toBe("Your morning brief");

    // Unhover and advance 2700ms (less than full 4000ms) -> proves remaining time was preserved
    act(() => {
      story?.dispatchEvent(new MouseEvent("mouseout", { bubbles: true }));
    });
    advance(2700);
    expect(currentStop(container)).toBe("Fix a slow page");
  });

  it("auto-advances after a focused stage control unmounts on click", () => {
    const { container } = render(<TourPage />);
    click(buttonByText(container, "Fix a slow page"));

    advance(3000);
    const sendBtn = container.querySelector<HTMLButtonElement>('button[aria-label="Send message"]');
    act(() => {
      sendBtn?.focus();
    });
    click(sendBtn);
    advance(3000);

    // Focus then click "Allow once" so the approval card unmounts while focused (no focusout bubbles)
    const allowBtn = buttonByText(container, "Allow once");
    act(() => {
      allowBtn?.focus();
    });
    click(allowBtn);
    advance(2700);

    const bar = container.querySelector(".tp-next-bar");
    expect(bar).not.toBeNull();
    expect(bar?.classList.contains("is-paused")).toBe(false);

    advance(4200);
    expect(currentStop(container)).toBe("Three helpers, one bigger job");
  });

  it("navigates stops with arrow keys relative to focused stop button", () => {
    const { container } = render(<TourPage />);
    const stops = container.querySelectorAll<HTMLButtonElement>(".tp-stop");
    act(() => {
      stops[2].focus();
      stops[2].dispatchEvent(
        new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }),
      );
    });
    expect(currentStop(container)).toBe("A usage limit hits");
    expect(document.activeElement).toBe(stops[3]);

    act(() => {
      stops[3].dispatchEvent(
        new KeyboardEvent("keydown", { key: "Home", bubbles: true, cancelable: true }),
      );
    });
    expect(currentStop(container)).toBe("Your morning brief");
    expect(document.activeElement).toBe(stops[0]);
  });

  it("disables auto-advance under prefers-reduced-motion", () => {
    const originalMatchMedia = window.matchMedia;
    window.matchMedia = vi.fn().mockImplementation((query: string) => ({
      matches: query.includes("prefers-reduced-motion"),
      media: query,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));

    try {
      const { container } = render(<TourPage />);
      advance(2000);
      click(buttonByText(container, "Yes, at 8:00 AM"));
      advance(1000);

      expect(container.querySelector(".tp-next-bar")).toBeNull();
      advance(5000);
      expect(currentStop(container)).toBe("Your morning brief");
    } finally {
      window.matchMedia = originalMatchMedia;
    }
  });

  it("renders full Stream text when reduced motion activates after initial mount (SSR hydration)", () => {
    function Harness() {
      const [reduced, setReduced] = useState(false);
      return (
        <MotionContext.Provider value={{ reduced }}>
          <button type="button" onClick={() => setReduced(true)}>
            Enable reduced
          </button>
          <Stream text="All words must appear immediately on reduced motion." />
        </MotionContext.Provider>
      );
    }

    const { container } = render(<Harness />);
    click(buttonByText(container, "Enable reduced"));

    expect(container.querySelector("p")?.textContent).toBe(
      "All words must appear immediately on reduced motion.",
    );
  });
});

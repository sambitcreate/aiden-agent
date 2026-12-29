import { afterEach, describe, expect, it, vi } from "vitest";
import { INSTALL_COMMAND, LINKS, routePaths } from "../content";
import { act, cleanup, render } from "../test/render";
import { HomePage } from "./HomePage";

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("HomePage", () => {
  it("leads with the Mac download and the interactive tour", () => {
    const { container } = render(<HomePage />);
    const hero = container.querySelector(".hero");

    const download = hero?.querySelector<HTMLAnchorElement>("a[download]");
    expect(download?.getAttribute("href")).toBe(LINKS.agentBetaDownload);

    const tour = Array.from(hero?.querySelectorAll<HTMLAnchorElement>("a") ?? []).find((link) =>
      link.textContent?.includes("tour"),
    );
    expect(tour?.getAttribute("href")).toBe("/a-day-with-aiden");
  });

  it("names ChatGPT sign-in and Google Antigravity among the ways to connect", () => {
    const { container } = render(<HomePage />);
    const strip = container.querySelector('[aria-label="Works with"]')?.textContent ?? "";

    expect(strip).toContain("ChatGPT sign-in");
    expect(strip).toContain("Google Antigravity");
    expect(container.textContent).toContain("Use your ChatGPT subscription");
  });

  it("only links feature tiles to pages the site serves", () => {
    const { container } = render(<HomePage />);
    const tiles = Array.from(container.querySelectorAll<HTMLAnchorElement>(".bento-tile"));

    expect(tiles.length).toBeGreaterThan(0);
    for (const tile of tiles) {
      expect(routePaths as readonly string[]).toContain(tile.getAttribute("href"));
    }
  });

  it("toggles FAQ panels cleanly with inert and copies the install command with reset", async () => {
    vi.useFakeTimers();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    const { container } = render(<HomePage />);
    const triggers = container.querySelectorAll<HTMLButtonElement>(".faq-trigger");
    const panels = container.querySelectorAll<HTMLDivElement>(".faq-panel");
    expect(triggers.length).toBeGreaterThan(1);
    expect(triggers[0].getAttribute("aria-expanded")).toBe("false");
    expect(panels[0].hasAttribute("inert")).toBe(true);

    act(() => {
      triggers[0].click();
    });
    expect(triggers[0].getAttribute("aria-expanded")).toBe("true");
    expect(panels[0].hasAttribute("inert")).toBe(false);
    expect(triggers[1].getAttribute("aria-expanded")).toBe("false");

    act(() => {
      triggers[0].click();
    });
    expect(triggers[0].getAttribute("aria-expanded")).toBe("false");
    expect(panels[0].hasAttribute("inert")).toBe(true);

    const copyButton = container.querySelector<HTMLButtonElement>(".install-copy-badge");
    expect(copyButton?.textContent).toBe("Copy");
    await act(async () => {
      copyButton?.click();
      await Promise.resolve();
    });
    expect(writeText).toHaveBeenCalledWith(INSTALL_COMMAND);
    expect(copyButton?.textContent).toBe("Copied");

    act(() => {
      vi.advanceTimersByTime(1900);
    });
    expect(copyButton?.textContent).toBe("Copy");
  });
});

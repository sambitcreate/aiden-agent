// Installs happy-dom for the Testing Library cases; must stay the first import.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { Info, TriangleAlert } from "lucide-react";
import {
  ComposerBanner,
  ComposerBannerActions,
  ComposerBannerContent,
  ComposerBannerDismiss,
  ComposerBannerIcon,
  ComposerBannerNoticeText,
  ComposerBannerTitle,
} from "./composer-banner";
import { ComposerBannerSlot, ComposerBannerStack } from "./composer-banner-stack";
import { Button } from "./ui-core";

afterEach(cleanup);

test("ComposerBannerStack orders items by fixed priority groups regardless of JSX order", () => {
  const { container, rerender } = render(
    <ComposerBannerStack>
      <ComposerBannerSlot key="att" group="attention">
        <ComposerBanner tone="warning">
          <ComposerBannerContent>Attention card</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="env" group="environment">
        <ComposerBanner tone="neutral">
          <ComposerBannerContent>Environment warning</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="stat" group="status">
        <ComposerBanner tone="info">
          <ComposerBannerContent>Status update</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
    </ComposerBannerStack>,
  );

  const readOrder = () =>
    Array.from(container.querySelectorAll("[data-composer-banner]")).map((el) => ({
      group: el.getAttribute("data-banner-group"),
      text: el.textContent?.trim(),
    }));

  assert.deepEqual(readOrder(), [
    { group: "environment", text: "Environment warning" },
    { group: "status", text: "Status update" },
    { group: "attention", text: "Attention card" },
  ]);

  // Dynamically adding a new environment banner keeps it in the top group without displacing attention.
  rerender(
    <ComposerBannerStack>
      <ComposerBannerSlot key="att" group="attention">
        <ComposerBanner tone="warning">
          <ComposerBannerContent>Attention card</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="stat" group="status">
        <ComposerBanner tone="info">
          <ComposerBannerContent>Status update</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="env" group="environment">
        <ComposerBanner tone="neutral">
          <ComposerBannerContent>Environment warning</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="env-2" group="environment">
        <ComposerBanner tone="error">
          <ComposerBannerContent>Second environment warning</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
    </ComposerBannerStack>,
  );

  assert.deepEqual(readOrder(), [
    { group: "environment", text: "Environment warning" },
    { group: "environment", text: "Second environment warning" },
    { group: "status", text: "Status update" },
    { group: "attention", text: "Attention card" },
  ]);
});

test("ComposerBannerStack exclusivePrompt suppresses secondary groups and restores them in order", () => {
  const renderStack = (exclusivePrompt: boolean) => (
    <ComposerBannerStack exclusivePrompt={exclusivePrompt}>
      <ComposerBannerSlot key="env" group="environment">
        <ComposerBanner tone="neutral">
          <ComposerBannerContent>Missing folder</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="status-secondary" group="status">
        <ComposerBanner tone="info">
          <ComposerBannerContent>Design mode consent</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="status-kept" group="status" keepDuringExclusivePrompt>
        <ComposerBanner tone="neutral">
          <ComposerBannerContent>Question countdown</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="attention" group="attention">
        <ComposerBanner tone="warning">
          <ComposerBannerContent>Pending approval</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
    </ComposerBannerStack>
  );

  const { container, rerender } = render(renderStack(true));
  assert.equal(
    container.querySelector("[data-composer-banner-stack]")?.getAttribute("data-exclusive-prompt"),
    "true",
  );
  assert.deepEqual(
    Array.from(container.querySelectorAll("[data-composer-banner]")).map((el) =>
      el.textContent?.trim(),
    ),
    ["Question countdown", "Pending approval"],
  );

  rerender(renderStack(false));
  assert.equal(
    container.querySelector("[data-composer-banner-stack]")?.getAttribute("data-exclusive-prompt"),
    null,
  );
  assert.deepEqual(
    Array.from(container.querySelectorAll("[data-composer-banner]")).map((el) =>
      el.textContent?.trim(),
    ),
    ["Missing folder", "Design mode consent", "Question countdown", "Pending approval"],
  );
});

test("ComposerBanner emits attached/detached seam attributes, ARIA roles, actions, and dismiss", () => {
  let dismissed = 0;
  const { container, rerender } = render(
    <ComposerBannerStack layout="attached">
      <ComposerBannerSlot key="a" group="environment">
        <ComposerBanner tone="error">
          <ComposerBannerIcon tone="error">
            <TriangleAlert />
          </ComposerBannerIcon>
          <ComposerBannerContent>
            <ComposerBannerTitle>Host offline</ComposerBannerTitle>
          </ComposerBannerContent>
          <ComposerBannerActions>
            <Button size="small" variant="filled">
              Reconnect
            </Button>
            <ComposerBannerDismiss onClick={() => (dismissed += 1)} />
          </ComposerBannerActions>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="b" group="status">
        <ComposerBanner tone="info">
          <ComposerBannerIcon tone="info">
            <Info />
          </ComposerBannerIcon>
          <ComposerBannerContent>Queued follow-up</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
    </ComposerBannerStack>,
  );

  const stack = container.querySelector("[data-composer-banner-stack]");
  assert.equal(stack?.getAttribute("data-layout"), "attached");
  assert.match(stack?.className ?? "", /aiden-dock-inset/u);
  assert.match(stack?.className ?? "", /chat-content-column/u);

  const banners = Array.from(container.querySelectorAll("[data-composer-banner]"));
  assert.equal(banners.length, 2);
  assert.equal(banners[0]?.getAttribute("data-surface"), "attached");
  assert.equal(banners[0]?.getAttribute("role"), "alert");
  assert.equal(banners[1]?.getAttribute("data-surface"), "attached");
  assert.equal(banners[1]?.getAttribute("role"), "status");

  // Consecutive attached banners are direct siblings inside the stack for CSS :has() seam joining.
  assert.equal(banners[0]?.nextElementSibling, banners[1]);

  fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
  assert.equal(dismissed, 1);

  // Detached mode removes outer column inset and switches banners to detached surface.
  rerender(
    <ComposerBannerStack layout="detached">
      <ComposerBannerSlot key="b" group="status">
        <ComposerBanner tone="neutral">
          <ComposerBannerContent>1 follow-up queued</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
    </ComposerBannerStack>,
  );

  const detachedStack = container.querySelector("[data-composer-banner-stack]");
  assert.equal(detachedStack?.getAttribute("data-layout"), "detached");
  assert.doesNotMatch(detachedStack?.className ?? "", /aiden-dock-inset/u);
  assert.equal(
    container.querySelector("[data-composer-banner]")?.getAttribute("data-surface"),
    "detached",
  );
});

test("ComposerBannerNoticeText exposes an overflow details trigger on hover and focus when truncated", async () => {
  const fullText =
    "A very long notice message that truncates in the narrow floating quick-chat window";

  const origScrollWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollWidth");
  const origClientWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth");
  Object.defineProperty(HTMLElement.prototype, "scrollWidth", {
    configurable: true,
    get() {
      return this.textContent === fullText ? 480 : 100;
    },
  });
  Object.defineProperty(HTMLElement.prototype, "clientWidth", {
    configurable: true,
    get() {
      return 200;
    },
  });

  try {
    render(
      <ComposerBannerStack layout="detached">
        <ComposerBannerSlot key="long" group="status">
          <ComposerBanner tone="neutral">
            <ComposerBannerContent>
              <ComposerBannerNoticeText>{fullText}</ComposerBannerNoticeText>
            </ComposerBannerContent>
          </ComposerBanner>
        </ComposerBannerSlot>
      </ComposerBannerStack>,
    );

    const trigger = screen.getByRole("button", { name: "View full notice details" });
    assert.ok(trigger);

    await act(async () => {
      fireEvent.focus(trigger);
    });
    const detailsOnFocus = document.body.querySelector("[data-composer-banner-overflow-details]");
    assert.equal(detailsOnFocus?.textContent, fullText);

    await act(async () => {
      fireEvent.blur(trigger);
    });

    await act(async () => {
      fireEvent.mouseEnter(trigger);
    });
    const detailsOnHover = document.body.querySelector("[data-composer-banner-overflow-details]");
    assert.equal(detailsOnHover?.textContent, fullText);
  } finally {
    if (origScrollWidth)
      Object.defineProperty(HTMLElement.prototype, "scrollWidth", origScrollWidth);
    else delete (HTMLElement.prototype as { scrollWidth?: number }).scrollWidth;
    if (origClientWidth)
      Object.defineProperty(HTMLElement.prototype, "clientWidth", origClientWidth);
    else delete (HTMLElement.prototype as { clientWidth?: number }).clientWidth;
  }
});

test("ComposerBannerStack renders null when all slots are empty or suppressed", () => {
  const { container } = render(
    <ComposerBannerStack exclusivePrompt>
      <ComposerBannerSlot key="empty" group="attention">
        {null}
      </ComposerBannerSlot>
      <ComposerBannerSlot key="suppressed" group="environment">
        <ComposerBanner>
          <ComposerBannerContent>Hidden during prompt</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
    </ComposerBannerStack>,
  );
  assert.equal(container.querySelector("[data-composer-banner-stack]"), null);
});

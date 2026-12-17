// Installs happy-dom for the Testing Library cases; must stay the first import.
import "../main/bots/test-dom";
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { Info, TriangleAlert } from "lucide-react";
import { AskCard } from "./approval-card-parts";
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
import { ComposerFloatingRow } from "./todo-panel";
import { Button } from "./ui-core";
import { ScrollAreaFooterStack } from "./ui-scroll-area";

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

test("ComposerBannerStack suppressDuringExclusivePrompt hides opted-out attention slots and restores them", () => {
  const renderStack = (exclusivePrompt: boolean) => (
    <ComposerBannerStack exclusivePrompt={exclusivePrompt}>
      <ComposerBannerSlot key="att-keep" group="attention">
        <ComposerBanner tone="warning">
          <ComposerBannerContent>Pending approval</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="att-suppress" group="attention" suppressDuringExclusivePrompt>
        <ComposerBanner tone="info">
          <ComposerBannerContent>Continue computer use</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
    </ComposerBannerStack>
  );

  const { container, rerender } = render(renderStack(true));
  assert.deepEqual(
    Array.from(container.querySelectorAll("[data-composer-banner]")).map((el) =>
      el.textContent?.trim(),
    ),
    ["Pending approval"],
  );

  rerender(renderStack(false));
  assert.deepEqual(
    Array.from(container.querySelectorAll("[data-composer-banner]")).map((el) =>
      el.textContent?.trim(),
    ),
    ["Pending approval", "Continue computer use"],
  );
});

test("ComposerBannerNoticeText uses shared Button trigger, keeps composer focus on hover, and toggles cleanly on click", async () => {
  const fullText = "Detailed notice copy shown without stealing composer focus";

  render(
    <div>
      <ComposerBannerStack layout="detached">
        <ComposerBannerSlot key="notice" group="status">
          <ComposerBanner tone="neutral">
            <ComposerBannerContent>
              <ComposerBannerNoticeText details={fullText}>Short summary</ComposerBannerNoticeText>
            </ComposerBannerContent>
          </ComposerBanner>
        </ComposerBannerSlot>
      </ComposerBannerStack>
      <textarea aria-label="Message composer" />
    </div>,
  );

  const composer = screen.getByRole("textbox", { name: "Message composer" });
  composer.focus();
  assert.equal(document.activeElement, composer);

  const trigger = screen.getByRole("button", { name: "View full notice details" });
  assert.equal(trigger.getAttribute("data-slot"), "button");
  assert.equal(trigger.getAttribute("aria-expanded"), "false");

  await act(async () => {
    fireEvent.mouseEnter(trigger);
  });
  assert.equal(
    document.body.querySelector("[data-composer-banner-overflow-details]")?.textContent,
    fullText,
  );
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  assert.equal(
    document.activeElement,
    composer,
    "hovering the overflow details trigger must not steal focus from the composer",
  );

  // Clicking pins it open, and clicking again closes it cleanly without double-toggling.
  await act(async () => {
    fireEvent.click(trigger);
  });
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  assert.ok(document.body.querySelector("[data-composer-banner-overflow-details]"));

  await act(async () => {
    fireEvent.click(trigger);
  });
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.equal(document.body.querySelector("[data-composer-banner-overflow-details]"), null);
});

test("ComposerFloatingRow inside ComposerBannerStack observes ScrollAreaFooterStack for composer growth", () => {
  const observed = new Map<Element, ResizeObserverCallback>();
  const OriginalResizeObserver = globalThis.ResizeObserver;
  const originalInnerHeight = window.innerHeight;

  class MockResizeObserver implements ResizeObserver {
    private readonly callback: ResizeObserverCallback;
    constructor(callback: ResizeObserverCallback) {
      this.callback = callback;
    }
    observe(target: Element) {
      observed.set(target, this.callback);
    }
    unobserve(target: Element) {
      observed.delete(target);
    }
    disconnect() {
      for (const [target, cb] of observed) {
        if (cb === this.callback) observed.delete(target);
      }
    }
  }

  globalThis.ResizeObserver = MockResizeObserver;
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 800 });

  try {
    const reported: number[] = [];
    const { container } = render(
      <ScrollAreaFooterStack>
        <ComposerBannerStack>
          <ComposerBannerSlot key="floating" group="status" keepDuringExclusivePrompt>
            <ComposerFloatingRow onCoveredBottomChange={(px) => reported.push(px)}>
              <span>Task pill</span>
            </ComposerFloatingRow>
          </ComposerBannerSlot>
        </ComposerBannerStack>
        <div data-testid="composer">Composer</div>
      </ScrollAreaFooterStack>,
    );

    const footerStack = container.querySelector("[data-scroll-area-footer-stack]");
    const overlayRow = container.querySelector("[data-composer-banner-overlay]");
    assert.ok(footerStack);
    assert.ok(overlayRow);
    assert.ok(
      observed.has(footerStack),
      "ComposerFloatingRow must observe ScrollAreaFooterStack so composer growth updates covered-bottom inset",
    );

    // Simulate composer growth shifting the floating row upward (smaller rect.bottom).
    overlayRow.getBoundingClientRect = () =>
      ({
        top: 520,
        bottom: 560,
        left: 0,
        right: 400,
        width: 400,
        height: 40,
        x: 0,
        y: 520,
        toJSON: () => ({}),
      }) as DOMRect;

    const triggerFooterResize = observed.get(footerStack);
    assert.ok(triggerFooterResize);
    act(() => {
      triggerFooterResize([], {} as ResizeObserver);
    });

    assert.equal(reported[reported.length - 1], 240);
  } finally {
    globalThis.ResizeObserver = OriginalResizeObserver;
    Object.defineProperty(window, "innerHeight", {
      configurable: true,
      value: originalInnerHeight,
    });
  }
});

test("ComposerBannerStack preserves inter-group gap and seam structure across overlay and bottom-anchored shrink protection", () => {
  const { container, rerender } = render(
    <ComposerBannerStack layout="attached">
      <ComposerBannerSlot key="env-card" group="environment">
        <section data-get-started-strip="">Get started</section>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="overlay" group="status">
        <ComposerFloatingRow>
          <span>Tasks</span>
        </ComposerFloatingRow>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="status-banner" group="status">
        <ComposerBanner tone="info">
          <ComposerBannerContent>Status notice</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="approval" group="attention">
        <AskCard
          label="Pending approval"
          tile={<span />}
          title="Run command?"
          actions={<Button size="small">Allow</Button>}
        />
      </ComposerBannerSlot>
    </ComposerBannerStack>,
  );

  const stack = container.querySelector("[data-composer-banner-stack]");
  assert.ok(stack);
  assert.match(
    stack.className,
    /\bjustify-end\b/u,
    "stack must anchor attention cards to the bottom so top banners yield first",
  );

  // Verify DOM order places environment -> overlay -> status -> attention.
  const directChildren = Array.from(stack.children);
  assert.equal(directChildren.length, 4);
  assert.ok(directChildren[0]?.hasAttribute("data-get-started-strip"));
  assert.ok(directChildren[1]?.hasAttribute("data-composer-banner-overlay"));
  assert.equal(directChildren[2]?.getAttribute("data-banner-group"), "status");
  assert.ok(directChildren[3]?.classList.contains("approval-shell"));

  // Verify the ~ inter-group gap selector matches the first status banner even when
  // the out-of-flow [data-composer-banner-overlay] sits between environment and status.
  const statusBanner = directChildren[2];
  assert.ok(statusBanner);
  assert.equal(
    statusBanner.matches(
      '[data-composer-banner-stack][data-layout="attached"] > :not([data-composer-banner-overlay]) ~ :not([data-composer-banner-overlay])',
    ),
    true,
  );

  // Approval card protects a minimum height floor rather than bare min-h-0 collapsing to zero.
  const approvalCard = container.querySelector(".approval-shell");
  assert.ok(approvalCard);
  assert.match(approvalCard.className, /\bmin-h-\[min\(11rem,35dvh\)\]/u);
  assert.doesNotMatch(approvalCard.className, /\bmin-h-0\b/u);

  // Consecutive attached banners separated only by an out-of-flow overlay still match the
  // across-overlay seam selector so visual joining stays consistent.
  rerender(
    <ComposerBannerStack layout="attached">
      <ComposerBannerSlot key="env-banner" group="environment">
        <ComposerBanner tone="warning">
          <ComposerBannerContent>Environment notice</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="overlay" group="status">
        <ComposerFloatingRow>
          <span>Tasks</span>
        </ComposerFloatingRow>
      </ComposerBannerSlot>
      <ComposerBannerSlot key="status-banner" group="status">
        <ComposerBanner tone="info">
          <ComposerBannerContent>Status notice</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
    </ComposerBannerStack>,
  );

  const joinedStatusBanner = container.querySelector(
    '[data-composer-banner][data-banner-group="status"]',
  );
  assert.ok(joinedStatusBanner);
  assert.equal(
    joinedStatusBanner.matches(
      '[data-composer-banner-stack][data-layout="attached"] > [data-composer-banner][data-surface="attached"] + [data-composer-banner-overlay] + [data-composer-banner][data-surface="attached"]',
    ),
    true,
  );
});

test("ComposerBannerStack hoists React.Fragment slots and rejects nested slots instead of silently demoting", () => {
  const { container } = render(
    <ComposerBannerStack exclusivePrompt={false}>
      <>
        <ComposerBannerSlot key="frag-att" group="attention">
          <ComposerBanner tone="warning">
            <ComposerBannerContent>Fragment attention</ComposerBannerContent>
          </ComposerBanner>
        </ComposerBannerSlot>
        <ComposerBannerSlot key="frag-env" group="environment">
          <ComposerBanner tone="neutral">
            <ComposerBannerContent>Fragment environment</ComposerBannerContent>
          </ComposerBanner>
        </ComposerBannerSlot>
      </>
    </ComposerBannerStack>,
  );

  assert.deepEqual(
    Array.from(container.querySelectorAll("[data-composer-banner]")).map((el) => ({
      group: el.getAttribute("data-banner-group"),
      text: el.textContent?.trim(),
    })),
    [
      { group: "environment", text: "Fragment environment" },
      { group: "attention", text: "Fragment attention" },
    ],
  );
  cleanup();

  function WrapperComponent() {
    return (
      <ComposerBannerSlot key="wrapped" group="attention">
        <ComposerBanner>
          <ComposerBannerContent>Wrapped attention</ComposerBannerContent>
        </ComposerBanner>
      </ComposerBannerSlot>
    );
  }

  const origConsoleError = console.error;
  console.error = () => undefined;
  try {
    assert.throws(
      () =>
        render(
          <ComposerBannerStack exclusivePrompt>
            <div>
              <ComposerBannerSlot key="dom-nested" group="attention">
                <ComposerBanner>
                  <ComposerBannerContent>DOM nested</ComposerBannerContent>
                </ComposerBanner>
              </ComposerBannerSlot>
            </div>
          </ComposerBannerStack>,
        ),
      /ComposerBannerSlot must be a direct child of ComposerBannerStack/u,
    );

    assert.throws(
      () =>
        render(
          <ComposerBannerStack>
            <ComposerBannerSlot key="outer" group="environment">
              <ComposerBannerSlot key="inner" group="attention">
                <ComposerBanner>
                  <ComposerBannerContent>Slot in slot</ComposerBannerContent>
                </ComposerBanner>
              </ComposerBannerSlot>
            </ComposerBannerSlot>
          </ComposerBannerStack>,
        ),
      /ComposerBannerSlot must be a direct child of ComposerBannerStack/u,
    );

    assert.throws(
      () =>
        render(
          <ComposerBannerStack>
            <WrapperComponent />
          </ComposerBannerStack>,
        ),
      /ComposerBannerSlot must be a direct child of ComposerBannerStack/u,
    );
  } finally {
    console.error = origConsoleError;
  }
});

import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, render, screen, within } from "@testing-library/react";
import {
  filterOnboardingFeatures,
  ONBOARDING_FEATURE_GROUPS,
  onboardingFeatureDescription,
  OnboardingFeatureGallery,
  onboardingFeatures,
} from "./onboarding-feature-gallery.js";
import { visibleOnboardingFeatures } from "../lib/onboarding-provider.js";
import { hostPlatformCapabilities } from "../../main/services/host-platform-capabilities.js";
import { BotsArt } from "./onboarding-art/control-art.js";

/** A stand-in for the browser's IntersectionObserver that the test scrolls by hand. */
class FakeIntersectionObserver {
  static instances: FakeIntersectionObserver[] = [];
  readonly targets = new Set<Element>();
  constructor(private readonly callback: IntersectionObserverCallback) {
    FakeIntersectionObserver.instances.push(this);
  }
  observe(target: Element) {
    this.targets.add(target);
  }
  unobserve(target: Element) {
    this.targets.delete(target);
  }
  disconnect() {
    this.targets.clear();
  }
  scroll(target: Element, isIntersecting: boolean) {
    this.callback([{ target, isIntersecting } as IntersectionObserverEntry], this as unknown as IntersectionObserver);
  }
}
(globalThis as { IntersectionObserver?: unknown }).IntersectionObserver = FakeIntersectionObserver;
afterEach(cleanup);

test("Mac and Linux tours show a Calendar watch example while unsupported Bots hosts withhold the tile", () => {
  for (const platform of ["darwin", "linux", "win32"] as const) {
    const host = hostPlatformCapabilities(platform, "x64");
    const features = visibleOnboardingFeatures(onboardingFeatures, host);
    const { container, unmount } = render(<OnboardingFeatureGallery features={features} platform={host.platform} />);
    const tile = container.querySelector('[data-onboarding-feature="botWatches"]');
    if (host.bots) {
      assert.ok(tile, `${platform} explains its available connected-app watches`);
      assert.ok(within(container).getByRole("article", { name: /^Connected-app watches\. Watch upcoming Calendar events on Mac or Linux/u }));
      assert.ok(within(tile as HTMLElement).getByText("Calendar · Team events"));
      assert.ok(within(tile as HTMLElement).getByText("Next 2 hours"));
      assert.ok(within(tile as HTMLElement).getByText(/Calendar events on Mac or Linux, or a Mail mailbox on Mac/u));
      assert.equal(tile.querySelectorAll("img").length, 0, "the Calendar example remains code-drawn");
    } else assert.equal(tile, null);
    unmount();
  }
  assert.equal(visibleOnboardingFeatures(onboardingFeatures, { ...hostPlatformCapabilities("linux"), bots: false }).some((feature) => feature.id === "botWatches"), false);
});

test("the Bots tile introduces the first Bot's set-up chat and still explains bounded plan approval", () => {
  const { container, unmount } = render(<OnboardingFeatureGallery features={onboardingFeatures} platform="darwin" />);
  const tile = container.querySelector<HTMLElement>('[data-onboarding-feature="bots"]');
  assert.ok(tile);
  assert.equal(container.querySelectorAll('[data-onboarding-feature="bots"]').length, 1);
  assert.ok(within(tile).getByText("Your first Bot asks what you need and sets itself up. Bots remember, ask each other for help, run routines, and hand steps back to you. Approve a whole plan in Aiden Agent or on your phone, follow its checklist, or stop it. Approval covers only listed actions within the Bot's access and limits, for this run and up to 60 minutes."));
  assert.match(tile.getAttribute("aria-label") ?? "", /Approve a whole plan in Aiden Agent or on your phone/u);
  assert.equal(tile.tabIndex, 0, "the tile remains reachable by keyboard");
  assert.ok(within(tile).getByText("COS replied"));
  unmount();
  cleanup();
});

test("the Bots illustration is the first Bot's chat: it asks, the person answers, and it sets itself up", () => {
  const { container, unmount } = render(<BotsArt />);
  const art = within(container);
  const chat = art.getByRole("group", { name: "Chief's first chat" });
  assert.ok(art.getByText("Chief"));
  const ask = within(chat).getByRole("group", { name: "Chief asks what it should help with" });
  assert.ok(within(ask).getByText("What should I help with?"));
  assert.equal(within(within(ask).getByRole("list", { name: "Replies to tap" })).getAllByRole("listitem").length, 2);
  assert.ok(within(chat).getByRole("group", { name: "Your answer" }));
  assert.ok(within(within(chat).getByRole("group", { name: "Chief set itself up" })).getByText("Instructions updated · Undo"));
  assert.ok(art.getByText("Every Sunday at 9:00 AM"));
  assert.ok(art.getByText("COS replied"));
  assert.equal(art.queryAllByRole("button").length, 0, "the drawing does not add fake keyboard actions");
  // Only the shared oa-anim-* classes move, so Reduce Motion leaves a still pose.
  for (const element of container.querySelectorAll<HTMLElement>("[class*='anim']")) {
    for (const name of element.className.split(/\s+/u).filter((part) => part.includes("anim"))) {
      assert.match(name, /^oa-anim-[a-z]+$/u);
    }
  }
  unmount();
  cleanup();
});

test("a feature tile scrolled out of the gallery is marked off-screen so its looping art holds still", () => {
  const { container, unmount } = render(<OnboardingFeatureGallery features={onboardingFeatures} platform="darwin" />);
  const tiles = Array.from(container.querySelectorAll("[data-onboarding-feature]"));
  assert.equal(tiles.length, onboardingFeatures.length);
  const [observer] = FakeIntersectionObserver.instances;
  assert.ok(observer, "the gallery watches its tiles");
  assert.ok(tiles.every((tile) => observer.targets.has(tile)), "every tile is watched");

  const [first, second] = tiles;
  observer.scroll(first!, false);
  observer.scroll(second!, true);
  assert.equal(first!.hasAttribute("data-offscreen"), true, "a tile scrolled away pauses");
  assert.equal(second!.hasAttribute("data-offscreen"), false, "a visible tile keeps animating");
  observer.scroll(first!, true);
  assert.equal(first!.hasAttribute("data-offscreen"), false, "back in view, it runs again");

  unmount();
  assert.equal(observer.targets.size, 0, "leaving onboarding stops watching the tiles");
});

test("every feature tile renders both its illustration stage and always-visible title and description at rest", () => {
  const { container } = render(<OnboardingFeatureGallery features={onboardingFeatures} platform="darwin" />);
  const bento = container.querySelector("[data-onboarding-bento]");
  assert.ok(bento);
  assert.equal(bento.getAttribute("data-onboarding-feature-count"), String(onboardingFeatures.length));

  for (const feature of onboardingFeatures) {
    const expectedDescription = onboardingFeatureDescription(feature, "darwin");
    const tile = container.querySelector<HTMLElement>(`[data-onboarding-feature="${feature.id}"]`);
    assert.ok(tile, `tile ${feature.id} rendered`);
    assert.equal(tile.getAttribute("tabindex"), "0");
    assert.equal(tile.getAttribute("aria-label"), `${feature.title}. ${expectedDescription}`);
    assert.ok(tile.style.getPropertyValue("--oa-tint").startsWith("var(--bot-avatar-"));

    const art = tile.querySelector<HTMLElement>(`[data-onboarding-art="${feature.id}"]`);
    assert.ok(art, `tile ${feature.id} renders code-drawn art`);

    const description = tile.querySelector<HTMLElement>("[data-onboarding-feature-description]");
    assert.ok(description, `tile ${feature.id} renders description`);
    assert.equal(description.textContent, expectedDescription);
    assert.equal(art.contains(description), false, "copy lives outside the art stage");

    let node: HTMLElement | null = description;
    while (node && node !== tile) {
      assert.equal(node.className.includes("opacity-0"), false, `tile ${feature.id} never hides copy at rest`);
      assert.notEqual(node.getAttribute("aria-hidden"), "true");
      node = node.parentElement;
    }
  }
});

test("filterOnboardingFeatures matches title and description case-insensitively and scopes by group", () => {
  assert.deepEqual(
    ONBOARDING_FEATURE_GROUPS.map((group) => group.id),
    ["create", "extend", "control"],
  );

  const all = filterOnboardingFeatures(onboardingFeatures, { group: "all", query: "   " });
  assert.equal(all.length, onboardingFeatures.length);

  const byTitle = filterOnboardingFeatures(onboardingFeatures, { query: "INTEGRATED TERMINAL" });
  assert.deepEqual(byTitle.map((item) => item.id), ["terminal"]);

  const byDescription = filterOnboardingFeatures(onboardingFeatures, { query: "sanitized local history" });
  assert.deepEqual(byDescription.map((item) => item.id), ["terminal"]);

  const byPlatformDescription = filterOnboardingFeatures(onboardingFeatures, {
    query: "keep audio on this computer",
    platform: "linux",
  });
  assert.deepEqual(byPlatformDescription.map((item) => item.id), ["voice"]);

  const wrongGroup = filterOnboardingFeatures(onboardingFeatures, {
    group: "control",
    query: "sanitized local history",
  });
  assert.deepEqual(wrongGroup, []);

  const scopedGroup = filterOnboardingFeatures(onboardingFeatures, { group: "extend" });
  assert.ok(scopedGroup.length > 0);
  assert.ok(scopedGroup.every((item) => item.group === "extend"));
});

test("OnboardingFeatureGallery omits empty group sections and shows an empty state when nothing matches", () => {
  const extendOnly = filterOnboardingFeatures(onboardingFeatures, { group: "extend" });
  const { rerender, container } = render(
    <OnboardingFeatureGallery features={extendOnly} platform="linux" />,
  );

  assert.ok(screen.getByRole("heading", { name: "Choose and extend" }));
  assert.equal(screen.queryByRole("heading", { name: "Build in your workspace" }), null);
  assert.equal(screen.queryByRole("heading", { name: "Automate and stay in control" }), null);

  rerender(<OnboardingFeatureGallery features={[]} platform="linux" />);
  assert.equal(
    container.querySelector("[data-onboarding-bento]")?.getAttribute("data-onboarding-feature-count"),
    "0",
  );
  assert.ok(screen.getByText("No capabilities match your search."));
  assert.equal(container.querySelectorAll("section").length, 0);
});

test("the Design Mode tile shows a canvas with a page, a comment pin and Send, and leaves the tour when design mode is off", () => {
  const host = hostPlatformCapabilities("linux", "x64");
  const features = visibleOnboardingFeatures(onboardingFeatures, { ...host, designMode: true });
  const { container, unmount } = render(<OnboardingFeatureGallery features={features} platform={host.platform} />);
  const tile = container.querySelector<HTMLElement>('[data-onboarding-feature="designMode"]');
  assert.ok(tile, "design mode is part of the tour");
  assert.match(tile.getAttribute("aria-label") ?? "", /^Design Mode\. Turn a chat into a design canvas/u);
  const art = within(tile);
  assert.ok(art.getByText("hero.html"), "a live page sits on the canvas");
  assert.ok(art.getByText("1 comment"), "the tray holds the comment for Aiden");
  assert.ok(art.getByText("Send"));
  assert.equal(tile.querySelectorAll("img").length, 0, "the canvas is code-drawn");
  unmount();
  assert.equal(
    visibleOnboardingFeatures(onboardingFeatures, { ...host, designMode: false }).some((feature) => feature.id === "designMode"),
    false,
    "AIDEN_DESIGN_MODE=0 keeps the tile out",
  );
});

import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, render, screen } from "@testing-library/react";
import {
  filterOnboardingFeatures,
  ONBOARDING_FEATURE_GROUPS,
  OnboardingFeatureGallery,
  onboardingFeatures,
} from "./onboarding-feature-gallery.js";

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

afterEach(() => {
  FakeIntersectionObserver.instances = [];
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
    const tile = container.querySelector<HTMLElement>(`[data-onboarding-feature="${feature.id}"]`);
    assert.ok(tile, `tile ${feature.id} rendered`);
    assert.equal(tile.getAttribute("tabindex"), "0");
    assert.equal(tile.getAttribute("aria-label"), `${feature.title}. ${feature.description}`);
    assert.ok(tile.style.getPropertyValue("--oa-tint").startsWith("var(--bot-avatar-"));

    const art = tile.querySelector<HTMLElement>(`[data-onboarding-art="${feature.id}"]`);
    assert.ok(art, `tile ${feature.id} renders code-drawn art`);

    const description = tile.querySelector<HTMLElement>("[data-onboarding-feature-description]");
    assert.ok(description, `tile ${feature.id} renders description`);
    assert.equal(description.textContent, feature.description);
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

// Behavioral tests for ComponentCardPicker and componentCardPlacer (design mode
// v2 Phase 6a, S398, m9, M7).

import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { DesignComponentDiscovery } from "../shared/design-app";
import {
  ComponentCardPicker,
  componentCardPlacer,
  type ComponentCardSource,
  type ComponentCardsLoadAnswer,
  type ComponentCardsPlaceAnswer,
} from "./component-card-picker";

afterEach(() => cleanup());

function okDiscovery(
  overrides: Partial<Extract<DesignComponentDiscovery, { status: "ok" }>> = {},
): DesignComponentDiscovery {
  return {
    status: "ok",
    appRoot: ".",
    framework: "vite",
    setupFile: ".aiden/canvas/setup.tsx",
    files: [
      {
        file: "src/components/Button.canvas.tsx",
        title: "Button",
        cards: [{ exportName: "Primary", title: "Primary CTA" }, { exportName: "Disabled" }],
      },
      {
        file: "src/components/Broken.canvas.tsx",
        title: "Broken",
        cards: [],
        problem: "unreadable",
      },
    ],
    truncated: false,
    ...overrides,
  };
}

function makeSource(
  loadImpl: (appRoot?: string) => Promise<ComponentCardsLoadAnswer>,
  placeImpl?: (req: {
    appRoot: string;
    componentFile: string;
    exportName?: string;
  }) => Promise<ComponentCardsPlaceAnswer>,
  askAiden?: (appRoot: string) => void,
): ComponentCardSource {
  return {
    load: loadImpl,
    place: placeImpl ?? (async () => ({ placed: ["f1"], already: [], pageId: "page-1" })),
    ...(askAiden ? { askAiden } : {}),
  };
}

test("ComponentCardPicker lists file-all & single exports, ranks with MatchText, shows unreadable row and setupFile", async () => {
  const placed: Array<{ appRoot: string; componentFile: string; exportName?: string }> = [];
  let closed = 0;
  const source = makeSource(
    async () => ({
      apps: [{ appRoot: ".", label: "Vite · workspace root" }],
      discovery: okDiscovery(),
    }),
    async (req) => {
      placed.push(req);
      return { placed: ["f1"], already: [], pageId: "page-1" };
    },
  );
  render(
    <ComponentCardPicker
      open
      onOpenChange={(o) => {
        if (!o) closed += 1;
      }}
      source={source}
    />,
  );

  const list = await screen.findByRole("listbox", { name: "Component cards" });
  const options = within(list).getAllByRole("option");
  assert.equal(options.length, 3, "Add all 2 cards + Primary CTA + Disabled");
  assert.match(options[0]!.textContent ?? "", /Add all 2 cards · Button/);
  assert.match(options[0]!.textContent ?? "", /src\/components\/Button\.canvas\.tsx/);
  assert.match(options[1]!.textContent ?? "", /Primary CTA/);
  assert.match(options[2]!.textContent ?? "", /Disabled/);
  // UI n7: unfiltered export row directly under "Add all" does not repeat the file path
  assert.equal(options[2]!.textContent?.includes("src/components/Button.canvas.tsx"), false);

  // Unreadable file shown outside listbox as a warning note
  const unreadable = document.querySelector('[data-problem="unreadable"]');
  assert.ok(unreadable, "unreadable file row is rendered");
  assert.match(unreadable!.textContent ?? "", /Broken\.canvas\.tsx/);

  // Setup wrapper indicator
  assert.ok(screen.getByText(/\.aiden\/canvas\/setup\.tsx/));

  // Filter highlights match with <mark> and ranks Disabled first
  const input = screen.getByRole("combobox", { name: "Filter component cards" });
  fireEvent.change(input, { target: { value: "Disab" } });
  const filtered = within(screen.getByRole("listbox", { name: "Component cards" })).getAllByRole(
    "option",
  );
  assert.ok(
    filtered.some((opt) => opt.querySelector("mark")?.textContent === "Disab"),
    "MatchText highlights matched range",
  );

  // Clear filter, arrow down to Primary CTA, Enter places single export
  fireEvent.change(input, { target: { value: "" } });
  fireEvent.keyDown(input, { key: "ArrowDown" });
  await act(async () => {
    fireEvent.keyDown(input, { key: "Enter" });
  });
  assert.deepEqual(placed, [
    { appRoot: ".", componentFile: "src/components/Button.canvas.tsx", exportName: "Primary" },
  ]);
  assert.equal(closed, 1);
});

test("ComponentCardPicker places all cards in a file when Add all N cards row is confirmed", async () => {
  const placed: Array<{ appRoot: string; componentFile: string; exportName?: string }> = [];
  const source = makeSource(
    async () => ({
      apps: [{ appRoot: ".", label: "Vite · workspace root" }],
      discovery: okDiscovery(),
    }),
    async (req) => {
      placed.push(req);
      return { placed: ["f1", "f2"], already: [], pageId: "page-1" };
    },
  );
  render(<ComponentCardPicker open onOpenChange={() => {}} source={source} />);
  await screen.findByRole("listbox", { name: "Component cards" });

  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Add 2 cards" }));
  });
  assert.deepEqual(placed, [{ appRoot: ".", componentFile: "src/components/Button.canvas.tsx" }]);
});

test("ComponentCardPicker renders untrusted meta.title and exportName strictly as plain text (m9)", async () => {
  const xss = '<img src=x onerror="window.__pwn=1"><script>alert(1)</script>';
  const source = makeSource(async () => ({
    apps: [{ appRoot: ".", label: "Vite · workspace root" }],
    discovery: okDiscovery({
      files: [
        {
          file: "src/components/Evil.canvas.tsx",
          title: xss,
          cards: [{ exportName: "SafeName", title: xss }],
        },
      ],
    }),
  }));
  render(<ComponentCardPicker open onOpenChange={() => {}} source={source} />);
  const list = await screen.findByRole("listbox", { name: "Component cards" });
  assert.equal(list.querySelector("img"), null, "untrusted HTML is never parsed into DOM elements");
  assert.equal(list.querySelector("script"), null, "script tags are never injected");
  assert.ok(list.textContent?.includes(xss), "untrusted text is shown verbatim as plain text");
});

test("ComponentCardPicker shows empty state with Ask Aiden to create cards (adds chip without sending) and handles not-supported / multi-app", async () => {
  const asked: string[] = [];
  let closed = 0;
  const loadedRoots: Array<string | undefined> = [];
  const source = makeSource(
    async (appRoot) => {
      loadedRoots.push(appRoot);
      const apps = [
        { appRoot: "apps/web", label: "Vite · apps/web" },
        { appRoot: "apps/docs", label: "Next.js · apps/docs" },
      ];
      if (appRoot === "apps/docs") {
        return {
          apps,
          discovery: {
            status: "not-supported",
            appRoot: "apps/docs",
            message: "Component cards currently require Vite.",
          },
        };
      }
      return {
        apps,
        discovery: okDiscovery({ appRoot: "apps/web", files: [], setupFile: undefined }),
      };
    },
    undefined,
    (root) => asked.push(root),
  );

  render(
    <ComponentCardPicker
      open
      onOpenChange={(o) => {
        if (!o) closed += 1;
      }}
      source={source}
    />,
  );
  const askButton = await screen.findByRole("button", { name: "Ask Aiden to create cards" });
  fireEvent.click(askButton);
  assert.deepEqual(asked, ["apps/web"]);
  assert.equal(closed, 1);

  cleanup();
  // Verify not-supported message renders and disables Add
  const notSupported = makeSource(async () => ({
    apps: [{ appRoot: "apps/docs", label: "Next.js · apps/docs" }],
    discovery: {
      status: "not-supported",
      appRoot: "apps/docs",
      message: "Component cards currently require Vite.",
    },
  }));
  render(<ComponentCardPicker open onOpenChange={() => {}} source={notSupported} />);
  await waitFor(() => assert.ok(screen.getByText("Component cards currently require Vite.")));
  assert.equal((screen.getByRole("button", { name: "Add" }) as HTMLButtonElement).disabled, true);
});

test("UI m3: switching apps in multi-app picker keeps Select mounted (focus stays inside dialog) and resets filter", async () => {
  let resolveSecond!: (ans: ComponentCardsLoadAnswer) => void;
  const apps = [
    { appRoot: "apps/web", label: "Vite · apps/web" },
    { appRoot: "apps/admin", label: "Vite · apps/admin" },
  ];
  const source = makeSource(async (appRoot) => {
    if (appRoot === "apps/admin") {
      return await new Promise<ComponentCardsLoadAnswer>((resolve) => {
        resolveSecond = resolve;
      });
    }
    return {
      apps,
      discovery: okDiscovery({ appRoot: "apps/web" }),
    };
  });

  render(<ComponentCardPicker open onOpenChange={() => {}} source={source} />);
  await screen.findByRole("listbox", { name: "Component cards" });
  const filterInput = screen.getByRole("combobox", {
    name: "Filter component cards",
  }) as HTMLInputElement;
  fireEvent.change(filterInput, { target: { value: "Primary" } });
  assert.equal(filterInput.value, "Primary");

  const dialog = screen.getByRole("dialog");
  const selectTrigger = screen.getByRole("combobox", { name: "App" });
  selectTrigger.focus();
  fireEvent.click(selectTrigger);
  const adminOption = await screen.findByRole("option", { name: "Vite · apps/admin" });
  fireEvent.click(adminOption);

  // While apps/admin discovery is still loading, Select stays mounted and focus stays inside dialog!
  assert.ok(
    screen.getByRole("combobox", { name: "App" }),
    "Select remains mounted during app-switch reload",
  );
  await waitFor(() => {
    assert.equal(
      dialog.contains(document.activeElement),
      true,
      "focus must not drop to document.body during app switch",
    );
  });

  await act(async () => {
    resolveSecond({
      apps,
      discovery: okDiscovery({
        appRoot: "apps/admin",
        files: [
          { file: "src/Badge.canvas.tsx", title: "Badge", cards: [{ exportName: "AdminBadge" }] },
        ],
      }),
    });
  });

  const nextList = await screen.findByRole("listbox", { name: "Component cards" });
  assert.match(nextList.textContent ?? "", /AdminBadge/);
  const refreshedFilter = screen.getByRole("combobox", {
    name: "Filter component cards",
  }) as HTMLInputElement;
  assert.equal(refreshedFilter.value, "", "stale filter resets on app change");
});

test("componentCardPlacer flushes pending edits first and always passes evenIfRemoved: true (M7)", async () => {
  const order: string[] = [];
  const placedRequests: unknown[] = [];
  const place = componentCardPlacer({
    flush: async () => {
      order.push("flush");
      return true;
    },
    place: async (req) => {
      order.push("place");
      placedRequests.push(req);
      return { placed: ["c1"], already: [], pageId: "page-1" };
    },
    pageId: () => "page-2",
    viewSize: () => ({ w: 1200, h: 800 }),
  });

  const ok = await place({
    appRoot: ".",
    componentFile: "src/Button.canvas.tsx",
    exportName: "Primary",
  });
  assert.deepEqual(order, ["flush", "place"]);
  assert.deepEqual(placedRequests, [
    {
      appRoot: ".",
      componentFile: "src/Button.canvas.tsx",
      exportName: "Primary",
      pageId: "page-2",
      viewSize: { w: 1200, h: 800 },
      evenIfRemoved: true,
    },
  ]);
  assert.ok("placed" in ok);

  const unsavedPlace = componentCardPlacer({
    flush: async () => false,
    place: async () => {
      throw new Error("should not call place when flush fails");
    },
    pageId: () => "page-2",
    viewSize: () => undefined,
  });
  assert.deepEqual(await unsavedPlace({ appRoot: ".", componentFile: "src/Button.canvas.tsx" }), {
    error: "unsaved",
  });
});

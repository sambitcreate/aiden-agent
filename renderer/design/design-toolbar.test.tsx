// Behavioral tests for DesignToolbar's Add ▸ Component cards… item (design
// mode v2 Phase 6a, S398, m1, n6).

import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import type { DesignAppsSnapshot } from "../shared/design-app";
import { emptyDesignCanvas } from "../shared/design-canvas/schema";
import type { ComponentCardSource } from "./component-card-picker";
import { resetDesignAppChipForTests } from "./design-app-chip";
import { DesignToolbar } from "./design-toolbar";

afterEach(() => {
  cleanup();
  resetDesignAppChipForTests();
});

async function until<T>(get: () => T, tries = 80): Promise<T> {
  for (let attempt = 0; ; attempt += 1) {
    try {
      return get();
    } catch (error) {
      if (attempt >= tries) throw error;
    }
    await act(() => new Promise<void>((resolve) => setTimeout(resolve, 10)));
  }
}

function makeSource(): ComponentCardSource {
  return {
    load: async () => ({
      apps: [{ appRoot: ".", label: "Vite · workspace root" }],
      discovery: {
        status: "ok",
        appRoot: ".",
        framework: "vite",
        files: [
          { file: "src/Button.canvas.tsx", title: "Button", cards: [{ exportName: "Primary" }] },
        ],
        truncated: false,
      },
    }),
    place: async () => ({ placed: ["c1"], already: [], pageId: "page-1" }),
  };
}

function renderToolbar(opts: {
  designLive: boolean;
  snapshot: DesignAppsSnapshot;
  componentCards?: ComponentCardSource;
}) {
  installBotTestIpc({
    "designApp:status:get": () => opts.snapshot,
  });
  const doc = emptyDesignCanvas();
  render(
    <AppCapabilitiesProvider
      capabilities={{ ...DISABLED_APP_CAPABILITIES, designMode: true, designLive: opts.designLive }}
    >
      <DesignToolbar
        doc={doc}
        chatId="chat-toolbar-test"
        pageId={doc.pages[0]!.id}
        tool="select"
        onToolChange={() => {}}
        drawTool={null}
        onDraw={() => {}}
        commenting={false}
        onComment={() => {}}
        onOpenComment={() => {}}
        canAddFiles
        onAdd={() => {}}
        onPage={() => {}}
        componentCards={opts.componentCards ?? makeSource()}
      />
    </AppCapabilitiesProvider>,
  );
}

async function openAddMenu() {
  const trigger = screen.getByRole("button", { name: "Add" });
  await act(async () => {
    fireEvent.pointerDown(trigger, { button: 0, ctrlKey: false });
    fireEvent.click(trigger);
  });
  return until(() => screen.getByRole("menu"));
}

test("6a (S398): Add ▸ Component cards… is hidden when designLive is false", async () => {
  renderToolbar({
    designLive: false,
    snapshot: {
      workspaceId: "ws",
      target: "single",
      apps: [],
      candidates: [{ appRoot: ".", framework: "vite", frameworkLabel: "Vite", script: "dev" }],
      chosen: [],
    },
  });
  const menu = await openAddMenu();
  assert.equal(menu.textContent?.includes("Component cards…"), false);
});

test("6a/6b (n6): when workspace has no Vite or Next.js React app, Component cards… is focusable aria-disabled with reason sublabel", async () => {
  renderToolbar({
    designLive: true,
    snapshot: {
      workspaceId: "ws",
      target: "single",
      apps: [],
      candidates: [{ appRoot: ".", framework: "gatsby", frameworkLabel: "Gatsby", script: "dev" }],
      chosen: [],
    },
  });
  // Allow status snapshot to settle
  await act(() => new Promise<void>((resolve) => setTimeout(resolve, 30)));
  await openAddMenu();
  const item = await until(() => screen.getByRole("menuitem", { name: /Component cards…/u }));
  assert.equal(
    item.getAttribute("aria-disabled"),
    "true",
    "disabled state uses aria-disabled so item stays keyboard-focusable",
  );
  assert.equal(item.hasAttribute("data-disabled"), false, "not skipped by Radix disabled attr");
  assert.match(item.textContent ?? "", /No Vite or Next\.js React app in this workspace/);

  // Clicking it does not open the picker
  await act(async () => {
    fireEvent.click(item);
  });
  assert.equal(screen.queryByRole("dialog", { name: "Add component cards" }), null);
});

test("6b: when workspace has a Next.js app, selecting Add ▸ Component cards… opens ComponentCardPicker", async () => {
  renderToolbar({
    designLive: true,
    snapshot: {
      workspaceId: "ws",
      target: "single",
      apps: [],
      candidates: [{ appRoot: ".", framework: "next", frameworkLabel: "Next.js", script: "dev" }],
      chosen: [],
    },
  });
  await act(() => new Promise<void>((resolve) => setTimeout(resolve, 30)));
  await openAddMenu();
  const item = await until(() => screen.getByRole("menuitem", { name: /Component cards…/u }));
  assert.equal(item.getAttribute("aria-disabled"), null);
  await act(async () => {
    fireEvent.click(item);
  });
  await until(() => screen.getByRole("dialog", { name: "Add component cards" }));
});

test("6a (S398): when workspace has a Vite app, selecting Add ▸ Component cards… opens ComponentCardPicker", async () => {
  renderToolbar({
    designLive: true,
    snapshot: {
      workspaceId: "ws",
      target: "single",
      apps: [],
      candidates: [{ appRoot: ".", framework: "vite", frameworkLabel: "Vite", script: "dev" }],
      chosen: [],
    },
  });
  await act(() => new Promise<void>((resolve) => setTimeout(resolve, 30)));
  await openAddMenu();
  const item = await until(() => screen.getByRole("menuitem", { name: /Component cards…/u }));
  assert.equal(item.getAttribute("aria-disabled"), null);
  await act(async () => {
    fireEvent.click(item);
  });
  await until(() => screen.getByRole("dialog", { name: "Add component cards" }));
});

test("UI m1-R2: cancelling ComponentCardPicker returns focus to Add (+) even when an unrelated launch consent card is pending", async () => {
  installBotTestIpc({
    "designApp:status:get": () => ({
      workspaceId: "ws",
      target: "single",
      apps: [],
      candidates: [{ appRoot: ".", framework: "vite", frameworkLabel: "Vite", script: "dev" }],
      chosen: [],
    }),
  });
  const doc = emptyDesignCanvas();
  render(
    <AppCapabilitiesProvider
      capabilities={{ ...DISABLED_APP_CAPABILITIES, designMode: true, designLive: true }}
    >
      <div data-design-app-card="">
        <button type="button" data-consent-default-focus="">
          Launch Not now
        </button>
      </div>
      <DesignToolbar
        doc={doc}
        chatId="chat-toolbar-cancel-test"
        pageId={doc.pages[0]!.id}
        tool="select"
        onToolChange={() => {}}
        drawTool={null}
        onDraw={() => {}}
        commenting={false}
        onComment={() => {}}
        onOpenComment={() => {}}
        canAddFiles
        onAdd={() => {}}
        onPage={() => {}}
        componentCards={makeSource()}
      />
    </AppCapabilitiesProvider>,
  );

  await act(() => new Promise<void>((resolve) => setTimeout(resolve, 30)));
  await openAddMenu();
  const item = await until(() => screen.getByRole("menuitem", { name: /Component cards…/u }));
  await act(async () => {
    fireEvent.click(item);
  });
  const dialog = await until(() => screen.getByRole("dialog", { name: "Add component cards" }));

  // Cancel / Escape closes picker -> focus MUST return to Add (+), NOT the pending launch card
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  });
  await until(() =>
    assert.equal(screen.queryByRole("dialog", { name: "Add component cards" }), null),
  );
  void dialog;
  const addButton = screen.getByRole("button", { name: "Add" });
  await until(() =>
    assert.equal(
      document.activeElement === addButton,
      true,
      `Cancel must return focus to Add trigger (got ${document.activeElement?.tagName}:${document.activeElement?.textContent})`,
    ),
  );
});

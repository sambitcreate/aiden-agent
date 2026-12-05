import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import type * as React from "react";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render } from "@testing-library/react";
import { createPortal } from "react-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { CommandSystemProvider, useCommandHandler } from "./command-system";
import { effectiveBindings } from "../shared/keybindings";

const clients: QueryClient[] = [];
afterEach(() => {
  cleanup();
  for (const client of clients.splice(0)) client.clear();
});

function renderCommands(children: React.ReactNode) {
  const snapshot = { overrides: undefined, effective: effectiveBindings(undefined), global: [] };
  installBotTestIpc({
    "shortcut:get": () => snapshot,
    "app:renderer-ready": () => null,
    "app:setMenuCommands": () => true,
  });
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false, gcTime: Infinity, staleTime: Infinity } },
  });
  clients.push(client);
  client.setQueryData(["shortcuts"], snapshot);
  return render(
    <QueryClientProvider client={client}>
      <CommandSystemProvider>{children}</CommandSystemProvider>
    </QueryClientProvider>,
  );
}

function Handlers({ ran, canvas }: { ran: string[]; canvas: boolean }) {
  useCommandHandler("chat.find", () => void ran.push("chat.find"));
  useCommandHandler("designCanvas.find", () => void ran.push("designCanvas.find"), canvas);
  return null;
}

// The renderer's default platform is "other", where Command is the Control key.
const commandF = (target: Element) =>
  fireEvent.keyDown(target, { key: "f", code: "KeyF", ctrlKey: true });

test("4c: ⌘F inside the canvas region with no Find a frame handler registered runs Find in chat", () => {
  const ran: string[] = [];
  const view = renderCommands(
    <>
      <Handlers ran={ran} canvas={false} />
      <div data-command-scope="designCanvas">
        <button type="button">Frame</button>
      </div>
    </>,
  );
  commandF(view.getByRole("button", { name: "Frame" }));
  assert.deepEqual(ran, ["chat.find"]);
});

test("4c: ⌘F on the canvas runs Find a frame, and in a text field there runs Find in chat", () => {
  const ran: string[] = [];
  const view = renderCommands(
    <>
      <Handlers ran={ran} canvas />
      <div data-command-scope="designCanvas">
        <button type="button">Frame</button>
        <input aria-label="Rename" />
        <div data-design-find>
          <input aria-label="Find a frame" />
        </div>
      </div>
    </>,
  );
  commandF(view.getByRole("button", { name: "Frame" }));
  commandF(view.getByRole("textbox", { name: "Rename" }));
  commandF(view.getByRole("textbox", { name: "Find a frame" }));
  assert.deepEqual(ran, ["designCanvas.find", "chat.find", "designCanvas.find"]);
});

test("4c: ⌘F inside a portalled element carrying data-command-scope=designCanvas runs Find a frame", () => {
  const ran: string[] = [];
  const view = renderCommands(
    <>
      <Handlers ran={ran} canvas />
      <button type="button">Composer</button>
      {createPortal(
        <div data-command-scope="designCanvas" role="dialog" aria-label="Inspector">
          <button type="button">Copy</button>
        </div>,
        document.body,
      )}
    </>,
  );
  commandF(view.getByRole("button", { name: "Copy" }));
  commandF(view.getByRole("button", { name: "Composer" }));
  assert.deepEqual(ran, ["designCanvas.find", "chat.find"]);
});

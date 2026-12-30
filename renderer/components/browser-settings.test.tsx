import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import {
  DEFAULT_BROWSER_SETTINGS,
  type BrowserCommand,
  type BrowserState,
} from "../shared/browser";
import { BrowserSettings } from "./browser-settings";

afterEach(cleanup);

const state: BrowserState = {
  workspaceId: "workspace",
  revision: 1,
  tabs: [],
  activeTabId: null,
  profiles: [{ id: "default", name: "Default", kind: "persistent" }],
  defaults: DEFAULT_BROWSER_SETTINGS,
  agentAccessOverride: "inherit",
  agentAccessAllowed: true,
  history: [],
  servers: [],
};

test("browser settings apply as they change, so the dialog offers one Done and no Cancel", async () => {
  const commands: BrowserCommand[] = [];
  const closes: boolean[] = [];
  render(
    <AppCapabilitiesProvider capabilities={DISABLED_APP_CAPABILITIES}>
      <BrowserSettings
        state={state}
        open
        onOpenChange={(open) => closes.push(open)}
        run={async (command) => {
          commands.push(command);
          return null;
        }}
      />
    </AppCapabilitiesProvider>,
  );
  const dialog = await screen.findByRole("dialog", { name: "Browser settings" });

  fireEvent.click(
    within(dialog).getByRole("checkbox", { name: "Show the browser when Aiden uses it" }),
  );
  assert.deepEqual(commands, [{ action: "defaults", defaults: { autoShow: false } }]);

  assert.equal(within(dialog).queryByRole("button", { name: "Cancel" }), null);
  fireEvent.click(within(dialog).getByRole("button", { name: "Done" }));
  await waitFor(() => assert.deepEqual(closes, [false]));
  assert.equal(commands.length, 1, "closing sends nothing that would undo or repeat the change");
});

test("Live may not grant browser access: the access controls and their portaled options stay user-only", async () => {
  render(
    <AppCapabilitiesProvider capabilities={DISABLED_APP_CAPABILITIES}>
      <BrowserSettings state={state} open onOpenChange={() => undefined} run={async () => null} />
    </AppCapabilitiesProvider>,
  );
  const dialog = await screen.findByRole("dialog", { name: "Browser settings" });
  // Main reads the nearest data-live-guard on the element or an ancestor before every Live action.
  const guardOf = (element: Element) =>
    element.closest("[data-live-guard]")?.getAttribute("data-live-guard") ?? null;

  assert.equal(
    guardOf(
      within(dialog).getByRole("checkbox", { name: "Allow Aiden to use browsers by default" }),
    ),
    "you",
  );
  const trigger = within(dialog).getByRole("combobox", { name: "Access in this workspace" });
  assert.equal(guardOf(trigger), "you");
  assert.equal(
    guardOf(within(dialog).getByRole("combobox", { name: "Open links in" })),
    null,
    "other rows stay open to Live",
  );

  fireEvent.click(trigger);
  const allow = await screen.findByRole("option", { name: "Allow" });
  assert.equal(
    trigger.contains(allow) || dialog.contains(allow),
    false,
    "the options are portaled out of the row",
  );
  assert.equal(guardOf(allow), "you");
});

test("invalid default viewport dimensions render an alert linked to both width and height inputs", async () => {
  const responsiveState: BrowserState = {
    ...state,
    defaults: {
      ...state.defaults,
      viewport: { mode: "responsive", width: 1280, height: 720 },
    },
  };
  render(
    <AppCapabilitiesProvider capabilities={DISABLED_APP_CAPABILITIES}>
      <BrowserSettings
        state={responsiveState}
        open
        onOpenChange={() => undefined}
        run={async () => null}
      />
    </AppCapabilitiesProvider>,
  );
  const dialog = await screen.findByRole("dialog", { name: "Browser settings" });
  const width = within(dialog).getByLabelText("Default viewport width");
  const height = within(dialog).getByLabelText("Default viewport height");

  fireEvent.change(width, { target: { value: "100" } });
  const alert = within(dialog).getByRole("alert");
  assert.match(alert.textContent ?? "", /between 240 and 3840 pixels/u);
  assert.equal(width.getAttribute("aria-invalid"), "true");
  assert.equal(width.getAttribute("aria-describedby"), alert.id);
  assert.equal(height.getAttribute("aria-describedby"), alert.id);

  fireEvent.change(width, { target: { value: "1280" } });
  assert.equal(width.getAttribute("aria-invalid"), "false");
  assert.equal(within(dialog).queryByRole("alert"), null);
});

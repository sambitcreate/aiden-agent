// Settings → Approvals and Workspace settings → Approvals, rendered (plan §3.1):
// one mode, Auto only with a usable model, a one-time note for upgraded
// installs, the legacy routines switch only for someone who had it on, Bot
// messaging for every Bot under Advanced, and a workspace that follows the
// global mode until the person customizes it.

import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import type { AppSettings, Provider, Workspace } from "../../lib/types";
import { TooltipProvider } from "../ui";
import * as React from "react";
import { ApprovalModeSettings, ApprovalsContentSettledContext } from "./approval-mode-settings";
import { SettingsAnchorContext } from "./settings-page";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { WorkspaceApprovalFields } = await import("../workspace-settings-dialog");
import {
  AppCapabilitiesProvider,
  DISABLED_APP_CAPABILITIES,
  type AppCapabilities,
} from "../../lib/app-capabilities";

afterEach(cleanup);

const MODEL: Provider = {
  id: "openai",
  kind: "openai",
  label: "OpenAI",
  baseUrl: "https://api.openai.com/v1",
  models: ["gpt-5"],
  needsKey: true,
  hasKey: true,
} as Provider;

function mount(
  settings: Partial<AppSettings>,
  providers: Provider[] = [MODEL],
  options: {
    failSave?: boolean;
    anchor?: "bots";
    children?: React.ReactNode;
    platform?: AppCapabilities["platform"];
    readSettings?: () => unknown;
  } = {},
) {
  let current: Partial<AppSettings> = { ...settings };
  const calls = installBotTestIpc({
    "settings:get": options.readSettings ?? (() => current),
    "settings:set": (patch: unknown) => {
      if (options.failSave) throw new Error("disk full");
      current = { ...current, ...(patch as Partial<AppSettings>) };
      return current;
    },
    "providers:list": () => providers,
  });
  render(
    <AppCapabilitiesProvider
      capabilities={{ ...DISABLED_APP_CAPABILITIES, platform: options.platform ?? "darwin" }}
    >
      <TooltipProvider>
        <QueryClientProvider client={createBotTestQueryClient()}>
          <SettingsAnchorContext.Provider
            value={options.anchor ? { section: options.anchor, request: 1 } : null}
          >
            <ApprovalModeSettings>{options.children}</ApprovalModeSettings>
          </SettingsAnchorContext.Provider>
        </QueryClientProvider>
      </TooltipProvider>
    </AppCapabilitiesProvider>,
  );
  const saves = () =>
    calls.filter((call) => call.channel === "settings:set").map((call) => call.args[0]);
  return { saves, current: () => current };
}

const modeGroup = () => screen.findByRole("radiogroup", { name: "Approval mode" });
const checked = (group: HTMLElement) =>
  within(group)
    .getAllByRole("radio")
    .find((radio) => radio.getAttribute("aria-checked") === "true")
    ?.getAttribute("aria-label");

test("a fresh install with a usable model is on Auto, and choosing Ask saves it", async () => {
  const { saves } = mount({ approvalModeOrigin: "fresh" });
  const group = await modeGroup();
  await waitFor(() => assert.equal(checked(group), "Auto"));
  assert.deepEqual(
    within(group)
      .getAllByRole("radio")
      .map((radio) => radio.getAttribute("aria-label")),
    ["Auto", "Ask", "Never ask"],
  );
  screen.getByText("A model approves routine actions and asks you about the rest.");
  fireEvent.click(within(group).getByRole("radio", { name: "Ask" }));
  await waitFor(() => assert.deepEqual(saves(), [{ approvalMode: "ask" }]));
  await waitFor(() => assert.equal(checked(group), "Ask"));
});

test("the Approval model data-sharing note stays visible outside the closed Advanced fold", async () => {
  mount({ approvalModeOrigin: "fresh" });
  await modeGroup();
  const note = screen.getByText(
    /In Auto, each action it reviews is sent to the approval model, with typed text, passwords and card details left out\./u,
  );
  assert.equal(note.closest("details"), null);
});

test("with no usable model Auto is hidden and the mode reads Ask", async () => {
  mount({ approvalMode: "auto" }, [{ ...MODEL, hasKey: false }]);
  const group = await modeGroup();
  await waitFor(() =>
    assert.deepEqual(
      within(group)
        .getAllByRole("radio")
        .map((radio) => radio.getAttribute("aria-label")),
      ["Ask", "Never ask"],
    ),
  );
  assert.equal(checked(group), "Ask");
  await screen.findByText("Auto appears once a model is connected in Providers.");
});

test("a failed save puts the mode back", async () => {
  mount({ approvalMode: "ask" }, [MODEL], { failSave: true });
  const group = await modeGroup();
  await waitFor(() => assert.equal(checked(group), "Ask"));
  fireEvent.click(within(group).getByRole("radio", { name: "Never ask" }));
  await waitFor(() => assert.equal(checked(group), "Ask"));
});

test("on Linux the modes and What changed name the computer, not a Mac", async () => {
  mount({ approvalMode: "ask", approvalModeOrigin: "upgrade" }, [MODEL], { platform: "linux" });
  const group = await modeGroup();
  within(group).getByText(/Runs commands on your computer/u);
  const note = await screen.findByRole("note", { name: "What changed" });
  within(note).getByText(/one mode for this computer/u);
  assert.equal(screen.queryByText(/\bMac\b/u), null);
});

test("an upgraded install sees What changed once; Got it hides it for good", async () => {
  const { saves } = mount({ approvalMode: "ask", approvalModeOrigin: "upgrade" });
  const note = await screen.findByRole("note", { name: "What changed" });
  within(note).getByText(/You're on Ask, so Aiden asks as before/u);
  fireEvent.click(within(note).getByRole("button", { name: "Got it" }));
  await waitFor(() => assert.deepEqual(saves(), [{ approvalChangesSeen: true }]));
  await waitFor(() => assert.equal(screen.queryByRole("note", { name: "What changed" }), null));
  cleanup();
  mount({ approvalModeOrigin: "fresh" });
  await modeGroup();
  assert.equal(screen.queryByRole("note", { name: "What changed" }), null);
});

test("the routines switch appears only for someone who had it on, and only turns off", async () => {
  mount({ approvalMode: "ask" });
  await modeGroup();
  assert.equal(
    screen.queryByRole("switch", { name: "Let routines go ahead without asking" }),
    null,
  );
  cleanup();
  const { saves } = mount({ approvalMode: "ask", botRoutinesGoAhead: true });
  const toggle = await screen.findByRole("switch", {
    name: "Let routines go ahead without asking",
  });
  fireEvent.click(toggle);
  await waitFor(() => assert.deepEqual(saves(), [{ botRoutinesGoAhead: false }]));
  await waitFor(() =>
    assert.equal(
      screen.queryByRole("switch", { name: "Let routines go ahead without asking" }),
      null,
    ),
  );
});

test("Bot messaging is one switch under Advanced: on unless turned off, and it saves botMessaging", async () => {
  const { saves } = mount({ approvalMode: "ask" });
  const toggle = await screen.findByRole("switch", { name: "Bot messaging" });
  await waitFor(() => assert.equal(toggle.hasAttribute("disabled"), false));
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  fireEvent.click(toggle);
  await waitFor(() => assert.deepEqual(saves(), [{ botMessaging: false }]));
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "false"));
  cleanup();
  mount({ approvalMode: "ask", botMessaging: false });
  const off = await screen.findByRole("switch", { name: "Bot messaging" });
  await waitFor(() => assert.equal(off.getAttribute("aria-checked"), "false"));
});

test("Chats can start other chats is on by default under Advanced, saves childChats, and is absent where the desktop can't run it", async () => {
  const { saves } = mount({ approvalMode: "ask" });
  const toggle = await screen.findByRole("switch", { name: "Chats can start other chats" });
  await waitFor(() => assert.equal(toggle.hasAttribute("disabled"), false));
  assert.equal(toggle.getAttribute("aria-checked"), "true");
  fireEvent.click(toggle);
  await waitFor(() => assert.deepEqual(saves(), [{ childChats: false }]));
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "false"));
  cleanup();
  mount({ approvalMode: "ask", childChats: false }, [MODEL], { platform: "linux" });
  const off = await screen.findByRole("switch", { name: "Chats can start other chats" });
  await waitFor(() => assert.equal(off.getAttribute("aria-checked"), "false"));
  cleanup();
  mount({ approvalMode: "ask" }, [MODEL], { platform: "other" });
  await screen.findByRole("switch", { name: "Bot messaging" });
  assert.equal(screen.queryByRole("switch", { name: "Chats can start other chats" }), null);
});

test("a failed Bot messaging save puts the switch back", async () => {
  const { saves } = mount({ approvalMode: "ask" }, [MODEL], { failSave: true });
  const toggle = await screen.findByRole("switch", { name: "Bot messaging" });
  await waitFor(() => assert.equal(toggle.hasAttribute("disabled"), false));
  fireEvent.click(toggle);
  await waitFor(() => assert.deepEqual(saves(), [{ botMessaging: false }]));
  await waitFor(() => assert.equal(toggle.hasAttribute("disabled"), false));
  assert.equal(toggle.getAttribute("aria-checked"), "true");
});

test("opening Settings at Bot messaging scrolls its switch into view", async () => {
  const scrolled: Element[] = [];
  const original = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = function (this: HTMLElement) {
    scrolled.push(this);
  };
  try {
    mount({ approvalMode: "ask" }, [MODEL], { anchor: "bots" });
    const toggle = await screen.findByRole("switch", { name: "Bot messaging" });
    await waitFor(() => assert.equal(scrolled.length, 1));
    assert.ok(scrolled[0]!.contains(toggle));
    cleanup();
    scrolled.length = 0;
    mount({ approvalMode: "ask" });
    await screen.findByRole("switch", { name: "Bot messaging" });
    assert.equal(scrolled.length, 0);
  } finally {
    HTMLElement.prototype.scrollIntoView = original;
  }
});

test("a jump to Bot messaging waits for the rules list above it to load before scrolling", async () => {
  const scrolled: Element[] = [];
  const original = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = function (this: HTMLElement) {
    scrolled.push(this);
  };
  let finishLoading: () => void = () => undefined;
  function SlowRules() {
    const settled = React.useContext(ApprovalsContentSettledContext);
    const [rows, setRows] = React.useState<string[] | null>(null);
    finishLoading = () => setRows(["Always allow · web_fetch", "Blocked · send_email"]);
    React.useEffect(() => {
      if (rows) settled?.();
    }, [rows, settled]);
    return rows ? (
      <ul>
        {rows.map((row) => (
          <li key={row}>{row}</li>
        ))}
      </ul>
    ) : (
      <p>Loading rules</p>
    );
  }
  try {
    mount({ approvalMode: "ask" }, [MODEL], { anchor: "bots", children: <SlowRules /> });
    const toggle = await screen.findByRole("switch", { name: "Bot messaging" });
    await waitFor(() => assert.equal(toggle.hasAttribute("disabled"), false));
    assert.equal(scrolled.length, 0, "the row would move once the rules load");
    React.act(() => finishLoading());
    await screen.findByText("Blocked · send_email");
    await waitFor(() => assert.equal(scrolled.length, 1));
    assert.ok(scrolled[0]!.contains(toggle));
  } finally {
    HTMLElement.prototype.scrollIntoView = original;
  }
});

function mountWorkspace(
  workspace: Workspace,
  settings: Partial<AppSettings>,
  platform: AppCapabilities["platform"] = "darwin",
) {
  const patches: unknown[] = [];
  installBotTestIpc({ "settings:get": () => settings, "providers:list": () => [MODEL] });
  render(
    <AppCapabilitiesProvider capabilities={{ ...DISABLED_APP_CAPABILITIES, platform }}>
      <TooltipProvider>
        <QueryClientProvider client={createBotTestQueryClient()}>
          <WorkspaceApprovalFields
            workspace={workspace}
            onPatch={(patch) => void patches.push(patch)}
          />
        </QueryClientProvider>
      </TooltipProvider>
    </AppCapabilitiesProvider>,
  );
  return patches;
}

const workspace = (fields: Partial<Workspace> = {}): Workspace => ({
  id: "w1",
  name: "Project",
  folderPath: "/work/project",
  permission: "ask",
  createdAt: 1,
  updatedAt: 1,
  ...fields,
});

test("Advanced starts collapsed with a dynamic summary that follows changed settings", async () => {
  mount({ approvalModeOrigin: "fresh" });
  await modeGroup();
  const summary = await screen.findByText(
    "The chat's model · Bot messaging on · Chats can start other chats on",
  );
  const details = summary.closest("details") as HTMLDetailsElement;
  assert.equal(details.open, false);

  // Expanding Advanced reveals concise controls and InfoHint triggers.
  fireEvent.click(summary);
  assert.equal(details.open, true);
  fireEvent.click(screen.getByRole("button", { name: "About approval model" }));
  const hint = await screen.findByRole("tooltip");
  assert.match(hint.textContent ?? "", /By default it uses the chat's or Bot's own model/u);
  fireEvent.click(screen.getByRole("switch", { name: "Bot messaging" }));
  await screen.findByText("The chat's model · Bot messaging off · Chats can start other chats on");
  fireEvent.click(screen.getByRole("switch", { name: "Chats can start other chats" }));
  await screen.findByText("The chat's model · Bot messaging off · Chats can start other chats off");
});

test("the collapsed Advanced summary shows loading or unavailable instead of asserting defaults", async () => {
  mount({}, [MODEL], { readSettings: () => new Promise(() => {}) });
  await modeGroup();
  await screen.findByText("Loading…");
  assert.equal(screen.queryByText(/Bot messaging on/u), null);
  cleanup();
  mount({}, [MODEL], {
    readSettings: () => {
      throw new Error("settings unreadable");
    },
  });
  await screen.findByText("Settings unavailable");
  assert.equal(screen.queryByText(/Bot messaging on/u), null);
});

test("Advanced opens automatically for the bots anchor or legacy routines switch", async () => {
  const original = HTMLElement.prototype.scrollIntoView;
  HTMLElement.prototype.scrollIntoView = () => undefined;
  try {
    mount({ approvalMode: "ask" }, [MODEL], { anchor: "bots" });
    await modeGroup();
    const botsDetails = (
      await screen.findByText(
        "The chat's model · Bot messaging on · Chats can start other chats on",
      )
    ).closest("details") as HTMLDetailsElement;
    assert.equal(botsDetails.open, true);
    cleanup();

    mount({ approvalMode: "ask", botRoutinesGoAhead: true });
    await modeGroup();
    const legacySummary = await screen.findByText(
      "The chat's model · Bot messaging on · Chats can start other chats on · Routines go ahead on",
    );
    const legacyDetails = legacySummary.closest("details") as HTMLDetailsElement;
    await waitFor(() => assert.equal(legacyDetails.open, true));
  } finally {
    HTMLElement.prototype.scrollIntoView = original;
  }
});

test("a workspace follows the global mode until customized, with all mode descriptions shown inline", async () => {
  const patches = mountWorkspace(workspace(), { approvalMode: "never" });
  const group = await screen.findByRole("radiogroup", { name: "Approvals in this workspace" });
  await waitFor(() => assert.equal(checked(group), "Use Settings (Never ask)"));
  assert.deepEqual(
    within(group)
      .getAllByRole("radio")
      .map((radio) => radio.getAttribute("aria-label")),
    ["Use Settings (Never ask)", "Auto", "Ask", "Never ask"],
  );
  within(group).getByText(
    /^Follows Settings → Approvals\. Runs commands on your Mac, changes files/u,
  );
  within(group).getByText("A model approves routine actions and asks you about the rest.");
  within(group).getByText("Asks before sending, spending or changing anything.");

  fireEvent.click(within(group).getByRole("radio", { name: "Ask" }));
  assert.deepEqual(patches, [{ approvalMode: "ask" }]);
});

test("a workspace's Use Settings radio writes approvalMode: null", async () => {
  const patches = mountWorkspace(workspace({ approvalMode: "ask" }), { approvalMode: "never" });
  const group = await screen.findByRole("radiogroup", { name: "Approvals in this workspace" });
  await waitFor(() => assert.equal(checked(group), "Ask"));
  fireEvent.click(within(group).getByRole("radio", { name: "Use Settings (Never ask)" }));
  assert.deepEqual(patches, [{ approvalMode: null }]);
});

test("arrow keys on a workspace approval radio change the mode once", async () => {
  const patches = mountWorkspace(workspace(), { approvalMode: "ask" });
  const group = await screen.findByRole("radiogroup", { name: "Approvals in this workspace" });
  await waitFor(() => assert.equal(checked(group), "Use Settings (Ask)"));
  const global = within(group).getByRole("radio", { name: "Use Settings (Ask)" });
  act(() => global.focus());
  fireEvent.keyDown(global, { key: "ArrowDown" });
  await waitFor(() => assert.deepEqual(patches, [{ approvalMode: "auto" }]));
});

test("on Linux a workspace on Never ask names the computer it runs commands on", async () => {
  mountWorkspace(workspace(), { approvalMode: "never" }, "linux");
  await screen.findByText(
    /^Follows Settings → Approvals\. Runs commands on your computer, changes files/u,
  );
});

test("a Full workspace reads as Never ask with commands and file changes allowed, each removable", async () => {
  const patches = mountWorkspace(workspace({ permission: "full" }), { approvalMode: "ask" });
  const group = await screen.findByRole("radiogroup", { name: "Approvals in this workspace" });
  await waitFor(() => assert.equal(checked(group), "Never ask"));
  screen.getByText("Run commands");
  screen.getByText("Change files");
  fireEvent.click(screen.getByRole("button", { name: "Remove: Change files" }));
  assert.deepEqual(patches, [{ revokeMacGrant: "files" }]);
});

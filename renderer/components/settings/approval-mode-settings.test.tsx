// Settings → Approvals and Workspace settings → Approvals, rendered (plan §3.1):
// one mode, Auto only with a usable model, a one-time note for upgraded
// installs, the legacy routines switch only for someone who had it on, and a
// workspace that follows the global mode until the person customizes it.

import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import type { AppSettings, Provider, Workspace } from "../../lib/types";
import { TooltipProvider } from "../ui";
import * as React from "react";
import { ApprovalModeSettings } from "./approval-mode-settings";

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
    children?: React.ReactNode;
    platform?: AppCapabilities["platform"];
  } = {},
) {
  let current: Partial<AppSettings> = { ...settings };
  const calls = installBotTestIpc({
    "settings:get": () => current,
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
          <ApprovalModeSettings>{options.children}</ApprovalModeSettings>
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

test("the Approval model setting says the actions it reviews are sent to that model", async () => {
  mount({ approvalModeOrigin: "fresh" });
  await modeGroup();
  screen.getByText(/Auto sends each action here, minus typed text, passwords and cards\./u);
  const modelHint = screen.getByRole("button", { name: "About approval model" });
  fireEvent.click(modelHint);
  assert.match(
    (await screen.findByRole("tooltip")).textContent ?? "",
    /Defaults to the active chat or Bot model/u,
  );
  fireEvent.keyDown(modelHint, { key: "Escape" });

  const childChatsHint = screen.getByRole("button", { name: "About chats starting other chats" });
  fireEvent.click(childChatsHint);
  assert.match(
    (await screen.findByRole("tooltip")).textContent ?? "",
    /hand parts of a task to new chats/u,
  );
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

test("global Bot messaging is not repeated on the Approvals page", async () => {
  mount({ approvalMode: "ask" });
  await modeGroup();
  assert.equal(screen.queryByRole("switch", { name: "Bot messaging" }), null);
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
  await modeGroup();
  assert.equal(screen.queryByRole("switch", { name: "Chats can start other chats" }), null);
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

test("a workspace follows the global mode until customized", async () => {
  mountWorkspace(workspace(), { approvalMode: "never" });
  await screen.findByText(
    /^Follows Settings → Approvals\. Runs commands on your Mac, changes files/u,
  );
  assert.match(
    screen.getByRole("combobox", { name: "Approvals in this workspace" }).textContent ?? "",
    /Use Settings \(Never ask\)/u,
  );
});

test("on Linux a workspace on Never ask names the computer it runs commands on", async () => {
  mountWorkspace(workspace(), { approvalMode: "never" }, "linux");
  await screen.findByText(
    /^Follows Settings → Approvals\. Runs commands on your computer, changes files/u,
  );
});

test("a Full workspace reads as Never ask with commands and file changes allowed, each removable", async () => {
  const patches = mountWorkspace(workspace({ permission: "full" }), { approvalMode: "ask" });
  await waitFor(() =>
    assert.match(
      screen.getByRole("combobox", { name: "Approvals in this workspace" }).textContent ?? "",
      /^Never ask$/u,
    ),
  );
  screen.getByText("Run commands");
  screen.getByText("Change files");
  fireEvent.click(screen.getByRole("button", { name: "Remove: Change files" }));
  assert.deepEqual(patches, [{ revokeMacGrant: "files" }]);
});

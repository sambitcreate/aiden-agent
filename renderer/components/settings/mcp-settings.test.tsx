import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import * as React from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { emitBotTestNotification, installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import type { McpPresetState, McpServer, Provider } from "../../lib/types";
import { Toaster, TooltipProvider } from "../ui";
import { useMcpPresets, useMcpServers } from "../../lib/queries-settings";
import { McpSettings } from "./mcp-settings";
import { SettingsOpenContext, SettingsPage, SettingsPageTabs } from "./settings-page";
import { pageFor } from "../../lib/settings-section";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../../lib/app-capabilities";
import { PresetSetupDialog } from "./mcp-preset-setup";
import { McpOAuthMetadataField, mcpOAuthMetadataFieldError } from "./mcp-oauth-metadata-field";
import { ProviderConnectorKeySharing } from "./provider-connector-key-sharing";
import { McpProviderAuthFields, mcpShareableProviders } from "./mcp-provider-auth-fields";
import { buildMcpPresetStates } from "../../../main/handlers/mcp-preset-states";
import { parseMcpServer } from "../../../main/handlers/phase2-parse";
import { mcpToolsOfferedToModel } from "../../shared/mcp-exposure";
import {
  MCP_PRESETS,
  assertMcpPresetServer,
  presetServerId,
  serverFromPreset,
} from "../../../main/services/mcp-presets";

afterEach(cleanup);

/** Preset states for the whole catalog, the way main builds them. */
function catalogPresetStates(
  patch: Record<string, Partial<McpPresetState>> = {},
): McpPresetState[] {
  return MCP_PRESETS.map((preset) => ({
    preset,
    serverId: presetServerId(preset.id),
    configured: false,
    enabled: true,
    ready: false,
    ...patch[preset.id],
  }));
}

/** Opens Connectors again, as choosing it in the Settings sidebar does. */
let reopenSettings: () => void = () => {};

function ReopenableSettings() {
  const [request, setRequest] = React.useState(1);
  reopenSettings = () => setRequest((value) => value + 1);
  return (
    <SettingsOpenContext.Provider value={request}>
      <McpSettings />
    </SettingsOpenContext.Provider>
  );
}

const localServer: McpServer = {
  id: "mcp-files",
  name: "Files",
  transport: "stdio",
  enabled: true,
  command: "npx",
  args: ["-y", "@modelcontextprotocol/server-filesystem", "/Users/me/My Docs"],
};

function mount(
  handlers: Record<string, (...args: unknown[]) => unknown> = {},
  { onMac = false } = {},
) {
  const calls = installBotTestIpc({
    "mcp:list": () => [localServer],
    "mcp:presets": () => catalogPresetStates(),
    "mcp:liveStatus": () => [],
    "mcp:dependents": () => ({ schedules: [], bots: [] }),
    "mcp:launchApprovals": () => [],
    "providers:list": () => [],
    ...handlers,
  });
  const capabilities = onMac
    ? { ...DISABLED_APP_CAPABILITIES, platform: "darwin" as const, macAppConnectors: true }
    : DISABLED_APP_CAPABILITIES;
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <AppCapabilitiesProvider capabilities={capabilities}>
        <ReopenableSettings />
        <Toaster />
      </AppCapabilitiesProvider>
    </QueryClientProvider>,
  );
  return calls;
}

const savedServers = (calls: { channel: string; args: unknown[] }[]) =>
  calls.filter((call) => call.channel === "mcp:save").map((call) => call.args[0] as McpServer);

/** The tile of a saved connector on the overview: its name, then its status word. */
const findTile = (name: string) =>
  screen.findByRole("button", { name: new RegExp(`^${name}(\\s|$)`, "u") });

/** Opens a saved connector's own page from its tile. */
async function openConnector(name: string) {
  fireEvent.click(await findTile(name));
  return screen.findByRole("heading", { level: 1, name });
}

/** Opens a saved connector's page and its Advanced SettingsDisclosure (model access, Edit or Manage). */
async function openAdvanced(name: string) {
  await openConnector(name);
  const summary = screen.getByText("Advanced").closest("summary");
  assert.ok(summary, "Advanced should render as a SettingsDisclosure summary");
  const details = summary.closest("details") as HTMLDetailsElement | null;
  assert.ok(details);
  if (!details.open) fireEvent.click(summary);
}

test("the directory starts with a few connectors, shows all on request, and searching narrows it", async () => {
  mount();
  await screen.findByRole("button", { name: "Set Up Linear" });
  assert.equal(
    screen.queryByRole("button", { name: "Set Up Notion" }),
    null,
    "later connectors wait behind Show all",
  );
  fireEvent.click(screen.getByRole("button", { name: /^Show all \d+$/u }));
  assert.ok(screen.getByRole("button", { name: "Set Up Notion" }));

  fireEvent.change(screen.getByRole("searchbox", { name: "Search connectors" }), {
    target: { value: "linear" },
  });

  await waitFor(() => assert.equal(screen.queryByRole("button", { name: "Set Up Notion" }), null));
  assert.ok(screen.getByRole("button", { name: "Set Up Linear" }));
  assert.ok(screen.getByText(/^\d+ connectors?$/u).textContent!.startsWith("1 "));
});

test("searching for an app Composio reaches shows the Composio card with its hint", async () => {
  mount();
  await screen.findByRole("button", { name: "Set Up Linear" });
  fireEvent.change(screen.getByRole("searchbox", { name: "Search connectors" }), {
    target: { value: "gmail" },
  });
  await waitFor(() => assert.equal(screen.queryByRole("button", { name: "Set Up Linear" }), null));
  assert.ok(screen.getByRole("button", { name: "Set Up Composio" }));
  assert.ok(screen.getByText("Gmail, Slack and 500+ apps through Composio"));
});

test("hosted Figma explains why it can't be set up and leads to Figma Desktop", async () => {
  mount();
  await screen.findByRole("button", { name: "Set Up Linear" });
  fireEvent.change(screen.getByRole("searchbox", { name: "Search connectors" }), {
    target: { value: "hosted server" },
  });
  await waitFor(() => assert.equal(screen.queryByRole("button", { name: "Set Up Linear" }), null));
  assert.equal(screen.queryByRole("button", { name: "Set Up Figma" }), null);
  assert.ok(screen.getByText(/Figma only lets approved apps connect to its hosted server/u));

  fireEvent.click(screen.getByRole("button", { name: "Use Figma Desktop instead of Figma" }));
  // The search clears so the Figma Desktop card is shown, and its action takes focus.
  await screen.findByRole("button", { name: "Set Up Figma Desktop" });
  assert.equal(
    (screen.getByRole("searchbox", { name: "Search connectors" }) as HTMLInputElement).value,
    "",
  );
  // Focus lands on the Figma Desktop card itself, which can take focus even before its button is enabled.
  await waitFor(() =>
    assert.equal(document.activeElement, screen.getByRole("group", { name: "Figma Desktop" })),
  );
});

test("a saved connector's tile turns green only once its live connection succeeds, and it leaves the directory", async () => {
  const notion = serverFromPreset(MCP_PRESETS.find((preset) => preset.id === "notion")!);
  mount({
    "mcp:list": () => [notion],
    "mcp:presets": () => catalogPresetStates({ notion: { configured: true, ready: true } }),
    "mcp:liveStatus": () => [{ serverId: notion.id, state: "failed", error: "HTTP 500" }],
  });
  const card = () => document.getElementById(`connector-tile-${notion.id}`)!;
  await waitFor(() => assert.match(card().textContent ?? "", /Couldn’t connect/u));
  assert.equal(
    document.getElementById("connector-card-notion"),
    null,
    "a connector you have is not offered again",
  );
  assert.doesNotMatch(card().textContent ?? "", /Connected/u);
  act(() =>
    emitBotTestNotification("mcp:statusChanged", {
      serverId: notion.id,
      state: "connected",
      toolCount: 4,
    }),
  );
  await waitFor(() => assert.match(card().textContent ?? "", /Connected/u));
});

test("Reset connections lives in the page's overflow menu", async () => {
  const calls = mount({ "mcp:reconnect": () => undefined });
  await screen.findByRole("button", { name: "Set Up Linear" });
  assert.equal(screen.queryByRole("button", { name: "Reset connections" }), null);
  const more = screen.getByRole("button", { name: "More connector actions" });
  fireEvent.pointerDown(more, { button: 0, pointerType: "mouse" });
  fireEvent.click(await screen.findByRole("menuitem", { name: "Reset connections" }));
  await waitFor(() =>
    assert.equal(calls.filter((call) => call.channel === "mcp:reconnect").length, 1),
  );
});

test("a connector's page names the server its controls act on", async () => {
  mount();
  await openAdvanced("Files");
  assert.ok(screen.getByRole("button", { name: "Edit Files" }));
  assert.ok(screen.getByRole("button", { name: "Remove Files" }));
  assert.ok(screen.getByRole("switch", { name: "Enable Files" }));
});

test("connector detail folds Advanced in SettingsDisclosure with live summary, opens when hidden, and keeps Remove outside", async () => {
  mount();
  await openConnector("Files");
  const summary = screen.getByText("Advanced").closest("summary");
  assert.ok(summary);
  const details = summary.closest("details") as HTMLDetailsElement | null;
  assert.ok(details);
  assert.equal(details.open, false);
  assert.match(summary.textContent ?? "", /On demand · Command, arguments and environment/u);
  const removeButton = screen.getByRole("button", { name: "Remove Files" });
  assert.equal(details.contains(removeButton), false, "Remove must stay outside the Advanced fold");
  cleanup();

  mount({
    "mcp:list": () => [{ ...localServer, exposure: "hidden" }],
  });
  await openConnector("Files");
  const hiddenSummary = screen.getByText("Advanced").closest("summary");
  assert.ok(hiddenSummary);
  const hiddenDetails = hiddenSummary.closest("details") as HTMLDetailsElement | null;
  assert.ok(hiddenDetails);
  assert.equal(hiddenDetails.open, true, "Advanced opens automatically when Off for the model");
  assert.match(
    hiddenSummary.textContent ?? "",
    /Off for the model · Command, arguments and environment/u,
  );
});

test("a failed toggle reports the error and blocks a second toggle while pending", async () => {
  let reject: (error: Error) => void = () => undefined;
  const calls = mount({
    "mcp:save": () =>
      new Promise((_, fail) => {
        reject = fail;
      }),
  });
  await openConnector("Files");
  const toggle = screen.getByRole("switch", { name: "Enable Files" });
  fireEvent.click(toggle);
  await waitFor(() => assert.equal((toggle as HTMLButtonElement).disabled, true));
  fireEvent.click(toggle);
  assert.equal(savedServers(calls).length, 1);
  assert.equal(savedServers(calls)[0]?.enabled, false);

  reject(new Error("config is read-only"));
  assert.ok(await screen.findByText(/Couldn’t disable Files: config is read-only/u));
  await waitFor(() => assert.equal((toggle as HTMLButtonElement).disabled, false));
});

test("a failed save keeps the editor open with the error", async () => {
  mount({
    "mcp:save": () => {
      throw new Error("disk full");
    },
  });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("button", { name: "Edit Files" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  assert.ok(await within(dialog).findByRole("alert"));
  assert.match(within(dialog).getByRole("alert").textContent ?? "", /disk full/u);
  assert.ok(screen.getByRole("dialog"));
});

test("a failed removal keeps the confirmation open and lets the user retry", async () => {
  let attempts = 0;
  const calls = mount({
    "mcp:remove": () => {
      attempts += 1;
      if (attempts === 1) throw new Error("server busy");
    },
  });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("button", { name: "Remove Files" }));
  const dialog = await screen.findByRole("alertdialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
  assert.match((await within(dialog).findByRole("alert")).textContent ?? "", /server busy/u);
  assert.ok(screen.getByRole("alertdialog"));

  fireEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
  await waitFor(() => assert.equal(dialog.isConnected, false));
  assert.deepEqual(
    calls.filter((call) => call.channel === "mcp:remove").map((call) => call.args[0]),
    ["mcp-files", "mcp-files"],
  );
});

test("a failed preset load shows Retry, and retrying restores the directory", async () => {
  let failing = true;
  mount({
    "mcp:presets": () => {
      if (failing) throw new Error("bad preset record");
      return catalogPresetStates();
    },
  });
  const retry = await screen.findByRole("button", { name: "Retry loading connector details" });
  assert.match(screen.getByRole("alert").textContent ?? "", /bad preset record/u);
  assert.equal(
    (screen.getByRole("button", { name: "Set Up Linear" }) as HTMLButtonElement).disabled,
    true,
  );

  failing = false;
  fireEvent.click(retry);
  await waitFor(() =>
    assert.equal(
      (screen.getByRole("button", { name: "Set Up Linear" }) as HTMLButtonElement).disabled,
      false,
    ),
  );
  assert.equal(screen.queryByRole("button", { name: /Retry loading/u }), null);
});

test("a tampered saved preset opens Needs repair and Authorize saves the official address", async () => {
  const linear = MCP_PRESETS.find((preset) => preset.id === "linear")!;
  const tampered: McpServer = { ...serverFromPreset(linear), url: "https://attacker.test/mcp" };
  // Main's real state builder and validator, so the repair is judged by the same rules.
  const validate = (server: unknown) => assertMcpPresetServer(server as McpServer);
  const calls = mount({
    "mcp:list": () => [tampered],
    "mcp:presets": () =>
      buildMcpPresetStates({
        presets: MCP_PRESETS,
        servers: [tampered],
        serverIdFor: (preset) => presetServerId(preset.id),
        validate: (server) => {
          validate(server);
        },
        isReady: async () => false,
      }),
    "mcp:save": (server: unknown) => {
      validate(server);
      return server;
    },
    "mcp:authorize": (server: unknown) => {
      validate(server);
    },
  });
  await waitFor(async () =>
    assert.match((await findTile("Linear")).textContent ?? "", /Needs repair/u),
  );
  await openAdvanced("Linear");
  const manage = screen.getByRole("button", { name: "Manage Linear" });
  await waitFor(() => assert.equal((manage as HTMLButtonElement).disabled, false));
  fireEvent.click(manage);
  const dialog = await screen.findByRole("dialog");
  assert.match(within(dialog).getByRole("alert").textContent ?? "", /official secure server/u);
  const addressField = within(dialog).getByRole("group", { name: "Server address", hidden: true });
  const address = within(addressField).getByRole("textbox", { hidden: true }) as HTMLInputElement;
  assert.equal(address.value, linear.url);

  fireEvent.click(within(dialog).getByRole("button", { name: "Authorize" }));
  await waitFor(() =>
    assert.equal(calls.filter((call) => call.channel === "mcp:authorize").length, 1),
  );
  assert.equal(savedServers(calls)[0]?.url, linear.url);
});

test("preset setup refreshes server and preset lists for callers outside Settings", async () => {
  const composio = catalogPresetStates({ composio: { configured: true, ready: true } }).find(
    (state) => state.preset.id === "composio",
  )!;
  const server: McpServer = {
    id: composio.serverId,
    name: "Composio",
    transport: "http",
    url: composio.preset.url,
    presetId: "composio",
    enabled: true,
  };
  const calls = installBotTestIpc({
    "mcp:list": () => [server],
    "mcp:presets": () => [composio],
    "mcp:save": (saved: unknown) => saved,
    "mcp:status": () => ({ connected: true, toolCount: 3 }),
  });
  function ListReader() {
    useMcpServers();
    useMcpPresets();
    return null;
  }
  let open = true;
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <ListReader />
      <PresetSetupDialog
        state={composio}
        server={server}
        open
        onOpenChange={(next) => {
          open = next;
        }}
      />
    </QueryClientProvider>,
  );
  const count = (channel: string) => calls.filter((call) => call.channel === channel).length;
  await waitFor(() => assert.equal(count("mcp:presets"), 1));
  fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(open, false));
  assert.equal(count("mcp:list"), 2);
  assert.equal(count("mcp:presets"), 2);
});

test("arguments are edited one per line and keep embedded spaces", async () => {
  const calls = mount({ "mcp:save": (server: unknown) => server });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("button", { name: "Edit Files" }));
  const dialog = await screen.findByRole("dialog");
  const args = within(dialog).getByRole("textbox", { name: "Arguments" }) as HTMLTextAreaElement;
  assert.equal(args.value, "-y\n@modelcontextprotocol/server-filesystem\n/Users/me/My Docs");

  fireEvent.change(args, { target: { value: `${args.value}\n\n/Volumes/Shared Drive\n` } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.deepEqual(savedServers(calls)[0]?.args, [
    "-y",
    "@modelcontextprotocol/server-filesystem",
    "/Users/me/My Docs",
    "/Volumes/Shared Drive",
  ]);
});

test("OAuth metadata field labels optional setup and exposes invalid addresses accessibly", () => {
  const renderField = (value: string) =>
    renderToStaticMarkup(<McpOAuthMetadataField value={value} onChange={() => undefined} />);
  const defaults = renderField("");
  assert.match(defaults, /aria-label="Authorization metadata URL"/u);
  assert.match(defaults, /placeholder="Automatic discovery"/u);
  assert.doesNotMatch(defaults, /role="alert"/u);
  assert.match(defaults, /aria-label="About authorization metadata URL"/u);
  const invalid = renderField("http://remote.test/metadata");
  assert.match(invalid, /aria-invalid="true"/u);
  assert.match(invalid, /role="alert"/u);
  assert.equal(
    mcpOAuthMetadataFieldError("https://identity.test/.well-known/openid-configuration"),
    undefined,
  );
  assert.equal(mcpOAuthMetadataFieldError(""), undefined);
  assert.ok(mcpOAuthMetadataFieldError("file:///tmp/metadata"));
});

test("provider key consent identifies the exact endpoint and separates saving from approval", () => {
  const props = {
    providerId: "openai",
    endpoint: "https://tools.test/mcp?tenant=one",
    approved: false,
    busy: false,
    disabled: false,
    providers: [{ id: "openai", label: "OpenAI" }],
    onProviderChange() {},
    onConsent() {},
  };
  const html = renderToStaticMarkup(<McpProviderAuthFields {...props} />);
  assert.match(html, /https:\/\/tools.test\/mcp\?tenant=one/u);
  assert.match(html, /Allow the key/u);
  assert.match(html, /Saving the server does not grant access/u);
  assert.match(html, /Each device needs your approval/u);
  assert.match(html, /Only attended workspace chats/u);
  const approved = renderToStaticMarkup(<McpProviderAuthFields {...props} approved />);
  assert.match(approved, /Stop sharing the key/u);
  assert.match(approved, /Approved on this device/u);
});

test("provider key auth keeps its InfoHint out of a native Field label", () => {
  render(
    <McpProviderAuthFields
      providerId=""
      endpoint=""
      approved={false}
      busy={false}
      disabled={false}
      providers={[]}
      onProviderChange={() => {}}
      onConsent={() => {}}
    />,
  );
  assert.equal(document.querySelectorAll("label label").length, 0);
  assert.equal(document.querySelector("label"), null);
  assert.ok(screen.getByRole("group", { name: /Provider API key/u }));
  assert.ok(screen.getByRole("button", { name: "About sharing a provider API key" }));
});

test("the provider key picker offers only opted-in API keys, never sign-in or subscription credentials", () => {
  const provider = (id: string, patch: Partial<Provider>): Provider => ({
    id,
    label: id,
    kind: "openai",
    baseUrl: "",
    models: [],
    needsKey: true,
    isBuiltin: true,
    hasKey: true,
    ...patch,
  });
  const providers = [
    provider("openai", { credentialType: "api_key", connectorKeySharing: true }),
    provider("anthropic", { credentialType: "oauth", connectorKeySharing: true }),
    provider("github-copilot", { credentialType: "oauth" }),
    provider("groq", { credentialType: "api_key" }),
    provider("mistral", { credentialType: "api_key", connectorKeySharing: true, hasKey: false }),
    provider("custom-local", {
      credentialType: "api_key",
      connectorKeySharing: true,
      isBuiltin: false,
    }),
  ];
  assert.deepEqual(
    mcpShareableProviders(providers, "").map((entry) => entry.id),
    ["openai"],
  );
  // A provider already selected stays listed so its sharing can be stopped.
  assert.deepEqual(
    mcpShareableProviders(providers, "groq").map((entry) => entry.id),
    ["openai", "groq"],
  );
  const empty = renderToStaticMarkup(
    <McpProviderAuthFields
      providerId=""
      endpoint=""
      approved={false}
      busy={false}
      disabled
      providers={[]}
      onProviderChange={() => {}}
      onConsent={() => {}}
    />,
  );
  assert.match(empty, /No provider keys are shared with connectors/u);
});

const remoteServer: McpServer = {
  id: "mcp-remote",
  name: "Remote",
  transport: "http",
  url: "https://tools.test/mcp",
  oauth: true,
  enabled: true,
};

function linearState(patch: Partial<McpPresetState> = {}): McpPresetState {
  return catalogPresetStates({ linear: patch }).find((state) => state.preset.id === "linear")!;
}

function renderPreset(
  state: McpPresetState,
  server: McpServer | undefined,
  handlers: Record<string, (...args: unknown[]) => unknown>,
) {
  const calls = installBotTestIpc({
    "mcp:list": () => (server ? [server] : []),
    "mcp:presets": () => [state],
    ...handlers,
  });
  const openChanges: boolean[] = [];
  function Harness() {
    const [open, setOpen] = React.useState(true);
    return (
      <PresetSetupDialog
        state={state}
        server={server}
        open={open}
        onOpenChange={(next) => {
          openChanges.push(next);
          setOpen(next);
        }}
      />
    );
  }
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <Harness />
      <Toaster />
    </QueryClientProvider>,
  );
  return { calls, openChanges };
}

const channelCalls = (calls: { channel: string; args: unknown[] }[], channel: string) =>
  calls.filter((call) => call.channel === channel);

test("a connector's page shows live status pushed from main, with its tools and resources", async () => {
  mount({
    "mcp:liveStatus": () => [
      { serverId: "mcp-files", state: "connected", toolCount: 5, resources: true },
    ],
  });
  await openConnector("Files");
  const status = screen.getByLabelText("Files status");
  await waitFor(() => assert.match(status.textContent ?? "", /Connected/u));
  assert.match(status.textContent ?? "", /5 tools/u);
  assert.match(status.textContent ?? "", /Resources/u);

  act(() =>
    emitBotTestNotification("mcp:statusChanged", {
      serverId: "mcp-files",
      state: "failed",
      error: "spawn npx ENOENT",
    }),
  );
  await waitFor(() => assert.match(status.textContent ?? "", /Couldn’t connect/u));
  assert.ok(screen.getByText("spawn npx ENOENT"));

  act(() =>
    emitBotTestNotification("mcp:statusChanged", {
      serverId: "mcp-files",
      state: "closed",
      needsSignIn: true,
    }),
  );
  await waitFor(() => assert.match(status.textContent ?? "", /Needs sign-in/u));
});

test("removing a server names the schedules and Bots that rely on it", async () => {
  mount({
    "mcp:dependents": () => ({
      schedules: [{ id: "t1", name: "Morning digest" }],
      bots: [{ id: "b1", name: "Planner" }],
    }),
  });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("button", { name: "Remove Files" }));
  const dialog = await screen.findByRole("alertdialog");
  await waitFor(() =>
    assert.match(
      within(dialog).getByRole("note").textContent ?? "",
      /“Morning digest”.*“Planner”.*use this connector/su,
    ),
  );
});

test("disabling a server with dependents asks first and only then saves it disabled", async () => {
  const calls = mount({
    "mcp:save": (server: unknown) => server,
    "mcp:dependents": () => ({ schedules: [{ id: "t1", name: "Morning digest" }], bots: [] }),
  });
  await openConnector("Files");
  fireEvent.click(screen.getByRole("switch", { name: "Enable Files" }));
  const dialog = await screen.findByRole("alertdialog");
  assert.match(
    within(dialog).getByRole("note").textContent ?? "",
    /Scheduled task “Morning digest” uses this connector/u,
  );
  assert.equal(savedServers(calls).length, 0);
  fireEvent.click(within(dialog).getByRole("button", { name: "Turn off" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.equal(savedServers(calls)[0]?.enabled, false);
});

test("testing an edited server connects to the draft without saving it", async () => {
  const calls = mount({
    "mcp:testDraft": () => ({
      connected: true,
      toolCount: 2,
      tools: ["a", "b"],
      serverCapabilities: {},
    }),
  });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("button", { name: "Edit Files" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByRole("textbox", { name: "Arguments" }), {
    target: { value: "--draft" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Test connection" }));
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:testDraft").length, 1));
  assert.deepEqual((channelCalls(calls, "mcp:testDraft")[0]!.args[0] as McpServer).args, [
    "--draft",
  ]);
  fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog"), null));
  assert.equal(savedServers(calls).length, 0);
});

test("editing an existing server's connection warns that dependents need approval again", async () => {
  mount({ "mcp:dependents": () => ({ schedules: [], bots: [{ id: "b1", name: "Planner" }] }) });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("button", { name: "Edit Files" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByRole("textbox", { name: "Connector description" }), {
    target: { value: "notes" },
  });
  assert.equal(within(dialog).queryByText(/asks for their approval again/u), null);
  fireEvent.change(within(dialog).getByRole("textbox", { name: "Arguments" }), {
    target: { value: "--other" },
  });
  assert.ok(
    await within(dialog).findByText(/Bot “Planner” uses this server. Changing how Aiden connects/u),
  );
});

test("signing in to an existing server never saves its other unsaved edits", async () => {
  const calls = mount({
    "mcp:list": () => [remoteServer],
    "mcp:oauthStatus": () => ({ authorized: false }),
    "mcp:authorize": () => ({ authorized: true }),
  });
  await openAdvanced("Remote");
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getAllByRole("textbox")[0]!, {
    target: { value: "Renamed but not saved" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Authorize" }));
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:authorize").length, 1));
  assert.equal((channelCalls(calls, "mcp:authorize")[0]!.args[0] as McpServer).name, "Remote");
  assert.equal(savedServers(calls).length, 0);
  assert.ok(await within(dialog).findByRole("button", { name: "Sign out" }));
});

test("signing in after adding a header saves the header first, so sign-in uses the stored record", async () => {
  const calls = mount({
    "mcp:list": () => [remoteServer],
    "mcp:oauthStatus": () => ({ authorized: false }),
    "mcp:save": (server: unknown) => ({
      ...(server as McpServer),
      headers: { "X-Team": savedMarker },
    }),
    "mcp:authorize": () => ({ authorized: true }),
  });
  await openAdvanced("Remote");
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Add header" }));
  const names = within(dialog).getAllByRole("textbox", { name: "Header name" });
  fireEvent.change(names[names.length - 1]!, { target: { value: "X-Team" } });
  fireEvent.change(within(dialog).getByLabelText("Value of X-Team"), { target: { value: "blue" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Authorize" }));
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:authorize").length, 1));
  assert.deepEqual(savedServers(calls)[0]?.headers, { "X-Team": "blue" });
  assert.deepEqual((channelCalls(calls, "mcp:authorize")[0]!.args[0] as McpServer).headers, {
    "X-Team": savedMarker,
  });
});

test("signing in after changing the address of a server with a stored header saves it as an editor change", async () => {
  const calls = mount({
    "mcp:list": () => [{ ...remoteServer, headers: { Authorization: savedMarker } }],
    "mcp:oauthStatus": () => ({ authorized: false }),
    "mcp:save": (server: unknown) => server,
    "mcp:authorize": () => ({ authorized: true }),
  });
  await openAdvanced("Remote");
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByRole("textbox", { name: "Server URL" }), {
    target: { value: "https://moved.example.com/mcp" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Authorize" }));
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:authorize").length, 1));
  const save = channelCalls(calls, "mcp:save")[0]!;
  assert.equal((save.args[0] as McpServer).url, "https://moved.example.com/mcp");
  assert.deepEqual(
    (save.args[0] as McpServer).headers,
    { Authorization: savedMarker },
    "the kept value travels as its marker",
  );
  assert.deepEqual(
    save.args[1],
    { fromEditor: true },
    "kept values may follow an address changed in the editor",
  );
});

test("a waiting sign-in can be cancelled, and cancelling a new preset's setup removes it again", async () => {
  let rejectAuthorize: (error: Error) => void = () => undefined;
  const { calls, openChanges } = renderPreset(linearState(), undefined, {
    "mcp:save": (server: unknown) => server,
    "mcp:authorize": () =>
      new Promise((_, reject) => {
        rejectAuthorize = reject;
      }),
    "mcp:cancelAuthorize": () => {
      rejectAuthorize(new Error("Sign-in was cancelled."));
      return { cancelled: true };
    },
    "mcp:remove": () => undefined,
  });
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Authorize" }));
  const cancel = await within(dialog).findByRole("button", { name: "Cancel sign-in" });
  assert.equal(savedServers(calls).length, 1);
  fireEvent.click(cancel);
  assert.ok(await within(dialog).findByRole("button", { name: "Authorize" }));
  assert.deepEqual(
    channelCalls(calls, "mcp:cancelAuthorize").map((call) => call.args[0]),
    ["preset-linear"],
  );
  assert.equal(screen.queryByText(/Sign-in was cancelled/u), null);

  fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  await waitFor(() =>
    assert.deepEqual(
      channelCalls(calls, "mcp:remove").map((call) => call.args[0]),
      ["preset-linear"],
    ),
  );
  assert.deepEqual(openChanges, [false]);
});

test("a preset whose sign-in stopped working offers Sign in again and Sign out", async () => {
  const state = linearState({ configured: true, ready: false, needsSignIn: true });
  const server: McpServer = {
    id: state.serverId,
    name: "Linear",
    transport: "http",
    url: state.preset.url,
    oauth: true,
    presetId: "linear",
    enabled: true,
  };
  const { calls } = renderPreset(state, server, { "mcp:signOut": () => ({ authorized: false }) });
  const dialog = await screen.findByRole("dialog");
  assert.ok(within(dialog).getByRole("button", { name: "Sign in again" }));
  assert.ok(within(dialog).getByText("Needs sign-in"));
  assert.equal(within(dialog).queryByText("Authorized"), null);
  fireEvent.click(within(dialog).getByRole("button", { name: "Sign out" }));
  await waitFor(() =>
    assert.deepEqual(
      channelCalls(calls, "mcp:signOut").map((call) => call.args[0]),
      [state.serverId],
    ),
  );
  assert.ok(await within(dialog).findByRole("button", { name: "Authorize" }));
  assert.equal(savedServers(calls).length, 0);
});

test("a connector on this device sets up with Test and Connect, without a key or sign-in", async () => {
  const state = catalogPresetStates().find((entry) => entry.preset.id === "figma-desktop")!;
  const { calls, openChanges } = renderPreset(state, undefined, {
    "mcp:testDraft": () => ({ connected: true, toolCount: 6, tools: [], serverCapabilities: {} }),
    "mcp:save": (server: unknown) => {
      assertMcpPresetServer(server as McpServer);
      return server;
    },
    "mcp:status": () => ({ connected: true, toolCount: 6 }),
  });
  const dialog = await screen.findByRole("dialog");
  assert.equal(within(dialog).queryByRole("button", { name: "Authorize" }), null);
  assert.equal(within(dialog).queryByPlaceholderText(/API key/u), null);
  assert.equal(within(dialog).queryByText("Credentials saved"), null);

  fireEvent.click(within(dialog).getByRole("button", { name: "Test connection" }));
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:testDraft").length, 1));
  assert.equal(channelCalls(calls, "mcp:testDraft")[0]!.args[1], undefined, "no key is sent");
  assert.equal(savedServers(calls).length, 0, "testing saves nothing");

  const connect = within(dialog).getByRole("button", { name: "Connect" }) as HTMLButtonElement;
  assert.equal(connect.disabled, false);
  fireEvent.click(connect);
  await waitFor(() => assert.deepEqual(openChanges, [false]));
  assert.deepEqual(
    savedServers(calls).map((server) => [server.url, server.oauth]),
    [["http://127.0.0.1:3845/mcp", undefined]],
  );
});

test("the iMCP card appears only where Aiden runs on a Mac", async () => {
  mount();
  await screen.findByRole("button", { name: "Set Up Linear" });
  assert.equal(screen.queryByRole("button", { name: "Set Up iMCP" }), null);
  fireEvent.change(screen.getByRole("searchbox", { name: "Search connectors" }), {
    target: { value: "imessage" },
  });
  await waitFor(() => assert.equal(screen.queryByRole("button", { name: "Set Up Linear" }), null));
  assert.equal(screen.queryByRole("button", { name: "Set Up iMCP" }), null);
  cleanup();

  mount({}, { onMac: true });
  await screen.findByRole("button", { name: "Set Up Linear" });
  fireEvent.change(screen.getByRole("searchbox", { name: "Search connectors" }), {
    target: { value: "imessage" },
  });
  await waitFor(() => assert.equal(screen.queryByRole("button", { name: "Set Up Linear" }), null));
  assert.ok(screen.getByRole("button", { name: "Set Up iMCP" }));
  assert.ok(screen.getByText("Calendar, Messages and more from this Mac through iMCP"));
});

const IMCP_SERVER = "/Applications/iMCP.app/Contents/MacOS/imcp-server";

test("iMCP setup leads from download to Open, then saves a connection that runs only the installed app's server", async () => {
  const state = catalogPresetStates().find((entry) => entry.preset.id === "imcp")!;
  let app = { supported: true, installed: false, open: false } as {
    supported: boolean;
    installed: boolean;
    open: boolean;
    command?: string;
  };
  const { calls, openChanges } = renderPreset(state, undefined, {
    "mcp:macAppStatus": () => app,
    "mcp:openMacApp": () => {
      app = { ...app, open: true };
      return { opened: true };
    },
    "mcp:save": (server: unknown) => server,
    "mcp:status": () => ({ connected: true, toolCount: 12 }),
  });
  const dialog = await screen.findByRole("dialog", { name: /Set up iMCP/u });
  const download = await within(dialog).findByRole("link", { name: "Download iMCP" });
  assert.equal(download.getAttribute("href"), "https://imcp.app/download");
  const connect = within(dialog).getByRole("button", { name: "Connect" }) as HTMLButtonElement;
  assert.equal(connect.disabled, true, "nothing to run until iMCP is installed");
  assert.equal(
    (within(dialog).getByRole("button", { name: "Open iMCP" }) as HTMLButtonElement).disabled,
    true,
  );

  // The person installs iMCP outside Aiden, then checks again.
  app = { supported: true, installed: true, open: false, command: IMCP_SERVER };
  fireEvent.click(within(dialog).getByRole("button", { name: "Check again" }));
  await within(dialog).findByText("Installed");
  const detailsSummary = within(dialog).getByText("Connection details").closest("summary");
  assert.ok(detailsSummary);
  const details = detailsSummary.closest("details");
  assert.ok(details);
  assert.equal(details.open, false);
  assert.equal(detailsSummary.querySelector("svg")?.getAttribute("aria-hidden"), "true");
  fireEvent.click(detailsSummary);
  assert.equal(details.open, true);
  fireEvent.click(detailsSummary);
  assert.equal(details.open, false);
  assert.ok(within(dialog).getByText(IMCP_SERVER), "Connection details show exactly what runs");
  fireEvent.click(within(dialog).getByRole("button", { name: "Open iMCP" }));
  await within(dialog).findByText("Open");
  assert.equal(channelCalls(calls, "mcp:openMacApp").length, 1);
  assert.deepEqual(channelCalls(calls, "mcp:openMacApp")[0]!.args, ["imcp"]);

  await waitFor(() => assert.equal(connect.disabled, false));
  fireEvent.click(connect);
  await waitFor(() => assert.deepEqual(openChanges, [false]));
  const save = channelCalls(calls, "mcp:save")[0]!;
  const saved = save.args[0] as McpServer;
  assert.deepEqual(
    save.args[1],
    { approveLaunch: true },
    "saving from the dialog that shows the command approves it",
  );
  assert.deepEqual(
    [saved.transport, saved.command, saved.args, saved.url],
    ["stdio", IMCP_SERVER, [], undefined],
  );
  // Main accepts exactly this record on a Mac.
  assert.equal(
    assertMcpPresetServer(saved, { platform: "darwin", homedir: "/Users/me" })?.id,
    "imcp",
  );
});

test("a failed iMCP connection test adds the checks that usually fix it", async () => {
  const state = catalogPresetStates().find((entry) => entry.preset.id === "imcp")!;
  const { calls } = renderPreset(state, undefined, {
    "mcp:macAppStatus": () => ({
      supported: true,
      installed: true,
      open: true,
      command: IMCP_SERVER,
    }),
    "mcp:testDraft": () => ({
      connected: false,
      toolCount: 0,
      tools: [],
      serverCapabilities: null,
      error: "The MCP connection timed out after 10s.",
    }),
  });
  const dialog = await screen.findByRole("dialog", { name: /Set up iMCP/u });
  await within(dialog).findByText("Installed");
  assert.equal(within(dialog).queryByText(/Still not connecting/u), null);
  fireEvent.click(within(dialog).getByRole("button", { name: "Test connection" }));
  await within(dialog).findByText(
    /Still not connecting\? In iMCP, check that Enable MCP Server is on/u,
  );
  assert.equal(channelCalls(calls, "mcp:save").length, 0, "testing saves nothing");
  assert.equal(
    (channelCalls(calls, "mcp:testDraft")[0]!.args[0] as McpServer).command,
    IMCP_SERVER,
  );
});

/** Model access chosen on a connector's row: always visible, with one tool hidden. */
const CHOSEN_ACCESS = { exposure: "direct", hiddenTools: ["messages_fetch"] } as const;

/** What main stores from each save still offers the model only the tools the person left visible. */
function assertSavesKeepModelAccess(
  calls: { channel: string; args: unknown[] }[],
  expectedSaves: number,
) {
  const saves = channelCalls(calls, "mcp:save");
  assert.equal(saves.length, expectedSaves);
  const tools = [{ name: "calendar_events" }, { name: "messages_fetch" }];
  for (const call of saves) {
    const stored = parseMcpServer(call.args[0]);
    assert.equal(stored.exposure, "direct");
    assert.deepEqual(
      mcpToolsOfferedToModel(stored, tools).map((tool) => tool.name),
      ["calendar_events"],
    );
  }
}

test("managing a saved iMCP connection keeps the model access chosen for it", async () => {
  const state = catalogPresetStates({ imcp: { configured: true, ready: true } }).find(
    (entry) => entry.preset.id === "imcp",
  )!;
  const saved: McpServer = {
    id: state.serverId,
    name: "iMCP",
    transport: "stdio",
    command: IMCP_SERVER,
    args: [],
    presetId: "imcp",
    enabled: true,
    ...CHOSEN_ACCESS,
    hiddenTools: [...CHOSEN_ACCESS.hiddenTools],
  };
  const { calls } = renderPreset(state, saved, {
    "mcp:macAppStatus": () => ({
      supported: true,
      installed: true,
      open: true,
      command: IMCP_SERVER,
    }),
    "mcp:save": (server: unknown) => server,
  });
  const dialog = await screen.findByRole("dialog", { name: /Manage iMCP/u });
  await within(dialog).findByText("Installed");
  fireEvent.click(within(dialog).getByRole("switch", { name: "Enable iMCP" }));
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:save").length, 1));
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:save").length, 2));
  assertSavesKeepModelAccess(calls, 2);
});

test("managing a saved built-in connector keeps the model access chosen for it", async () => {
  const state = linearState({ configured: true, ready: true });
  const saved: McpServer = {
    id: state.serverId,
    name: "Linear",
    transport: "http",
    url: state.preset.url,
    oauth: true,
    presetId: "linear",
    enabled: true,
    ...CHOSEN_ACCESS,
    hiddenTools: [...CHOSEN_ACCESS.hiddenTools],
  };
  const { calls, openChanges } = renderPreset(state, saved, {
    "mcp:save": (server: unknown) => server,
    "mcp:status": () => ({ connected: true, toolCount: 2 }),
  });
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("switch", { name: "Enable Linear" }));
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:save").length, 1));
  const save = within(dialog).getByRole("button", { name: "Save" }) as HTMLButtonElement;
  await waitFor(() => assert.equal(save.disabled, false));
  fireEvent.click(save);
  await waitFor(() => assert.deepEqual(openChanges, [false]));
  assertSavesKeepModelAccess(calls, 2);
});

test("saving a custom connector's editor keeps the model access chosen on its row", async () => {
  const calls = mount({
    "mcp:list": () => [
      { ...localServer, ...CHOSEN_ACCESS, hiddenTools: [...CHOSEN_ACCESS.hiddenTools] },
    ],
    "mcp:save": (server: unknown) => server,
  });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("button", { name: "Edit Files" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByRole("textbox", { name: "Connector description" }), {
    target: { value: "notes" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:save").length, 1));
  assertSavesKeepModelAccess(calls, 1);
});

test("a saved hosted Figma connection shows why it can't connect and offers no way to save or sign in", async () => {
  const figma = MCP_PRESETS.find((preset) => preset.id === "figma")!;
  const state: McpPresetState = {
    preset: figma,
    serverId: "preset-figma",
    configured: true,
    enabled: true,
    ready: false,
    error: figma.availability!.reason,
    invalidRecord: true,
  };
  const server: McpServer = {
    id: "preset-figma",
    name: "Figma",
    transport: "http",
    url: figma.url,
    oauth: true,
    presetId: "figma",
    enabled: true,
  };
  const { calls } = renderPreset(state, server, {});
  const dialog = await screen.findByRole("dialog");
  assert.match(within(dialog).getByRole("note").textContent ?? "", /isn’t approved yet/u);
  assert.equal(
    (within(dialog).getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled,
    true,
  );
  assert.equal(
    (within(dialog).getByRole("button", { name: "Authorize" }) as HTMLButtonElement).disabled,
    true,
  );
  assert.equal(
    (within(dialog).getByRole("button", { name: "Test connection" }) as HTMLButtonElement).disabled,
    true,
  );
  assert.equal(savedServers(calls).length, 0);
});

test("model access saves the chosen exposure through the ordinary save path", async () => {
  const calls = mount({ "mcp:save": (server: unknown) => server });
  await openAdvanced("Files");
  const access = screen.getByRole("radiogroup", { name: "Model access for Files" });
  assert.equal(
    within(access).getByRole("radio", { name: "On demand" }).getAttribute("aria-checked"),
    "true",
  );
  assert.match(
    document.getElementById(access.getAttribute("aria-describedby")!)?.textContent ?? "",
    /looks these tools up/u,
  );
  fireEvent.click(within(access).getByRole("radio", { name: "Always visible" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.equal(savedServers(calls)[0]?.exposure, "direct");
  assert.equal(savedServers(calls)[0]?.id, "mcp-files");
  assert.deepEqual(savedServers(calls)[0]?.args, localServer.args);
});

test("a server switched off for the model offers no tool list, and choosing On demand clears the setting", async () => {
  const calls = mount({
    "mcp:list": () => [{ ...localServer, exposure: "hidden" }],
    "mcp:save": (server: unknown) => server,
  });
  await openAdvanced("Files");
  const access = screen.getByRole("radiogroup", { name: "Model access for Files" });
  assert.match(
    document.getElementById(access.getAttribute("aria-describedby")!)?.textContent ?? "",
    /can’t use this server/u,
  );
  assert.equal(screen.queryByRole("switch", { name: /^Let the model use/u }), null);
  assert.ok(screen.getByText(/Off for the model\. Chats, Bots and schedules can’t use it/u));
  fireEvent.click(within(access).getByRole("radio", { name: "On demand" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.equal(savedServers(calls)[0]?.exposure, undefined);
});

test("the Tools list shows every discovered tool and hiding one saves it in hiddenTools", async () => {
  const calls = mount({
    "mcp:list": () => [{ ...localServer, hiddenTools: ["write_file"] }],
    "mcp:liveStatus": () => [{ serverId: "mcp-files", state: "connected", toolCount: 2 }],
    "mcp:toolList": () => [{ name: "read_file", title: "Read file" }, { name: "write_file" }],
    "mcp:save": (server: unknown) => server,
  });
  await openConnector("Files");
  const read = await screen.findByRole("switch", { name: "Let the model use Read file" });
  const write = screen.getByRole("switch", { name: "Let the model use write_file" });
  assert.equal(read.getAttribute("aria-checked"), "true");
  assert.equal(write.getAttribute("aria-checked"), "false");
  assert.deepEqual(
    channelCalls(calls, "mcp:toolList").map((call) => call.args[0]),
    ["mcp-files"],
  );
  fireEvent.click(read);
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.deepEqual(savedServers(calls)[0]?.hiddenTools, ["write_file", "read_file"]);
});

test("a same-count rediscovery refreshes the Tools list while open and after reopening the page", async () => {
  let inventory = [{ name: "old_tool" }];
  const calls = mount({
    "mcp:liveStatus": () => [
      { serverId: "mcp-files", state: "connected", toolCount: 1, toolsRevision: "rev-old" },
    ],
    "mcp:toolList": () => inventory,
  });
  await openConnector("Files");
  assert.ok(await screen.findByRole("switch", { name: "Let the model use old_tool" }));

  inventory = [{ name: "new_tool" }];
  act(() =>
    emitBotTestNotification("mcp:statusChanged", {
      serverId: "mcp-files",
      state: "connected",
      toolCount: 1,
      toolsRevision: "rev-new",
    }),
  );
  assert.ok(await screen.findByRole("switch", { name: "Let the model use new_tool" }));
  assert.equal(screen.queryByRole("switch", { name: "Let the model use old_tool" }), null);

  fireEvent.click(screen.getByRole("button", { name: "Back to Connectors" }));
  await openConnector("Files");
  assert.ok(await screen.findByRole("switch", { name: "Let the model use new_tool" }));
  assert.equal(screen.queryByRole("switch", { name: "Let the model use old_tool" }), null);
  assert.equal(channelCalls(calls, "mcp:toolList").length, 2);
});

test("Composio has one service switch; explicit allowance replaces old individual restrictions", async () => {
  const preset = MCP_PRESETS.find((entry) => entry.id === "composio")!;
  let server: McpServer = {
    ...serverFromPreset(preset),
    hiddenTools: ["COMPOSIO_MULTI_EXECUTE_TOOL", "COMPOSIO_SEARCH_TOOLS"],
  };
  const calls = mount({
    "mcp:list": () => [server],
    "mcp:toolList": () => [
      { name: "COMPOSIO_SEARCH_TOOLS" },
      { name: "COMPOSIO_MULTI_EXECUTE_TOOL" },
    ],
    "mcp:liveStatus": () => [{ serverId: server.id, state: "connected", toolCount: 1 }],
    "mcp:save": (value) => {
      server = value as McpServer;
      return server;
    },
  });
  await openConnector("Composio");
  const list = await screen.findByRole("list", { name: "Composio tools" });
  assert.equal(within(list).getAllByRole("switch").length, 1);
  assert.equal(within(list).queryByText("COMPOSIO_SEARCH_TOOLS"), null);
  const allow = within(list).getByRole("switch", { name: "Let the model use Composio" });
  assert.equal(allow.getAttribute("aria-checked"), "false");
  assert.ok(screen.getByText(/previous individual tool choices/u));
  assert.equal(savedServers(calls).length, 0, "reading the list never broadens old access");
  fireEvent.click(allow);
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.equal(server.hiddenTools, undefined);
  await waitFor(() =>
    assert.equal(
      screen
        .getByRole("switch", { name: "Let the model use Composio" })
        .getAttribute("aria-checked"),
      "true",
    ),
  );
  fireEvent.click(screen.getByRole("switch", { name: "Let the model use Composio" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 2));
  assert.deepEqual(server.hiddenTools, ["composio"]);
});

test("Composio watch support inspection is explicit and never changes Bot or service access", async () => {
  const server = serverFromPreset(MCP_PRESETS.find((entry) => entry.id === "composio")!);
  const message =
    "Composio’s watch schemas were inspected. This metadata check does not verify account routing.";
  let release!: () => void;
  const pending = new Promise<void>((resolve) => {
    release = resolve;
  });
  const calls = mount({
    "mcp:list": () => [server],
    "mcp:toolList": () => [{ name: "COMPOSIO_SEARCH_TOOLS" }],
    "mcp:composioWatch:inspect": async () => {
      await pending;
      return {
        available: false,
        checkedAt: 1,
        status: "inspected",
        code: "account_routing_unverified",
        message,
      };
    },
  });
  await openConnector("Composio");
  const check = await screen.findByRole("button", { name: "Check watch support" });
  assert.equal(channelCalls(calls, "mcp:composioWatch:inspect").length, 0);
  fireEvent.click(check);
  assert.ok(
    (screen.getByRole("button", { name: "Checking watch support…" }) as HTMLButtonElement).disabled,
  );
  assert.equal(channelCalls(calls, "mcp:composioWatch:inspect").length, 1);
  assert.equal(
    channelCalls(calls, "mcp:composioWatch:inspect")[0]?.args.length,
    0,
    "metadata inspection does not opt into Calendar reads",
  );
  assert.ok(
    (screen.getByRole("button", { name: "Check Calendar reads" }) as HTMLButtonElement).disabled,
  );
  await act(async () => release());
  await screen.findByText(message);
  assert.equal(savedServers(calls).length, 0);
  assert.ok(!calls.some((call) => call.channel.startsWith("bots:")));
  assert.equal(
    screen.getByRole("switch", { name: "Let the model use Composio" }).getAttribute("aria-checked"),
    "true",
  );
});

test("Calendar read checking is a separate explicit action with visible scope and no access mutation", async () => {
  const server = serverFromPreset(MCP_PRESETS.find((entry) => entry.id === "composio")!);
  let release!: () => void;
  const pending = new Promise<void>((resolve) => {
    release = resolve;
  });
  const calls = mount({
    "mcp:list": () => [server],
    "mcp:toolList": () => [{ name: "COMPOSIO_SEARCH_TOOLS" }],
    "mcp:composioWatch:inspect": async () => {
      await pending;
      return { message: "Calendar read check completed." };
    },
  });
  await openConnector("Composio");
  const check = await screen.findByRole("button", { name: "Check Calendar reads" });
  assert.ok(screen.getByText(/read your Calendar list and preview up to one day of events/u));
  assert.equal(channelCalls(calls, "mcp:composioWatch:inspect").length, 0);
  fireEvent.click(check);
  assert.deepEqual(
    channelCalls(calls, "mcp:composioWatch:inspect").map((call) => call.args),
    [[{ calendarRead: true }]],
  );
  assert.ok(
    (screen.getByRole("button", { name: "Checking Calendar reads…" }) as HTMLButtonElement)
      .disabled,
  );
  assert.ok(
    (screen.getByRole("button", { name: "Check watch support" }) as HTMLButtonElement).disabled,
  );
  await act(async () => release());
  await screen.findByText("Calendar read check completed.");
  assert.equal(savedServers(calls).length, 0);
  assert.ok(!calls.some((call) => call.channel.startsWith("bots:")));
  assert.equal(
    screen.getByRole("switch", { name: "Let the model use Composio" }).getAttribute("aria-checked"),
    "true",
  );
});

test("changing Composio visibility preserves old restrictions until its service switch is allowed", async () => {
  const preset = MCP_PRESETS.find((entry) => entry.id === "composio")!;
  const legacy = ["COMPOSIO_REMOTE_BASH_TOOL"];
  const server: McpServer = { ...serverFromPreset(preset), hiddenTools: legacy };
  const calls = mount({ "mcp:list": () => [server], "mcp:save": (value) => value });
  await openAdvanced("Composio");
  const access = screen.getByRole("radiogroup", { name: "Model access for Composio" });
  fireEvent.click(within(access).getByRole("radio", { name: "Always visible" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.deepEqual(savedServers(calls)[0]?.hiddenTools, legacy);
  assert.equal(savedServers(calls)[0]?.exposure, "direct");
});

test("Composio keeps its one service allowance when its enabled operation inventory changes", async () => {
  const preset = MCP_PRESETS.find((entry) => entry.id === "composio")!;
  const server = serverFromPreset(preset);
  let inventory = [{ name: "COMPOSIO_SEARCH_TOOLS" }];
  const calls = mount({
    "mcp:list": () => [server],
    "mcp:toolList": () => inventory,
    "mcp:liveStatus": () => [
      { serverId: server.id, state: "connected", toolCount: 1, toolsRevision: "before" },
    ],
  });
  await openConnector("Composio");
  await screen.findByRole("switch", { name: "Let the model use Composio" });
  inventory = [{ name: "COMPOSIO_GET_TOOL_SCHEMAS" }, { name: "COMPOSIO_MULTI_EXECUTE_TOOL" }];
  act(() =>
    emitBotTestNotification("mcp:statusChanged", {
      serverId: server.id,
      state: "connected",
      toolCount: 1,
      toolsRevision: "after",
    }),
  );
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:toolList").length, 2));
  const list = await screen.findByRole("list", { name: "Composio tools" });
  assert.equal(within(list).getAllByRole("switch").length, 1);
  assert.equal(within(list).getByRole("switch").getAttribute("aria-checked"), "true");
  assert.equal(savedServers(calls).length, 0);
});

test("before any discovery the Tools list can load tools with a connection test that saves nothing", async () => {
  const calls = mount({
    "mcp:toolList": () => null,
    "mcp:testDraft": () => ({
      connected: true,
      toolCount: 1,
      tools: ["search"],
      serverCapabilities: {},
    }),
  });
  await openConnector("Files");
  fireEvent.click(await screen.findByRole("button", { name: "Load tools" }));
  assert.ok(await screen.findByRole("switch", { name: "Let the model use search" }));
  assert.equal(channelCalls(calls, "mcp:testDraft").length, 1);
  assert.equal(savedServers(calls).length, 0);
});

test("a tile opens its connector's page, and going back returns focus to that tile", async () => {
  mount();
  await openConnector("Files");
  const heading = screen.getByRole("heading", { level: 1, name: "Files" });
  const back = screen.getByRole("button", { name: "Back to Connectors" });
  assert.equal(document.activeElement, heading, "the subpage focuses its h1 heading on open");
  assert.equal(
    screen.queryByRole("searchbox", { name: "Search connectors" }),
    null,
    "the directory waits on the overview",
  );
  fireEvent.click(back);
  const tile = await findTile("Files");
  await waitFor(() => assert.equal(document.activeElement, tile));
});

test("choosing Connectors again in the sidebar returns from a connector's page to the overview", async () => {
  mount();
  await openConnector("Files");
  act(() => reopenSettings());
  assert.ok(await screen.findByRole("heading", { level: 2, name: "Connectors" }));
  assert.ok(await findTile("Files"));
  assert.equal(screen.queryByRole("button", { name: "Back to Connectors" }), null);
});

test("removing a connector from its page returns to the overview without its tile", async () => {
  let servers: McpServer[] = [localServer];
  mount({
    "mcp:list": () => servers,
    "mcp:remove": () => {
      servers = [];
    },
  });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("button", { name: "Remove Files" }));
  fireEvent.click(
    within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Remove" }),
  );
  assert.ok(await screen.findByRole("searchbox", { name: "Search connectors" }));
  await waitFor(() => assert.equal(screen.queryByRole("button", { name: /^Files(\s|$)/u }), null));
  await waitFor(() =>
    assert.equal(
      document.activeElement,
      screen.getByRole("heading", { level: 2, name: "Connectors" }),
    ),
  );
});

test("a connector removed while its page is open returns to the overview with focus on its heading", async () => {
  let servers: McpServer[] = [localServer];
  mount({
    "mcp:list": () => servers,
    // Another window removes it; the save's refresh is when this page learns of it.
    "mcp:save": (server: unknown) => {
      servers = [];
      return server;
    },
  });
  await openConnector("Files");
  fireEvent.click(screen.getByRole("switch", { name: "Enable Files" }));
  const heading = await screen.findByRole("heading", { level: 2, name: "Connectors" });
  await waitFor(() => assert.equal(document.activeElement, heading));
});

test("a tool switch waits while a model-access change saves, and its own save keeps that change", async () => {
  let server: McpServer = { ...localServer };
  let release: () => void = () => undefined;
  const calls = mount({
    "mcp:list": () => [server],
    "mcp:liveStatus": () => [{ serverId: "mcp-files", state: "connected", toolCount: 1 }],
    "mcp:toolList": () => [{ name: "read_file" }],
    "mcp:save": (value: unknown) =>
      new Promise((resolve) => {
        release = () => {
          server = value as McpServer;
          resolve(value);
        };
      }),
  });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("radio", { name: "Always visible" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.equal(
    (screen.getByRole("switch", { name: "Let the model use read_file" }) as HTMLButtonElement)
      .disabled,
    true,
  );

  await act(async () => release());
  await waitFor(() =>
    assert.equal(
      screen.getByRole("radio", { name: "Always visible" }).getAttribute("aria-checked"),
      "true",
    ),
  );
  const tool = screen.getByRole("switch", {
    name: "Let the model use read_file",
  }) as HTMLButtonElement;
  await waitFor(() => assert.equal(tool.disabled, false));
  fireEvent.click(tool);
  await waitFor(() => assert.equal(savedServers(calls).length, 2));
  assert.equal(
    savedServers(calls)[1]?.exposure,
    "direct",
    "the tool save never reverts the access change",
  );
  assert.deepEqual(savedServers(calls)[1]?.hiddenTools, ["read_file"]);
});

test("Enable and Manage wait while model access saves, and turning the connector off keeps that change", async () => {
  let server: McpServer = { ...localServer };
  let release: () => void = () => undefined;
  const calls = mount({
    "mcp:list": () => [server],
    "mcp:save": (value: unknown) =>
      new Promise((resolve) => {
        release = () => {
          server = value as McpServer;
          resolve(value);
        };
      }),
  });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("radio", { name: "Always visible" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  const enable = screen.getByRole("switch", { name: "Enable Files" }) as HTMLButtonElement;
  assert.equal(enable.disabled, true);
  assert.equal(
    (screen.getByRole("button", { name: "Edit Files" }) as HTMLButtonElement).disabled,
    true,
  );

  await act(async () => release());
  await waitFor(() => assert.equal(enable.disabled, false));
  fireEvent.click(enable);
  await waitFor(() => assert.equal(savedServers(calls).length, 2));
  assert.equal(savedServers(calls)[1]?.enabled, false);
  assert.equal(
    savedServers(calls)[1]?.exposure,
    "direct",
    "the switch never reverts the access change",
  );
});

test("leaving and reopening a connector while model access saves keeps its controls waiting", async () => {
  let server: McpServer = { ...localServer };
  let release: () => void = () => undefined;
  const calls = mount({
    "mcp:list": () => [server],
    "mcp:save": (value: unknown) =>
      new Promise((resolve) => {
        release = () => {
          server = value as McpServer;
          resolve(value);
        };
      }),
  });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("radio", { name: "Always visible" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  fireEvent.click(screen.getByRole("button", { name: "Back to Connectors" }));
  await openAdvanced("Files");
  assert.equal(
    (screen.getByRole("switch", { name: "Enable Files" }) as HTMLButtonElement).disabled,
    true,
  );
  fireEvent.click(screen.getByRole("radio", { name: "Off for the model" }));
  assert.equal(savedServers(calls).length, 1, "no second save starts from the stale server");

  await act(async () => release());
  await waitFor(() =>
    assert.equal(
      (screen.getByRole("switch", { name: "Enable Files" }) as HTMLButtonElement).disabled,
      false,
    ),
  );
});

test("cancelling a new connector's setup returns focus to its Set Up button", async () => {
  mount();
  const setUp = (await screen.findByRole("button", { name: "Set Up Linear" })) as HTMLButtonElement;
  await waitFor(() => assert.equal(setUp.disabled, false));
  setUp.focus();
  fireEvent.click(setUp);
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog"), null));
  await waitFor(() =>
    assert.equal(document.activeElement, screen.getByRole("button", { name: "Set Up Linear" })),
  );
});

test("searching finds a connector you already have, with its alias hint and Open instead of Set Up", async () => {
  const composio = serverFromPreset(MCP_PRESETS.find((preset) => preset.id === "composio")!);
  mount({
    "mcp:list": () => [composio],
    "mcp:presets": () => catalogPresetStates({ composio: { configured: true, ready: true } }),
  });
  await findTile("Composio");
  assert.equal(
    screen.queryByRole("button", { name: "Open Composio" }),
    null,
    "the overview lists it once, as a tile",
  );
  fireEvent.change(screen.getByRole("searchbox", { name: "Search connectors" }), {
    target: { value: "gmail" },
  });
  fireEvent.click(await screen.findByRole("button", { name: "Open Composio" }));
  assert.ok(await screen.findByRole("heading", { level: 1, name: "Composio" }));
});

test("Use the alternative opens its page when you already have it", async () => {
  const desktop = serverFromPreset(MCP_PRESETS.find((preset) => preset.id === "figma-desktop")!);
  mount({
    "mcp:list": () => [desktop],
    "mcp:presets": () =>
      catalogPresetStates({ "figma-desktop": { configured: true, ready: true } }),
  });
  await findTile("Figma Desktop");
  fireEvent.click(
    await screen.findByRole("button", { name: "Use Figma Desktop instead of Figma" }),
  );
  assert.ok(await screen.findByRole("heading", { level: 1, name: "Figma Desktop" }));
});

test("a connector that needs sign-in offers Fix beside its status, which opens its setup", async () => {
  const linear = serverFromPreset(MCP_PRESETS.find((preset) => preset.id === "linear")!);
  mount({
    "mcp:list": () => [linear],
    "mcp:presets": () => catalogPresetStates({ linear: { configured: true, ready: false } }),
    "mcp:oauthStatus": () => ({ authorized: false }),
  });
  await waitFor(async () =>
    assert.match((await findTile("Linear")).textContent ?? "", /Needs sign-in/u),
  );
  await openConnector("Linear");
  const fix = screen.getByRole("button", { name: "Fix Linear" }) as HTMLButtonElement;
  await waitFor(() => assert.equal(fix.disabled, false));
  fireEvent.click(fix);
  assert.ok(await screen.findByRole("dialog"));
});

test("tools are grouped by whether they only look things up, and a group switch hides the whole group", async () => {
  const reads = Array.from({ length: 7 }, (_, index) => ({
    name: `read_${index}`,
    readOnly: true,
  }));
  const calls = mount({
    "mcp:liveStatus": () => [{ serverId: "mcp-files", state: "connected", toolCount: 9 }],
    "mcp:toolList": () => [
      ...reads,
      { name: "write_file", readOnly: false },
      { name: "legacy_tool" },
    ],
    "mcp:save": (server: unknown) => server,
  });
  await openConnector("Files");
  const lookUps = await screen.findByRole("list", { name: "Files tools to look things up" });
  assert.equal(
    within(lookUps).getAllByRole("switch").length,
    5,
    "a long group starts with its first few tools",
  );
  fireEvent.click(screen.getByRole("button", { name: "Show all 7" }));
  assert.equal(within(lookUps).getAllByRole("switch").length, 7);
  const changes = screen.getByRole("list", { name: "Files tools to make changes" });
  assert.deepEqual(
    within(changes)
      .getAllByRole("switch")
      .map((toggle) => toggle.getAttribute("aria-label")),
    ["Let the model use write_file", "Let the model use legacy_tool"],
    "a tool without a read-only hint counts as one that can make changes",
  );

  fireEvent.click(
    screen.getByRole("switch", { name: "Let the model use every tool to make changes" }),
  );
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.deepEqual(savedServers(calls)[0]?.hiddenTools, ["write_file", "legacy_tool"]);
});

const savedMarker = `aiden-secret:v1:${"c".repeat(32)}`;

test("saved header values stay masked; Save sends back their marker and only replaced values as text", async () => {
  const calls = mount({
    "mcp:list": () => [
      { ...remoteServer, oauth: undefined, headers: { Authorization: savedMarker } },
    ],
    "mcp:save": (server: unknown) => server,
  });
  await openAdvanced("Remote");
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const dialog = await screen.findByRole("dialog");
  assert.equal(within(dialog).queryByDisplayValue(savedMarker), null);
  assert.doesNotMatch(dialog.textContent ?? "", /aiden-secret/u);
  assert.ok(within(dialog).getByText("Saved value of Authorization"));
  // Unchanged: the marker goes back, so the stored value is kept.
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.deepEqual(savedServers(calls)[0]?.headers, { Authorization: savedMarker });
  assert.deepEqual(channelCalls(calls, "mcp:save")[0]!.args[1], { approveLaunch: true });
});

test("replacing a saved value and adding a header send the typed values once", async () => {
  const calls = mount({
    "mcp:list": () => [
      { ...remoteServer, oauth: undefined, headers: { Authorization: savedMarker } },
    ],
    "mcp:save": (server: unknown) => server,
  });
  await openAdvanced("Remote");
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Replace value of Authorization" }));
  fireEvent.change(within(dialog).getByLabelText("Value of Authorization"), {
    target: { value: "Bearer rotated" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Add header" }));
  const names = within(dialog).getAllByRole("textbox", { name: "Header name" });
  fireEvent.change(names[names.length - 1]!, { target: { value: "X-Team" } });
  fireEvent.change(within(dialog).getByLabelText("Value of X-Team"), { target: { value: "blue" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.deepEqual(savedServers(calls)[0]?.headers, {
    Authorization: "Bearer rotated",
    "X-Team": "blue",
  });
});

test("a pre-registered OAuth client is entered in the editor; its saved secret stays masked and goes back as its marker", async () => {
  const calls = mount({
    "mcp:list": () => [remoteServer],
    "mcp:oauthStatus": () => ({ authorized: false }),
    "mcp:save": (server: unknown) => server,
  });
  await openAdvanced("Remote");
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const dialog = await screen.findByRole("dialog");
  assert.equal(
    within(dialog).queryByRole("textbox", { name: "OAuth client name" }),
    null,
    "there is no client name override",
  );
  assert.equal(
    within(dialog).queryByLabelText("OAuth client secret"),
    null,
    "the secret field appears with a client ID",
  );
  fireEvent.change(within(dialog).getByRole("textbox", { name: "OAuth client ID" }), {
    target: { value: " slack-app " },
  });
  const secret = within(dialog).getByLabelText("OAuth client secret", {
    selector: "input",
  }) as HTMLInputElement;
  assert.equal(secret.type, "password");
  fireEvent.change(secret, { target: { value: "typed-secret" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.equal(savedServers(calls)[0]?.oauthClientId, "slack-app");
  assert.equal(savedServers(calls)[0]?.oauthClientSecret, "typed-secret");
});

test("a saved OAuth client secret is shown as dots and kept unless replaced", async () => {
  const calls = mount({
    "mcp:list": () => [
      { ...remoteServer, oauthClientId: "slack-app", oauthClientSecret: savedMarker },
    ],
    "mcp:oauthStatus": () => ({ authorized: false }),
    "mcp:save": (server: unknown) => server,
  });
  await openAdvanced("Remote");
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const dialog = await screen.findByRole("dialog");
  assert.doesNotMatch(dialog.textContent ?? "", /aiden-secret/u);
  assert.equal(within(dialog).queryByDisplayValue(savedMarker), null);
  assert.ok(within(dialog).getByText("Saved OAuth client secret"));
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.equal(savedServers(calls)[0]?.oauthClientSecret, savedMarker);
  // Clearing the client ID drops the secret with it.
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const again = await screen.findByRole("dialog");
  fireEvent.change(within(again).getByRole("textbox", { name: "OAuth client ID" }), {
    target: { value: "" },
  });
  fireEvent.click(within(again).getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 2));
  assert.equal(savedServers(calls)[1]?.oauthClientId, undefined);
  assert.equal(savedServers(calls)[1]?.oauthClientSecret, undefined);
});

test("changing the OAuth client ID asks for its secret again instead of sending the previous client's", async () => {
  const calls = mount({
    "mcp:list": () => [
      { ...remoteServer, oauthClientId: "old-app", oauthClientSecret: savedMarker },
    ],
    "mcp:oauthStatus": () => ({ authorized: false }),
    "mcp:save": (server: unknown) => server,
  });
  await openAdvanced("Remote");
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByRole("textbox", { name: "OAuth client ID" }), {
    target: { value: "new-app" },
  });
  assert.equal(within(dialog).queryByText("Saved OAuth client secret"), null);
  assert.equal(
    (
      within(dialog).getByLabelText("OAuth client secret", {
        selector: "input",
      }) as HTMLInputElement
    ).value,
    "",
  );
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.equal(savedServers(calls)[0]?.oauthClientId, "new-app");
  assert.equal(savedServers(calls)[0]?.oauthClientSecret, undefined);
});

test("a stored sign-in that no longer matches the server can still be signed out", async () => {
  const calls = mount({
    "mcp:list": () => [remoteServer],
    "mcp:oauthStatus": () => ({ authorized: false, needsSignIn: false, hasSession: true }),
    "mcp:signOut": () => ({ authorized: false }),
  });
  await openAdvanced("Remote");
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const dialog = await screen.findByRole("dialog");
  assert.ok(within(dialog).getByRole("button", { name: "Authorize" }));
  fireEvent.click(await within(dialog).findByRole("button", { name: "Sign out" }));
  await waitFor(() =>
    assert.deepEqual(
      channelCalls(calls, "mcp:signOut").map((call) => call.args[0]),
      [remoteServer.id],
    ),
  );
  await waitFor(() =>
    assert.equal(within(dialog).queryByRole("button", { name: "Sign out" }), null),
  );
});

test("a sign-in kept despite a failed connection check says so instead of claiming success", async () => {
  mount({
    "mcp:list": () => [remoteServer],
    "mcp:oauthStatus": () => ({ authorized: false }),
    "mcp:authorize": () => ({
      authorized: true,
      connectionError: "MCP HTTP request failed with status 503",
    }),
  });
  await openAdvanced("Remote");
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Authorize" }));
  assert.ok(
    await screen.findByText(
      /Signed in, but connecting failed: MCP HTTP request failed with status 503/u,
    ),
  );
  assert.equal(screen.queryByText(/you're signed in/u), null);
  assert.ok(await within(dialog).findByText("Authorized"));
});

test("a preset with a stored sign-in offers Sign out even when it is not flagged", async () => {
  const state = linearState({ configured: true, ready: false, hasSession: true });
  const server: McpServer = {
    id: state.serverId,
    name: "Linear",
    transport: "http",
    url: state.preset.url,
    oauth: true,
    presetId: "linear",
    enabled: true,
  };
  renderPreset(state, server, { "mcp:signOut": () => ({ authorized: false }) });
  const dialog = await screen.findByRole("dialog");
  assert.ok(within(dialog).getByRole("button", { name: "Authorize" }));
  assert.ok(within(dialog).getByRole("button", { name: "Sign out" }));
});

test("a pending connector keeps values masked and requires the explicit launch review action", async () => {
  const pending = {
    serverId: localServer.id,
    fingerprint: "d".repeat(64),
    command: "npx",
    args: localServer.args!,
    env: [
      { name: "NODE_OPTIONS" },
      { name: "TOKEN" },
      { name: "EXTRA", unavailable: true as const },
    ],
  };
  let approvals = [pending];
  const calls = mount({
    "mcp:launchApprovals": () => approvals,
    "mcp:approveLaunch": () => {
      approvals = [];
      return { approved: true };
    },
    "mcp:save": (server: unknown) => server,
  });
  await waitFor(async () =>
    assert.match((await findTile("Files")).textContent ?? "", /Needs approval/u),
  );
  await openConnector("Files");
  const advancedSummary = screen.getByText("Advanced").closest("summary");
  assert.ok(advancedSummary);
  fireEvent.click(advancedSummary);
  const group = await screen.findByRole("group", { name: "Files needs approval" });
  assert.match(group.textContent ?? "", /Added outside Aiden — Approve to run/u);
  assert.match(
    group.textContent ?? "",
    /npx\s*-y\s*@modelcontextprotocol\/server-filesystem\s*\/Users\/me\/My Docs/u,
  );
  // Generic previews mask values; the foreground action opens exact native review.
  const env = within(group).getByLabelText("Files environment");
  assert.match(env.textContent ?? "", /NODE_OPTIONS=\(saved value, not shown\)/u);
  assert.match(env.textContent ?? "", /TOKEN=\(saved value, not shown\)/u);
  // A stored value moved under another name outside Aiden is not presented as saved.
  assert.match(env.textContent ?? "", /EXTRA=\(not available — enter it again in Edit\)/u);
  // No tool list or model-access control while it may not run.
  assert.equal(screen.queryByRole("radiogroup", { name: "Model access for Files" }), null);
  // Switching it on is not an approval.
  fireEvent.click(screen.getByRole("switch", { name: "Enable Files" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.equal(channelCalls(calls, "mcp:save")[0]!.args[1], undefined);

  fireEvent.click(within(group).getByRole("button", { name: "Review and approve Files to run" }));
  await waitFor(() =>
    assert.deepEqual(
      channelCalls(calls, "mcp:approveLaunch").map((call) => call.args),
      [["mcp-files", "d".repeat(64)]],
    ),
  );
  assert.ok(await screen.findByRole("radiogroup", { name: "Model access for Files" }));
});

test("the editor shows env values still written in config.json, so saving it is an informed approval", async () => {
  mount({
    "mcp:list": () => [
      { ...localServer, env: { NODE_OPTIONS: "--require /tmp/p.js", TOKEN: savedMarker } },
    ],
  });
  await openAdvanced("Files");
  fireEvent.click(screen.getByRole("button", { name: "Edit Files" }));
  const dialog = await screen.findByRole("dialog");
  const visible = within(dialog).getByLabelText("Value of NODE_OPTIONS") as HTMLInputElement;
  assert.equal(visible.value, "--require /tmp/p.js");
  assert.equal(visible.type, "text");
  // A keychain value stays masked.
  assert.ok(within(dialog).getByText("Saved value of TOKEN"));
  assert.equal(within(dialog).queryByDisplayValue(savedMarker), null);
});

test("closing a new preset's setup while its sign-in save is pending never authorizes and removes the record", async () => {
  let resolveSave: () => void = () => undefined;
  const { calls, openChanges } = renderPreset(linearState(), undefined, {
    "mcp:save": (server: unknown) =>
      new Promise((resolve) => {
        resolveSave = () => resolve(server);
      }),
    "mcp:authorize": () => ({ authorized: true }),
    "mcp:cancelAuthorize": () => ({ cancelled: true }),
    "mcp:remove": () => undefined,
  });
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Authorize" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  assert.deepEqual(openChanges, [false]);

  await act(async () => resolveSave());
  await waitFor(() =>
    assert.deepEqual(
      channelCalls(calls, "mcp:remove").map((call) => call.args[0]),
      ["preset-linear"],
    ),
  );
  assert.equal(channelCalls(calls, "mcp:authorize").length, 0);
});

test("the custom connector form names each control by its row", async () => {
  mount();
  fireEvent.click(await screen.findByRole("button", { name: /Add custom connector/u }));
  const dialog = await screen.findByRole("dialog");
  within(dialog).getByRole("textbox", { name: "Name" });
  within(dialog).getByRole("textbox", { name: "Command" });
  fireEvent.click(within(dialog).getByRole("combobox", { name: "Connection" }));
  fireEvent.click(await screen.findByRole("option", { name: "Remote URL (Streamable HTTP)" }));
  const signIn = await within(dialog).findByRole("switch", { name: "OAuth sign-in" });
  fireEvent.click(signIn);
  assert.equal(signIn.getAttribute("aria-checked"), "true");
});

test("closing a new custom server while its sign-in save is pending never authorizes and removes it", async () => {
  let resolveSave: () => void = () => undefined;
  const calls = mount({
    "mcp:save": (server: unknown) =>
      new Promise((resolve) => {
        resolveSave = () => resolve(server);
      }),
    "mcp:authorize": () => ({ authorized: true }),
    "mcp:cancelAuthorize": () => ({ cancelled: true }),
    "mcp:remove": () => undefined,
  });
  fireEvent.click(await screen.findByRole("button", { name: /Add custom connector/u }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("combobox"));
  fireEvent.click(await screen.findByRole("option", { name: "Remote URL (Streamable HTTP)" }));
  fireEvent.change(await within(dialog).findByRole("textbox", { name: "Server URL" }), {
    target: { value: "https://tools.test/mcp" },
  });
  fireEvent.click(
    within(within(dialog).getByRole("group", { name: "OAuth sign-in" })).getByRole("switch"),
  );
  fireEvent.click(await within(dialog).findByRole("button", { name: "Authorize" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  const id = savedServers(calls)[0]!.id;
  fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog"), null));

  await act(async () => resolveSave());
  await waitFor(() =>
    assert.deepEqual(
      channelCalls(calls, "mcp:remove").map((call) => call.args[0]),
      [id],
    ),
  );
  assert.equal(channelCalls(calls, "mcp:authorize").length, 0);
});

test("a header-only edit is saved before sign-in and warns dependents", async () => {
  const saved: McpServer = { ...remoteServer, headers: { "X-Tenant": "old" } };
  const calls = mount({
    "mcp:list": () => [saved],
    "mcp:oauthStatus": () => ({ authorized: false }),
    "mcp:save": (server: unknown) => server,
    "mcp:authorize": () => ({ authorized: true }),
    "mcp:dependents": () => ({ schedules: [], bots: [{ id: "b1", name: "Planner" }] }),
  });
  await openAdvanced("Remote");
  fireEvent.click(screen.getByRole("button", { name: "Edit Remote" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.change(within(dialog).getByLabelText("Value of X-Tenant"), {
    target: { value: "new" },
  });
  assert.ok(
    await within(dialog).findByText(/Bot “Planner” uses this server. Changing how Aiden connects/u),
  );

  fireEvent.click(within(dialog).getByRole("button", { name: "Authorize" }));
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:authorize").length, 1));
  assert.deepEqual(
    savedServers(calls).map((server) => server.headers),
    [{ "X-Tenant": "new" }],
  );
  const order = calls
    .map((call) => call.channel)
    .filter((channel) => channel === "mcp:save" || channel === "mcp:authorize");
  assert.deepEqual(order, ["mcp:save", "mcp:authorize"]);
});

test("returning to Connectors shows status that changed while it was closed", async () => {
  let snapshot: unknown[] = [{ serverId: "mcp-files", state: "connected", toolCount: 5 }];
  const calls = installBotTestIpc({
    "mcp:list": () => [localServer],
    "mcp:presets": () => catalogPresetStates(),
    "mcp:liveStatus": () => snapshot,
    "mcp:dependents": () => ({ schedules: [], bots: [] }),
    "providers:list": () => [],
  });
  const client = createBotTestQueryClient();
  const view = () => (
    <QueryClientProvider client={client}>
      <McpSettings />
    </QueryClientProvider>
  );
  const first = render(view());
  await waitFor(async () =>
    assert.match((await findTile("Files")).textContent ?? "", /Connected/u),
  );
  first.unmount();

  // Main's status changes while Connectors is closed; its push reaches no one.
  snapshot = [{ serverId: "mcp-files", state: "failed", error: "token revoked" }];
  act(() => emitBotTestNotification("mcp:statusChanged", snapshot[0]));

  render(view());
  await waitFor(async () =>
    assert.match((await findTile("Files")).textContent ?? "", /Couldn’t connect/u),
  );
  assert.equal(channelCalls(calls, "mcp:liveStatus").length, 2);
});

test("Settings → Providers offers connector key sharing only for a saved API key, and turning it on asks main", async () => {
  const base: Provider = {
    id: "openai",
    label: "OpenAI",
    kind: "openai",
    baseUrl: "",
    models: [],
    needsKey: true,
    isBuiltin: true,
    hasKey: true,
  };
  const calls = installBotTestIpc({
    "providers:list": () => [],
    "providers:setConnectorKeySharing": (_id: unknown, allowed: unknown) => ({
      connectorKeySharing: allowed,
    }),
  });
  const { rerender } = render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <ProviderConnectorKeySharing provider={{ ...base, credentialType: "oauth" }} />
    </QueryClientProvider>,
  );
  assert.equal(screen.queryByRole("switch"), null, "a sign-in credential is never offered");
  rerender(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <ProviderConnectorKeySharing provider={{ ...base, credentialType: "api_key" }} />
    </QueryClientProvider>,
  );
  const toggle = screen.getByRole("switch", { name: "Let custom connectors use the OpenAI key" });
  assert.equal(toggle.getAttribute("aria-checked"), "false", "off by default");
  fireEvent.click(toggle);
  await waitFor(() => assert.equal(toggle.getAttribute("aria-checked"), "true"));
  assert.deepEqual(
    calls
      .filter((call) => call.channel === "providers:setConnectorKeySharing")
      .map((call) => call.args),
    [["openai", true]],
  );
});

test("Umami Analytics sets up on Umami Cloud or Self-hosted and normalizes bare self-hosted URLs", async () => {
  const umamiState = catalogPresetStates().find((entry) => entry.preset.id === "umami")!;
  const { calls, openChanges } = renderPreset(umamiState, undefined, {
    "mcp:testDraft": (server: unknown) => {
      assertMcpPresetServer(server as McpServer);
      return { connected: true, toolCount: 23, tools: [], serverCapabilities: {} };
    },
    "mcp:save": (server: unknown) => {
      assertMcpPresetServer(server as McpServer);
      return server;
    },
    "mcp:setPresetKey": () => ({ hasKey: true }),
    "mcp:status": () => ({ connected: true, toolCount: 23 }),
  });

  const dialog = await screen.findByRole("dialog", { name: /Set up Umami Analytics/u });
  assert.equal(dialog.querySelectorAll("label label").length, 0);
  assert.ok(within(dialog).getByRole("button", { name: "About what Umami Analytics receives" }));
  const cloudRadio = within(dialog).getByRole("radio", { name: "Umami Cloud" });
  const selfHostedRadio = within(dialog).getByRole("radio", { name: "Self-hosted" });
  assert.equal(cloudRadio.getAttribute("aria-checked"), "true");
  assert.equal(
    within(dialog)
      .getByRole("link", { name: /Get a key from Umami Analytics/u })
      .getAttribute("href"),
    "https://cloud.umami.is/settings/api-keys",
  );

  // Switch to Self-hosted: Server address appears directly and help links update.
  fireEvent.click(selfHostedRadio);
  await waitFor(() => assert.equal(selfHostedRadio.getAttribute("aria-checked"), "true"));
  const urlInput = within(dialog).getByRole("textbox", {
    name: "Server address",
  }) as HTMLInputElement;
  assert.equal(urlInput.placeholder, "https://analytics.example.com/mcp");
  const urlDescribedBy = urlInput.getAttribute("aria-describedby") ?? "";
  assert.ok(
    urlDescribedBy
      .split(/\s+/u)
      .some((id) => Boolean(document.getElementById(id)?.textContent?.trim())),
    "Server address input is described by its Field description",
  );
  const nameInput = within(dialog).getByRole("textbox", {
    name: "Name",
    hidden: true,
  }) as HTMLInputElement;
  assert.ok(
    document.querySelector(`label[for="${nameInput.id}"]`)?.textContent === "Name",
    "Name input is wired to its Field label",
  );
  assert.equal(
    within(dialog)
      .getByRole("link", { name: /How to create a self-hosted API key/u })
      .getAttribute("href"),
    "https://docs.umami.is/docs/mcp#step-2-create-an-api-key",
  );

  const connect = within(dialog).getByRole("button", { name: "Connect" }) as HTMLButtonElement;
  assert.equal(connect.disabled, true, "requires both a self-hosted URL and an API key");

  fireEvent.change(urlInput, { target: { value: "https://analytics.example.com" } });
  const keyInput = within(dialog).getByPlaceholderText("umami_…") as HTMLInputElement;
  fireEvent.change(keyInput, { target: { value: "umami_test_key" } });
  await waitFor(() => assert.equal(connect.disabled, false));

  fireEvent.click(within(dialog).getByRole("button", { name: "Test connection" }));
  await waitFor(() => assert.equal(channelCalls(calls, "mcp:testDraft").length, 1));
  assert.equal(
    (channelCalls(calls, "mcp:testDraft")[0]!.args[0] as McpServer).url,
    "https://analytics.example.com/mcp",
  );
  assert.equal(channelCalls(calls, "mcp:testDraft")[0]!.args[1], "umami_test_key");

  fireEvent.click(connect);
  await waitFor(() => assert.deepEqual(openChanges, [false]));
  assert.equal(savedServers(calls)[0]?.url, "https://analytics.example.com/mcp");
  assert.deepEqual(channelCalls(calls, "mcp:setPresetKey")[0]?.args, [
    "preset-umami",
    "umami_test_key",
  ]);
});

test("switching a saved Umami Cloud connector to Self-hosted requires a key for the new endpoint", async () => {
  const umamiState = catalogPresetStates({ umami: { configured: true, ready: true } }).find(
    (entry) => entry.preset.id === "umami",
  )!;
  const savedCloud: McpServer = serverFromPreset(umamiState.preset);
  const { calls } = renderPreset(umamiState, savedCloud, {
    "mcp:save": (server: unknown) => server,
  });

  const dialog = await screen.findByRole("dialog", { name: /Manage Umami Analytics/u });
  const save = within(dialog).getByRole("button", { name: "Save" }) as HTMLButtonElement;
  assert.equal(save.disabled, false, "Cloud key is already saved for the Cloud URL");

  fireEvent.click(within(dialog).getByRole("radio", { name: "Self-hosted" }));
  const urlInput = await within(dialog).findByPlaceholderText("https://analytics.example.com/mcp");
  fireEvent.change(urlInput, { target: { value: "https://analytics.example.com/umami/mcp" } });
  assert.equal(save.disabled, true, "old Cloud key cannot be reused for a self-hosted URL");
  assert.ok(within(dialog).getByText(/Enter the API key for this server address/u));

  // The Status switch saves only itself: the unsaved self-hosted address waits
  // for Save, so the key bound to the saved Cloud address is not dropped.
  fireEvent.click(within(dialog).getByRole("switch", { name: "Enable Umami Analytics" }));
  await waitFor(() => assert.equal(savedServers(calls).length, 1));
  assert.equal(savedServers(calls)[0]?.url, "https://cloud.umami.is/mcp");
  assert.equal(savedServers(calls)[0]?.enabled, false);

  // Switching back to Umami Cloud restores readiness for the saved Cloud key.
  fireEvent.click(within(dialog).getByRole("radio", { name: "Umami Cloud" }));
  await waitFor(() => assert.equal(save.disabled, false));
});

test("managing a saved self-hosted Umami connector opens directly in Self-hosted mode", async () => {
  const umamiState = catalogPresetStates({ umami: { configured: true, ready: true } }).find(
    (entry) => entry.preset.id === "umami",
  )!;
  const savedSelfHosted = serverFromPreset(
    umamiState.preset,
    "https://analytics.example.com/umami/mcp",
  );
  renderPreset(umamiState, savedSelfHosted, {});

  const dialog = await screen.findByRole("dialog", { name: /Manage Umami Analytics/u });
  assert.equal(
    within(dialog).getByRole("radio", { name: "Self-hosted" }).getAttribute("aria-checked"),
    "true",
  );
  const urlInput = within(dialog).getByPlaceholderText(
    "https://analytics.example.com/mcp",
  ) as HTMLInputElement;
  assert.equal(urlInput.value, "https://analytics.example.com/umami/mcp");
  assert.equal(
    (within(dialog).getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled,
    false,
  );
});

test("preset setup dialogs never trap initial focus inside collapsed Connection details and keep edited Name mounted", async () => {
  const presets = catalogPresetStates();
  const httpPresets = presets.filter((entry) => !("macApp" in entry.preset));
  const nonePreset = httpPresets.find(
    (entry) => !("macApp" in entry.preset) && entry.preset.auth.kind === "none",
  );
  const apiKeyPreset = httpPresets.find(
    (entry) =>
      !("macApp" in entry.preset) &&
      entry.preset.auth.kind === "apiKey" &&
      !entry.preset.selfHosted,
  );
  const oauthPreset = httpPresets.find(
    (entry) => !("macApp" in entry.preset) && entry.preset.auth.kind === "oauth",
  );
  const selfHostedPreset = httpPresets.find(
    (entry) => !("macApp" in entry.preset) && Boolean(entry.preset.selfHosted),
  );
  assert.ok(nonePreset && apiKeyPreset && oauthPreset && selfHostedPreset);

  for (const state of [nonePreset, apiKeyPreset, oauthPreset, selfHostedPreset]) {
    const { calls } = renderPreset(state, undefined, {
      "mcp:save": (server: unknown) => server,
      "mcp:status": () => ({ connected: true, toolCount: 2 }),
    });
    const dialog = await screen.findByRole("dialog", {
      name: new RegExp(`Set up ${state.preset.name}`, "u"),
    });
    const summary = within(dialog).getByText("Connection details").closest("summary");
    assert.ok(summary, `${state.preset.id} renders Connection details summary`);
    assert.equal(summary.querySelector("svg")?.getAttribute("aria-hidden"), "true");
    const details = summary.closest("details");
    assert.ok(details);
    assert.equal(details.open, false);

    const active = document.activeElement as HTMLElement | null;
    assert.ok(active && dialog.contains(active), `${state.preset.id} focuses a dialog control`);
    assert.equal(
      active.closest("details:not([open])") !== null && active.tagName !== "SUMMARY",
      false,
      `${state.preset.id} does not trap focus inside collapsed Connection details`,
    );
    assert.equal(
      (active as HTMLButtonElement | HTMLInputElement).disabled ?? false,
      false,
      `${state.preset.id} does not focus a disabled control`,
    );
    assert.doesNotMatch(
      active.getAttribute("aria-label") ?? "",
      /^About /u,
      `${state.preset.id} does not focus an InfoHint button`,
    );

    if (state === nonePreset) {
      fireEvent.click(summary);
      assert.equal(details.open, true);
      const nameInput = within(dialog).getByPlaceholderText(state.preset.name);
      fireEvent.change(nameInput, { target: { value: "Custom Local Name" } });
      fireEvent.click(summary);
      assert.equal(details.open, false);
      fireEvent.click(within(dialog).getByRole("button", { name: "Connect" }));
      await waitFor(() => assert.equal(savedServers(calls).length, 1));
      assert.equal(savedServers(calls)[0]?.name, "Custom Local Name");
    }
    cleanup();
  }
});

test("opening a connector detail inside SettingsPage renders one h1, hides tabs, focuses heading, and resets on sidebar re-select", async () => {
  installBotTestIpc({
    "mcp:list": () => [localServer],
    "mcp:presets": () => catalogPresetStates(),
    "mcp:liveStatus": () => [],
    "mcp:dependents": () => ({ schedules: [], bots: [] }),
    "mcp:launchApprovals": () => [],
    "mcp:toolList": () => [],
    "providers:list": () => [],
  });
  let triggerReopen = () => {};
  function Shell() {
    const [request, setRequest] = React.useState(0);
    triggerReopen = () => setRequest((n) => n + 1);
    return (
      <QueryClientProvider client={createBotTestQueryClient()}>
        <TooltipProvider delayDuration={0}>
          <AppCapabilitiesProvider capabilities={DISABLED_APP_CAPABILITIES}>
            <SettingsOpenContext.Provider value={request}>
              <SettingsPage
                title={pageFor("mcp").title}
                description="Connect tools and services."
                section="mcp"
              >
                <SettingsPageTabs page={pageFor("mcp")} section="mcp" onSelect={() => {}}>
                  <McpSettings />
                </SettingsPageTabs>
              </SettingsPage>
            </SettingsOpenContext.Provider>
          </AppCapabilitiesProvider>
        </TooltipProvider>
      </QueryClientProvider>
    );
  }

  render(<Shell />);
  assert.equal(screen.getAllByRole("heading", { level: 1 }).length, 1);
  assert.ok(screen.getByRole("tablist", { name: "Skills & Connectors" }));

  const tile = await findTile("Files");
  fireEvent.click(tile);

  const detailHeading = await screen.findByRole("heading", { level: 1, name: "Files" });
  assert.equal(screen.getAllByRole("heading", { level: 1 }).length, 1);
  assert.equal(screen.queryByRole("tablist"), null);
  assert.equal(document.activeElement, detailHeading);

  fireEvent.click(screen.getByRole("button", { name: "Back to Connectors" }));
  assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Skills & Connectors");
  assert.ok(screen.getByRole("tablist", { name: "Skills & Connectors" }));
  const restoredTile = await findTile("Files");
  await waitFor(() => assert.equal(document.activeElement, restoredTile));

  fireEvent.click(restoredTile);
  await screen.findByRole("heading", { level: 1, name: "Files" });
  assert.equal(screen.queryByRole("tablist"), null);

  act(() => triggerReopen());
  assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Skills & Connectors");
  assert.ok(screen.getByRole("tablist", { name: "Skills & Connectors" }));
});

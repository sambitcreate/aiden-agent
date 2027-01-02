import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { createDeviceService } from "../../../main/services/devices/device-service.js";
import {
  createLocalDeviceHost,
  defaultLocalDeviceHostDeps,
} from "../../../main/services/devices/local-device-host.js";
import {
  DEVICE_HUB,
  DeviceNodeUnavailableError,
  deviceToolPaths,
} from "../../../main/services/devices/device-toolchain.js";
import { readFileSync } from "node:fs";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { Window } from "happy-dom";
import type { DeviceServiceState, DeviceToolchainState } from "../../shared/devices.js";
import {
  assistantSettingsPages,
  availableSettingsDestinations,
  SETTINGS_DESTINATIONS,
  SETTINGS_SECTIONS,
} from "../../shared/settings-section.js";
import {
  SimulatorSettings,
  SimulatorSettingsView,
  type SimulatorSettingsViewProps,
} from "./simulator-settings.js";

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

function state(extra: Partial<DeviceServiceState> = {}): DeviceServiceState {
  return {
    hostStatus: "needs-consent",
    hostStatuses: { local: { status: "needs-consent" } },
    hosts: [{ id: "local", kind: "local", name: "This Mac", status: "needs-consent" }],
    consent: { streaming: false, agentAccess: false, peerSharing: false },
    devices: [],
    sessions: [],
    toolVersions: { hub: "0.12.0", agent: "0.21.12" },
    ...extra,
  };
}

const EMPTY_TOOLS: DeviceToolchainState = {
  tools: [
    { id: "hub", name: "expo-device-hub", pinned: "0.12.0", installed: [] },
    { id: "agent", name: "agent-device", pinned: "0.21.12", installed: [] },
  ],
};

const noop = () => undefined;
function view(props: Partial<SimulatorSettingsViewProps>) {
  return renderToStaticMarkup(
    <SimulatorSettingsView
      state={state()}
      toolchain={EMPTY_TOOLS}
      pending={null}
      error={null}
      confirming={null}
      onConsent={noop}
      onConfirm={noop}
      onCancelConfirm={noop}
      onPrune={noop}
      onRemove={noop}
      {...props}
    />,
  );
}

function switchFor(html: string, label: string): string {
  const match =
    new RegExp(`<button[^>]*role="switch"[^>]*aria-label="${label}"[^>]*>`, "u").exec(html) ??
    new RegExp(`<button[^>]*aria-label="${label}"[^>]*role="switch"[^>]*>`, "u").exec(html);
  assert.ok(match, `switch ${label}`);
  return match[0];
}

test("Simulator is a settings destination hidden without the devices capability", () => {
  assert.ok((SETTINGS_SECTIONS as readonly string[]).includes("simulator"));
  const destination = SETTINGS_DESTINATIONS.find((entry) => entry.id === "simulator");
  assert.ok(destination?.keywords.includes("ios"));
  // The settings nav and the command palette both filter through this helper.
  const hasSimulator = (devices: boolean) =>
    availableSettingsDestinations({
      computerUse: true,
      devices,
      botComputers: true,
      hooks: true,
      mcpServer: true,
    }).some((entry) => entry.id === "simulator");
  assert.equal(hasSimulator(false), false);
  assert.equal(hasSimulator(true), true);
  assert.match(read("../../main/settings-view.tsx"), /simulator: SimulatorSettings/u);
  // The assistant prompt lists Simulator only when the devices feature is on.
  assert.equal(
    assistantSettingsPages({
      computerUse: true,
      devices: false,
      botComputers: true,
      hooks: true,
      mcpServer: true,
    })
      .join()
      .includes("Simulator"),
    false,
  );
  assert.equal(
    assistantSettingsPages({
      computerUse: true,
      devices: true,
      botComputers: true,
      hooks: true,
      mcpServer: true,
    })
      .join()
      .includes("Simulator"),
    true,
  );
});

test("a build without the devices capability reads nothing and says so", () => {
  const html = renderToStaticMarkup(<SimulatorSettings />);
  assert.match(html, /not available in this build/u);
  assert.doesNotMatch(html, /role="switch"/u);
});

test("before setup only streaming can be turned on, and nothing can be pruned or removed", () => {
  const html = view({});
  assert.doesNotMatch(switchFor(html, "Simulator streaming"), / disabled=""/u);
  assert.match(switchFor(html, "Agent access"), / disabled=""/u);
  assert.match(switchFor(html, "Share with paired Macs"), / disabled=""/u);
  assert.match(html, /Requires simulator streaming/u);
  assert.match(html, /Pinned 0\.12\.0/u);
  assert.match(html, /Pinned 0\.21\.12/u);
  assert.match(html, /Not installed/u);
  assert.match(html, /<button[^>]*disabled=""[^>]*>Prune<\/button>/u);
  assert.match(html, /<button[^>]*disabled=""[^>]*>Remove…<\/button>/u);
});

test("installed helpers show their versions, and stale ones can be pruned", () => {
  const html = view({
    state: state({
      hostStatus: "stopped",
      consent: { streaming: true, agentAccess: false, peerSharing: false },
    }),
    toolchain: {
      tools: [
        { id: "hub", name: "expo-device-hub", pinned: "0.12.0", installed: ["0.11.0", "0.12.0"] },
        { id: "agent", name: "agent-device", pinned: "0.21.12", installed: [] },
      ],
    },
  });
  assert.match(switchFor(html, "Simulator streaming"), /aria-checked="true"/u);
  assert.doesNotMatch(switchFor(html, "Agent access"), / disabled=""/u);
  assert.match(html, /Older versions on disk: 0\.11\.0/u);
  assert.match(html, /Installed/u);
  assert.doesNotMatch(html, /<button[^>]*disabled=""[^>]*>Prune<\/button>/u);
  assert.doesNotMatch(html, /<button[^>]*disabled=""[^>]*>Remove…<\/button>/u);
  assert.match(html, /Starts when you open the Simulator tab/u);
});

test("while one change is pending every control waits, and errors are announced", () => {
  const html = view({
    state: state({
      hostStatus: "installing",
      consent: { streaming: true, agentAccess: false, peerSharing: false },
    }),
    pending: "agentAccess",
    error: "npm was not found.",
  });
  for (const label of ["Simulator streaming", "Agent access", "Share with paired Macs"]) {
    assert.match(switchFor(html, label), / disabled=""/u);
  }
  assert.match(html, /role="alert"[^>]*>npm was not found\./u);
  assert.match(html, /Installing helpers…/u);
});

test("an unavailable Mac explains why, and a missing state is a read in progress", () => {
  assert.match(
    view({
      state: state({
        hostStatus: "unavailable",
        unavailableReason: "Install Xcode to use simulators.",
      }),
    }),
    /Install Xcode/u,
  );
  assert.match(view({ state: null }), /Reading simulator settings…/u);
  assert.match(
    view({ state: null, error: "Could not read." }),
    /role="alert"[^>]*>Could not read\./u,
  );
});

test("downloads and removal each ask before they run", () => {
  const source = read("./simulator-settings.tsx");
  assert.match(
    source,
    /if \(granted && \(kind === "streaming" \|\| kind === "agentAccess"\)\) confirm\(kind\)/u,
  );
  assert.match(source, /confirmVariant="destructive"/u);
  assert.match(source, /onRemove=\{\(\) => confirm\("remove"\)\}/u);
  // Both confirmations stay open, busy, until the work finishes, then return focus to their control.
  assert.equal(source.match(/keepOpenOnConfirm\n\s*returnFocus=\{returnFocus\}/gu)?.length, 2);
  assert.doesNotMatch(source, /setInterval|setTimeout/u, "no background polling");
});

test("sharing with Aiden On The Go is its own switch, off by default and built on streaming", () => {
  const before = view({});
  const off = switchFor(before, "Share with Aiden On The Go");
  assert.match(off, /aria-checked="false"/u);
  assert.match(off, / disabled=""/u);

  const streaming = view({
    state: state({
      hostStatus: "ready",
      consent: { streaming: true, agentAccess: false, peerSharing: true },
    }),
  });
  // Sharing with paired Macs never implies sharing with phones.
  assert.match(switchFor(streaming, "Share with paired Macs"), /aria-checked="true"/u);
  const available = switchFor(streaming, "Share with Aiden On The Go");
  assert.match(available, /aria-checked="false"/u);
  assert.doesNotMatch(available, / disabled=""/u);
  assert.match(streaming, /can’t change simulator settings/u);

  const shared = view({
    state: state({
      hostStatus: "ready",
      consent: { streaming: true, agentAccess: false, peerSharing: false, mobileSharing: true },
    }),
  });
  assert.match(switchFor(shared, "Share with Aiden On The Go"), /aria-checked="true"/u);
  assert.match(switchFor(shared, "Share with paired Macs"), /aria-checked="false"/u);
});

test("Settings offers Retry for the real service's missing-Node setup error and keeps consent", async () => {
  const baseDir = await mkdtemp(path.join(tmpdir(), "aiden-settings-node-"));
  let hasNode = false;
  const deps = defaultLocalDeviceHostDeps({
    baseDir,
    platform: "darwin",
    env: { HOME: baseDir },
    resolveNodePath: async () => {
      if (!hasNode) throw new DeviceNodeUnavailableError();
      return process.execPath;
    },
    resolveNpmRunner: async () => {
      throw new Error("No download expected");
    },
  });
  deps.runCommand = async (_command, args) => ({
    code: 0,
    stderr: "",
    stdout: args.includes("list") ? '{"devices":{}}' : "usage: simctl",
  });
  deps.pathExists = async () => false;
  deps.realPath = async () => null;
  const service = createDeviceService({
    baseDir,
    host: createLocalDeviceHost(deps),
    startProxy: async () => {
      throw new Error("No viewer was opened");
    },
    fetch: async () => {
      throw new Error("No Android SDK was found");
    },
  });
  try {
    const failed = await service.grantConsent("streaming");
    assert.equal(failed.consent.streaming, true);
    assert.equal(failed.hostStatus, "error");
    const html = view({ state: failed, onRetry: () => {}, retrying: null });
    assert.match(html, /Simulator helpers require Node.js 22 or newer/u);
    const retry = /<button[^>]*aria-label="Retry This Mac"[^>]*>/u.exec(html);
    assert.ok(retry, "the same Settings page must expose recovery");
    assert.doesNotMatch(retry[0], /\sdisabled(?:=|[\s>])/u);
    // Install a fixture locally, then exercise the action behind Settings Retry.
    const tool = deviceToolPaths(baseDir, DEVICE_HUB);
    await mkdir(path.dirname(tool.entryPath), { recursive: true });
    await writeFile(tool.sentinel, `${DEVICE_HUB.version}\n`);
    await writeFile(
      tool.entryPath,
      `import { createServer } from 'node:http'; createServer((req,res)=>res.end('{}')).listen(Number(process.argv[process.argv.indexOf('--port')+1]),'127.0.0.1');`,
    );
    hasNode = true;
    const recovered = await service.startHost("local");
    assert.equal(recovered.hostStatus, "ready");
    assert.equal(recovered.consent.streaming, true);
  } finally {
    await service.stop();
    await rm(baseDir, { recursive: true, force: true });
  }
});

test("helper tools fold away when current, and open with the update state when one is waiting", () => {
  const parse = (markup: string) => {
    const { document } = new Window();
    document.body.innerHTML = markup;
    return document;
  };
  const tools = (installed: string[]): DeviceToolchainState => ({
    tools: [{ id: "hub", name: "expo-device-hub", pinned: "0.12.0", installed }],
  });
  const hostTools = (installedVersions: string[]) => ({
    hub: { requiredVersion: "0.12.0", installedVersions, runningVersion: null },
    agent: { requiredVersion: "0.21.12", installedVersions: [], runningVersion: null },
  });
  const local = (installedVersions: string[]) =>
    state({
      hosts: [
        {
          id: "local",
          kind: "local",
          name: "This Mac",
          status: "ready",
          tools: hostTools(installedVersions),
        },
      ],
    });

  const current = parse(view({ state: local(["0.12.0"]), toolchain: tools(["0.12.0"]) }));
  const foldTrigger = current.querySelector("button[aria-expanded]")!;
  const fold = foldTrigger.closest("[data-state]")!;
  assert.equal(foldTrigger.getAttribute("aria-expanded"), "false");
  assert.match(foldTrigger.textContent ?? "", /Up to date.*1 pinned package installed/u);

  const outdated = parse(view({ state: local(["0.11.0"]), toolchain: tools(["0.11.0"]) }));
  const openTrigger = outdated.querySelector("button[aria-expanded]")!;
  assert.equal(openTrigger.getAttribute("aria-expanded"), "true");
  assert.match(openTrigger.textContent ?? "", /Update available.*Older versions installed/u);

  // Removing the helpers is destructive, so it never hides inside the fold.
  assert.equal(fold.textContent?.includes("Remove installed tools"), false);
  assert.equal(current.body.textContent?.includes("Remove installed tools"), true);
});

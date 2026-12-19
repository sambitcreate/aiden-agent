import assert from "node:assert/strict";
import test from "node:test";
import { AppProposalService, type StoredAppProposal } from "./app-proposals/service.js";
import { createAidenSystemProposalsTool } from "./system-proposals-tool.js";
import type { AppProposalRef } from "../../renderer/shared/app-proposals.js";

test("aiden_system_proposals creates digest-pinned cards for spending, shortcuts, web search, and updates", async () => {
  let stored: StoredAppProposal[] = [];
  const proposals = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });
  const presented: AppProposalRef[] = [];

  const webSearchState: {
    visible: boolean;
    adapterAvailable: boolean;
    hasCredential: boolean;
    currentEndpoint?: string;
  } = { visible: true, adapterAvailable: true, hasCredential: false };
  const webSearchStatus: {
    enabled: boolean;
    mode: string;
    selectedProvider?: string;
    configuredProviders: string[];
  } = { enabled: true, mode: "automatic", configuredProviders: ["exa"] };
  const tool = createAidenSystemProposalsTool({
    chatId: "chat-1",
    workspaceId: "ws-1",
    createProposal: (input) => proposals.create(input),
    present: (ref) => presented.push(ref),
    port: {
      getSpendingLimits: async () => ({ chatUsd: 5 }),
      getStatus: async () => ({
        spendingLimits: { chatUsd: 5 },
        globalShortcuts: [
          {
            commandId: "quickChat.toggle",
            title: "Toggle Quick Chat",
            binding: "Command+Shift+Space",
            state: "active",
          },
        ],
        webSearch: { ...webSearchStatus },
        appUpdate: {
          supported: true,
          status: "ready",
          version: "0.74.0",
          currentVersion: "0.73.0",
        },
      }),
      previewShortcutMutation: async (m) => ({
        normalizedBinding: "binding" in m ? m.binding : null,
        commandTitle: "Toggle Quick Chat",
        isGlobal: true,
        ...("replace" in m && m.replace ? { displacedCommands: ["Focus composer"] } : {}),
      }),
      getWebSearchProviderState: async () => webSearchState,
      checkAppUpdate: async () => ({
        supported: true,
        status: "ready",
        version: "0.74.0",
        currentVersion: "0.73.0",
        canInstallNow: true,
      }),
    },
  });

  // No-op spending limit proposal is rejected.
  await assert.rejects(
    tool.execute("sys-noop", { action: "propose_spending_limit" }, undefined, undefined),
    /at least one spending limit/u,
  );

  // Spending limit card is remote-capable.
  const spendOut = JSON.parse(
    (
      (
        await tool.execute(
          "sys1",
          { action: "propose_spending_limit", chatUsd: 10, botMonthUsd: 50, monthStartDay: 1 },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const spendView = await proposals.get(spendOut.proposalId);
  assert.equal(spendView?.kind, "system.spending");
  assert.equal(spendView?.remoteSupported, true);

  // Shortcut card is host-only, rejects unknown commandIds, and surfaces displaced conflicts.
  await assert.rejects(
    tool.execute(
      "sys-bad-cmd",
      { action: "propose_shortcut", commandId: "not.a.command", binding: "Command+J" },
      undefined,
      undefined,
    ),
    /Unknown shortcut command/u,
  );
  const scOut = JSON.parse(
    (
      (
        await tool.execute(
          "sys2",
          {
            action: "propose_shortcut",
            commandId: "quickChat.toggle",
            binding: "Command+Alt+K",
            replaceConflict: true,
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const scView = await proposals.get(scOut.proposalId);
  assert.equal(scView?.kind, "system.shortcut");
  assert.equal(scView?.remoteSupported, false);
  assert.ok(scView?.warnings?.some((w) => w.includes("Focus composer")));

  // Web search rejects endpoint without provider, non-endpoint provider, and credential smuggling.
  await assert.rejects(
    tool.execute(
      "sys-no-prov",
      { action: "propose_web_search_config", endpoint: "https://search.example.com" },
      undefined,
      undefined,
    ),
    /Specify providerId/u,
  );
  await assert.rejects(
    tool.execute(
      "sys-bad-ep-prov",
      {
        action: "propose_web_search_config",
        providerId: "brave",
        endpoint: "https://search.example.com",
      },
      undefined,
      undefined,
    ),
    /does not accept a custom endpoint/u,
  );
  await assert.rejects(
    tool.execute(
      "sys-bad-url",
      {
        action: "propose_web_search_config",
        providerId: "searxng",
        endpoint: "https://user:secret@search.example.com",
      },
      undefined,
      undefined,
    ),
    /Do not embed API keys/u,
  );
  // Custom endpoint keeps card host-only (`remoteSupported: false`).
  const epOut = JSON.parse(
    (
      (
        await tool.execute(
          "sys-ep",
          {
            action: "propose_web_search_config",
            providerId: "searxng",
            endpoint: "http://192.168.1.50:8080",
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const epView = await proposals.get(epOut.proposalId);
  assert.equal(epView?.remoteSupported, false);
  assert.ok(epView?.warnings?.some((w) => w.includes("unencrypted")));

  const wsOut = JSON.parse(
    (
      (
        await tool.execute(
          "sys3",
          {
            action: "propose_web_search_config",
            providerId: "brave",
            setActiveProvider: true,
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const wsView = await proposals.get(wsOut.proposalId);
  assert.equal(wsView?.kind, "system.web_search");
  assert.equal(wsView?.remoteSupported, true);
  assert.equal(wsView?.secretFields?.[0]?.key, "apiKey");
  assert.equal(wsView?.secretFields?.[0]?.required, true);

  // A saved key is bound to its endpoint, so moving the endpoint asks for a new one.
  webSearchState.hasCredential = true;
  webSearchState.currentEndpoint = "http://192.168.1.50:8080";
  const movedOut = JSON.parse(
    (
      (
        await tool.execute(
          "sys-moved",
          {
            action: "propose_web_search_config",
            providerId: "searxng",
            endpoint: "https://search.example.com",
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const movedView = await proposals.get(movedOut.proposalId);
  assert.ok(movedView?.warnings?.some((w) => w.includes("saved API key")));

  // Re-keying a provider that already has a custom endpoint (without passing a new endpoint) stays host-only.
  const rekeyExistingCustomOut = JSON.parse(
    (
      (
        await tool.execute(
          "sys-rekey-custom",
          {
            action: "propose_web_search_config",
            providerId: "firecrawl",
            requestApiKey: true,
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const rekeyExistingCustomView = await proposals.get(rekeyExistingCustomOut.proposalId);
  assert.equal(rekeyExistingCustomView?.kind, "system.web_search");
  assert.equal(rekeyExistingCustomView?.remoteSupported, false);
  assert.equal(rekeyExistingCustomView?.secretFields?.[0]?.key, "apiKey");

  // Provider-less enablement-only proposal also stays host-only when the active route points at a custom endpoint.
  webSearchStatus.mode = "fixed";
  webSearchStatus.selectedProvider = "firecrawl";
  const enableOnlyCustomOut = JSON.parse(
    (
      (
        await tool.execute(
          "sys-enable-only-custom",
          {
            action: "propose_web_search_config",
            webSearchEnabled: true,
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const enableOnlyCustomView = await proposals.get(enableOnlyCustomOut.proposalId);
  assert.equal(enableOnlyCustomView?.kind, "system.web_search");
  assert.equal(enableOnlyCustomView?.remoteSupported, false);
  webSearchStatus.mode = "automatic";
  webSearchStatus.selectedProvider = undefined;
  webSearchState.hasCredential = false;
  webSearchState.currentEndpoint = undefined;

  // Ready update presents a host-only restart card.
  const updOut = JSON.parse(
    (
      (
        await tool.execute(
          "sys4",
          { action: "check_app_update", triggerCheck: false },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  assert.equal(updOut.status, "proposal_shown");
  const updView = await proposals.get(updOut.proposalId);
  assert.equal(updView?.kind, "system.update_restart");
  assert.equal(updView?.remoteSupported, false);
  assert.equal(presented.length, 8);
});

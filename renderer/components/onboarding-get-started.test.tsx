import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, beforeEach, test } from "node:test";
import * as React from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import { createChatDraft, discardChatDraft } from "../lib/chat-draft";
import { NewChatActionsProvider } from "../lib/new-chat-actions";
import {
  dismissGetStarted,
  isGetStartedDismissed,
  resetGetStartedDismissed,
} from "../lib/onboarding-state";
import { queryKeys } from "../lib/queries";
import { WorkspaceProvider } from "../lib/workspace-context";
import { installBotTestIpc } from "../main/bots/test-dom";
import { botFixture } from "../main/bots/test-fixtures";
import { createBotTestQueryClient, mountWithBotRouter } from "../main/bots/test-providers";
import { ChatPane } from "../main/chat-pane";
import { EnvironmentPanelProvider } from "./environment-panel";
import { OnboardingGetStartedStrip } from "./onboarding-get-started";
import { AboutSettings } from "./settings/about-settings";
import { WorkspaceTerminalProvider } from "./terminal-drawer";
import { TooltipProvider } from "./ui";

beforeEach(() => {
  localStorage.clear();
});

afterEach(() => {
  cleanup();
  localStorage.clear();
});

function mountStrip({
  botsCapability = true,
  platform = "darwin",
  onOpenFolder = () => {},
  onOpenBotChat = () => {},
  ipcOverrides = {},
}: {
  botsCapability?: boolean;
  platform?: "darwin" | "linux";
  onOpenFolder?(): void | Promise<void>;
  onOpenBotChat?(botId: string): void;
  ipcOverrides?: Record<string, (...args: unknown[]) => unknown>;
} = {}) {
  const calls = installBotTestIpc({
    "bots:createFromPreset": async () => ({
      bot: botFixture({ id: "bot-chief", name: "Chief of Staff" }),
      created: true,
    }),
    ...ipcOverrides,
  });
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <AppCapabilitiesProvider
        capabilities={{
          ...DISABLED_APP_CAPABILITIES,
          platform,
          bots: botsCapability,
          computerUse: platform === "darwin",
          botComputers: platform === "darwin" && botsCapability,
        }}
      >
        <OnboardingGetStartedStrip
          onOpenFolder={onOpenFolder}
          onOpenBotChat={onOpenBotChat}
        />
      </AppCapabilitiesProvider>
    </QueryClientProvider>,
  );
  return calls;
}

test("Get started strip renders Open folder, Try a Bot when supported, Explore capabilities, and Dismiss", () => {
  let folderClicks = 0;
  mountStrip({
    botsCapability: true,
    onOpenFolder: () => {
      folderClicks += 1;
    },
  });

  const strip = screen.getByRole("region", { name: "Get started" });
  assert.ok(strip.hasAttribute("data-get-started-strip"));
  fireEvent.click(within(strip).getByRole("button", { name: "Open folder" }));
  assert.equal(folderClicks, 1);
  assert.ok(within(strip).getByRole("button", { name: "Try a Bot" }));
  assert.ok(within(strip).getByRole("button", { name: "Explore capabilities" }));
  assert.ok(within(strip).getByRole("button", { name: "Dismiss get started" }));
});

test("Get started strip omits Try a Bot when the Bots capability is off", () => {
  mountStrip({ botsCapability: false });
  const strip = screen.getByRole("region", { name: "Get started" });
  assert.equal(within(strip).queryByRole("button", { name: "Try a Bot" }), null);
  assert.ok(within(strip).getByRole("button", { name: "Open folder" }));
  assert.ok(within(strip).getByRole("button", { name: "Explore capabilities" }));
});

test("Explore capabilities opens the searchable, filterable Capability Studio dialog with platform-accurate shortcuts", async () => {
  mountStrip({ platform: "linux", botsCapability: false });
  fireEvent.click(screen.getByRole("button", { name: "Explore capabilities" }));

  const dialog = await screen.findByRole("dialog", { name: "Capabilities" });
  assert.ok(
    within(dialog).getByText(
      "Explore what Aiden can do across your workspace, models, and automations.",
    ),
  );

  // Unavailable macOS/Bot features are filtered out on Linux without Bots.
  assert.equal(dialog.querySelector('[data-onboarding-feature="computerUse"]'), null);
  assert.equal(dialog.querySelector('[data-onboarding-feature="bots"]'), null);
  assert.equal(dialog.querySelector('[data-onboarding-feature="botComputers"]'), null);

  // Command palette tile renders Linux shortcuts.
  const commandTile = dialog.querySelector('[data-onboarding-feature="commands"]');
  assert.ok(commandTile?.textContent?.includes("Ctrl+K"));

  // Category buttons filter sections and update aria-pressed.
  const allButton = within(dialog).getByRole("button", { name: "All" });
  const extendButton = within(dialog).getByRole("button", { name: "Choose and extend" });
  assert.equal(allButton.getAttribute("aria-pressed"), "true");
  assert.equal(extendButton.getAttribute("aria-pressed"), "false");

  fireEvent.click(extendButton);
  assert.equal(allButton.getAttribute("aria-pressed"), "false");
  assert.equal(extendButton.getAttribute("aria-pressed"), "true");
  assert.ok(within(dialog).getByRole("heading", { name: "Choose and extend" }));
  assert.equal(within(dialog).queryByRole("heading", { name: "Build in your workspace" }), null);

  // Search filters within the active group and reports empty matches gracefully.
  const searchInput = within(dialog).getByRole("textbox", { name: "Search capabilities" });
  fireEvent.change(searchInput, { target: { value: "Exa" } });
  assert.equal(dialog.querySelectorAll("[data-onboarding-feature]").length, 1);
  assert.ok(dialog.querySelector('[data-onboarding-feature="webSearch"]'));

  fireEvent.change(searchInput, { target: { value: "nonexistent capability xyz" } });
  assert.ok(within(dialog).getByText("No capabilities match your search."));
});

test("Try a Bot opens StarterBotsDialog and starting a preset closes the dialog and opens the Bot chat", async () => {
  const openedBots: string[] = [];
  const calls = mountStrip({
    botsCapability: true,
    onOpenBotChat: (botId) => openedBots.push(botId),
  });

  fireEvent.click(screen.getByRole("button", { name: "Try a Bot" }));
  const dialog = await screen.findByRole("dialog", { name: "Meet your first Bot" });
  assert.ok(
    within(dialog).getByText("Bots hand you the steps only you should do, and follow rules you set."),
  );

  const starters = within(dialog).getByRole("list", { name: "Starter Bots" });
  fireEvent.click(within(starters).getAllByRole("button", { name: "Start chat" })[0]!);

  await waitFor(() => assert.deepEqual(openedBots, ["bot-chief"]));
  assert.equal(calls.filter((call) => call.channel === "bots:createFromPreset").length, 1);
  await waitFor(() => assert.equal(screen.queryByRole("dialog", { name: "Meet your first Bot" }), null));
});

test("StarterBotsDialog deduplicates rapid Start chat clicks and stays open on failure so the user can retry", async () => {
  const openedBots: string[] = [];
  let shouldFail = true;
  const calls = mountStrip({
    botsCapability: true,
    onOpenBotChat: (botId) => openedBots.push(botId),
    ipcOverrides: {
      "bots:createFromPreset": async () => {
        await new Promise((resolve) => setTimeout(resolve, 25));
        if (shouldFail) {
          throw new Error("Bots are open in another Aiden window.");
        }
        return {
          bot: botFixture({ id: "bot-chief", name: "Chief of Staff" }),
          created: true,
        };
      },
    },
  });

  fireEvent.click(screen.getByRole("button", { name: "Try a Bot" }));
  const dialog = await screen.findByRole("dialog", { name: "Meet your first Bot" });
  const starters = within(dialog).getByRole("list", { name: "Starter Bots" });
  const startButton = within(starters).getAllByRole("button", { name: "Start chat" })[0]!;

  // Rapid double-click while createFromPreset is in flight sends only one IPC call.
  fireEvent.click(startButton);
  fireEvent.click(startButton);
  await waitFor(() =>
    assert.equal(calls.filter((call) => call.channel === "bots:createFromPreset").length, 1),
  );
  await waitFor(() => assert.equal(startButton.hasAttribute("disabled"), false));
  assert.ok(screen.getByRole("dialog", { name: "Meet your first Bot" }));
  assert.deepEqual(openedBots, []);

  // Retrying once the error clears creates the Bot and closes the dialog.
  shouldFail = false;
  fireEvent.click(within(starters).getAllByRole("button", { name: "Start chat" })[0]!);
  await waitFor(() => assert.deepEqual(openedBots, ["bot-chief"]));
  assert.equal(calls.filter((call) => call.channel === "bots:createFromPreset").length, 2);
  await waitFor(() =>
    assert.equal(screen.queryByRole("dialog", { name: "Meet your first Bot" }), null),
  );
});

test("dismissing Get started hides all mounted strips immediately and reopening onboarding from About restores them", async () => {
  installBotTestIpc({
    "app:getInfo": async () => ({
      name: "Aiden Agent",
      version: "1.0.0",
      environment: "development",
    }),
    "app:setOnboardingOutcome": async () => ({
      version: 2,
      outcome: "incomplete",
      lastSatisfiedStep: "none",
      profileReady: false,
      providerReady: false,
    }),
    "appUpdates:getSnapshot": async () => ({
      status: "idle",
      version: null,
      percent: null,
      transferred: null,
      total: null,
      error: null,
    }),
  });

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <AppCapabilitiesProvider capabilities={{ ...DISABLED_APP_CAPABILITIES, bots: true }}>
        <OnboardingGetStartedStrip onOpenFolder={() => {}} onOpenBotChat={() => {}} />
        <OnboardingGetStartedStrip onOpenFolder={() => {}} onOpenBotChat={() => {}} />
        <AboutSettings />
      </AppCapabilitiesProvider>
    </QueryClientProvider>,
  );

  assert.equal(screen.getAllByRole("region", { name: "Get started" }).length, 2);
  fireEvent.click(screen.getAllByRole("button", { name: "Dismiss get started" })[0]!);
  assert.equal(isGetStartedDismissed(), true);
  assert.equal(screen.queryByRole("region", { name: "Get started" }), null);

  // Reopening onboarding from AboutSettings restores the strip state.
  fireEvent.click(screen.getByRole("button", { name: "Show onboarding" }));
  await waitFor(() => assert.equal(isGetStartedDismissed(), false));
  assert.equal(screen.getAllByRole("region", { name: "Get started" }).length, 2);

  // Direct reset helper also syncs safely.
  fireEvent.click(screen.getAllByRole("button", { name: "Dismiss get started" })[0]!);
  assert.equal(screen.queryByRole("region", { name: "Get started" }), null);
  act(() => {
    resetGetStartedDismissed();
  });
  await waitFor(() => assert.equal(screen.getAllByRole("region", { name: "Get started" }).length, 2));
});

test("confirming Reset & restart in AboutSettings clears get started dismissal before restarting", async () => {
  let resetCalls = 0;
  installBotTestIpc({
    "app:getInfo": async () => ({
      name: "Aiden Agent",
      version: "1.0.0",
      environment: "development",
    }),
    "app:resetOnboarding": async () => {
      assert.equal(isGetStartedDismissed(), false, "dismissal cleared before app:resetOnboarding");
      resetCalls += 1;
      return true;
    },
    "appUpdates:getSnapshot": async () => ({
      status: "idle",
      version: null,
      percent: null,
      transferred: null,
      total: null,
      error: null,
    }),
  });

  dismissGetStarted();
  assert.equal(isGetStartedDismissed(), true);

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <AppCapabilitiesProvider capabilities={DISABLED_APP_CAPABILITIES}>
        <AboutSettings />
      </AppCapabilitiesProvider>
    </QueryClientProvider>,
  );

  fireEvent.click(screen.getByRole("button", { name: "Reset and restart…" }));
  const confirmDialog = await screen.findByRole("alertdialog", {
    name: "Reset profile, providers and preferences?",
  });
  fireEvent.click(within(confirmDialog).getByRole("button", { name: "Reset & restart" }));

  await waitFor(() => assert.equal(resetCalls, 1));
  assert.equal(isGetStartedDismissed(), false);
});

test("ChatPane shows Get started only on empty new drafts after onboarding is completed or deferred, and wires Open folder", async () => {
  let onboardingOutcome: "incomplete" | "completed" | "deferred" = "deferred";
  const openedWorkspaceIds: string[] = [];
  const draftId = "00000000-0000-4000-8000-000000000099";
  let setChatId: ((nextId: string) => void) | null = null;
  createChatDraft("ws-initial", draftId);

  function RoutedChatSubject() {
    const [chatId, updateChatId] = React.useState(draftId);
    setChatId = updateChatId;
    return (
      <TooltipProvider>
        <WorkspaceProvider>
          <WorkspaceTerminalProvider>
            <EnvironmentPanelProvider>
              <NewChatActionsProvider
                value={{
                  openNewChatIn: async (workspaceId) => {
                    openedWorkspaceIds.push(workspaceId);
                  },
                  openFolderForNewChat: async () => {},
                  cloneRepositoryForNewChat: async () => {},
                }}
              >
                <ChatPane chatId={chatId} />
              </NewChatActionsProvider>
            </EnvironmentPanelProvider>
          </WorkspaceTerminalProvider>
        </WorkspaceProvider>
      </TooltipProvider>
    );
  }

  try {
    installBotTestIpc({
      "chats:get": (id) => ({
        chat: {
          id: String(id),
          title: "Saved chat",
          messages: [{ id: "m-1", role: "user", content: "Hello", createdAt: 1 }],
          createdAt: 1,
          updatedAt: 1,
        },
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      }),
      "chats:list": () => [],
      "chats:markRead": () => true,
      "chats:activitySnapshot": () => null,
      "chats:todoSnapshot": () => null,
      "chats:contextPressure": () => null,
      "workspaces:list": () => [
        {
          id: "ws-initial",
          name: "Initial",
          folderPath: "/tmp/initial",
          permission: "ask",
          createdAt: 1,
          updatedAt: 1,
        },
      ],
      "workspaces:createFromFolder": async () => ({
        id: "ws-picked",
        name: "Picked Project",
        folderPath: "/tmp/picked",
        permission: "ask",
        createdAt: 2,
        updatedAt: 2,
      }),
      "workspaces:folderPresence": () => ({ presence: "present" }),
      "workspaces:externalEditors": () => [],
      "providers:list": () => [],
      "pullRequests:list": () => [],
      "pullRequests:pending": () => [],
      "pullRequests:current": () => null,
      "remote:getPendingApproval": () => null,
      "remote:getPendingQuestion": () => null,
      "settings:get": () => ({
        onboarding: {
          version: 2,
          outcome: onboardingOutcome,
          lastSatisfiedStep: "provider",
          profileReady: true,
          providerReady: false,
        },
      }),
      "shortcut:get": () => null,
      "tts:status": () => null,
      "app:renderer-ready": () => null,
      "browser:link-preference": () => "ask",
    });

    const { queryClient } = await mountWithBotRouter(<RoutedChatSubject />, {
      initialPath: "/",
      capabilities: { ...DISABLED_APP_CAPABILITIES, bots: true },
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });

    const strip = document.querySelector<HTMLElement>("[data-get-started-strip]");
    assert.ok(strip, "empty draft after deferred onboarding renders Get started strip");
    await act(async () => {
      fireEvent.click(within(strip).getByRole("button", { name: "Open folder" }));
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.deepEqual(openedWorkspaceIds, ["ws-picked"]);

    // Incomplete onboarding suppresses Get started on drafts.
    onboardingOutcome = "incomplete";
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: queryKeys.settings });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.equal(document.querySelector("[data-get-started-strip]"), null);

    // Completed onboarding shows Get started on empty drafts, but never on persisted chats.
    onboardingOutcome = "completed";
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: queryKeys.settings });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.ok(document.querySelector("[data-get-started-strip]"));

    await act(async () => {
      setChatId?.("persisted-chat-1");
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.equal(document.querySelector("[data-get-started-strip]"), null);
  } finally {
    cleanup();
    discardChatDraft(draftId);
  }
});

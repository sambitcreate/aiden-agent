// Guards the chat-switch rendering contract. Switching chats used to remount the
// whole pane, which threw away ScrollArea's measured chrome and scroll position
// and read as blank -> overlapping -> snap. These assertions keep the transition
// state-driven instead of mount-driven.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import { emitBotTestNotification, installBotTestIpc } from "./bots/test-dom";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { Outlet, RouterProvider } from "@tanstack/react-router";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  hydrateBootstrapInitialChat,
  installAppendedChatSnapshot,
  markChatRecentlyPromoted,
  queryKeys,
  upsertCreatedWorkspaceInCache,
} from "../lib/queries.js";
import { LOCAL_CHAT_WINDOW_PAGE_SIZE } from "../lib/chat-window.js";
import { loadOlderLocalWindow } from "../lib/chat-window-paging.js";
import { applyChatTurnSettlement } from "../lib/chat-settlement.js";
import {
  isDetachedLifecycleChatDraining,
  subscribeChatReadReconciliations,
} from "../lib/chat-terminal-sync.js";
import {
  APP_BOOTSTRAP_CHAT_WINDOW_LIMIT,
  type AppBootstrapChatRead,
} from "../shared/app-bootstrap.js";
import { createChatDraft, discardChatDraft } from "../lib/chat-draft";
import { notifyPendingChatHandoff } from "../lib/chat-handoff-bridge";
import type { Chat, ChatMessage, Workspace } from "../lib/types.js";
import { WorkspaceProvider } from "../lib/workspace-context";
import { WorkspaceTerminalProvider } from "../components/terminal-drawer";
import { EnvironmentPanelProvider } from "../components/environment-panel";
import { CommandSystemProvider, useCommandActions } from "../lib/command-system";
import { TooltipProvider } from "../components/ui";
import { RoutedBotPanelProvider } from "./bots/bot-panel-context";
import { cacheAppearance } from "../lib/appearance-runtime";
import { createDefaultAppearanceConfig } from "../shared/appearance";

function source(relativePath: string): string {
  return readFileSync(new URL(relativePath, import.meta.url), "utf8");
}

function between(value: string, start: string, end: string): string {
  const startIndex = value.indexOf(start);
  const endIndex = value.indexOf(end, startIndex + start.length);
  assert.notEqual(startIndex, -1, `Missing ${start}`);
  assert.notEqual(endIndex, -1, `Missing ${end}`);
  return value.slice(startIndex, endIndex);
}

function chatReadResponse(id: string) {
  return {
    chat: {
      id,
      title: `Chat ${id}`,
      messages: [
        { id: `message-${id}`, role: "user", content: `Hello from chat ${id}`, createdAt: 1 },
      ],
      createdAt: 1,
      updatedAt: 1,
    },
    imageArtifactRecoveryPending: false,
    imageArtifactRecoveryUnavailable: false,
    reconciliation: null,
  };
}

let mountedCommands: ReturnType<typeof useCommandActions> | null = null;

function CommandProbe() {
  mountedCommands = useCommandActions();
  return null;
}

/** Mounts the real routed ChatPane at `/chat/<chatId>` behind the fake IPC bridge. */
async function mountRoutedChatPane(
  chatId: string,
  handlers: Record<string, (...args: unknown[]) => unknown> = {},
) {
  // The app router is a module singleton whose scroll restoration reads these
  // window globals while it is created, so load it after exposing them.
  const globals = globalThis as Record<string, unknown>;
  const win = window as unknown as Record<string, unknown>;
  globals.history = win.history;
  globals.location = win.location;
  for (const key of ["addEventListener", "removeEventListener", "dispatchEvent"]) {
    globals[key] = (win[key] as (...args: unknown[]) => unknown).bind(window);
  }
  const { router, queryClient } = await import("./router");
  // Prevent TanStack Query's default 5-minute GC timer from keeping the test process alive after cleanup.
  queryClient.setDefaultOptions({
    ...queryClient.getDefaultOptions(),
    queries: {
      ...queryClient.getDefaultOptions().queries,
      gcTime: Number.POSITIVE_INFINITY,
    },
  });

  installBotTestIpc({
    "settings:get": () => null,
    "app:renderer-ready": () => null,
    "shortcut:get": () => null,
    "chats:get": (id) => chatReadResponse(String(id)),
    "chats:list": () => [],
    "chats:markRead": () => true,
    "chats:activitySnapshot": () => null,
    "chats:todoSnapshot": () => null,
    "chats:contextPressure": () => null,
    "workspaces:list": () => [],
    "workspaces:externalEditors": () => [],
    "providers:list": () => [],
    "pullRequests:list": () => [],
    "pullRequests:pending": () => [],
    "pullRequests:current": () => null,
    "remote:runtimeLoaded": () => false,
    "remote:getPendingApproval": () => null,
    "remote:getPendingQuestion": () => null,
    "tts:status": () => null,
    ...handlers,
  });

  // Keep the real chat route (the component that decides ChatPane's key) and
  // swap only the app shell around it for the providers ChatPane reads.
  const routes = router.routesById as unknown as Record<
    string,
    { options: { component?: unknown } }
  >;
  routes.__root__.options.component = function ChatPaneProviders() {
    return (
      <WorkspaceProvider>
        <WorkspaceTerminalProvider>
          <EnvironmentPanelProvider>
            <RoutedBotPanelProvider>
              <CommandSystemProvider>
                <Outlet />
                <CommandProbe />
              </CommandSystemProvider>
            </RoutedBotPanelProvider>
          </EnvironmentPanelProvider>
        </WorkspaceTerminalProvider>
      </WorkspaceProvider>
    );
  };
  routes["/chatLayout"].options.component = Outlet;

  router.history.push(`/chat/${chatId}`);
  await act(async () => {
    render(
      <QueryClientProvider client={queryClient}>
        <TooltipProvider>
          <RouterProvider router={router} />
        </TooltipProvider>
      </QueryClientProvider>,
    );
  });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  return { router, queryClient };
}

test("question countdown stays singular across chat updates and is removed after answering", async () => {
  let prompt = {
    version: 1 as const,
    promptId: "question-1",
    streamId: "stream-question-1",
    toolCallId: "call-question-1",
    source: "remote" as const,
    expiresAt: new Date(Date.now() + 180_000).toISOString(),
    questions: [
      {
        header: "URL",
        question: "Where should the monitor connect?",
        multiSelect: false,
        options: [{ label: "Set later", description: "Use a placeholder for now." }],
      },
    ],
  };
  let answers = 0;
  const { queryClient } = await mountRoutedChatPane("chat-a", {
    "remote:runtimeLoaded": () => true,
    "remote:getPendingQuestion": () => ({ ...prompt }),
    "remote:respondQuestionFromHost": () => {
      answers += 1;
      return { status: "answered" };
    },
  });
  const countdowns = () => screen.queryAllByText(/Aiden continues on its own in /u);
  const refreshQuestion = async () => {
    await act(async () => {
      emitBotTestNotification("remote:approval-changed", { chatId: "chat-a" });
    });
  };
  try {
    await waitFor(() => assert.equal(countdowns().length, 1));
    const answer = screen.getByRole("button", { name: /Set later/u });
    await act(async () => {
      fireEvent.click(answer);
    });
    for (let update = 0; update < 6; update += 1) {
      await refreshQuestion();
      assert.equal(countdowns().length, 1, "A chat update must not append another countdown");
      assert.ok(screen.getByRole("button", { name: /Set later/u }) === answer);
      assert.equal(
        answer.getAttribute("aria-pressed"),
        "true",
        "Updates preserve the selected answer",
      );
    }
    await act(async () => {
      fireEvent.keyDown(answer, { key: "Enter", metaKey: true });
    });
    await waitFor(() => assert.equal(answers, 1));
    assert.equal(countdowns().length, 0, "Answering removes every countdown");
    assert.ok(screen.queryByRole("button", { name: "Close questionnaire" }) === null);

    prompt = { ...prompt, promptId: "question-2", toolCallId: "call-question-2" };
    await refreshQuestion();
    assert.equal(countdowns().length, 1, "A later question starts with one countdown");
    const nextAnswer = screen.getByRole("button", { name: /Set later/u });
    assert.equal(
      nextAnswer.getAttribute("aria-pressed"),
      "false",
      "A new prompt resets the selection",
    );
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: /Type your own answer/u }));
    });
    const customAnswer = screen.getByRole("textbox", {
      name: /Custom answer for/u,
    }) as HTMLTextAreaElement;
    await act(async () => {
      fireEvent.change(customAnswer, { target: { value: "https://monitor.local" } });
    });
    await refreshQuestion();
    assert.equal(countdowns().length, 1);
    assert.ok(screen.getByRole("textbox", { name: /Custom answer for/u }) === customAnswer);
    assert.equal(
      customAnswer.value,
      "https://monitor.local",
      "Updates preserve a typed custom answer",
    );

    prompt = { ...prompt, promptId: "question-3", toolCallId: "call-question-3" };
    await refreshQuestion();
    assert.equal(countdowns().length, 1, "Replacing an open prompt removes the old countdown");
    assert.ok(!customAnswer.isConnected, "A replacement prompt does not inherit the custom draft");
    assert.equal(
      screen.getByRole("button", { name: /Set later/u }).getAttribute("aria-pressed"),
      "false",
    );
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Close questionnaire" }));
    });
    await waitFor(() => assert.equal(answers, 2));
    assert.equal(countdowns().length, 0, "Dismissing the question removes its countdown");
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("a chat skips Remote reads until Remote Access is loaded, then shows a pushed phone question", async () => {
  let remoteReads = 0;
  const { queryClient } = await mountRoutedChatPane("chat-a", {
    "remote:runtimeLoaded": () => false,
    "remote:getPendingApproval": () => {
      remoteReads += 1;
      return null;
    },
    "remote:getPendingQuestion": () => {
      remoteReads += 1;
      return {
        version: 1,
        promptId: "question-pushed",
        streamId: "stream-pushed",
        toolCallId: "call-pushed",
        source: "remote",
        expiresAt: new Date(Date.now() + 180_000).toISOString(),
        questions: [
          {
            header: "Cadence",
            question: "Which cadence should I use from your phone?",
            multiSelect: false,
            options: [{ label: "Weekly", description: "Every Friday." }],
          },
        ],
      };
    },
  });
  try {
    assert.equal(
      remoteReads,
      0,
      "Opening a chat must not load Remote Access to learn nothing is pending",
    );
    assert.ok(screen.queryByText("Which cadence should I use from your phone?") === null);
    await act(async () => {
      emitBotTestNotification("remote:approval-changed", { chatId: "chat-a" });
    });
    await waitFor(() =>
      assert.ok(screen.queryByText("Which cadence should I use from your phone?") !== null),
    );
    assert.equal(
      remoteReads,
      2,
      "A Remote push proves Remote is loaded, so the chat reads its approval and question",
    );
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("switching chats keeps the routed ChatPane mounted and shows the new chat", async () => {
  const { router, queryClient } = await mountRoutedChatPane("chat-a");
  try {
    screen.getByText("Hello from chat chat-a");
    const title = screen.getByRole("heading", { level: 1 });
    assert.equal(title.textContent, "Chat chat-a");

    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: "chat-b" } });
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });

    screen.getByText("Hello from chat chat-b");
    // Boolean oracles: a failing assert on a happy-dom node inspects the whole DOM graph.
    assert.ok(screen.queryByText("Hello from chat chat-a") === null);
    // A remount (for example `key={chatId}`) replaces every DOM node the pane
    // owns, which blanks the transcript chrome on each switch.
    assert.ok(
      screen.getByRole("heading", { level: 1 }) === title,
      "Switching chats must update the mounted pane rather than remount it",
    );
    assert.ok(title.isConnected);
    assert.equal(title.textContent, "Chat chat-b");
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("picking a model in one chat leaves other chats and the new-chat model alone", async () => {
  const provider = {
    id: "acme",
    kind: "openai-compatible",
    label: "Acme Cloud",
    baseUrl: "https://acme.invalid/v1",
    models: ["app-model", "model-a", "model-b"],
    needsKey: false,
    hasKey: true,
  };
  const chatModels: Record<string, string> = { "chat-a": "model-a", "chat-b": "model-a" };
  const setModelCalls: unknown[][] = [];
  // When set, the next chat read answers with what was stored when it started,
  // but only once released.
  let holdNextRead = false;
  let releaseHeldRead: (() => void) | undefined;
  localStorage.setItem("aiden-agent.providerId", "acme");
  localStorage.setItem("aiden-agent.model", "app-model");
  const { router, queryClient } = await mountRoutedChatPane("chat-a", {
    "chats:get": (id) => {
      const response = chatReadResponse(String(id));
      const snapshot = {
        ...response,
        chat: { ...response.chat, providerId: "acme", model: chatModels[String(id)] },
      };
      if (!holdNextRead) return snapshot;
      holdNextRead = false;
      return new Promise((resolve) => {
        releaseHeldRead = () => resolve(snapshot);
      });
    },
    "chats:setModel": (...args) => {
      setModelCalls.push(args);
      const [id, , model] = args as [string, string, string];
      chatModels[id] = model;
      return { ...chatReadResponse(id).chat, providerId: "acme", model };
    },
    "providers:list": () => [provider],
    "settings:get": () => ({}),
    "models:info": () => ({}),
  });
  const trigger = () =>
    screen.getByRole("button", { name: /^Selected model: .*Choose a model\.$/u });
  try {
    await waitFor(() => assert.match(trigger().getAttribute("aria-label") ?? "", /Model A/iu));

    await act(async () => {
      fireEvent.click(trigger());
    });
    // The composer's popover opens on the Agent Slider; the full list is one step in.
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: /^Other models…/u }));
    });
    const optionB = await waitFor(() => {
      const option = screen
        .queryAllByRole("option")
        .find((row) => row.textContent?.includes("Model B"));
      assert.ok(option);
      return option;
    });
    // A read of chat A that started before the pick answers after it is saved.
    holdNextRead = true;
    void queryClient.refetchQueries({ queryKey: queryKeys.chat("chat-a"), exact: true });
    await waitFor(() => assert.ok(releaseHeldRead));
    await act(async () => {
      fireEvent.click(optionB);
    });
    await waitFor(() => assert.deepEqual(setModelCalls, [["chat-a", "acme", "model-b"]]));
    await act(async () => {
      releaseHeldRead?.();
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    await waitFor(() => assert.match(trigger().getAttribute("aria-label") ?? "", /Model B/iu));
    assert.equal(queryClient.getQueryData<Chat>(queryKeys.chat("chat-a"))?.model, "model-b");
    assert.equal(
      localStorage.getItem("aiden-agent.model"),
      "app-model",
      "new chats keep their model",
    );

    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: "chat-b" } });
    });
    await waitFor(() => screen.getByText("Hello from chat chat-b"));
    await waitFor(() => assert.match(trigger().getAttribute("aria-label") ?? "", /Model A/iu));
    assert.equal(setModelCalls.length, 1, "opening another chat changes no model");
  } finally {
    cleanup();
    queryClient.clear();
    localStorage.removeItem("aiden-agent.providerId");
    localStorage.removeItem("aiden-agent.model");
  }
});

test("an Agent Slider stop moves this chat to its model and effort, and a stop without one clears it", async () => {
  const provider = {
    id: "acme",
    kind: "openai-compatible",
    label: "Acme Cloud",
    baseUrl: "https://acme.invalid/v1",
    models: ["app-model", "model-a", "model-b"],
    needsKey: false,
    hasKey: true,
  };
  const stored: { model: string; thinkingLevel?: string } = { model: "model-a" };
  const setModelCalls: unknown[][] = [];
  localStorage.setItem("aiden-agent.providerId", "acme");
  localStorage.setItem("aiden-agent.model", "app-model");
  const { queryClient } = await mountRoutedChatPane("chat-a", {
    "chats:get": (id) => {
      const response = chatReadResponse(String(id));
      return { ...response, chat: { ...response.chat, providerId: "acme", ...stored } };
    },
    "chats:setModel": (...args) => {
      setModelCalls.push(args);
      const [id, , model, level] = args as [string, string, string, string | null | undefined];
      stored.model = model;
      if (level === null) delete stored.thinkingLevel;
      else if (level) stored.thinkingLevel = level;
      return { ...chatReadResponse(id).chat, providerId: "acme", ...stored };
    },
    "providers:list": () => [provider],
    "settings:get": () => ({
      agentSlider: {
        version: 1,
        homeStopId: "everyday",
        stops: [
          { id: "everyday", label: "Everyday", providerId: "acme", model: "model-a" },
          {
            id: "deep",
            label: "Deep",
            providerId: "acme",
            model: "model-b",
            thinkingLevel: "high",
          },
          { id: "spare", label: "Spare" },
        ],
      },
    }),
    "models:info": () => ({}),
  });
  const trigger = () =>
    screen.getByRole("button", { name: /^Selected model: .*Choose a model\.$/u });
  try {
    await waitFor(() =>
      assert.match(trigger().getAttribute("aria-label") ?? "", /Everyday on the Agent Slider/u),
    );
    await act(async () => {
      fireEvent.click(trigger());
    });
    const slider = await screen.findByRole("slider", { name: "Agent Slider" });
    await act(async () => {
      fireEvent.keyDown(slider, { key: "ArrowRight" });
    });

    await waitFor(() => assert.deepEqual(setModelCalls, [["chat-a", "acme", "model-b", "high"]]));
    await waitFor(() =>
      assert.match(trigger().getAttribute("aria-label") ?? "", /Deep on the Agent Slider/u),
    );
    assert.equal(queryClient.getQueryData<Chat>(queryKeys.chat("chat-a"))?.thinkingLevel, "high");
    assert.equal(
      localStorage.getItem("aiden-agent.model"),
      "app-model",
      "new chats keep their model",
    );

    // Back on the home stop, which names no effort: the chat's own level is cleared.
    await act(async () => {
      fireEvent.keyDown(screen.getByRole("slider", { name: "Agent Slider" }), { key: "Home" });
    });
    await waitFor(() => assert.deepEqual(setModelCalls[1], ["chat-a", "acme", "model-a", null]));
    await waitFor(() =>
      assert.equal(
        queryClient.getQueryData<Chat>(queryKeys.chat("chat-a"))?.thinkingLevel,
        undefined,
      ),
    );
  } finally {
    cleanup();
    queryClient.clear();
    localStorage.removeItem("aiden-agent.providerId");
    localStorage.removeItem("aiden-agent.model");
  }
});

test("a refused follow-up side question keeps the card and the typed text", async () => {
  const { queryClient } = await mountRoutedChatPane("chat-a", {
    "chats:btwStart": () => {
      throw new Error("The side question could not start.");
    },
  });
  try {
    // A completed side question is on screen with its follow-up box.
    await act(async () => {
      emitBotTestNotification("chats:btw-event", {
        version: 1,
        type: "started",
        chatId: "chat-a",
        requestId: "btw-1",
        sequence: 0,
        question: "What does this do?",
        hasHistory: false,
        contextTrimmed: false,
      });
      emitBotTestNotification("chats:btw-event", {
        version: 1,
        type: "terminal",
        chatId: "chat-a",
        requestId: "btw-1",
        sequence: 1,
        status: "completed",
        answer: "It parses the config.",
        contextTrimmed: false,
      });
    });
    const followUp = screen.getByLabelText("Ask a follow-up side question") as HTMLTextAreaElement;
    await act(async () => {
      fireEvent.change(followUp, { target: { value: "And the defaults?" } });
    });
    await act(async () => {
      fireEvent.keyDown(followUp, { key: "Enter" });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });

    // main refused the start: the card, the earlier answer and the unsent text all remain.
    const after = screen.queryByLabelText(
      "Ask a follow-up side question",
    ) as HTMLTextAreaElement | null;
    assert.ok(after !== null, "The side-question card must stay mounted after a refused follow-up");
    assert.equal(after.value, "And the defaults?");
    assert.equal(after.disabled, false);
    assert.ok(screen.queryByText("It parses the config.") !== null);
  } finally {
    cleanup();
    queryClient.clear();
  }
});

async function showCompletedSideQuestion(chatId: string, requestId: string, answer: string) {
  await act(async () => {
    emitBotTestNotification("chats:btw-event", {
      version: 1,
      type: "started",
      chatId,
      requestId,
      sequence: 0,
      question: `Question in ${chatId}`,
      hasHistory: false,
      contextTrimmed: false,
    });
    emitBotTestNotification("chats:btw-event", {
      version: 1,
      type: "terminal",
      chatId,
      requestId,
      sequence: 1,
      status: "completed",
      answer,
      contextTrimmed: false,
    });
  });
}

async function askFollowUp(text: string) {
  const followUp = screen.getByLabelText("Ask a follow-up side question") as HTMLTextAreaElement;
  await act(async () => {
    fireEvent.change(followUp, { target: { value: text } });
  });
  await act(async () => {
    fireEvent.keyDown(followUp, { key: "Enter" });
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
}

test("a late refusal from the previous chat cannot restore its side question into the next chat", async () => {
  const starts = new Map<string, { reject: (error: Error) => void }>();
  const { router, queryClient } = await mountRoutedChatPane("chat-a", {
    "chats:btwStart": (request) =>
      new Promise((_resolve, reject) => {
        starts.set((request as { chatId: string }).chatId, { reject });
      }),
  });
  try {
    await showCompletedSideQuestion("chat-a", "btw-a", "Answer from chat A.");
    await askFollowUp("A follow-up");
    assert.ok(starts.has("chat-a"));

    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: "chat-b" } });
    });
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    await showCompletedSideQuestion("chat-b", "btw-b", "Answer from chat B.");
    await askFollowUp("B follow-up");
    assert.ok(starts.has("chat-b"));

    await act(async () => {
      starts.get("chat-a")?.reject(new Error("The side question could not start."));
      await new Promise((resolve) => setTimeout(resolve, 20));
    });

    assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Chat chat-b");
    assert.ok(
      screen.queryByText("Answer from chat A.") === null,
      "Chat A's answer must not appear in chat B",
    );
    const followUp = screen.queryByLabelText(
      "Ask a follow-up side question",
    ) as HTMLTextAreaElement | null;
    // B's own start is still pending, so its card stays in the starting state.
    assert.ok(
      followUp === null || followUp.disabled,
      "Chat B's pending side question must stay pending",
    );
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("chat pane owns its own per-chat reset instead of relying on a remount", () => {
  const pane = source("./chat-pane.tsx");
  const storeSource = source("../lib/live-turn-store.ts");

  // Detaches only the outgoing chat's generation; main continues the work.
  assert.match(pane, /generationChatIdRef\.current === departingChatId/u);
  assert.match(pane, /generationRef\.current\?\.cancel\("lifecycle"\)/u);

  const reset = between(
    pane,
    "// Reset transient state when switching chats.",
    "}, [chatId, liveTurnStore, todoSnapshotReadFence]);",
  );
  assert.match(reset, /liveTurnStore\.resetForChat\(\)/u);
  assert.match(reset, /setApprovals\(NO_APPROVALS\)/u);
  const storeReset = between(storeSource, "resetForChat(): void {", "dispose(): void {");
  assert.match(storeReset, /\.\.\.INITIAL_LIVE_TURN_STATE/u);
  for (const field of [
    "streamingText: null",
    "streamingReasoning: null",
    "streamComplete: false",
    "generationTimeline: null",
    "liveSubagents: NO_LIVE_SUBAGENTS",
    "error: null",
  ]) {
    assert.ok(storeSource.includes(field), `INITIAL_LIVE_TURN_STATE must reset ${field}`);
  }
});

test("chat-scoped transcript UI remounts so previews cannot cross navigation", () => {
  const pane = source("./chat-pane.tsx");
  assert.match(pane, /<MessageList\s+key=\{chatId\}/u);
  assert.doesNotMatch(pane, /<ScrollArea[^>]*\bkey=\{chatId\}/u);
  assert.match(pane, /autoScrollResetKey=\{chatId\}/u);
});

test("per-chat reset runs before paint so no frame carries the outgoing chat", () => {
  const pane = source("./chat-pane.tsx");
  const reset = between(
    pane,
    "// Reset transient state when switching chats.",
    "}, [chatId, liveTurnStore, todoSnapshotReadFence]);",
  );

  assert.match(
    reset,
    /React\.useLayoutEffect\(\(\) => \{/u,
    "A passive effect would let the new chatId paint with the previous chat's stream",
  );
});

test("leaving a chat releases its Environment subagent owner before paint", () => {
  const pane = source("./chat-pane.tsx");

  assert.match(pane, /releaseSubagents: releaseEnvironmentSubagents,/u);
  assert.match(
    pane,
    /React\.useLayoutEffect\(\(\) => \{\s*if \(!effectiveWorkspaceId\) return;\s*return \(\) => releaseEnvironmentSubagents\(chatId, effectiveWorkspaceId\)/u,
  );
  assert.match(pane, /\[chatId, effectiveWorkspaceId, releaseEnvironmentSubagents\]/u);
});

test("a stale send cannot clear the next chat's starting-generation guard", () => {
  const pane = source("./chat-pane.tsx");
  const handleSend = between(
    pane,
    "const handleSend = React.useCallback(",
    "const handleStop = React.useCallback",
  );

  assert.match(
    handleSend,
    /mountedRef\.current &&\s*chatIdRef\.current === chatId &&\s*generationIntentRef\.current === generationIntent/u,
  );
  assert.match(handleSend, /liveTurnStore\.update\(\{\s*isStartingGeneration:\s*false\s*\}\)/u);
  assert.doesNotMatch(
    handleSend,
    /finally \{\s*liveTurnStore\.update\(\{\s*isStartingGeneration:\s*false\s*\}\)/u,
    "An obsolete append must not clear a newer chat's busy ownership.",
  );
});

test("a completed chat copy cannot override newer navigation", () => {
  const pane = source("./chat-pane.tsx");
  const copy = between(pane, "const copyChat = React.useCallback(", "const exportChat");
  const awaitCopy = copy.indexOf("await chatsApi.copyVisibleHistory(");
  const staleGuard = copy.indexOf(
    "if (!mountedRef.current || chatIdRef.current !== sourceChatId) return;",
  );
  const navigate = copy.indexOf('await navigate({ to: "/chat/$chatId"');
  assert.ok(awaitCopy >= 0 && staleGuard > awaitCopy && navigate > staleGuard);
});

test("session navigation seeds caches, respects route intent, and restores destination focus", () => {
  const pane = source("./chat-pane.tsx");
  const copy = between(pane, "const copyChat = React.useCallback(", "const exportChat");
  assert.match(copy, /setQueryData<ChatMeta\[\]>/u);
  assert.match(copy, /requestAnimationFrame\(\(\) => composerRef\.current\?\.focus/u);
  const worktree = between(
    pane,
    "const createGitWorktree = React.useCallback(",
    "React.useEffect(() => {\n    setEnvironmentCreateWorktreeHandler",
  );
  assert.match(worktree, /upsertCreatedWorkspaceInCache\(qc, workspace\)/u);
  assert.match(worktree, /chatIdRef\.current !== sourceChatId/u);
  assert.match(worktree, /The worktree was created, but Aiden could not open its new chat/u);
  assert.match(worktree, /createChatDraft\(workspace.id\)/u);
  assert.doesNotMatch(worktree, /chatsApi\.create\(/u);
  assert.match(worktree, /await navigate/u);
  assert.match(worktree, /requestChatDraftComposerFocus\(created\.id\)/u);
});

test("a committed append is not presented as unsent when generation start later fails", () => {
  const pane = source("./chat-pane.tsx");
  const handleSend = between(
    pane,
    "const handleSend = React.useCallback(",
    "const handleStop = React.useCallback",
  );
  const append = handleSend.indexOf("await chatsApi.appendMessage(");
  const start = handleSend.indexOf("runGeneration(messageTurnId");
  assert.ok(append >= 0 && start > append);
  assert.match(
    handleSend,
    /if \(!started\.ok && mountedRef\.current[^)]*\)\s*\{\s*liveTurnStore\.update\(\{\s*error:\s*started\.error\.message\s*\}\)/u,
  );
  assert.doesNotMatch(handleSend, /if \(!started\.ok\) throw/u);
});

test("an unpersisted image response blocks sends, copies, and the composer until deletion", () => {
  const pane = source("./chat-pane.tsx");
  const handleSend = between(
    pane,
    "const handleSend = React.useCallback(",
    "const handleStop = React.useCallback",
  );
  const copy = between(pane, "const copyChat = React.useCallback(", "const exportChat");

  assert.match(handleSend, /if \(imageArtifactRecoveryPending\)/u);
  assert.match(copy, /if \(imageArtifactRecoveryPending\)/u);
  assert.match(
    pane,
    /hasUnpersistedResponse \|\| chat\.data\?\.imageArtifactRecoveryPending === true/u,
  );
  assert.match(
    pane,
    /ready=\{\s*ready && !imageArtifactRecoveryPending && !imageArtifactRecoveryUnavailable\s*\}/u,
  );
  assert.match(pane, /Delete this chat to discard it/iu);
  assert.match(pane, /imageArtifactRecoveryUnavailable/u);
  assert.match(pane, /settingsPathLabel\("about",\s*"Diagnostics"\)\} and choose Reveal/iu);
});

test("terminal chat snapshots reach cache before visual stream handoff awaits", () => {
  const pane = source("./chat-pane.tsx");
  const generation = between(
    pane,
    "const createStreamCallbacks = React.useCallback(",
    "const handleSend = React.useCallback(",
  );
  const done = between(generation, "onDone: async", "onError:");
  const doneCacheIndex = done.indexOf("qc.setQueryData<Chat | null>(queryKeys.chat(chatId),");
  assert.ok(doneCacheIndex >= 0 && doneCacheIndex < done.indexOf("await waitForStreamHandoff"));
  const error = generation.slice(generation.indexOf("onError:"));
  const errorCacheIndex = error.indexOf("qc.setQueryData<Chat | null>(queryKeys.chat(chatId),");
  assert.ok(errorCacheIndex >= 0 && errorCacheIndex < error.indexOf("await waitForStreamHandoff"));
});

test("a persisted provider failure replaces the transient stream error", () => {
  const pane = source("./chat-pane.tsx");
  const terminal = between(pane, "onError: (", "messageTurnId,");
  assert.match(
    terminal,
    /settlement\?\.message \?\? settledChat\?\.messages\[settledChat\.messages\.length - 1\]/u,
  );
  assert.match(terminal, /\.providerFailure/u);
  assert.match(terminal, /persistedFailure\s*\? null/u);
});

test("an indeterminate append blocks retries until an application reload reconciles storage", () => {
  const pane = source("./chat-pane.tsx");
  assert.match(pane, /isAppendReconciliationRequired\(appendError\)/u);
  assert.match(
    pane,
    /setAppendReconciliationRequiredChats\(\(current\) => new Set\(current\)\.add\(chatId\)\)/u,
  );
  assert.match(pane, /appendReconciliationRequiredChats\.has\(chatId\)/u);
  assert.doesNotMatch(
    between(pane, "// Reset transient state when switching chats.", "}, [chatId]);"),
    /setAppendReconciliationRequiredChats/u,
  );
});

test("append reconciliation is surfaced across route remounts and chat creation paths", () => {
  const root = source("./root-view.tsx");
  const layout = source("./chat-layout.tsx");
  const sidebar = source("../components/chat-sidebar.tsx");
  assert.match(root, /useAppendReconciliationRequired\(\)/u);
  assert.match(root, /duration: Infinity/u);
  assert.match(layout, /appendReconciliationRequired \?/u);
  assert.match(layout, /\.catch\(\(error: unknown\)/u);
  assert.match(sidebar, /newAgentDisabled=\{!activeId \|\| appendReconciliationRequired\}/u);
  assert.match(sidebar, /Aiden could not create a chat/u);
  assert.match(sidebar, /list\.length === 0 && appendReconciliationRequired/u);
  assert.match(sidebar, /workspaceSwitchBlocked \|\| appendReconciliationRequired/u);
  assert.match(
    sidebar,
    /const openChat[\s\S]*?catch \(error\)[\s\S]*?Aiden could not open that chat/u,
  );
  const pane = source("./chat-pane.tsx");
  const worktreeGuard = pane.indexOf("if (documentAppendReconciliationRequired)");
  const worktreeMutation = pane.indexOf("gitApi.createWorktree(", worktreeGuard);
  assert.ok(worktreeGuard >= 0 && worktreeMutation > worktreeGuard);
  const scratchGuard = pane.indexOf(
    "if (documentAppendReconciliationRequired)",
    pane.indexOf("const createScratchWorkspace"),
  );
  const scratchMutation = pane.indexOf("workspacesApi.createScratch(", scratchGuard);
  assert.ok(scratchGuard >= 0 && scratchMutation > scratchGuard);
  assert.match(
    pane,
    /workspaceChangeBlockedReason=\{[\s\S]{0,180}documentAppendReconciliationRequired/u,
  );
  assert.match(
    pane,
    /documentAppendReconciliationRequired \|\| appendReconciliationRequiredChats/u,
  );
});

test("composer resets state in place across chat switches without remounting", () => {
  const pane = source("./chat-pane.tsx");
  const composer = between(pane, "<Composer", "readinessMessage=");
  assert.doesNotMatch(composer, /\bkey=\{chatId\}/u);
  assert.match(pane, /slashPaletteBlocked=\{Boolean\(pending\)\}/u);

  const composerSource = source("../components/composer.tsx");
  assert.match(composerSource, /const \[draft, dispatchDraft\] = React\.useReducer/u);
  assert.match(composerSource, /if \(activeChatId !== chatId\)/u);
  assert.match(composerSource, /type: "reset", text: restoredText/u);
  assert.match(composerSource, /loadComposerDraft\(chatId\)\.text/u);
  assert.match(
    composerSource,
    /const \[attachments, setAttachments\] = React\.useState<Attachment\[\]>\(\[\]\)/u,
  );
  assert.match(composerSource, /resetKey: chatId/u);
});

test("sidebar prefetches a chat before the click so the pane does not blank", () => {
  const sidebar = source("../components/chat-sidebar.tsx");

  assert.match(sidebar, /const prefetchChat = React\.useCallback\(/u);
  assert.match(
    sidebar,
    /qc\.prefetchQuery\(\{\s*queryKey: queryKeys\.chat\(id\),\s*queryFn: \(\) => chatsApi\.getWindow\(id, \{ edge: "newest" \}\),/u,
  );
  assert.match(sidebar, /dispatchRef\.current\.prefetchChat\(chat\.id\)/u);
  assert.match(sidebar, /onPointerEnter=\{onPointerEnterOrFocus\}/u);
  assert.match(sidebar, /onFocus=\{onPointerEnterOrFocus\}/u);
});

test("a revisited detached stream restores the responding window from its last text delta", () => {
  const pane = source("./chat-pane.tsx");
  const storeSource = source("../lib/live-turn-store.ts");
  const messageListSource = source("../components/message-list.tsx");
  assert.match(pane, /detachedTextStreamingRemaining\(\s*detachedLastTextDeltaAt/u);
  assert.match(pane, /liveTurnStore\.scheduleTextStreamingExpiry\(remaining\)/u);
  assert.match(
    storeSource,
    /scheduleTextStreamingExpiry[\s\S]{0,260}textStreaming:\s*true[\s\S]{0,200}textStreaming:\s*false/u,
  );
  assert.match(
    messageListSource,
    /streamingText:[\s\S]{0,220}detachedDraining[\s\S]{0,120}displayedStreamingText/u,
  );
});

test("revisited generations expose Stop and queue/steer without admitting a second turn early", () => {
  const pane = source("./chat-pane.tsx");
  const send = between(
    pane,
    "const handleSend = React.useCallback(",
    "const handleStop = React.useCallback",
  );
  const stop = between(pane, "const handleStop = React.useCallback", "const { queue: messageQueue");
  // The visibility rule is now tested behaviorally in chat-terminal-sync.test.ts:
  // "a saved reply hides an own run, but a mirrored run only by its own reply"
  assert.match(
    pane,
    /isGenerating=\{\s*isGenerating \|\| isStartingGeneration \|\| Boolean\(visibleDetachedProjection\)\s*\}/u,
  );
  assert.match(
    pane,
    /canStopGeneration=\{\s*\(canStopGeneration \|\| Boolean\(visibleDetachedProjection\)\) &&\s*!isStoppingGeneration\s*\}/u,
  );
  // Stop closes busy admission synchronously, before React re-renders.
  assert.match(pane, /if \(handleStop\(\)\) stopRequestedRef\.current = true;/u);
  assert.match(pane, /stoppingGeneration=\{isStoppingGeneration\}/u);
  const queueAdmission = between(
    pane,
    "const queueMessage = React.useCallback(",
    "const steerMessage = React.useCallback(",
  );
  assert.match(queueAdmission, /if \(stopRequestedRef\.current\) \{\s*throw new Error/u);
  assert.ok(
    queueAdmission.indexOf("stopRequestedRef.current") <
      queueAdmission.indexOf("messageQueue.add("),
  );
  assert.match(
    stop,
    /if \(\s*visibleDetachedProjection &&\s*!generationRef\.current &&\s*!isStoppingGeneration\s*\)/u,
  );
  assert.match(stop, /chatControl\s*\.cancel\(streamId\)/u);
  assert.match(
    pane,
    /if \(\s*!detachedGenerationDraining &&\s*!generationRef\.current\s*\)\s*liveTurnStore\.update\(\{\s*isStoppingGeneration:\s*false\s*\}\)/u,
  );
  assert.match(send, /if \(detachedGenerationDraining\) \{\s*throw new Error/u);
  assert.match(
    pane,
    /enabled:\s*!draft\s*&&\s*ready\s*&&\s*!isGenerating[\s\S]*?!detachedGenerationDraining/u,
  );
});

test("a pre-append assistant read cannot hide controls for the newer user turn", async () => {
  const pane = source("./chat-pane.tsx");
  const send = between(
    pane,
    "const handleSend = React.useCallback(",
    "const handleStop = React.useCallback",
  );
  const install = send.indexOf("await installAppendedChatSnapshot(qc, chatId, updated)");
  const start = send.indexOf("runGeneration(messageTurnId");
  assert.ok(install >= 0 && start > install);

  const queryClient = new QueryClient();
  const chatId = "chat-read-race";
  const assistantTail = {
    id: chatId,
    messages: [{ id: "previous", role: "assistant", content: "Previous answer", createdAt: 1 }],
  } as Chat;
  const appendedTurn = {
    ...assistantTail,
    messages: [
      ...assistantTail.messages,
      { id: "current", role: "user", content: "Current prompt", createdAt: 2 },
    ],
  } as Chat;
  let resolveOldRead!: (chat: Chat) => void;
  const oldRead = queryClient.fetchQuery({
    queryKey: queryKeys.chat(chatId),
    queryFn: () =>
      new Promise<Chat>((resolve) => {
        resolveOldRead = resolve;
      }),
  });

  await Promise.resolve();
  await installAppendedChatSnapshot(queryClient, chatId, appendedTurn);
  resolveOldRead(assistantTail);
  await assert.rejects(oldRead);
  const cached = queryClient.getQueryData<Chat>(queryKeys.chat(chatId));
  assert.equal(cached?.messages[cached.messages.length - 1]?.role, "user");
  queryClient.clear();
});

test("root recovery reconciles missed detached terminals against authoritative activity", () => {
  const root = source("./root-view.tsx");
  const recovery = between(
    root,
    "const reconcileInactiveOwners = (payload: unknown) => {",
    "}, [reconcileDetachedLifecycleChat]);",
  );
  assert.match(recovery, /pendingDetachedLifecycleChats\(\)/u);
  assert.match(recovery, /!activeChatIds\.has\(owner\.chatId\)/u);
  assert.ok(
    recovery.indexOf('onNotification("chats:activity-changed"') <
      recovery.indexOf(".activitySnapshot()"),
    "Recovery must subscribe before its bootstrap snapshot",
  );
  assert.match(root, /captureDetachedLifecycleChat\(owner\)/u);
  assert.match(
    root,
    /clearInactiveDetachedLifecycleChat\(captured, new Set\(snapshot\.activeChatIds\)\)/u,
  );
  assert.match(
    root,
    /subscribeChatSettlements[\s\S]{0,180}reconcileDetachedLifecycleChat\(settlement\)/u,
  );
});

test("every ordinary new-agent entry opens a draft without eager creation", () => {
  for (const file of [
    "./chat-layout.tsx",
    "./root-view.tsx",
    "./chat-pane.tsx",
    "../components/chat-sidebar.tsx",
  ]) {
    const implementation = source(file);
    assert.match(implementation, /createChatDraft\(/u, file);
    assert.doesNotMatch(implementation, /chatsApi\s*\.create\(/u, file);
  }
});

test("first-message promotion seeds the real cache before releasing draft state without navigation", () => {
  const pane = source("./chat-pane.tsx");
  const send = between(
    pane,
    "const handleSend = React.useCallback(",
    "const handleStop = React.useCallback",
  );
  assert.match(pane, /useChat\(draft \? undefined : chatId\)/u);
  assert.match(send, /chatsApi\.createWithFirstMessage\(/u);
  const seed = send.indexOf("await installAppendedChatSnapshot(qc, chatId, updated)");
  const promote = send.indexOf("finishChatDraftSend(chatId, true)");
  const ownerGuard = send.indexOf(
    "(firstDraft && (!mountedRef.current || chatIdRef.current !== chatId))",
  );
  const start = send.indexOf("runGeneration(messageTurnId");
  assert.ok(seed >= 0 && promote > seed && ownerGuard > promote && start > ownerGuard);
  assert.match(send, /await chatsApi\.abandonTurn\(chatId, messageTurnId\)/u);
  assert.doesNotMatch(send, /navigate\(/u);
  assert.match(pane, /enabled:\s*!draft &&\s*ready/u);
});

test("ordinary sends retain their generation-intent guard while draft promotion also checks its view owner", () => {
  const pane = source("./chat-pane.tsx");
  const send = between(
    pane,
    "const handleSend = React.useCallback(",
    "const handleStop = React.useCallback",
  );
  assert.match(
    send,
    /if \(\s*generationIntentRef\.current !== generationIntent \|\|\s*\(firstDraft && \(!mountedRef\.current \|\| chatIdRef\.current !== chatId\)\)\s*\) \{/u,
  );
  assert.doesNotMatch(
    send,
    /if \(!mountedRef\.current \|\| chatIdRef\.current !== chatId \|\| generationIntentRef\.current/u,
  );
});

function failedChatResponse(id: string, category: string) {
  const response = chatReadResponse(id);
  response.chat.messages.push({
    id: `failure-${id}`,
    role: "assistant",
    content: "",
    createdAt: 2,
    providerFailure: { version: 1, category, attempts: 1, retryExhausted: false },
  } as (typeof response.chat.messages)[number]);
  return response;
}

for (const compacted of [false, true]) {
  test(`a failure-card compaction that settles (${compacted ? "compacted" : "not compacted"}) after leaving the chat leaves the next chat alone`, async () => {
    let settleCompaction!: (result: unknown) => void;
    const appended: string[] = [];
    const { router, queryClient } = await mountRoutedChatPane("chat-a", {
      "chats:get": (id) =>
        failedChatResponse(String(id), id === "chat-a" ? "context_window" : "network"),
      "chats:compact": () =>
        new Promise((resolve) => {
          settleCompaction = resolve;
        }),
      "chats:appendMessage": (chatId) => {
        appended.push(String(chatId));
        throw new Error("The follow-up could not be saved.");
      },
    });
    try {
      await act(async () => {
        fireEvent.click(await screen.findByRole("button", { name: "Compact and try again" }));
        await new Promise((resolve) => setTimeout(resolve, 20));
      });
      await act(async () => {
        await router.navigate({ to: "/chat/$chatId", params: { chatId: "chat-b" } });
        await new Promise((resolve) => setTimeout(resolve, 20));
      });
      const tryAgain = await screen.findByRole("button", { name: "Try again" });
      assert.equal(
        (tryAgain as HTMLButtonElement).disabled,
        false,
        "Chat B must not inherit chat A's pending action",
      );

      await act(async () => {
        settleCompaction(
          compacted ? { compacted: true } : { compacted: false, reason: "already_compact" },
        );
        await new Promise((resolve) => setTimeout(resolve, 20));
      });
      assert.deepEqual(appended, [], "Chat A's follow-up must not be sent from chat B's pane");
      assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Chat chat-b");
      const after = screen.getByRole("button", { name: "Try again" }) as HTMLButtonElement;
      assert.equal(after.disabled, false);
    } finally {
      cleanup();
      queryClient.clear();
    }
  });
}

test("a pending failure-card compaction keeps its chat busy while another chat starts one", async () => {
  const compactions: string[] = [];
  const { router, queryClient } = await mountRoutedChatPane("chat-a", {
    "chats:get": (id) => failedChatResponse(String(id), "context_window"),
    "chats:compact": (chatId) => {
      compactions.push(String(chatId));
      return new Promise(() => undefined);
    },
  });
  const visit = async (chatId: string) => {
    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId } });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
  };
  const compactButton = async () =>
    (await screen.findByRole("button", { name: "Compact and try again" })) as HTMLButtonElement;
  try {
    await act(async () => {
      fireEvent.click(await compactButton());
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    await visit("chat-b");
    assert.equal((await compactButton()).disabled, false);
    await act(async () => {
      fireEvent.click(await compactButton());
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    await visit("chat-a");
    assert.equal((await compactButton()).disabled, true, "Chat A's compaction is still running");
    assert.deepEqual(compactions, ["chat-a", "chat-b"]);
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("a pending Resume in one chat leaves another interrupted chat's Resume usable", async () => {
  let rejectAppend!: (error: Error) => void;
  const { router, queryClient } = await mountRoutedChatPane("chat-a", {
    "chats:replyInterrupted": () => true,
    "chats:appendMessage": () =>
      new Promise((_resolve, reject) => {
        rejectAppend = reject;
      }),
  });
  const resume = async () =>
    (await screen.findByRole("button", { name: "Resume" })) as HTMLButtonElement;
  try {
    await act(async () => {
      fireEvent.click(await resume());
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: "chat-b" } });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.equal(
      (await resume()).disabled,
      false,
      "Chat B must not inherit chat A's pending Resume",
    );
    await act(async () => {
      rejectAppend(new Error("The follow-up could not be saved."));
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Chat chat-b");
    assert.equal((await resume()).disabled, false);
  } finally {
    cleanup();
    queryClient.clear();
  }
});

function recoveredQuestionWaits(chatId: string) {
  return [
    {
      kind: "question" as const,
      waitId: `wait-${chatId}`,
      askedAt: 1,
      questions: [
        {
          question: "Which database?",
          header: "Database",
          multiSelect: false,
          options: [
            { label: "SQLite", description: "Embedded." },
            { label: "Postgres", description: "Relational." },
          ],
        },
      ],
    },
  ];
}

test("a recovered answer still sending in one chat leaves another chat's question usable", async () => {
  let rejectAppend!: (error: Error) => void;
  const { router, queryClient } = await mountRoutedChatPane("chat-a", {
    "chats:replyInterrupted": () => true,
    "chats:interruptedWaits": (id) => recoveredQuestionWaits(String(id)),
    "chats:dismissInterruptedWait": () => undefined,
    "chats:appendMessage": () =>
      new Promise((_resolve, reject) => {
        rejectAppend = reject;
      }),
  });
  const close = async () =>
    (await screen.findByRole("button", { name: "Close questionnaire" })) as HTMLButtonElement;
  const visit = async (chatId: string) => {
    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId } });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
  };
  try {
    await act(async () => {
      fireEvent.click(await screen.findByRole("button", { name: /SQLite/u }));
      fireEvent.click(await screen.findByRole("button", { name: "Submit" }));
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    await visit("chat-b");
    assert.equal(
      (await close()).disabled,
      false,
      "Chat B must not inherit chat A's pending answer",
    );
    await act(async () => {
      rejectAppend(new Error("The answer could not be saved."));
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    await visit("chat-a");
    assert.equal((await close()).disabled, false, "a failed answer frees chat A's question again");
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("a dismissed recovered question stays gone when the chat opens again", async () => {
  const dismissed = new Set<string>();
  const handlers = {
    "chats:replyInterrupted": () => true,
    "chats:interruptedWaits": (id: unknown) =>
      recoveredQuestionWaits(String(id)).filter((wait) => !dismissed.has(wait.waitId)),
    "chats:dismissInterruptedWait": (_id: unknown, waitId: unknown) => {
      dismissed.add(String(waitId));
    },
  };
  const { queryClient } = await mountRoutedChatPane("chat-a", handlers);
  try {
    await act(async () => {
      fireEvent.click(await screen.findByRole("button", { name: "Close questionnaire" }));
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.deepEqual([...dismissed], ["wait-chat-a"]);
    // Leave the chat (the pane unmounts) and come back with the same cache.
    cleanup();
    await mountRoutedChatPane("chat-a", handlers);
    await screen.findByRole("button", { name: "Resume" });
    assert.equal(screen.queryByRole("heading", { name: "Which database?" }), null);
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("a recently promoted draft skips its immediate mount chats:get while leaving and revisiting still re-reads", async () => {
  const reads: string[] = [];
  const handlers = {
    "chats:get": (id: unknown) => {
      reads.push(String(id));
      return chatReadResponse(String(id));
    },
  };
  const promotedId = "chat-promoted";
  const seeded = chatReadResponse(promotedId);
  const { queryClient, router } = await mountRoutedChatPane("chat-other", handlers);
  try {
    reads.length = 0;
    await installAppendedChatSnapshot(queryClient, promotedId, seeded.chat as Chat);
    markChatRecentlyPromoted(promotedId);
    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: promotedId } });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.deepEqual(
      reads,
      [],
      "Immediate activation after draft promotion reuses the seeded snapshot without a redundant chats:get",
    );
    assert.equal(screen.getByRole("heading", { level: 1 }).textContent, `Chat ${promotedId}`);

    // Navigating away clears the one-shot marker, so revisiting re-reads live state.
    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: "chat-other" } });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    reads.length = 0;
    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: promotedId } });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.deepEqual(reads, [promotedId], "Revisiting the chat after leaving re-reads chats:get");
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("upsertCreatedWorkspaceInCache patches hydrated idle lists and falls back to invalidation when unhydrated or fetching", async () => {
  const existing: Workspace = {
    id: "ws-existing",
    name: "Existing",
    folderPath: "/projects/existing",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  const created: Workspace = {
    id: "ws-worktree",
    name: "Existing · aiden/fast",
    folderPath: "/tmp/wt",
    permission: "ask",
    createdAt: 2,
    updatedAt: 2,
  };

  // 1. Hydrated & idle: patches in-place without invalidating.
  const qc1 = new QueryClient();
  qc1.setQueryData<Workspace[]>(queryKeys.workspaces, [existing]);
  upsertCreatedWorkspaceInCache(qc1, created);
  assert.deepEqual(
    qc1.getQueryData<Workspace[]>(queryKeys.workspaces)?.map((w) => w.id),
    ["ws-worktree", "ws-existing"],
  );
  assert.equal(qc1.getQueryState(queryKeys.workspaces)?.isInvalidated, false);
  qc1.clear();

  // 2. Unhydrated cache: does NOT overwrite with a 1-element list; invalidates instead.
  const qc2 = new QueryClient();
  upsertCreatedWorkspaceInCache(qc2, created);
  assert.equal(qc2.getQueryData(queryKeys.workspaces), undefined);
  qc2.clear();

  // 3. In-flight workspaces:list fetch: invalidates instead of racing with stale read.
  const qc3 = new QueryClient();
  qc3.setQueryData<Workspace[]>(queryKeys.workspaces, [existing]);
  let resolveFetch!: (list: Workspace[]) => void;
  const inflight = qc3.fetchQuery({
    queryKey: queryKeys.workspaces,
    queryFn: () =>
      new Promise<Workspace[]>((resolve) => {
        resolveFetch = resolve;
      }),
  });
  await Promise.resolve();
  upsertCreatedWorkspaceInCache(qc3, created);
  assert.equal(qc3.getQueryState(queryKeys.workspaces)?.isInvalidated, true);
  resolveFetch([existing, created]);
  await inflight;
  qc3.clear();
});

test("a send waiting on its folder check sends nothing once the person moves to another chat", async () => {
  const releases: Array<() => void> = [];
  const appended: string[] = [];
  const { router, queryClient } = await mountRoutedChatPane("chat-a", {
    "chats:get": (id) => {
      const response = chatReadResponse(String(id));
      return { ...response, chat: { ...response.chat, workspaceId: `workspace-${String(id)}` } };
    },
    "workspaces:list": () =>
      ["chat-a", "chat-b"].map((id) => ({
        id: `workspace-${id}`,
        name: `Folder ${id}`,
        folderPath: `/projects/${id}`,
        permission: "ask",
        createdAt: 1,
        updatedAt: 1,
      })),
    // Chat A's check waits until the test lets it answer; chat B's answers at once.
    "workspaces:folderPresence": (workspaceId) =>
      workspaceId === "workspace-chat-a"
        ? new Promise((resolve) => releases.push(() => resolve({ presence: "present" })))
        : { presence: "present" },
    "chats:replyInterrupted": () => true,
    "chats:appendMessage": (chatId) => {
      appended.push(String(chatId));
      return new Promise(() => undefined);
    },
  });
  const resume = async () =>
    (await screen.findByRole("button", { name: "Resume" })) as HTMLButtonElement;
  try {
    await act(async () => {
      fireEvent.click(await resume());
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: "chat-b" } });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.ok(releases.length > 0, "chat A's send must be waiting on its folder check");
    await act(async () => {
      for (const release of releases) release();
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.deepEqual(appended, [], "chat A's send must not go out from chat B's pane");
    assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Chat chat-b");
    assert.equal((await resume()).disabled, false);
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("ChatPane claims a pending desktop handoff, replays gap deltas, renders approval, and settles on done", async () => {
  let resolveClaim!: (value: unknown) => void;
  const claimPending = new Promise((resolve) => {
    resolveClaim = resolve;
  });
  notifyPendingChatHandoff("chat-handoff");
  const { queryClient } = await mountRoutedChatPane("chat-handoff", {
    "chat:claimHandoff": () => claimPending,
  });
  try {
    // Emit a delta while chat:claimHandoff is still in flight; the pre-subscribe buffer must keep it.
    await act(async () => {
      emitBotTestNotification("chat:delta", {
        streamId: "stream-handoff-1",
        delta: " and gap text",
      });
    });
    await act(async () => {
      resolveClaim({
        kind: "chat",
        chatId: "chat-handoff",
        draftText: "Follow-up draft from floating",
        liveStream: {
          streamId: "stream-handoff-1",
          chatId: "chat-handoff",
          workspaceId: "default",
          content: "Streaming from floating",
          reasoning: "",
          timeline: null,
          artifacts: [],
          uiVisuals: [],
          subagents: [],
          todoSnapshot: null,
          contextPressure: null,
          pendingApprovals: [
            {
              streamId: "stream-handoff-1",
              approvalId: "approval-handoff-1",
              toolCallId: "tc-1",
              toolName: "run_command",
              summary: "Run npm test",
              scopes: ["once", "chat"],
            },
          ],
          pendingQuestions: [],
        },
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
    await waitFor(() => {
      const bodyText = document.body.textContent ?? "";
      assert.ok(
        bodyText.includes("Streaming from floating and gap text"),
        `expected streaming text, got: ${bodyText}`,
      );
      assert.ok(bodyText.includes("Run npm test"), "expected pending approval card");
    });
    const textbox = screen.getByRole("textbox") as HTMLTextAreaElement;
    assert.equal(textbox.value, "Follow-up draft from floating");

    // Settle the handed-off stream cleanly.
    const doneChat: Chat = {
      id: "chat-handoff",
      workspaceId: "default",
      title: "Chat chat-handoff",
      messages: [
        { id: "m-1", role: "user", content: "Hello from chat chat-handoff", createdAt: 1 },
        {
          id: "m-2",
          role: "assistant",
          content: "Streaming from floating and gap text!",
          createdAt: 2,
        },
      ],
      createdAt: 1,
      updatedAt: 2,
    };
    await act(async () => {
      emitBotTestNotification("chat:done", {
        streamId: "stream-handoff-1",
        content: "Streaming from floating and gap text!",
        chat: doneChat,
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
    await waitFor(() => {
      assert.ok(
        (document.body.textContent ?? "").includes("Streaming from floating and gap text!"),
      );
    });
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("ChatPane buffered chat:done during claimHandoff does not leave a stale handle on route departure", async () => {
  let resolveClaim!: (value: unknown) => void;
  const claimPending = new Promise((resolve) => {
    resolveClaim = resolve;
  });
  const cancels: unknown[][] = [];
  notifyPendingChatHandoff("chat-handoff-done");
  const { router, queryClient } = await mountRoutedChatPane("chat-handoff-done", {
    "chat:claimHandoff": () => claimPending,
    "chat:cancel": (...args: unknown[]) => {
      cancels.push(args);
      return true;
    },
  });
  try {
    const doneChat: Chat = {
      id: "chat-handoff-done",
      workspaceId: "default",
      title: "Chat chat-handoff-done",
      messages: [
        { id: "m-1", role: "user", content: "Hello", createdAt: 1 },
        { id: "m-2", role: "assistant", content: "Finished during claim gap!", createdAt: 2 },
      ],
      createdAt: 1,
      updatedAt: 2,
    };
    await act(async () => {
      emitBotTestNotification("chat:done", {
        streamId: "stream-handoff-done",
        content: "Finished during claim gap!",
        chat: doneChat,
      });
    });
    await act(async () => {
      resolveClaim({
        kind: "chat",
        chatId: "chat-handoff-done",
        liveStream: {
          streamId: "stream-handoff-done",
          chatId: "chat-handoff-done",
          workspaceId: "default",
          content: "Finished",
          reasoning: "",
          timeline: null,
          artifacts: [],
          uiVisuals: [],
          subagents: [],
          todoSnapshot: null,
          contextPressure: null,
          pendingApprovals: [],
          pendingQuestions: [],
        },
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
    await waitFor(() => {
      assert.ok((document.body.textContent ?? "").includes("Finished during claim gap!"));
    });
    // Navigate away: the already-settled stream must NOT be recorded as a detached lifecycle stream.
    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: "chat-other" } });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.equal(isDetachedLifecycleChatDraining("chat-handoff-done", "default"), false);
    assert.deepEqual(cancels, []);
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("ChatPane leaves Header, Composer, and settled rows untouched across multi-frame streaming delta ticks", async () => {
  notifyPendingChatHandoff("chat-perf-stream");
  const { queryClient } = await mountRoutedChatPane("chat-perf-stream", {
    "chat:claimHandoff": () => ({
      kind: "chat",
      chatId: "chat-perf-stream",
      liveStream: {
        streamId: "stream-perf-1",
        chatId: "chat-perf-stream",
        workspaceId: "default",
        content: "Initial prose.\n\n",
        reasoning: "",
        timeline: null,
        artifacts: [],
        uiVisuals: [],
        subagents: [],
        todoSnapshot: null,
        contextPressure: null,
        pendingApprovals: [],
        pendingQuestions: [],
      },
    }),
  });
  try {
    await waitFor(() => {
      assert.ok((document.body.textContent ?? "").includes("Initial prose."));
    });
    const header = document.querySelector("[data-toolbar='true']");
    const composerBox = screen.getByRole("textbox") as HTMLTextAreaElement;
    const settledPrompt = screen
      .getByText("Hello from chat chat-perf-stream")
      .closest("[data-live-item]")!;
    assert.ok(header && composerBox && settledPrompt);
    fireEvent.change(composerBox, { target: { value: "Draft stays untouched" } });

    let nonLiveMutations = 0;
    const observer = new MutationObserver((records) => {
      nonLiveMutations += records.length;
    });
    for (const target of [header, composerBox, settledPrompt]) {
      observer.observe(target, {
        childList: true,
        subtree: true,
        characterData: true,
        attributes: true,
      });
    }

    for (let i = 1; i <= 10; i += 1) {
      await act(async () => {
        emitBotTestNotification("chat:delta", {
          streamId: "stream-perf-1",
          delta: `Paragraph ${i}.\n\n`,
        });
        emitBotTestNotification("chat:reasoning-delta", {
          streamId: "stream-perf-1",
          delta: `Thought ${i}.\n`,
        });
        await new Promise((resolve) => setTimeout(resolve, 25));
      });
    }
    await waitFor(
      () => {
        assert.ok((document.body.textContent ?? "").includes("Paragraph 10."));
      },
      { timeout: 2_000 },
    );
    observer.disconnect();
    assert.equal(
      nonLiveMutations,
      0,
      "Header, Composer, and settled transcript rows did not mutate across streaming frames",
    );
    assert.equal(composerBox.value, "Draft stays untouched");
  } finally {
    cleanup();
    queryClient.clear();
  }
});

function createTakeBackChatFixture(chatId: string) {
  const provider = {
    id: "acme",
    label: "Acme",
    models: ["model-a"],
    needsKey: false,
    hasKey: true,
  };
  let storedChat: Chat = {
    id: chatId,
    workspaceId: "default",
    title: "New agent",
    providerId: "acme",
    model: "model-a",
    messages: [],
    createdAt: 1,
    updatedAt: 1,
  };
  let nextMessageSeq = 0;
  const cancels: unknown[][] = [];
  const takeBacks: unknown[][] = [];
  const startedStreamIds: string[] = [];
  let holdTakeBack: ((chat: Chat | null) => void) | null = null;
  let holdNextTakeBack = false;

  const handlers: Record<string, (...args: unknown[]) => unknown> = {
    "providers:list": () => [provider],
    "settings:get": () => ({ sendWhileBusy: "steer" }),
    "settings:set": () => true,
    "settings:seedAgentSlider": () => ({}),
    "browser:link-preference": () => "ask",
    "spending:status": () => null,
    "models:info": () => ({}),
    "chats:get": () => ({
      chat: structuredClone(storedChat),
      imageArtifactRecoveryPending: false,
      imageArtifactRecoveryUnavailable: false,
      reconciliation: null,
    }),
    "chats:appendMessage": (_id, message) => {
      const msg = message as {
        role: "user" | "assistant";
        content: string;
        attachments?: Chat["messages"][number]["attachments"];
        grabbedElements?: Chat["messages"][number]["grabbedElements"];
      };
      nextMessageSeq += 1;
      storedChat = {
        ...storedChat,
        title:
          storedChat.messages.length === 0 && storedChat.title === "New agent"
            ? msg.content.slice(0, 50)
            : storedChat.title,
        messages: [
          ...storedChat.messages,
          {
            id: `msg-${nextMessageSeq}`,
            role: msg.role,
            content: msg.content,
            ...(msg.attachments ? { attachments: msg.attachments } : {}),
            ...(msg.grabbedElements ? { grabbedElements: msg.grabbedElements } : {}),
            createdAt: 100 + nextMessageSeq,
          },
        ],
        updatedAt: 100 + nextMessageSeq,
      };
      return structuredClone(storedChat);
    },
    "chat:start": (streamId) => {
      startedStreamIds.push(String(streamId));
      return { streamId: String(streamId), accepted: true, started: true };
    },
    "chat:cancel": (...args) => {
      cancels.push(args);
      return true;
    },
    "chat:admitRunInput": (_streamId, input) => {
      const parsed = input as { text: string };
      nextMessageSeq += 1;
      const steerId = `msg-steer-${nextMessageSeq}`;
      storedChat = {
        ...storedChat,
        messages: [
          ...storedChat.messages,
          {
            id: steerId,
            role: "user",
            content: parsed.text,
            createdAt: 200 + nextMessageSeq,
          },
        ],
        updatedAt: 200 + nextMessageSeq,
      };
      return { admitted: true, committed: true, messageId: steerId, queue: "steer" };
    },
    "chats:takeBackUserMessage": (id, messageId) => {
      takeBacks.push([id, messageId]);
      const last = storedChat.messages[storedChat.messages.length - 1];
      if (!last || last.role !== "user" || last.id !== messageId) return null;
      storedChat = {
        ...storedChat,
        title: storedChat.messages.length === 1 ? "New agent" : storedChat.title,
        messages: storedChat.messages.slice(0, -1),
        updatedAt: Date.now(),
      };
      const snapshot = structuredClone(storedChat);
      if (holdNextTakeBack) {
        holdNextTakeBack = false;
        return new Promise<Chat | null>((resolve) => {
          holdTakeBack = resolve;
        });
      }
      return snapshot;
    },
  };

  return {
    handlers,
    cancels,
    takeBacks,
    startedStreamIds,
    getChat: () => storedChat,
    holdNextTakeBack: () => {
      holdNextTakeBack = true;
    },
    releaseHeldTakeBack: () => {
      const release = holdTakeBack;
      holdTakeBack = null;
      release?.(structuredClone(storedChat));
    },
  };
}

test("ChatPane early Stop opts in to take-back, pops the submitted prompt, restores it, and flushes localStorage", async () => {
  localStorage.clear();
  const chatId = "chat-takeback-ok";
  const f = createTakeBackChatFixture(chatId);
  const { queryClient } = await mountRoutedChatPane(chatId, f.handlers);
  try {
    const textbox = (await screen.findByRole("textbox")) as HTMLTextAreaElement;
    await act(async () => {
      fireEvent.change(textbox, { target: { value: "Explain quantum tunneling" } });
    });
    await waitFor(() => {
      const sendBtn = screen.getByRole("button", { name: "Send message" }) as HTMLButtonElement;
      assert.equal(sendBtn.disabled, false);
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    });
    await waitFor(() => {
      assert.equal(f.startedStreamIds.length, 1);
      assert.ok(screen.getByRole("button", { name: "Stop generating" }));
    });
    const streamId = f.startedStreamIds[0]!;
    assert.equal(textbox.value, "");

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Stop generating" }));
    });
    assert.deepEqual(f.cancels, [[streamId, "user_stop", { takeBackOnEmpty: true }]]);

    await act(async () => {
      emitBotTestNotification("chat:done", {
        streamId,
        content: "",
        cancelled: true,
        cancellationOrigin: "user_stop",
        emptyOutput: true,
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });

    await waitFor(() => {
      assert.equal(textbox.value, "Explain quantum tunneling");
    });
    assert.deepEqual(f.takeBacks, [[chatId, "msg-1"]]);
    assert.equal(f.getChat().messages.length, 0);
    assert.equal(f.getChat().title, "New agent");
    const persisted = localStorage.getItem(`aiden:composer-draft:${chatId}`);
    assert.ok(persisted, "taken-back draft is flushed immediately to localStorage");
    assert.equal(JSON.parse(persisted).text, "Explain quantum tunneling");
  } finally {
    cleanup();
    queryClient.clear();
    localStorage.clear();
  }
});

test("ChatPane Stop after a committed steer does not arm take-back or pop the steer", async () => {
  localStorage.clear();
  cacheAppearance({ ...createDefaultAppearanceConfig(), busySendBehavior: "steer" });
  const chatId = "chat-takeback-steer";
  const f = createTakeBackChatFixture(chatId);
  const { queryClient } = await mountRoutedChatPane(chatId, f.handlers);
  try {
    const textbox = (await screen.findByRole("textbox")) as HTMLTextAreaElement;
    await act(async () => {
      fireEvent.change(textbox, { target: { value: "Original prompt" } });
    });
    await waitFor(() => {
      const sendBtn = screen.getByRole("button", { name: "Send message" }) as HTMLButtonElement;
      assert.equal(sendBtn.disabled, false);
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    });
    await waitFor(() => {
      assert.equal(f.startedStreamIds.length, 1);
      assert.ok(screen.getByRole("button", { name: "Stop generating" }));
    });
    const streamId = f.startedStreamIds[0]!;

    // Submit a mid-flight steer while the run is active.
    await act(async () => {
      fireEvent.change(textbox, { target: { value: "Focus on performance" } });
    });
    await act(async () => {
      fireEvent.keyDown(textbox, { key: "Enter" });
    });
    await waitFor(() => {
      assert.equal(f.getChat().messages.length, 2);
      assert.equal(textbox.value, "");
    });

    // Now press Stop with an empty composer: must NOT opt in or pop the steer!
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Stop generating" }));
    });
    assert.deepEqual(f.cancels, [[streamId, "user_stop"]]);

    await act(async () => {
      emitBotTestNotification("chat:done", {
        streamId,
        content: "",
        cancelled: true,
        cancellationOrigin: "user_stop",
        emptyOutput: true,
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });

    assert.deepEqual(f.takeBacks, []);
    assert.equal(f.getChat().messages.length, 2);
    assert.equal(textbox.value, "");
  } finally {
    cleanup();
    queryClient.clear();
    cacheAppearance(createDefaultAppearanceConfig());
    localStorage.clear();
  }
});

test("ChatPane typing before Stop omits takeBackOnEmpty and typing before chat:done skips take-back", async () => {
  localStorage.clear();
  // Case A: non-empty draft before Stop omits takeBackOnEmpty.
  const chatA = "chat-takeback-nonempty";
  const fA = createTakeBackChatFixture(chatA);
  const mountedA = await mountRoutedChatPane(chatA, fA.handlers);
  try {
    const textbox = (await screen.findByRole("textbox")) as HTMLTextAreaElement;
    await act(async () => {
      fireEvent.change(textbox, { target: { value: "First question" } });
    });
    await waitFor(() => {
      const sendBtn = screen.getByRole("button", { name: "Send message" }) as HTMLButtonElement;
      assert.equal(sendBtn.disabled, false);
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    });
    await waitFor(() => assert.equal(fA.startedStreamIds.length, 1));
    await act(async () => {
      fireEvent.change(textbox, { target: { value: "Already typing next draft" } });
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Stop generating" }));
    });
    assert.deepEqual(fA.cancels, [[fA.startedStreamIds[0]!, "user_stop"]]);
  } finally {
    cleanup();
    mountedA.queryClient.clear();
    localStorage.clear();
  }

  // Case B: user types AFTER Stop but BEFORE chat:done arrives -> take-back is aborted without deleting prompt.
  const chatB = "chat-takeback-late-type";
  const fB = createTakeBackChatFixture(chatB);
  const mountedB = await mountRoutedChatPane(chatB, fB.handlers);
  try {
    const textbox = (await screen.findByRole("textbox")) as HTMLTextAreaElement;
    await act(async () => {
      fireEvent.change(textbox, { target: { value: "First question" } });
    });
    await waitFor(() => {
      const sendBtn = screen.getByRole("button", { name: "Send message" }) as HTMLButtonElement;
      assert.equal(sendBtn.disabled, false);
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    });
    await waitFor(() => assert.equal(fB.startedStreamIds.length, 1));
    const streamId = fB.startedStreamIds[0]!;
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Stop generating" }));
    });
    assert.deepEqual(fB.cancels, [[streamId, "user_stop", { takeBackOnEmpty: true }]]);

    await act(async () => {
      fireEvent.change(textbox, { target: { value: "New prompt typed while stopping" } });
    });
    await act(async () => {
      emitBotTestNotification("chat:done", {
        streamId,
        content: "",
        cancelled: true,
        cancellationOrigin: "user_stop",
        emptyOutput: true,
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
    assert.deepEqual(fB.takeBacks, []);
    assert.equal(fB.getChat().messages.length, 1);
    assert.equal(textbox.value, "New prompt typed while stopping");
  } finally {
    cleanup();
    mountedB.queryClient.clear();
    localStorage.clear();
  }
});

test("ChatPane concurrent typing during takeBackUserMessage IPC preserves both the taken-back prompt and new text", async () => {
  localStorage.clear();
  const chatId = "chat-takeback-ipc-race";
  const f = createTakeBackChatFixture(chatId);
  f.holdNextTakeBack();
  const { queryClient } = await mountRoutedChatPane(chatId, f.handlers);
  try {
    const textbox = (await screen.findByRole("textbox")) as HTMLTextAreaElement;
    await act(async () => {
      fireEvent.change(textbox, { target: { value: "Original unanswered prompt" } });
    });
    await waitFor(() => {
      const sendBtn = screen.getByRole("button", { name: "Send message" }) as HTMLButtonElement;
      assert.equal(sendBtn.disabled, false);
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    });
    await waitFor(() => assert.equal(f.startedStreamIds.length, 1));
    const streamId = f.startedStreamIds[0]!;

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Stop generating" }));
    });
    await act(async () => {
      emitBotTestNotification("chat:done", {
        streamId,
        content: "",
        cancelled: true,
        cancellationOrigin: "user_stop",
        emptyOutput: true,
      });
    });
    await waitFor(() => {
      assert.deepEqual(f.takeBacks, [[chatId, "msg-1"]]);
    });

    // User types while chats:takeBackUserMessage IPC is in flight after the prompt was deleted on disk.
    await act(async () => {
      fireEvent.change(textbox, { target: { value: "Extra thought typed mid-IPC" } });
    });
    assert.equal(textbox.value, "Extra thought typed mid-IPC");

    // Now the IPC resolves: neither the taken-back prompt nor the concurrent text may be lost.
    await act(async () => {
      f.releaseHeldTakeBack();
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
    await waitFor(() => {
      assert.equal(textbox.value, "Original unanswered prompt\n\nExtra thought typed mid-IPC");
    });
    const persisted = localStorage.getItem(`aiden:composer-draft:${chatId}`);
    assert.ok(persisted);
    assert.equal(
      JSON.parse(persisted).text,
      "Original unanswered prompt\n\nExtra thought typed mid-IPC",
    );
  } finally {
    cleanup();
    queryClient.clear();
    localStorage.clear();
  }
});

test("Copy chat link is available for a saved ordinary chat but not a Temporary chat", async () => {
  const workspace = {
    id: "ws-copy-link",
    name: "Project",
    folderPath: "/tmp/project",
    permission: "ask",
  } as Workspace;
  const { router, queryClient } = await mountRoutedChatPane("chat-regular", {
    "workspaces:list": () => [workspace],
    "chats:get": (id) => {
      const response = chatReadResponse(String(id));
      return {
        ...response,
        chat: {
          ...response.chat,
          workspaceId: workspace.id,
          ...(String(id) === "chat-temp" ? { ephemeral: true as const } : {}),
        },
      };
    },
  });
  try {
    await screen.findByText("Hello from chat chat-regular");
    await waitFor(() => assert.equal(mountedCommands?.canExecute("chat.copyLink"), true));

    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: "chat-temp" } });
    });
    await screen.findByText("Hello from chat chat-temp");
    await waitFor(() => assert.equal(mountedCommands?.canExecute("chat.copyLink"), false));
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("a chat from a removed workspace does not change the active workspace or persist a fallback", async () => {
  const active = {
    id: "ws-active",
    name: "Active",
    folderPath: "/tmp/active",
    permission: "ask",
  } as Workspace;
  const other = {
    id: "ws-other",
    name: "Other",
    folderPath: "/tmp/other",
    permission: "ask",
  } as Workspace;
  const previousWorkspaceId = localStorage.getItem("aiden-agent.workspaceId");
  localStorage.setItem("aiden-agent.workspaceId", active.id);
  const settingsSets: unknown[] = [];
  const { queryClient } = await mountRoutedChatPane("chat-orphan", {
    "workspaces:list": () => [other, active],
    "settings:get": () => ({ lastWorkspaceId: active.id }),
    "settings:set": (patch) => {
      settingsSets.push(patch);
      return patch && typeof patch === "object" ? patch : {};
    },
    "chats:get": (id) => {
      const response = chatReadResponse(String(id));
      return {
        ...response,
        chat: { ...response.chat, workspaceId: "removed-workspace" },
      };
    },
  });
  try {
    await screen.findByText("Hello from chat chat-orphan");
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 60));
    });
    assert.equal(localStorage.getItem("aiden-agent.workspaceId"), active.id);
    assert.equal(
      settingsSets.some(
        (patch) =>
          Boolean(patch) &&
          typeof patch === "object" &&
          (patch as { lastWorkspaceId?: unknown }).lastWorkspaceId === other.id,
      ),
      false,
    );
    await waitFor(() => assert.equal(mountedCommands?.canExecute("chat.copyLink"), false));
  } finally {
    cleanup();
    queryClient.clear();
    if (previousWorkspaceId === null) localStorage.removeItem("aiden-agent.workspaceId");
    else localStorage.setItem("aiden-agent.workspaceId", previousWorkspaceId);
  }
});

test("ChatPane keeps completed reply visible without spurious recovery banner when delta merge and fallback chats:get fail", async () => {
  notifyPendingChatHandoff("chat-resync-keep");
  let failGet = false;
  let getCalls = 0;
  const { queryClient } = await mountRoutedChatPane("chat-resync-keep", {
    "chats:get": () => {
      getCalls += 1;
      if (failGet) throw new Error("transient storage failure");
      return {
        chat: {
          id: "chat-resync-keep",
          workspaceId: "default",
          title: "Resync chat",
          providerId: "openai",
          model: "gpt-4.1",
          summaryRevision: "rev-1",
          messages: [{ id: "u-1", role: "user", content: "Hello", createdAt: 1 }],
          createdAt: 1,
          updatedAt: 1,
        },
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      };
    },
    "chat:claimHandoff": () => ({
      kind: "chat",
      chatId: "chat-resync-keep",
      liveStream: {
        streamId: "stream-resync-keep",
        chatId: "chat-resync-keep",
        workspaceId: "default",
        content: "Persisted reply that must not vanish",
        reasoning: "",
        timeline: null,
        artifacts: [],
        uiVisuals: [],
        subagents: [],
        todoSnapshot: null,
        contextPressure: null,
        pendingApprovals: [],
        pendingQuestions: [],
      },
    }),
  });
  try {
    await waitFor(() => {
      assert.ok((document.body.textContent ?? "").includes("Persisted reply that must not vanish"));
    });
    failGet = true;
    const callsBeforeDone = getCalls;

    await act(async () => {
      emitBotTestNotification("chat:done", {
        streamId: "stream-resync-keep",
        content: "Persisted reply that must not vanish",
        settlement: {
          chatId: "chat-resync-keep",
          message: {
            id: "a-resync-1",
            role: "assistant",
            content: "Persisted reply that must not vanish",
            createdAt: 2,
          },
          meta: {
            id: "chat-resync-keep",
            workspaceId: "default",
            title: "Resync chat",
            providerId: "openai",
            model: "gpt-4.1",
            lastAssistantAt: 2,
            lastAssistantSequence: 1,
            lastAssistantMessageId: "a-resync-1",
            createdAt: 1,
            updatedAt: 2,
          },
          summaryRevision: "rev-9",
          previousSummaryRevision: "rev-diverged",
          messageCount: 2,
        },
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });

    assert.ok(getCalls > callsBeforeDone, "diverged delta must trigger fallback chats:get");
    const bodyText = document.body.textContent ?? "";
    assert.ok(
      bodyText.includes("Persisted reply that must not vanish"),
      "completed reply must remain visible until cache resyncs",
    );
    assert.ok(
      !bodyText.includes("Delete this chat to discard it"),
      "completed turn awaiting cache resync must not show imageArtifactRecoveryPending banner",
    );
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("first send in a No workspace draft does not detach its own live generation when the new workspace arrives", async () => {
  const existingNoWorkspace: Workspace = {
    id: "ws-no-existing",
    name: "No workspace",
    folderPath: "/tmp/no-workspace-old",
    permission: "ask",
    noWorkspace: true,
    createdAt: 1,
    updatedAt: 1,
  };
  const mintedNoWorkspace: Workspace = {
    id: "ws-no-minted",
    name: "No workspace",
    folderPath: "/tmp/no-workspace-new",
    permission: "ask",
    noWorkspace: true,
    createdAt: 2,
    updatedAt: 2,
  };
  const previousWorkspaceId = localStorage.getItem("aiden-agent.workspaceId");
  localStorage.setItem("aiden-agent.workspaceId", existingNoWorkspace.id);
  const draft = createChatDraft(existingNoWorkspace.id);
  const chatId = draft.chat.id;
  let workspaceList: Workspace[] = [existingNoWorkspace];
  let savedChat: Chat | null = null;
  const cancels: unknown[][] = [];
  const startedStreamIds: string[] = [];

  const { queryClient } = await mountRoutedChatPane(chatId, {
    "workspaces:list": () => workspaceList,
    "providers:list": () => [
      {
        id: "google",
        label: "Google",
        kind: "builtin",
        models: ["gemini-helium"],
        hasKey: true,
        needsKey: true,
      },
    ],
    "settings:get": () => ({
      lastProviderId: "google",
      lastModel: "gemini-helium",
      computerUseEnabled: true,
    }),
    "settings:set": () => true,
    "settings:seedAgentSlider": () => ({}),
    "browser:link-preference": () => "ask",
    "spending:status": () => null,
    "models:info": () => ({}),
    "chats:get": () => ({
      chat: savedChat ? structuredClone(savedChat) : null,
      imageArtifactRecoveryPending: false,
      imageArtifactRecoveryUnavailable: false,
      reconciliation: null,
    }),
    "chats:createWithFirstMessage": (input) => {
      const payload = input as { message: { content: string } };
      savedChat = {
        id: chatId,
        workspaceId: mintedNoWorkspace.id,
        title: "Open Spark app",
        providerId: "google",
        model: "gemini-helium",
        messages: [
          {
            id: "msg-user-1",
            role: "user",
            content: payload.message.content,
            createdAt: 100,
          },
        ],
        createdAt: 100,
        updatedAt: 100,
      };
      return structuredClone(savedChat);
    },
    "chat:start": (streamId) => {
      startedStreamIds.push(String(streamId));
      return { streamId: String(streamId), accepted: true, started: true };
    },
    "chat:cancel": (...args) => {
      cancels.push(args);
      return true;
    },
  });

  try {
    const textbox = await screen.findByRole("textbox");
    fireEvent.input(textbox, { target: { value: "open Spark app" } });
    fireEvent.change(textbox, { target: { value: "open Spark app" } });
    fireEvent.keyDown(textbox, { key: "Enter", code: "Enter" });

    await waitFor(() => {
      assert.equal(startedStreamIds.length, 1, "first send should start generation");
    });
    const streamId = startedStreamIds[0];

    // Main finishes broadcasting the newly minted No workspace after generation started.
    workspaceList = [existingNoWorkspace, mintedNoWorkspace];
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });

    await waitFor(() => {
      assert.equal(
        localStorage.getItem("aiden-agent.workspaceId"),
        mintedNoWorkspace.id,
        "active workspace should catch up to the minted No workspace",
      );
    });
    assert.deepEqual(
      cancels,
      [],
      "syncing active workspace to this chat's own newly created workspace must not detach its generation",
    );

    await act(async () => {
      emitBotTestNotification("chat:approval", {
        streamId,
        approvalId: "approval-cu-1",
        toolCallId: "call-cu-1",
        toolName: "computer_use",
        summary: "Use your computer in this chat.",
      });
    });

    await waitFor(() => {
      assert.ok(
        (document.body.textContent ?? "").includes("Use your computer in this chat."),
        "approval card must render on the still-attached generation",
      );
    });
  } finally {
    discardChatDraft(chatId);
    cleanup();
    queryClient.clear();
    if (previousWorkspaceId === null) localStorage.removeItem("aiden-agent.workspaceId");
    else localStorage.setItem("aiden-agent.workspaceId", previousWorkspaceId);
  }
});

test("workspace arriving while isStartingGeneration is true does not detach or abandon the send", async () => {
  const existingWorkspace: Workspace = {
    id: "ws-starting-existing",
    name: "Existing",
    folderPath: "/tmp/starting-existing",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  const chatWorkspace: Workspace = {
    id: "ws-starting-target",
    name: "Target",
    folderPath: "/tmp/starting-target",
    permission: "ask",
    createdAt: 2,
    updatedAt: 2,
  };
  const previousWorkspaceId = localStorage.getItem("aiden-agent.workspaceId");
  localStorage.setItem("aiden-agent.workspaceId", existingWorkspace.id);
  const chatId = "chat-starting-ws";
  let workspaceList: Workspace[] = [existingWorkspace];
  let storedChat: Chat = {
    id: chatId,
    workspaceId: chatWorkspace.id,
    title: "Starting chat",
    providerId: "acme",
    model: "model-a",
    messages: [],
    createdAt: 1,
    updatedAt: 1,
  };
  let releaseAppend: ((chat: Chat) => void) | null = null;
  const abandonedTurns: unknown[][] = [];
  const cancels: unknown[][] = [];
  const startedStreamIds: string[] = [];

  const { queryClient } = await mountRoutedChatPane(chatId, {
    "workspaces:list": () => workspaceList,
    "workspaces:folderPresence": () => ({ presence: "present" }),
    "providers:list": () => [
      {
        id: "acme",
        label: "Acme",
        models: ["model-a"],
        needsKey: false,
        hasKey: true,
      },
    ],
    "settings:get": () => ({ lastProviderId: "acme", lastModel: "model-a" }),
    "settings:set": () => true,
    "settings:seedAgentSlider": () => ({}),
    "browser:link-preference": () => "ask",
    "spending:status": () => null,
    "models:info": () => ({}),
    "chats:get": () => ({
      chat: structuredClone(storedChat),
      imageArtifactRecoveryPending: false,
      imageArtifactRecoveryUnavailable: false,
      reconciliation: null,
    }),
    "chats:appendMessage": (_id, message) => {
      const msg = message as { role: "user"; content: string };
      storedChat = {
        ...storedChat,
        messages: [
          ...storedChat.messages,
          { id: "msg-starting-1", role: msg.role, content: msg.content, createdAt: 100 },
        ],
        updatedAt: 100,
      };
      const snapshot = structuredClone(storedChat);
      return new Promise<Chat>((resolve) => {
        releaseAppend = resolve;
      }).then(() => snapshot);
    },
    "chats:abandonTurn": (...args) => {
      abandonedTurns.push(args);
      return true;
    },
    "chat:start": (streamId) => {
      startedStreamIds.push(String(streamId));
      return { streamId: String(streamId), accepted: true, started: true };
    },
    "chat:cancel": (...args) => {
      cancels.push(args);
      return true;
    },
  });

  try {
    const textbox = (await screen.findByRole("textbox")) as HTMLTextAreaElement;
    await act(async () => {
      fireEvent.change(textbox, { target: { value: "Start while workspace arrives" } });
    });
    await waitFor(() => {
      const sendBtn = screen.getByRole("button", { name: "Send message" }) as HTMLButtonElement;
      assert.equal(sendBtn.disabled, false);
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    });
    await waitFor(() => {
      assert.ok(
        releaseAppend,
        "chats:appendMessage should be in flight (isStartingGeneration=true)",
      );
    });
    assert.equal(startedStreamIds.length, 0);

    // The chat's workspace lands in workspaces:list while generationChatIdRef is still null.
    workspaceList = [existingWorkspace, chatWorkspace];
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
    await waitFor(() => {
      assert.equal(
        localStorage.getItem("aiden-agent.workspaceId"),
        chatWorkspace.id,
        "active workspace should sync to the chat's workspace",
      );
    });

    await act(async () => {
      releaseAppend?.(storedChat);
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
    await waitFor(() => {
      assert.equal(
        startedStreamIds.length,
        1,
        "send should still start generation rather than being detached or abandoned",
      );
    });
    assert.deepEqual(abandonedTurns, []);
    assert.deepEqual(cancels, []);
  } finally {
    cleanup();
    queryClient.clear();
    if (previousWorkspaceId === null) localStorage.removeItem("aiden-agent.workspaceId");
    else localStorage.setItem("aiden-agent.workspaceId", previousWorkspaceId);
  }
});

test("Quick Chat handoff with a mismatched active workspace syncs workspace without detaching the handed-off stream", async () => {
  const activeWorkspace: Workspace = {
    id: "ws-handoff-active",
    name: "Active",
    folderPath: "/tmp/handoff-active",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  const handoffWorkspace: Workspace = {
    id: "ws-handoff-chat",
    name: "Handoff",
    folderPath: "/tmp/handoff-chat",
    permission: "ask",
    createdAt: 2,
    updatedAt: 2,
  };
  const previousWorkspaceId = localStorage.getItem("aiden-agent.workspaceId");
  localStorage.setItem("aiden-agent.workspaceId", activeWorkspace.id);
  const chatId = "chat-handoff-ws-sync";
  let workspaceList: Workspace[] = [activeWorkspace];
  const cancels: unknown[][] = [];

  notifyPendingChatHandoff(chatId);
  const { queryClient } = await mountRoutedChatPane(chatId, {
    "workspaces:list": () => workspaceList,
    "chats:get": () => ({
      chat: {
        id: chatId,
        workspaceId: handoffWorkspace.id,
        title: "Handoff chat",
        providerId: "openai",
        model: "gpt-4.1",
        messages: [
          { id: "u-handoff-1", role: "user", content: "Hello from Quick Chat", createdAt: 1 },
        ],
        createdAt: 1,
        updatedAt: 1,
      },
      imageArtifactRecoveryPending: false,
      imageArtifactRecoveryUnavailable: false,
      reconciliation: null,
    }),
    "chat:claimHandoff": () => ({
      kind: "chat",
      chatId,
      liveStream: {
        streamId: "stream-handoff-ws-sync",
        chatId,
        workspaceId: handoffWorkspace.id,
        content: "Streaming from Quick Chat",
        reasoning: "",
        timeline: null,
        artifacts: [],
        uiVisuals: [],
        subagents: [],
        todoSnapshot: null,
        contextPressure: null,
        pendingApprovals: [],
        pendingQuestions: [],
      },
    }),
    "chat:cancel": (...args) => {
      cancels.push(args);
      return true;
    },
  });

  try {
    await waitFor(() => {
      assert.ok((document.body.textContent ?? "").includes("Streaming from Quick Chat"));
    });

    // Handoff workspace becomes available while activeId still points at activeWorkspace.
    workspaceList = [activeWorkspace, handoffWorkspace];
    await act(async () => {
      await queryClient.invalidateQueries({ queryKey: queryKeys.workspaces });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
    await waitFor(() => {
      assert.equal(
        localStorage.getItem("aiden-agent.workspaceId"),
        handoffWorkspace.id,
        "active workspace should catch up to the handed-off chat's workspace",
      );
    });
    assert.deepEqual(
      cancels,
      [],
      "syncing workspace during Quick Chat handoff must not detach the handed-off stream",
    );

    await act(async () => {
      emitBotTestNotification("chat:delta", {
        streamId: "stream-handoff-ws-sync",
        delta: " and still attached",
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
    await waitFor(() => {
      assert.ok(
        (document.body.textContent ?? "").includes("Streaming from Quick Chat and still attached"),
        "handed-off stream must keep receiving live deltas after workspace sync",
      );
    });
  } finally {
    cleanup();
    queryClient.clear();
    if (previousWorkspaceId === null) localStorage.removeItem("aiden-agent.workspaceId");
    else localStorage.setItem("aiden-agent.workspaceId", previousWorkspaceId);
  }
});

test("switching chats while chatsApi.setGoal is pending abandons the turn instead of starting a stale generation", async () => {
  const workspace: Workspace = {
    id: "ws-goal-race",
    name: "Goal Workspace",
    folderPath: "/tmp/goal-race",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  };
  const previousWorkspaceId = localStorage.getItem("aiden-agent.workspaceId");
  localStorage.setItem("aiden-agent.workspaceId", workspace.id);
  const chatsById: Record<string, Chat> = {
    "chat-goal-a": {
      id: "chat-goal-a",
      workspaceId: workspace.id,
      title: "Chat chat-goal-a",
      providerId: "acme",
      model: "model-a",
      messages: [
        { id: "m-goal-a-0", role: "user", content: "Hello from chat chat-goal-a", createdAt: 1 },
      ],
      createdAt: 1,
      updatedAt: 1,
    },
    "chat-goal-b": {
      id: "chat-goal-b",
      workspaceId: workspace.id,
      title: "Chat chat-goal-b",
      providerId: "acme",
      model: "model-a",
      messages: [
        { id: "m-goal-b-0", role: "user", content: "Hello from chat chat-goal-b", createdAt: 1 },
      ],
      createdAt: 1,
      updatedAt: 1,
    },
  };
  const setGoalCalls: unknown[] = [];
  let releaseSetGoal: ((goal: unknown) => void) | null = null;
  const abandonedTurns: unknown[][] = [];
  const startedStreamIds: string[] = [];

  const { router, queryClient } = await mountRoutedChatPane("chat-goal-a", {
    "workspaces:list": () => [workspace],
    "workspaces:folderPresence": () => ({ presence: "present" }),
    "providers:list": () => [
      {
        id: "acme",
        label: "Acme",
        models: ["model-a"],
        needsKey: false,
        hasKey: true,
      },
    ],
    "settings:get": () => ({ lastProviderId: "acme", lastModel: "model-a" }),
    "settings:set": () => true,
    "settings:seedAgentSlider": () => ({}),
    "browser:link-preference": () => "ask",
    "spending:status": () => null,
    "models:info": () => ({}),
    "chats:get": (id) => ({
      chat: structuredClone(chatsById[String(id)] ?? chatReadResponse(String(id)).chat),
      imageArtifactRecoveryPending: false,
      imageArtifactRecoveryUnavailable: false,
      reconciliation: null,
    }),
    "chats:appendMessage": (id, message) => {
      const chatKey = String(id);
      const msg = message as { role: "user"; content: string };
      const next: Chat = {
        ...chatsById[chatKey]!,
        messages: [
          ...chatsById[chatKey]!.messages,
          { id: "m-goal-a-1", role: msg.role, content: msg.content, createdAt: 100 },
        ],
        updatedAt: 100,
      };
      chatsById[chatKey] = next;
      return structuredClone(next);
    },
    "chats:goal:set": (payload) => {
      setGoalCalls.push(payload);
      return new Promise((resolve) => {
        releaseSetGoal = resolve;
      });
    },
    "chats:abandonTurn": (...args) => {
      abandonedTurns.push(args);
      return true;
    },
    "chat:start": (streamId) => {
      startedStreamIds.push(String(streamId));
      return { streamId: String(streamId), accepted: true, started: true };
    },
  });

  try {
    const textbox = (await screen.findByRole("textbox")) as HTMLTextAreaElement;
    await act(async () => {
      fireEvent.change(textbox, { target: { value: "/goal Ship the release" } });
    });
    await waitFor(() => {
      const sendBtn = screen.getByRole("button", { name: "Send message" }) as HTMLButtonElement;
      assert.equal(sendBtn.disabled, false);
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    });
    await waitFor(() => {
      assert.equal(setGoalCalls.length, 1, "chats:goal:set should be pending");
    });
    assert.deepEqual(startedStreamIds, []);

    // Switch away to chat-goal-b while chatsApi.setGoal is still in flight.
    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: "chat-goal-b" } });
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    await screen.findByText("Hello from chat chat-goal-b");

    // Now setGoal resolves for the departed chat.
    await act(async () => {
      releaseSetGoal?.({
        id: "goal-1",
        chatId: "chat-goal-a",
        objective: "Ship the release",
        status: "active",
        rounds: 0,
        maxRounds: 5,
        stalls: 0,
        source: "slash",
        setAt: 100,
        updatedAt: 100,
        revision: 1,
      });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });

    await waitFor(() => {
      assert.equal(
        abandonedTurns.length,
        1,
        "leaving during setGoal must abandon the turn on the departed chat",
      );
    });
    assert.equal(abandonedTurns[0]?.[0], "chat-goal-a");
    assert.equal(typeof abandonedTurns[0]?.[1], "string");
    assert.deepEqual(
      startedStreamIds,
      [],
      "departed chat must not start a stale generation after setGoal resolves",
    );
    assert.equal(screen.getByRole("heading", { level: 1 }).textContent, "Chat chat-goal-b");
  } finally {
    cleanup();
    queryClient.clear();
    if (previousWorkspaceId === null) localStorage.removeItem("aiden-agent.workspaceId");
    else localStorage.setItem("aiden-agent.workspaceId", previousWorkspaceId);
  }
});

function makeWindowedMessages(startIndex: number, count: number): ChatMessage[] {
  return Array.from({ length: count }, (_, offset) => {
    const index = startIndex + offset;
    const isAssistant = index % 2 === 1;
    return {
      id: `msg-${String(index).padStart(5, "0")}`,
      role: isAssistant ? "assistant" : "user",
      content: isAssistant ? `Assistant message ${index}` : `User message ${index}`,
      createdAt: 1_750_000_000_000 + index * 1000,
    };
  });
}

function makeBootstrapWindowPayload(options: {
  chatId: string;
  total: number;
  startIndex?: number;
  pageSize?: number;
  summaryRevision?: string;
}): AppBootstrapChatRead {
  const pageSize = Math.min(options.total, options.pageSize ?? LOCAL_CHAT_WINDOW_PAGE_SIZE);
  const startIndex = options.startIndex ?? Math.max(0, options.total - pageSize);
  const messages = makeWindowedMessages(startIndex, pageSize);
  const updatedAt =
    options.total > 0 ? 1_750_000_000_000 + (options.total - 1) * 1000 : 1_750_000_000_000;
  return {
    chat: {
      id: options.chatId,
      workspaceId: "ws-main",
      title: `Chat ${options.chatId}`,
      summaryRevision: options.summaryRevision ?? "rev-bootstrap-1",
      messages,
      createdAt: 1_750_000_000_000,
      updatedAt,
    },
    hasOlder: startIndex > 0,
    hasNewer: startIndex + pageSize < options.total,
    totalMessageCount: options.total,
    windowStartIndex: startIndex,
    revision: `${updatedAt}:${options.total}`,
    cursorFound: true,
    imageArtifactRecoveryPending: false,
    imageArtifactRecoveryUnavailable: false,
    reconciliation: null,
  };
}

test("hydrateBootstrapInitialChat seeds bounded window cache so cold boot skips chats:getWindow, paginates older messages, and settles turns in O(1)", async () => {
  assert.equal(APP_BOOTSTRAP_CHAT_WINDOW_LIMIT, LOCAL_CHAT_WINDOW_PAGE_SIZE);

  const chatId = "chat-bootstrap-500";
  const total = 500;
  const bootstrapPayload = makeBootstrapWindowPayload({
    chatId,
    total,
    summaryRevision: "rev-500",
  });
  const updatedAt = bootstrapPayload.chat!.updatedAt;

  const getCalls: string[] = [];
  const windowCalls: Array<{ id: string; request: unknown }> = [];
  const handlers = {
    "chats:get": (id: unknown) => {
      getCalls.push(String(id));
      return chatReadResponse(String(id));
    },
    "chats:getWindow": (id: unknown, request: unknown) => {
      windowCalls.push({ id: String(id), request });
      const req = (request ?? {}) as { before?: string; limit?: number };
      if (String(id) === chatId && req.before === "msg-00450") {
        return makeBootstrapWindowPayload({
          chatId,
          total,
          startIndex: 400,
          pageSize: LOCAL_CHAT_WINDOW_PAGE_SIZE,
          summaryRevision: "rev-500",
        });
      }
      return makeBootstrapWindowPayload({
        chatId: String(id),
        total: String(id) === chatId ? total : 1,
        summaryRevision: "rev-500",
      });
    },
  };

  const { queryClient, router } = await mountRoutedChatPane("chat-other", handlers);
  try {
    getCalls.length = 0;
    windowCalls.length = 0;

    // Simulate cold app:bootstrap hydration before initial route activation.
    const hydrated = hydrateBootstrapInitialChat(queryClient, bootstrapPayload);
    assert.ok(hydrated);
    assert.equal(hydrated.messages.length, LOCAL_CHAT_WINDOW_PAGE_SIZE);
    assert.equal(hydrated.windowHasOlder, true);
    assert.equal(hydrated.windowHasNewer, false);
    assert.equal(hydrated.totalMessageCount, total);
    assert.equal(hydrated.windowStartIndex, 450);
    assert.equal(hydrated.windowRevision, `${updatedAt}:${total}`);
    assert.equal(hydrated.windowCursorFound, true);
    assert.equal(hydrated.summaryRevision, "rev-500");

    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId } });
      await new Promise((resolve) => setTimeout(resolve, 25));
    });

    assert.equal(
      getCalls.length,
      0,
      "Cold-boot mount after windowed bootstrap must not call unwindowed chats:get",
    );
    assert.equal(
      windowCalls.length,
      0,
      "Cold-boot mount after windowed bootstrap must reuse seeded window without redundant chats:getWindow",
    );
    // Only the newest 50 messages are mounted on initial cold paint.
    await screen.findByText("Assistant message 499");
    assert.equal(screen.queryByText("User message 0"), null);

    // Scrolling up immediately after cold boot loads the next older 50-message page cleanly.
    const pagingContext = {
      qc: queryClient,
      chatIdRef: { current: chatId },
      windowLoadInFlightRef: { current: null as string | null },
      windowEpochRef: { current: 1 },
      windowRequestSeqRef: { current: 0 },
    };
    await loadOlderLocalWindow(pagingContext);
    assert.equal(windowCalls.length, 1);
    assert.deepEqual(windowCalls[0], {
      id: chatId,
      request: { before: "msg-00450", limit: LOCAL_CHAT_WINDOW_PAGE_SIZE },
    });

    const afterOlder = queryClient.getQueryData<Chat | null>(queryKeys.chat(chatId));
    assert.ok(afterOlder);
    assert.equal(afterOlder.messages.length, LOCAL_CHAT_WINDOW_PAGE_SIZE * 2);
    assert.equal(afterOlder.messages[0]!.id, "msg-00400");
    assert.equal(afterOlder.messages[afterOlder.messages.length - 1]!.id, "msg-00499");
    assert.equal(afterOlder.windowStartIndex, 400);
    assert.equal(afterOlder.windowHasOlder, true);
    assert.equal(afterOlder.windowHasNewer, false);
    assert.equal(afterOlder.totalMessageCount, total);

    // Immediate turn settlement right after cold boot + pagination merges in O(1).
    const settledMessage: ChatMessage = {
      id: "msg-00500",
      role: "assistant",
      content: "Fresh reply after cold boot",
      createdAt: updatedAt + 5000,
    };
    const settled = applyChatTurnSettlement(afterOlder, {
      chatId,
      message: settledMessage,
      meta: {
        id: chatId,
        workspaceId: "ws-main",
        title: `Chat ${chatId}`,
        createdAt: afterOlder.createdAt,
        updatedAt: settledMessage.createdAt,
      },
      previousSummaryRevision: "rev-500",
      summaryRevision: "rev-501",
      messageCount: 501,
    });
    assert.equal(settled.ok, true);
    if (settled.ok) {
      assert.equal(settled.chat.messages.length, LOCAL_CHAT_WINDOW_PAGE_SIZE * 2 + 1);
      assert.equal(settled.chat.messages[settled.chat.messages.length - 1]!.id, "msg-00500");
      assert.equal(settled.chat.totalMessageCount, 501);
      assert.equal(settled.chat.windowStartIndex, 400);
      assert.equal(settled.chat.windowHasOlder, true);
      assert.equal(settled.chat.windowHasNewer, false);
      assert.equal(settled.chat.windowRevision, `${settledMessage.createdAt}:501`);
    }

    // Leaving and revisiting clears the promoted marker so revisiting fetches a fresh window.
    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId: "chat-other" } });
      await new Promise((resolve) => setTimeout(resolve, 25));
    });
    windowCalls.splice(0);
    await act(async () => {
      await router.navigate({ to: "/chat/$chatId", params: { chatId } });
      await new Promise((resolve) => setTimeout(resolve, 25));
    });
    assert.deepEqual(
      windowCalls.map((call) => call.id),
      [chatId],
    );
  } finally {
    cleanup();
    queryClient.clear();
  }
});

test("hydrateBootstrapInitialChat handles empty, <=50, 5,000-msg, deleted, reconciling, and malformed payloads safely", async () => {
  const qc = new QueryClient();
  try {
    // null initialChat -> no-op
    assert.equal(hydrateBootstrapInitialChat(qc, null), null);

    // 0-message and <=50-message chats -> windowHasOlder is false
    for (const count of [0, 40, 50]) {
      const id = `chat-small-${count}`;
      const hydrated = hydrateBootstrapInitialChat(
        qc,
        makeBootstrapWindowPayload({ chatId: id, total: count }),
      );
      assert.ok(hydrated);
      assert.equal(hydrated.messages.length, count);
      assert.equal(hydrated.windowHasOlder, false);
      assert.equal(hydrated.windowHasNewer, false);
      assert.equal(hydrated.totalMessageCount, count);
      assert.equal(hydrated.windowStartIndex, 0);
    }

    // 5,000-message chat -> bounded to 50 messages with accurate tail indices
    const huge = hydrateBootstrapInitialChat(
      qc,
      makeBootstrapWindowPayload({ chatId: "chat-huge-5000", total: 5_000 }),
    );
    assert.ok(huge);
    assert.equal(huge.messages.length, LOCAL_CHAT_WINDOW_PAGE_SIZE);
    assert.equal(huge.windowHasOlder, true);
    assert.equal(huge.windowHasNewer, false);
    assert.equal(huge.totalMessageCount, 5_000);
    assert.equal(huge.windowStartIndex, 4_950);

    // Deleted/missing chat (`chat: null, reconciliation: null`) -> returns null without caching null
    const deletedRes = hydrateBootstrapInitialChat(qc, {
      chat: null,
      hasOlder: false,
      hasNewer: false,
      totalMessageCount: 0,
      windowStartIndex: 0,
      revision: "0:0",
      cursorFound: false,
      imageArtifactRecoveryPending: false,
      imageArtifactRecoveryUnavailable: false,
      reconciliation: null,
    });
    assert.equal(deletedRes, null);
    assert.equal(qc.getQueryData(queryKeys.chat("chat-missing")), undefined);

    // Provisional reconciliation when chat is null -> records reconciliation and returns null
    const recordedReconciliations: Array<{ chatId: string; workspaceId: string }> = [];
    const unsubscribe = subscribeChatReadReconciliations((owner) => {
      recordedReconciliations.push(owner);
    });
    try {
      const reconcilingRes = hydrateBootstrapInitialChat(qc, {
        chat: null,
        hasOlder: false,
        hasNewer: false,
        totalMessageCount: 0,
        windowStartIndex: 0,
        revision: "0:0",
        cursorFound: false,
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: { chatId: "chat-provisional", workspaceId: "ws-main" },
      });
      assert.equal(reconcilingRes, null);
      assert.equal(qc.getQueryData(queryKeys.chat("chat-provisional")), undefined);
      await waitFor(() => {
        assert.deepEqual(recordedReconciliations, [
          { chatId: "chat-provisional", workspaceId: "ws-main" },
        ]);
      });
    } finally {
      unsubscribe();
    }

    // Malformed / unwindowed payload (missing window metadata) -> rejects instead of caching unwindowed chat
    assert.throws(
      () =>
        hydrateBootstrapInitialChat(qc, {
          chat: {
            id: "chat-malformed",
            workspaceId: "ws-main",
            title: "Malformed",
            messages: makeWindowedMessages(0, 10),
            createdAt: 1,
            updatedAt: 2,
          },
          imageArtifactRecoveryPending: false,
          imageArtifactRecoveryUnavailable: false,
          reconciliation: null,
        } as unknown as AppBootstrapChatRead),
      /chat window response was invalid/u,
    );
    assert.equal(qc.getQueryData(queryKeys.chat("chat-malformed")), undefined);
  } finally {
    qc.clear();
  }
});

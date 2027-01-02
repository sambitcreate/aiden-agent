import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { createBotTestQueryClient } from "../../main/bots/test-providers";
import type {
  SubagentAgentsListResponse,
  SubagentMemoryEditRequest,
  SubagentMemoryView,
  SubagentRefinementProposal,
  SubagentRefinementView,
} from "../../shared/subagent-agents";
import { SubagentAgentsSettings } from "./subagent-agents-settings";

afterEach(cleanup);

const AGENTS_LIST: SubagentAgentsListResponse = {
  enabled: true,
  agents: [
    {
      id: "builtin:reviewer",
      source: "builtin",
      name: "reviewer",
      baseRole: "reviewer",
      description: "Adversarial read-only reviewer.",
      status: "approved",
      shadowsBuiltin: false,
    },
  ],
};

function makeMemoryView(entries: Array<{ id: string; text: string }>): SubagentMemoryView {
  const joined = entries.map((e) => e.text).join("\n§\n");
  return {
    enabled: true,
    agentName: "reviewer",
    scopeKey: "user",
    readable: true,
    revision: "rev1234567890abc",
    entries,
    usedBytes: Buffer.byteLength(joined, "utf8"),
    maxBytes: 16_384,
    usedLines: joined ? joined.split("\n").length : 0,
    maxLines: 200,
    maxEntries: 80,
    updatedAt: 1_700_000_000_000,
    blockedCount: 0,
  };
}

test("opens Agent detail sheet with MemoryCardIcon, adds/edits/deletes/clears memory, and suggests/applies/rolls back refinement overlay", async () => {
  let memoryEntries = [{ id: "1111111111111111", text: "Always check IPC sender validation." }];
  let refinementView: SubagentRefinementView = {
    enabled: true,
    agentName: "reviewer",
    scopeKey: "user",
    readable: true,
    activeText: "- Check IPC guards first.",
    activeRevisionId: "rev-0001",
    updatedAt: 1_700_000_000_000,
    revisions: [
      {
        revisionId: "rev-0001",
        createdAt: 1_700_000_000_000,
        summary: "Initial overlay",
        charCount: 25,
      },
    ],
    recentRunCount: 3,
    maxChars: 2_000,
  };

  const proposal: SubagentRefinementProposal = {
    agentName: "reviewer",
    scopeKey: "user",
    currentText: refinementView.activeText,
    proposedText: "- Check IPC guards first.\n- Verify O_NOFOLLOW on profile reads.",
    rationale: "Recent reviews caught symlink risks on disk reads.",
    runCount: 3,
    modelLabel: "anthropic/claude-sonnet-4",
  };

  const calls = installBotTestIpc({
    "subagents:agents:list": () => AGENTS_LIST,
    "subagents:memory:get": () => makeMemoryView(memoryEntries),
    "subagents:memory:edit": (rawReq: unknown) => {
      const req = rawReq as SubagentMemoryEditRequest;
      const previousTexts = memoryEntries.map((e) => e.text);
      if (req.action === "add") {
        memoryEntries = [...memoryEntries, { id: "2222222222222222", text: req.content }];
      } else if (req.action === "update") {
        memoryEntries = memoryEntries.map((e) =>
          e.id === req.id ? { ...e, text: req.content } : e,
        );
      } else if (req.action === "delete") {
        memoryEntries = memoryEntries.filter((e) => e.id !== req.id);
      } else if (req.action === "clear") {
        memoryEntries = [];
      }
      return { ok: true, changed: true, view: makeMemoryView(memoryEntries), previousTexts };
    },
    "subagents:refinements:get": () => refinementView,
    "subagents:refinements:suggest": () => proposal,
    "subagents:refinements:apply": (rawReq: unknown) => {
      const req = rawReq as { text: string; summary?: string };
      const prevText = refinementView.activeText;
      const prevRev = refinementView.activeRevisionId;
      refinementView = {
        ...refinementView,
        activeText: req.text,
        activeRevisionId: "rev-0002",
        revisions: [
          {
            revisionId: "rev-0002",
            createdAt: 1_700_000_005_000,
            summary: req.summary ?? "Applied",
            charCount: req.text.length,
          },
          ...refinementView.revisions,
        ],
      };
      return { view: refinementView, previousText: prevText, previousRevisionId: prevRev };
    },
    "subagents:refinements:rollback": (rawReq: unknown) => {
      const req = rawReq as { revisionId: string };
      const prevText = refinementView.activeText;
      const prevRev = refinementView.activeRevisionId;
      refinementView = {
        ...refinementView,
        activeText: "- Check IPC guards first.",
        activeRevisionId: req.revisionId,
      };
      return { view: refinementView, previousText: prevText, previousRevisionId: prevRev };
    },
  });

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <SubagentAgentsSettings />
    </QueryClientProvider>,
  );

  // Open detail sheet from agent row.
  const openBtn = await screen.findByRole("button", { name: /Memory & refinements/i });
  fireEvent.click(openBtn);

  // Verify InfoHint buttons replace raw FieldSet.hint strings.
  const memoryHintBtn = await screen.findByRole("button", { name: "About agent memory" });
  fireEvent.click(memoryHintBtn);
  const memoryTooltip = await screen.findByRole("tooltip");
  assert.match(memoryTooltip.textContent ?? "", /16 KiB/u);
  fireEvent.click(memoryHintBtn);

  const refinementHintBtn = screen.getByRole("button", { name: "About refinement overlay" });
  fireEvent.click(refinementHintBtn);
  const refinementTooltip = await screen.findByRole("tooltip");
  assert.match(refinementTooltip.textContent ?? "", /Aiden profile/u);
  fireEvent.click(refinementHintBtn);

  // Verify progressbar and Saved notes inset disclosure load.
  await screen.findByText("1 note saved");
  screen.getByRole("progressbar", { name: "Agent memory byte usage" });
  const savedNotesTrigger = screen.getByRole("button", { name: /^Saved notes/u });
  assert.equal(
    savedNotesTrigger.getAttribute("aria-expanded"),
    "false",
    "saved notes start collapsed",
  );
  fireEvent.click(savedNotesTrigger);
  assert.equal(savedNotesTrigger.getAttribute("aria-expanded"), "true");
  await screen.findByText("Always check IPC sender validation.");

  // Inline edit: Escape cancels editing without closing the detail sheet.
  fireEvent.click(screen.getByRole("button", { name: "Edit memory note 1" }));
  const editInput = screen.getByLabelText("Edit memory note");
  fireEvent.change(editInput, { target: { value: "Unsaved draft text" } });
  fireEvent.keyDown(editInput, { key: "Escape" });
  assert.equal(screen.queryByLabelText("Edit memory note"), null, "Escape exits inline edit mode");
  assert.ok(
    screen.getByRole("dialog", { name: /reviewer — Memory & Refinements/i }),
    "outer dialog stays open after Escape cancels inline edit",
  );
  assert.ok(screen.getByText("Always check IPC sender validation."));

  // Inline edit: Enter saves non-empty edits.
  fireEvent.click(screen.getByRole("button", { name: "Edit memory note 1" }));
  const editInput2 = screen.getByLabelText("Edit memory note");
  fireEvent.change(editInput2, {
    target: { value: "Always check IPC sender validation strictly." },
  });
  fireEvent.keyDown(editInput2, { key: "Enter" });
  await screen.findByText("Always check IPC sender validation strictly.");
  assert.ok(
    calls.some(
      (c) =>
        c.channel === "subagents:memory:edit" &&
        (c.args[0] as { action?: string })?.action === "update",
    ),
  );

  // Add a new memory note.
  const input = screen.getByLabelText("New memory note");
  fireEvent.change(input, { target: { value: "Verify exact key guards on IPC." } });
  fireEvent.click(screen.getByRole("button", { name: "Add note" }));
  await screen.findByText("Verify exact key guards on IPC.");
  await screen.findByText("2 notes saved");

  // Clear memory opens destructive AlertDialog before invoking clear IPC.
  fireEvent.click(screen.getByRole("button", { name: "Clear memory…" }));
  const confirmClear = await screen.findByRole("button", { name: "Clear memory" });
  fireEvent.click(confirmClear);
  await screen.findByText("No saved notes yet");
  assert.equal(
    screen.queryByText(/agent_memory/u),
    null,
    "empty state uses plain language instead of internal tool names",
  );
  assert.ok(
    calls.some(
      (c) =>
        c.channel === "subagents:memory:edit" &&
        (c.args[0] as { action?: string })?.action === "clear",
    ),
  );

  // Suggest refinement from recent runs -> review before/after diff -> Apply -> open Saved snapshots -> Rollback.
  fireEvent.click(screen.getByRole("button", { name: "Suggest refinement from recent runs…" }));
  await screen.findByText("Review diff before applying");
  screen.getByText("Before (active overlay)");
  screen.getByText("After (proposed overlay)");

  fireEvent.click(screen.getByRole("button", { name: "Apply" }));
  await waitFor(() => {
    assert.ok(calls.some((c) => c.channel === "subagents:refinements:apply"));
  });

  await screen.findByText("2 snapshots saved");
  const snapshotsTrigger = screen.getByRole("button", { name: /^Saved snapshots/u });
  assert.equal(
    snapshotsTrigger.getAttribute("aria-expanded"),
    "false",
    "saved snapshots start collapsed",
  );
  fireEvent.click(snapshotsTrigger);
  assert.equal(snapshotsTrigger.getAttribute("aria-expanded"), "true");

  const rollbackBtn = await screen.findByRole("button", {
    name: /^Rollback to /u,
  });
  fireEvent.click(rollbackBtn);
  await waitFor(() => {
    assert.ok(calls.some((c) => c.channel === "subagents:refinements:rollback"));
  });
});

test("uses plain-language copy when memory and refinement overlays are turned off", async () => {
  installBotTestIpc({
    "subagents:agents:list": () => AGENTS_LIST,
    "subagents:memory:get": () => ({ ...makeMemoryView([]), enabled: false }),
    "subagents:refinements:get": (): SubagentRefinementView => ({
      enabled: false,
      agentName: "reviewer",
      scopeKey: "user",
      readable: true,
      activeText: null,
      activeRevisionId: null,
      updatedAt: null,
      revisions: [],
      recentRunCount: 0,
      maxChars: 2_000,
    }),
  });

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <SubagentAgentsSettings />
    </QueryClientProvider>,
  );

  fireEvent.click(await screen.findByRole("button", { name: /Memory & refinements/i }));
  const dialog = await screen.findByRole("dialog", { name: /reviewer — Memory & Refinements/i });
  await screen.findByText("Per-agent memory is turned off for this launch.");
  await screen.findByText("Refinement overlays are turned off for this launch.");
  const text = dialog.textContent ?? "";
  assert.doesNotMatch(text, /AIDEN_SUBAGENT_/u);
  assert.doesNotMatch(text, /`/u);
  assert.doesNotMatch(text, /agent_memory/u);
});

test("exposes Clear overlay recovery button when stored refinement metadata is unreadable", async () => {
  let refinementView: SubagentRefinementView = {
    enabled: true,
    agentName: "reviewer",
    scopeKey: "user",
    readable: false,
    unreadableReason: "Refinement metadata file is corrupted.",
    activeText: null,
    activeRevisionId: null,
    updatedAt: null,
    revisions: [],
    recentRunCount: 0,
    maxChars: 2_000,
  };

  const calls = installBotTestIpc({
    "subagents:agents:list": () => AGENTS_LIST,
    "subagents:memory:get": () => makeMemoryView([]),
    "subagents:refinements:get": () => refinementView,
    "subagents:refinements:clear": () => {
      refinementView = {
        ...refinementView,
        readable: true,
        unreadableReason: undefined,
      };
      return { view: refinementView, previousText: null, previousRevisionId: null };
    },
  });

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <SubagentAgentsSettings />
    </QueryClientProvider>,
  );

  fireEvent.click(await screen.findByRole("button", { name: /Memory & refinements/i }));
  await screen.findByText(/Refinement metadata file is corrupted/i);
  const clearOverlayBtn = await screen.findByRole("button", { name: "Clear overlay" });
  fireEvent.click(clearOverlayBtn);
  await waitFor(() => {
    assert.ok(calls.some((c) => c.channel === "subagents:refinements:clear"));
  });
});

test("Clear memory AlertDialog stays open while clearing and shows an inline alert on failure", async () => {
  let rejectClear!: (error: Error) => void;
  installBotTestIpc({
    "subagents:agents:list": () => AGENTS_LIST,
    "subagents:memory:get": () => makeMemoryView([{ id: "m1", text: "Keep PRs focused" }]),
    "subagents:memory:edit": () =>
      new Promise<never>((_, reject) => {
        rejectClear = reject;
      }),
    "subagents:refinements:get": () => ({
      enabled: true,
      agentName: "reviewer",
      scopeKey: "user",
      readable: true,
      activeText: null,
      activeRevisionId: null,
      updatedAt: null,
      revisions: [],
      recentRunCount: 0,
      maxChars: 2_000,
    }),
  });

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <SubagentAgentsSettings />
    </QueryClientProvider>,
  );

  fireEvent.click(await screen.findByRole("button", { name: /Memory & refinements/i }));
  await screen.findByText("Keep PRs focused");
  fireEvent.click(await screen.findByRole("button", { name: "Clear memory…" }));
  const confirm = await screen.findByRole("alertdialog", { name: 'Clear memory for "reviewer"?' });
  const confirmBtn = await screen.findByRole("button", { name: "Clear memory" });
  fireEvent.click(confirmBtn);
  assert.equal(confirm.getAttribute("aria-busy"), "true");

  rejectClear(new Error("Memory file read-only"));
  const alert = await screen.findByRole("alert");
  assert.match(alert.textContent ?? "", /Memory file read-only/u);
  assert.ok(screen.getByRole("alertdialog", { name: 'Clear memory for "reviewer"?' }));
  assert.ok(screen.getByRole("button", { name: "Try again" }));
});

test("SubagentAgentDetailSheet prompts to discard unsaved edits on Close while editing a memory note", async () => {
  installBotTestIpc({
    "subagents:agents:list": () => AGENTS_LIST,
    "subagents:memory:get": () => makeMemoryView([{ id: "m1", text: "Keep PRs focused" }]),
    "subagents:refinements:get": () => ({
      enabled: true,
      agentName: "reviewer",
      scopeKey: "user",
      readable: true,
      activeText: null,
      activeRevisionId: null,
      updatedAt: null,
      revisions: [],
      recentRunCount: 0,
      maxChars: 2_000,
    }),
  });

  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <SubagentAgentsSettings />
    </QueryClientProvider>,
  );

  fireEvent.click(await screen.findByRole("button", { name: /Memory & refinements/i }));
  await screen.findByText("1 note saved");
  fireEvent.click(screen.getByRole("button", { name: /^Saved notes/u }));
  await screen.findByText("Keep PRs focused");

  fireEvent.click(screen.getByRole("button", { name: "Edit memory note 1" }));
  const editInput = screen.getByLabelText("Edit memory note") as HTMLInputElement;
  fireEvent.change(editInput, { target: { value: "Keep PRs small and focused" } });

  fireEvent.click(screen.getByRole("button", { name: "Close" }));
  await screen.findByRole("alertdialog", { name: "Discard unsaved changes?" });
  fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog") === null, true));
  assert.equal(
    (screen.getByLabelText("Edit memory note") as HTMLInputElement).value,
    "Keep PRs small and focused",
  );

  fireEvent.click(screen.getByRole("button", { name: "Close" }));
  await screen.findByRole("alertdialog", { name: "Discard unsaved changes?" });
  fireEvent.click(screen.getByRole("button", { name: "Discard changes" }));
  await waitFor(() => assert.equal(screen.queryByRole("dialog") === null, true));
});

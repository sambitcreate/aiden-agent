// Installs happy-dom and the fake IPC bridge for the mounted approvals-chip tests; must stay the first import.
import { installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test, { afterEach } from "node:test";
import * as React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClientProvider } from "@tanstack/react-query";
import { CommandSystemProvider } from "../lib/command-system";
import { LOCAL_COMPOSER_SURFACES } from "../lib/hosts/composer-surfaces";
import type { AppSettings, Chat, Provider, Workspace } from "../lib/types";
import { createBotTestQueryClient } from "../main/bots/test-providers";
import { Composer, type ComposerApprovalsPatch } from "./composer";
import { ProviderIcon } from "./provider-icon";
import type { ProviderArtwork } from "../shared/provider-artwork";
import {
  flushComposerDrafts,
  loadComposerDraft,
  markComposerSubmission,
  restoreUndeliveredGuidance,
  saveComposerDraftText,
  settleComposerSubmission,
  subscribeGuidanceRestore,
} from "../lib/composer-draft-store";

function source(relativePath: string): string {
  return readFileSync(new URL(relativePath, import.meta.url), "utf8");
}

const PROVIDER_ARTWORK: ProviderArtwork = {
  mimeType: "image/png",
  dataBase64:
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
};

test("uncertain composer submission restores text without automatically resending", () => {
  const values = new Map<string, string>();
  const prior = globalThis.localStorage;
  globalThis.localStorage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => {
      values.set(key, value);
    },
    removeItem: (key: string) => {
      values.delete(key);
    },
  } as Storage;
  try {
    saveComposerDraftText("test-chat", "Change the plan");
    markComposerSubmission("test-chat", "Change the plan");
    saveComposerDraftText("test-chat", "");
    assert.equal(loadComposerDraft("test-chat").text, "Change the plan");
    assert.equal(loadComposerDraft("test-chat").unresolvedText, "Change the plan");
    saveComposerDraftText("test-chat", "A newer thought");
    settleComposerSubmission("test-chat", true, "A newer thought");
    assert.equal(loadComposerDraft("test-chat").text, "A newer thought");
    assert.equal(loadComposerDraft("test-chat").unresolvedText, undefined);
  } finally {
    globalThis.localStorage = prior;
  }
});

test("submission refuses to clear a draft when its recovery marker cannot be saved", () => {
  const prior = globalThis.localStorage;
  globalThis.localStorage = {
    setItem: () => {
      throw new Error("Quota exceeded");
    },
  } as unknown as Storage;
  try {
    assert.throws(
      () => markComposerSubmission("full-storage-chat", "Keep this text"),
      /could not save this draft/u,
    );
  } finally {
    globalThis.localStorage = prior;
  }
});

test("undelivered Steer guidance is appended to the draft, never resent", () => {
  const values = new Map<string, string>();
  const prior = globalThis.localStorage;
  globalThis.localStorage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => {
      values.set(key, value);
    },
    removeItem: (key: string) => {
      values.delete(key);
    },
  } as Storage;
  try {
    // Unmounted chat: the device-local draft keeps the existing text first.
    saveComposerDraftText("guidance-chat", "Unsent note");
    restoreUndeliveredGuidance("guidance-chat", ["Use smaller commits"]);
    assert.equal(loadComposerDraft("guidance-chat").text, "Unsent note\n\nUse smaller commits");

    // Mounted composer: it merges with its live text, so storage is left to it.
    const received: string[][] = [];
    const unsubscribe = subscribeGuidanceRestore("guidance-chat", (guidance) => {
      received.push([...guidance]);
    });
    restoreUndeliveredGuidance("guidance-chat", ["Second thought"]);
    unsubscribe();
    assert.deepEqual(received, [["Second thought"]]);
    assert.equal(loadComposerDraft("guidance-chat").text, "Unsent note\n\nUse smaller commits");
  } finally {
    globalThis.localStorage = prior;
  }
});

test("busy composer actions are closed while Stop is settling", () => {
  const composer = source("./composer.tsx");
  assert.match(composer, /stoppingGeneration = false,/u);
  assert.match(composer, /!composerInputLocked &&\s*!\(isGenerating && stoppingGeneration\)/u);
  assert.match(composer, /subscribeGuidanceRestore\(chatId, \(guidance\) => \{/u);
  assert.match(composer, /mergeRestoredGuidance\(current, guidance\)/u);
});

test("custom provider artwork keeps its original pixels instead of becoming a mask", () => {
  const markup = renderToStaticMarkup(
    <ProviderIcon
      providerId="custom:color-logo"
      providerLabel="Color logo"
      artwork={PROVIDER_ARTWORK}
      className="size-4"
    />,
  );

  assert.match(markup, /^<img /u);
  assert.match(markup, /data-provider-icon="custom"/u);
  assert.match(markup, /src="data:image\/png;base64,/u);
  assert.match(markup, /class="shrink-0 object-contain size-4"/u);
  assert.doesNotMatch(markup, /mask-image|background-color/u);
});

test("composer focus tints the whole shell, not only the textarea", () => {
  const composer = source("./composer.tsx");
  const styles = source("../styles.css");
  assert.match(composer, /composer-shell/u);
  assert.match(
    composer,
    /className="max-h-48 border-0 bg-transparent px-1\.5 outline-none focus:bg-transparent"/u,
  );
  assert.match(
    styles,
    /\.composer-shell:focus-within\s*\{[\s\S]*color-mix\(in srgb, var\(--surface-popover\) 98%, var\(--text-primary\)\)/u,
  );
  assert.match(
    styles,
    /:root\s+:where\(\s*input:not\(\[type="range"\]\):not\(\[type="color"\]\):not\(\[type="checkbox"\]\):not\(\[type="radio"\]\),\s*textarea\s*\):focus-visible\s*\{\s*outline: none !important;\s*\}/u,
  );
  assert.match(
    styles,
    /:root\s+:where\(\s*button,[^}]+\):focus-visible\s*\{\s*outline: 2px solid var\(--focus-ring\) !important;\s*outline-offset: var\(--keyboard-focus-offset, 2px\) !important;/u,
  );
});

test("composer context controls stay compact without exposing provider copy", () => {
  const composer = source("./composer.tsx");
  const modelPopover = source("./agent-model-popover.tsx");

  assert.doesNotMatch(composer, /bg-control\/80/u);
  assert.match(modelPopover, /\? selected\.label\s*: hasUnavailableSelection/u);
  assert.match(
    modelPopover,
    /`Selected model: \$\{selected\.label\}\$\{onStop \? `, \$\{onStop\.label\} on the Agent Slider` : ""\}\. Choose a model\.`/u,
  );
  assert.doesNotMatch(modelPopover, /ChevronsUpDown/u);
  assert.doesNotMatch(modelPopover, /Selected model: \$\{selected\.label\} from/u);
  assert.doesNotMatch(modelPopover, /\$\{selected\.label\} · \$\{selected\.providerLabel\}/u);
});

test("composer routes Finder drops and raster paste through the fixed preload bridge", () => {
  const composer = source("./composer.tsx");
  const preload = source("../preload-attachments.ts");
  const ipc = source("../lib/ipc.ts");

  assert.match(composer, /onDragOver=\{handleDragOver\}/u);
  assert.match(composer, /onDrop=\{handleDrop\}/u);
  assert.match(composer, /onPaste=\{handlePaste\}/u);
  assert.match(composer, /attachmentOperationRef\.current\.isBusy \|\| attaching/u);
  assert.match(composer, /Wait for the current attachments to finish loading/u);
  assert.match(composer, /plannedBytes \+ file\.size > remainingInlineBytes/u);
  assert.match(ipc, /window\.aidenAPI\.attachments\.readDroppedFiles/u);
  assert.match(ipc, /window\.aidenAPI\.attachments\.readClipboardImages/u);
  assert.match(preload, /getPathForFile\(file: File\): string/u);
  assert.doesNotMatch(preload, /file\.path/u);
});

test("chat surfaces share the responsive centered chat-column contract", () => {
  const composer = source("./composer.tsx");
  const messages = source("./message-list.tsx");
  const chatPane = source("../main/chat-pane.tsx");
  const styles = source("../styles.css");

  for (const surface of [composer, messages, chatPane]) {
    assert.match(surface, /aiden-dock-inset chat-content-column/u);
    assert.doesNotMatch(surface, /max-w-3xl/u);
  }

  assert.match(styles, /--chat-content-max-width:\s*52rem;/u);
  assert.match(
    styles,
    /\.chat-content-column\s*\{[\s\S]*width:\s*100%;[\s\S]*max-width:\s*var\(--chat-content-max-width\);[\s\S]*margin-inline:\s*auto;/u,
  );
});

test("composer slash palette is an overlaid textarea-owned accessible listbox", () => {
  const composer = source("./composer.tsx");
  const palette = source("./composer-slash-palette.tsx");

  assert.doesNotMatch(
    composer.slice(
      composer.indexOf("<Textarea"),
      composer.indexOf("/>", composer.indexOf("<Textarea")),
    ),
    /aria-expanded=/u,
  );
  assert.match(composer, /event\.key === "PageDown"/u);
  assert.match(palette, /data-browser-occluder/u);
  assert.doesNotMatch(palette, /role="group"/u);
  assert.match(palette, /aria-live="polite"/u);
  assert.match(palette, /onPointerDown=\{\(event\) => event\.preventDefault\(\)\}/u);
  assert.match(palette, /result\.command\.title/u);
  assert.doesNotMatch(palette, /`\/\$\{result\.command\.name\}`/u);
  assert.doesNotMatch(palette, /`\/\$\{alias\}`/u);
  assert.match(palette, /const detail = unavailableReason \?\? description/u);
  assert.doesNotMatch(palette, /Commands and skills/u);
  assert.doesNotMatch(palette, /composer-slash-shortcuts/u);
  assert.doesNotMatch(palette, />Commands</u);
  assert.doesNotMatch(palette, />Skills</u);
  assert.match(palette, /mode === "command" \? "Slash commands" : "Skills"/u);
  assert.match(composer, /mode=\{slashSession\.kind\}/u);
  assert.match(composer, /result\.kind !== session\.kind/u);
  assert.match(composer, /slashSession\?\.kind === "skill" && skillCatalog\.isError/u);
  assert.match(
    composer,
    /setAttaching\(false\);\s*requestAnimationFrame\(\(\) => \{\s*if \(attachmentOperationRef\.current\.isCurrent\(token\)\)/u,
  );
  assert.match(palette, /data-presence=\{presenceState\}/u);
  const attemptIndex = composer.indexOf("const attempted = attemptSlashCommandAction");
  const completionIndex = composer.indexOf(
    "const attempt = asyncAction ? await attempted.completion : attempted",
  );
  const handledIndex = composer.indexOf("if (!attempt.handled)", completionIndex);
  const commitIndex = composer.lastIndexOf("setText(nextText)");
  for (const index of [attemptIndex, completionIndex, handledIndex, commitIndex]) {
    assert.notEqual(index, -1, "The slash action commit contract must remain present.");
  }
  assert.ok(
    attemptIndex < completionIndex && completionIndex < handledIndex && handledIndex < commitIndex,
    "The draft token must only be consumed after successful sync or async action completion.",
  );
  assert.match(composer, /const attempt = asyncAction \? await attempted\.completion : attempted/u);
  assert.match(
    composer,
    /asyncAction &&[\s\S]{0,500}slashActionDraftCommitIsCurrent\(expectedCommit[\s\S]{0,500}slashActionCommitIsCurrent\(expectedCommit/u,
  );
  assert.match(composer, /React\.useLayoutEffect\(\(\) => \{[\s\S]*slashPaletteBlockedRef/u);
  assert.match(composer, /slashTabAcceptsSelection\([\s\S]*slashActionPendingRef\.current/u);
  assert.match(composer, /skillSelectionEnabled/u);
  assert.match(composer, /Remove \$\{selectedSkill\.invocation\.displayName\} skill from message/u);
  const optimisticClear = composer.indexOf('setText("");');
  const sendAwait = composer.indexOf("await submit(");
  assert.ok(optimisticClear >= 0 && optimisticClear < sendAwait);
  assert.match(
    composer,
    /if \(sendPendingRef\.current \|\| firstSendPendingRef\.current\) return false;/u,
  );
  assert.match(composer, /type: "send-started"/u);
  assert.match(composer, /failedSendDraft\(payload\.draftText, currentDraft\)/u);
  assert.match(composer, /failedSendAttachments\([\s\S]{0,160}payload\.attachments/u);
  assert.match(
    composer,
    /markComposerSubmission\(\s*chatId,\s*messageWithMentions\(payload\.mentions \?\? \[\], payload\.draftText\)\s*,?\s*\)/u,
  );
  assert.match(composer, /settleComposerSubmission\(chatId, true, draftRef\.current\.text\)/u);
  assert.match(
    composer,
    /if \(result\.command\.action\.kind === "composer-instruction"\) return;/u,
  );
});

test("selected session slash commands dispatch through explicit Aiden-owned workflows", () => {
  const composer = source("./composer.tsx");
  const branchPicker = source("./git-branch-picker.tsx");
  const chatPane = source("../main/chat-pane.tsx");
  const ipc = source("../lib/ipc.ts");
  const mainHandlers = source("../../main/handlers/chats.ts");

  assert.match(composer, /title="Fork from a completed turn"/u);
  assert.match(
    composer,
    /Private reasoning, tool state, and subagent runtime records are omitted/u,
  );
  assert.match(composer, /title="Session details"/u);
  assert.match(composer, /Stored Aiden chat information/u);
  assert.match(composer, /title="Sign out of a provider"/u);
  assert.match(composer, /removes Aiden&apos;s encrypted \{logoutProvider\?\.label/u);
  assert.match(composer, /authenticatedProviders\.map\(\(provider\)/u);
  assert.match(composer, /openWorktreeOnMount=\{worktreeRequest > 0\}/u);
  assert.match(composer, /programmaticReturnFocusRef=\{inputRef\}/u);
  assert.match(
    composer,
    /readOnly=\{composerInputLocked \|\| firstSendPending \|\| dictationPreviewing\}/u,
  );
  assert.match(composer, /role="status" aria-live="polite"/u);
  assert.match(branchPicker, /openManagedWorktree \? "worktree" : null/u);
  assert.match(chatPane, /logoutBuiltinProvider\(qc, providerId\)/u);
  assert.match(chatPane, /provider\.canLogout === true/u);
  assert.match(ipc, /"chats:export", \{ chatId \}/u);
  assert.doesNotMatch(ipc, /chats:export[\s\S]{0,120}(?:filePath|outputPath|targetPath)/u);
  assert.match(mainHandlers, /dialog\.showSaveDialog\(parent/u);
  assert.match(mainHandlers, /llmClient\.beginChatExport\(chatId\)/u);
  assert.match(branchPicker, /openWorktreeOnMount[\s\S]{0,500}programmaticReturnFocusRef/u);
  assert.match(branchPicker, /programmaticOriginRef = React\.useRef\(openManagedWorktree\)/u);
  assert.match(branchPicker, /programmaticOriginRef\.current = false/u);
});

test("visualize preserves the slash draft when validation rejects the send", () => {
  const composer = source("./composer.tsx");
  assert.match(composer, /if \(!nextPrompt\) \{[\s\S]{0,180}return false;/u);
  assert.match(
    composer,
    /selectedSkillState && selectedSkillState\.state !== "valid"[\s\S]{0,180}return false;/u,
  );
  assert.match(
    composer,
    /return sendComposerPayload\(\{[\s\S]{0,260}draftText: text,[\s\S]{0,260}visualize: true/u,
  );
});

// The picker's own blocked behaviour is rendered in workspace-picker.test.tsx.
test("workspace picker closes and exposes a persistent reason when workspace changes are blocked", () => {
  const composer = source("./composer.tsx");
  assert.match(composer, /blockedReason=\{workspaceChangeBlockedReason\}/u);
  assert.match(composer, /key=\{workspaceChangeBlockedReason \? "blocked" : "available"\}/u);
  assert.match(composer, /Workspace unavailable: \$\{workspaceChangeBlockedReason\}/u);
});

test("first-send draft freeze blocks edits and browser annotation delivery until commit", () => {
  const composer = source("./composer.tsx");
  assert.match(composer, /firstSendPendingRef\.current = freezeWhileSending/u);
  assert.match(composer, /inert=\{firstSendPending \|\| undefined\}/u);
  assert.match(
    composer,
    /if \(firstSendPendingRef\.current \|\| sendPendingRef\.current \|\| !available\(\)\) return false/u,
  );
  assert.match(composer, /role="status"[\s\S]{0,120}?Sending…/u);
});

test("reopening a draft uses its shared pending state instead of fresh composer state", () => {
  const composer = source("./composer.tsx");
  const pane = source("../main/chat-pane.tsx");
  assert.match(pane, /firstMessageSaving=\{draft\?\.sending === true\}/u);
  assert.match(
    composer,
    /const firstSendPending = firstMessageSaving \|\| \(freezeWhileSending && sending\)/u,
  );
  assert.match(composer, /!firstMessageSaving &&/u);
  assert.match(
    composer,
    /if \(sendPendingRef\.current \|\| firstSendPendingRef\.current\) return false/u,
  );
});

test("voice recovery preserves the draft and offers a direct settings action", () => {
  const composer = source("./composer.tsx");
  const recorder = `${source("../lib/use-voice-recorder.ts")}\n${source("../lib/voice-recorder-engine.ts")}`;
  assert.match(composer, /voice.lastError/u);
  assert.match(composer, /Open voice settings/u);
  assert.match(composer, /Your draft is still here/u);
  assert.match(composer, /voice.dismissError/u);
  assert.match(recorder, /setLastError\(message\)/u);
  assert.match(composer, /onOpenSettings && readinessSettingsSection/u);
});

test("all asynchronous attachment entry points fence completion and current draft limits", () => {
  const composer = source("./composer.tsx");
  assert.match(composer, /return \(\) => operation\.cancel\(\)/u);
  assert.match(composer, /attachmentVisionRef\.current = visionSupported/u);
  assert.match(
    composer,
    /acceptComposerAttachments\(\s*attachmentsRef\.current,\s*added,\s*attachmentVisionRef\.current !== false/u,
  );
  for (const [start, end] of [
    ["const handleAttach =", "const readDroppedAttachments ="],
    ["const readDroppedAttachments =", "const readClipboardImages ="],
    ["const readClipboardImages =", "const handleDrop ="],
  ]) {
    const handler = composer.slice(composer.indexOf(start), composer.indexOf(end));
    assert.match(handler, /if \(token === null\) return/u);
    assert.match(
      handler,
      /await attachmentsApi\.[\s\S]*?if \(!attachmentOperationRef\.current\.isCurrent\(token\)\) return;[\s\S]*?acceptReadAttachments/u,
    );
    assert.match(
      handler,
      /catch \(error\) \{\s*if \(!attachmentOperationRef\.current\.isCurrent\(token\)\) return/u,
    );
    assert.match(handler, /finishAttachmentRead\(token\)/u);
  }
  assert.match(
    composer,
    /if \(!attachmentOperationRef\.current\.isCurrent\(token\)\) return;\s*const added = await attachmentsApi\.readClipboardImages/u,
  );
});

test("compaction keeps draft attachment and skill removal aligned with input locking", () => {
  const composer = source("./composer.tsx");
  assert.match(composer, /disabled=\{composerInputLocked\}\s*onClick=\{\(\) => removeAttachment/u);
  assert.match(
    composer,
    /disabled=\{composerInputLocked\}\s*onClick=\{\(\) => \{\s*dispatchSkillSelection\(\{ type: "remove"/u,
  );
});

afterEach(cleanup);

const USABLE_MODEL = {
  id: "openai",
  kind: "openai",
  label: "OpenAI",
  baseUrl: "https://api.openai.com/v1",
  models: ["gpt-5"],
  needsKey: true,
  hasKey: true,
} as Provider;

function mountApprovals(
  workspace: Partial<Workspace>,
  options: { settings?: Partial<AppSettings>; providers?: Provider[] } = {},
) {
  installBotTestIpc({
    "settings:get": () => options.settings ?? { approvalModeOrigin: "fresh" },
    "providers:list": () => options.providers ?? [USABLE_MODEL],
  });
  const patches: ComposerApprovalsPatch[] = [];
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <CommandSystemProvider>
        <Composer
          ready
          hasMessages
          chatId="approvals-chat"
          onSend={async () => undefined}
          onStop={() => undefined}
          isGenerating={false}
          surfaces={LOCAL_COMPOSER_SURFACES}
          workspace={
            {
              id: "site",
              name: "Site",
              folderPath: "/tmp/site",
              permission: "ask",
              createdAt: 1,
              updatedAt: 1,
              ...workspace,
            } as Workspace
          }
          onChangeApprovals={(patch) => {
            patches.push(patch);
          }}
        />
      </CommandSystemProvider>
    </QueryClientProvider>,
  );
  return patches;
}

/** Waits for settings and providers to load, so the chip reflects them. */
async function settled() {
  await waitFor(() => assert.ok(screen.getByRole("textbox")));
  await new Promise((resolve) => setTimeout(resolve, 20));
}

function approvalOptions() {
  return within(screen.getByRole("radiogroup", { name: "Approvals" }))
    .getAllByRole("radio")
    .map(
      (radio) =>
        `${radio.getAttribute("aria-label")}${radio.getAttribute("aria-checked") === "true" ? " (on)" : ""}`,
    );
}

test("a workspace that follows Settings → Approvals shows no approvals chip", async () => {
  mountApprovals({}, { settings: { approvalMode: "ask" } });
  await settled();
  assert.equal(screen.queryByRole("button", { name: /^Approvals:/u }), null);
  assert.equal(screen.queryByRole("radiogroup", { name: "Approvals" }), null);
});

test("a customized workspace shows its mode, and Use Settings hands it back to the global mode", async () => {
  const patches = mountApprovals({ approvalMode: "never" }, { settings: { approvalMode: "ask" } });
  await settled();
  const chip = await screen.findByRole("button", { name: "Approvals: Never ask. Show options." });
  fireEvent.click(chip);
  assert.deepEqual(approvalOptions(), [
    "Approvals: Use Settings (Ask)",
    "Approvals: Auto",
    "Approvals: Ask",
    "Approvals: Never ask (on)",
  ]);
  assert.ok(
    screen.getByRole("radio", {
      name: "Approvals: Never ask",
      description:
        "Runs commands, changes files and uses Computer Use without asking. Your block rules and hooks apply.",
    }),
  );
  fireEvent.click(screen.getByRole("radio", { name: "Approvals: Ask" }));
  // Choices wait while a change is saving.
  await waitFor(() =>
    assert.equal(screen.getByRole("button", { name: /^Approvals:/u }).textContent, "Never ask"),
  );
  fireEvent.click(screen.getByRole("radio", { name: "Approvals: Use Settings (Ask)" }));
  assert.deepEqual(patches, [{ approvalMode: "ask" }, { approvalMode: null }]);
});

test("choosing an approvals option from the keyboard keeps the menu open for the next choice", async () => {
  const patches = mountApprovals({ approvalMode: "never" }, { settings: { approvalMode: "ask" } });
  await settled();
  const chip = await screen.findByRole("button", { name: "Approvals: Never ask. Show options." });
  fireEvent.click(chip);
  // Keyboard activation carries no click count (detail 0); a pointer click closes the menu instead.
  fireEvent.click(screen.getByRole("radio", { name: "Approvals: Ask" }), { detail: 0 });
  assert.equal(chip.getAttribute("aria-expanded"), "true");
  assert.deepEqual(patches, [{ approvalMode: "ask" }]);
});

test("a workspace stored as Full access reads as Never ask, and Auto needs a usable model", async () => {
  mountApprovals({ permission: "full" }, { providers: [] });
  await settled();
  fireEvent.click(
    await screen.findByRole("button", { name: "Approvals: Never ask. Show options." }),
  );
  // With no usable model the global mode is Ask, and Auto isn't offered.
  assert.deepEqual(approvalOptions(), [
    "Approvals: Use Settings (Ask)",
    "Approvals: Ask",
    "Approvals: Never ask (on)",
  ]);
});

test("a Chat only workspace keeps its chip and points to Workspace settings instead of changing it here", async () => {
  const patches = mountApprovals({ permission: "none" });
  await settled();
  fireEvent.click(
    await screen.findByRole("button", { name: "Approvals: Chat only. Show options." }),
  );
  assert.equal(screen.queryByRole("radiogroup", { name: "Approvals" }), null);
  fireEvent.click(screen.getByRole("button", { name: "Workspace settings…" }));
  assert.deepEqual(patches, []);
});

test("a No workspace chat always shows the chip and can switch to Chat only and back", async () => {
  const patches = mountApprovals({ noWorkspace: true }, { settings: { approvalMode: "auto" } });
  await settled();
  fireEvent.click(await screen.findByRole("button", { name: "Approvals: Auto. Show options." }));
  assert.deepEqual(approvalOptions(), [
    "Approvals: Use Settings (Auto) (on)",
    "Approvals: Auto",
    "Approvals: Ask",
    "Approvals: Never ask",
    "Approvals: Chat only",
  ]);
  fireEvent.click(screen.getByRole("radio", { name: "Approvals: Chat only" }));
  assert.deepEqual(patches, [{ permission: "none" }]);
  cleanup();

  const fromChatOnly = mountApprovals({ noWorkspace: true, permission: "none" });
  await settled();
  fireEvent.click(
    await screen.findByRole("button", { name: "Approvals: Chat only. Show options." }),
  );
  fireEvent.click(screen.getByRole("radio", { name: "Approvals: Ask" }));
  // Leaving Chat only turns folder work back on with the chosen mode.
  assert.deepEqual(fromChatOnly, [{ approvalMode: "ask", permission: "ask" }]);
});

test("arrow keys move between approval choices without changing them; Enter chooses", async () => {
  const patches = mountApprovals({ approvalMode: "ask" });
  await settled();
  fireEvent.click(await screen.findByRole("button", { name: "Approvals: Ask. Show options." }));
  const current = screen.getByRole("radio", { name: "Approvals: Ask" });
  current.focus();
  fireEvent.keyDown(current, { key: "ArrowDown" });
  assert.equal(document.activeElement, screen.getByRole("radio", { name: "Approvals: Never ask" }));
  fireEvent.keyDown(document.activeElement!, { key: "Home" });
  assert.equal(
    document.activeElement,
    screen.getByRole("radio", { name: "Approvals: Use Settings (Auto)" }),
  );
  assert.deepEqual(patches, []);
  fireEvent.keyDown(document.activeElement!, { key: "Enter" });
  assert.deepEqual(patches, [{ approvalMode: null }]);
});

test("approvals menu ignores stationary post-mount pointer events and opens only on real hover movement", async () => {
  mountApprovals({ approvalMode: "ask" });
  await settled();
  const trigger = await screen.findByRole("button", { name: "Approvals: Ask. Show options." });
  assert.equal(trigger.getAttribute("aria-expanded"), "false");

  // Stationary synthetic pointerenter / zero-movement pointermove after reload must not pop open the menu.
  fireEvent.pointerEnter(trigger.parentElement!);
  fireEvent.pointerMove(trigger, { clientX: 520, clientY: 750, movementX: 0, movementY: 0 });
  assert.equal(trigger.getAttribute("aria-expanded"), "false");

  // Moving the pointer to a new coordinate opens the menu, and leaving closes it.
  fireEvent.pointerMove(trigger, { clientX: 524, clientY: 750, movementX: 4, movementY: 0 });
  assert.equal(trigger.getAttribute("aria-expanded"), "true");

  fireEvent.pointerLeave(trigger.parentElement!);
  assert.equal(trigger.getAttribute("aria-expanded"), "false");

  // Keyboard Focus -> Escape while the pointer is outside must not block a subsequent hover.
  fireEvent.focus(trigger);
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
  fireEvent.keyDown(trigger, { key: "Escape" });
  assert.equal(trigger.getAttribute("aria-expanded"), "false");

  fireEvent.pointerEnter(trigger.parentElement!);
  fireEvent.pointerMove(trigger, { clientX: 526, clientY: 750, movementX: 2, movementY: 0 });
  assert.equal(trigger.getAttribute("aria-expanded"), "true");
});

test("closed composer dialogs stay unmounted and typing skips duplicate selection renders and flushes on blur", async () => {
  flushComposerDrafts();
  localStorage.clear();
  installBotTestIpc({
    "settings:get": () => ({ approvalModeOrigin: "fresh" }),
    "providers:list": () => [USABLE_MODEL],
  });

  let reduceReads = 0;
  const rawMessages = [
    {
      id: "m1",
      role: "user" as const,
      content: "hello",
      createdAt: 1,
    },
    {
      id: "m2",
      role: "assistant" as const,
      content: "hi there",
      createdAt: 2,
    },
  ];
  const trackedMessages = new Proxy(rawMessages, {
    get(target, prop, receiver) {
      if (prop === "reduce") reduceReads += 1;
      return Reflect.get(target, prop, receiver);
    },
  });
  const sessionChat = {
    id: "composer-perf-chat",
    title: "Perf Chat",
    messages: trackedMessages,
    createdAt: 100,
    updatedAt: 200,
    workspaceId: "site",
  } as unknown as Chat;

  let commits = 0;
  render(
    <QueryClientProvider client={createBotTestQueryClient()}>
      <CommandSystemProvider>
        <React.Profiler
          id="composer-perf"
          onRender={() => {
            commits += 1;
          }}
        >
          <Composer
            ready
            hasMessages
            chatId="composer-perf-chat"
            sessionChat={sessionChat}
            authenticatedProviders={[{ id: "openai", label: "OpenAI", detail: "API key" }]}
            onSend={async () => undefined}
            onStop={() => undefined}
            isGenerating={false}
            surfaces={LOCAL_COMPOSER_SURFACES}
            workspace={
              {
                id: "site",
                name: "Site",
                folderPath: "/tmp/site",
                permission: "ask",
                createdAt: 1,
                updatedAt: 1,
              } as Workspace
            }
          />
        </React.Profiler>
      </CommandSystemProvider>
    </QueryClientProvider>,
  );

  const textbox = (await screen.findByRole("textbox")) as HTMLTextAreaElement;
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 40));
  });
  assert.equal(reduceReads, 0, "closed session dialog does not reduce message attachments");

  await act(async () => {
    fireEvent.change(textbox, {
      target: { value: "hello", selectionStart: 5, selectionEnd: 5 },
    });
    fireEvent.select(textbox, {
      target: { selectionStart: 5, selectionEnd: 5 },
    });
  });
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 60));
  });

  commits = 0;
  await act(async () => {
    fireEvent.change(textbox, {
      target: { value: "hello!", selectionStart: 6, selectionEnd: 6 },
    });
    fireEvent.select(textbox, {
      target: { selectionStart: 6, selectionEnd: 6 },
    });
  });
  assert.equal(commits, 1, "onChange + identical onSelect renders only once");
  assert.equal(
    localStorage.getItem("aiden:composer-draft:composer-perf-chat"),
    null,
    "trailing draft write waits past immediate keystroke",
  );

  await act(async () => {
    fireEvent.select(textbox, {
      target: { selectionStart: 2, selectionEnd: 2 },
    });
  });
  assert.equal(commits, 1, "caret moves inside plain prose do not re-render Composer");

  await act(async () => {
    fireEvent.blur(textbox);
  });
  assert.deepEqual(JSON.parse(localStorage.getItem("aiden:composer-draft:composer-perf-chat")!), {
    version: 1,
    text: "hello!",
  });
  assert.equal(reduceReads, 0);

  flushComposerDrafts();
  localStorage.clear();
});

test("Composer switches chatId in place without remounting textarea or leaking drafts/UI state", async () => {
  flushComposerDrafts();
  localStorage.clear();
  installBotTestIpc({
    "settings:get": () => ({ approvalModeOrigin: "fresh" }),
    "providers:list": () => [USABLE_MODEL],
  });

  saveComposerDraftText("switch-chat-a", "Draft for A");
  saveComposerDraftText("switch-chat-b", "Draft for B");

  const queryClient = createBotTestQueryClient();
  const baseProps = {
    ready: true,
    hasMessages: true,
    isGenerating: false,
    onSend: async () => undefined,
    onStop: () => undefined,
    sessionChat: {
      id: "switch-chat-a",
      title: "Chat A",
      workspaceId: "ws-1",
      model: USABLE_MODEL.models[0],
      createdAt: 1,
      updatedAt: 1,
      messages: [],
    },
    authenticatedProviders: [{ id: "openai", label: "OpenAI", detail: "API key" }],
  };

  let rendered!: ReturnType<typeof render>;
  await act(async () => {
    rendered = render(
      <QueryClientProvider client={queryClient}>
        <CommandSystemProvider>
          <Composer {...baseProps} chatId="switch-chat-a" />
        </CommandSystemProvider>
      </QueryClientProvider>,
    );
  });

  const beforeTextarea = rendered.getByRole("textbox") as HTMLTextAreaElement;
  assert.equal(beforeTextarea.value, "Draft for A");

  await act(async () => {
    fireEvent.change(beforeTextarea, { target: { value: "Edited A" } });
  });
  assert.equal(beforeTextarea.value, "Edited A");

  await act(async () => {
    rendered.rerender(
      <QueryClientProvider client={queryClient}>
        <CommandSystemProvider>
          <Composer
            {...baseProps}
            chatId="switch-chat-b"
            sessionChat={{ ...baseProps.sessionChat, id: "switch-chat-b", title: "Chat B" }}
          />
        </CommandSystemProvider>
      </QueryClientProvider>,
    );
  });

  const afterTextarea = rendered.getByRole("textbox") as HTMLTextAreaElement;
  assert.equal(afterTextarea, beforeTextarea, "Composer must preserve its textarea DOM node");
  assert.equal(afterTextarea.value, "Draft for B");

  await act(async () => {
    rendered.rerender(
      <QueryClientProvider client={queryClient}>
        <CommandSystemProvider>
          <Composer {...baseProps} chatId="switch-chat-a" />
        </CommandSystemProvider>
      </QueryClientProvider>,
    );
  });

  assert.equal((rendered.getByRole("textbox") as HTMLTextAreaElement).value, "Edited A");

  flushComposerDrafts();
  localStorage.clear();
});

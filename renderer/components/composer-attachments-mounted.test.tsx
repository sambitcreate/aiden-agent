import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import path from "node:path";
import { createRequire } from "node:module";
import test from "node:test";
import { build } from "esbuild";
import { DOMImplementation } from "@xmldom/xmldom";
import * as React from "react";
import type { Composer } from "./composer.js";
import type { Attachment } from "../lib/types.js";
import { attachmentInlineBytesRemaining } from "../shared/attachment-contract.js";
import { composerSurfacesFor, LOCAL_COMPOSER_SURFACES } from "../lib/hosts/composer-surfaces.js";
import {
  HostChatControlError,
  type HostChatAdapter,
  type HostChatCapability,
  type HostChatSendInput,
  type HostChatTurnReceipt,
} from "../lib/hosts/host-chat-adapter.js";
import { ChatIntentLedger } from "../lib/hosts/chat-intent-ledger.js";
import { ChatSessionControl } from "../lib/hosts/chat-session-control.js";
import { remoteComposerActions } from "../main/remote-chat-view.js";
import { hostResourceKey } from "../shared/peer-host.js";
import { BACKGROUND_RESPONSE_READINESS_MESSAGE } from "../lib/composer-placeholder.js";

// Mount the production Composer and its send/restore/attachment logic. Replace only
// peripheral UI, device hooks, and IPC; no lifecycle logic is copied into this fixture.
async function loadComposer() {
  const directory = await mkdtemp(path.resolve("node_modules/.composer-attachments-test-"));
  const outfile = path.join(directory, "composer.cjs");
  const uiStub = `import React from 'react';
      const primitive = tag => ({children, ...props}) => React.createElement(tag,
        Object.fromEntries(Object.entries(props).filter(([key]) => /^(aria-|data-|on)/.test(key) || ['ref','value','disabled','readOnly','className','role','placeholder'].includes(key))), children);
      export const Button=primitive('button'), Textarea=primitive('textarea'), Input=primitive('input'), Text=primitive('span');
      export const Dialog=()=>null, AlertDialog=()=>null, DropdownMenu=()=>null, DropdownMenuContent=()=>null, DropdownMenuItem=()=>null, DropdownMenuTrigger=()=>null;
      export const toast=Object.fromEntries(['info','error','success'].map(level => [level, message => (globalThis.__composerToasts ??= []).push(message)]));`;
  const stubs: Record<string, string> = {
    "./ui": uiStub,
    "./ui-core": uiStub,
    "./ui-overlays": uiStub,
    "./ui-toast": uiStub,
    "../lib/use-voice-recorder":
      'export const useVoiceRecorder=()=>({liveTranscript:{committed:"",tentative:""}});',
    "../lib/queries":
      "export const useSettings=()=>({ data: globalThis.__composerSettings }); export const useProviders=()=>({ data: [] }); export const useDiscoveredSkills=(scope)=>{ (globalThis.__composerSkillScopes ??= []).push(scope ?? null); return {}; }; export const useWorkspaceFileIndex=()=>({});",
    "./workspace-settings-dialog": "export const openWorkspaceSettings=()=>{};",
    "../lib/workspace-settings-dialog-state": "export const openWorkspaceSettings=()=>{};",
    "../lib/command-system":
      "export const useCommandActions=()=>({canExecute:()=>false,execute:()=>false,binding:()=>null,register:()=>()=>{},openMode:()=>{},setPaletteOpen:()=>{}}); export const useCommandSystem=useCommandActions; export const useCommandHandler=()=>{};",
    "../lib/ipc":
      "export const attachmentsApi=globalThis.__composerAttachmentFixture.api; export const browserApi={onEvent: callback => { globalThis.__composerAttachmentFixture.browserEvent=callback; return ()=>{}; }}; export const chatsApi={setGoalCheck: async (...args) => { (globalThis.__composerFollowThrough ??= []).push(['until', ...args]); }, followPullRequest: async (...args) => { (globalThis.__composerFollowThrough ??= []).push(['follow', ...args]); }};",
    "./git-branch-picker": "export const GitBranchPicker=()=>null;",
    "./workspace-picker": "export const WorkspacePicker=()=>null;",
    "./composer-context-bar":
      "export const ComposerContextBar=()=>null; export const useAutoHideComposerContext=()=>true;",
    "./use-composer-context-chips":
      "export const useComposerContextChips=()=>({chips:{workspace:true,machine:false,branch:false,changesBadge:0,pullRequest:false,barMode:'full'},pullRequestAnnouncement:''});",
    "./chat-pull-requests": "export const ChatPullRequestsChip=()=>null;",
    "./follow-through-chips": "export const FollowThroughChips=()=>null;",
    "./chat-task-chips": "export const ChatTaskChip=()=>null;",
    "./started-chats-chip": "export const StartedChatsChip=()=>null;",
    "./busy-send-button": "export const BusySendButton=()=>null;",
    "./grabbed-element-chip": "export const GrabbedElementChips=()=>null;",
    "./quote-chip": "export const QuoteChips=()=>null;",
    "./provider-icon": "export const ProviderIcon=()=>null;",
    // Tests set the open chat's design mode on globalThis; null means design mode isn't offered.
    "../lib/design-mode":
      "export const useDesignModeControls=(chatId)=>globalThis.__composerDesignControls?.chatId===chatId?globalThis.__composerDesignControls:null;",
    "../lib/app-capabilities": `import * as real from "./renderer/lib/app-capabilities.tsx";
      export * from "./renderer/lib/app-capabilities.tsx";
      export const useAppCapabilities = () => ({ ...real.useAppCapabilities(), designLive: globalThis.__composerDesignLive === true });`,
    // The real element-chip store, shared with the test through globalThis
    // because the bundle has its own copy of the module.
    "../design/element-chip-store": `import * as store from "./renderer/design/element-chip-store.ts";
      globalThis.__composerChipStore = store;
      export * from "./renderer/design/element-chip-store.ts";`,
    // The tray a design canvas publishes; tests set it on globalThis. The
    // attachment builder is the real one.
    "../design/comment-tray-store": `export { designCommentAttachments } from "./renderer/design/comment-tray-store.ts";
      export const useDesignCommentTray = chatId => globalThis.__composerCommentTray?.chatId === chatId ? globalThis.__composerCommentTray : null;
      export const commentCrop = (_chatId, id) => globalThis.__composerCommentTray?.crops?.[id];`,
    "../design/design-comment-tray": `import React from 'react';
      export const DesignCommentTray = ({ tray, onSend }) => React.createElement('button', { 'aria-label': 'Send ' + tray.comments.length + ' design comments', onClick: onSend });`,
  };
  await build({
    entryPoints: [path.resolve("renderer/components/composer.tsx")],
    outfile,
    bundle: true,
    platform: "node",
    format: "cjs",
    packages: "external",
    external: ["react", "react/*", "react-dom", "react-dom/*"],
    plugins: [
      {
        name: "composer-peripherals",
        setup(builder) {
          builder.onResolve({ filter: /.*/ }, (args) =>
            args.importer.endsWith("/composer.tsx") && args.path in stubs
              ? { path: args.path, namespace: "fixture" }
              : undefined,
          );
          builder.onLoad({ filter: /.*/, namespace: "fixture" }, (args) => ({
            contents: stubs[args.path],
            loader: "js",
            resolveDir: process.cwd(),
          }));
        },
      },
    ],
  });
  return {
    Composer: createRequire(import.meta.url)(outfile).Composer as typeof Composer,
    cleanup: () => rm(directory, { recursive: true, force: true }),
  };
}

function installDom() {
  const stored = new Map<string, string>();
  const document = new DOMImplementation().createDocument(
    null,
    "html",
    null,
  ) as unknown as Document;
  const container = document.createElement("div");
  document.documentElement.appendChild(container);
  const prototype = Object.getPrototypeOf(container);
  prototype.addEventListener = prototype.removeEventListener = prototype.focus = () => {};
  prototype.getClientRects = () => [{}];
  prototype.closest = () => null;
  Object.defineProperty(prototype, "style", { configurable: true, get: () => ({}) });
  Object.defineProperty(prototype, "isConnected", { configurable: true, get: () => true });
  Object.defineProperty(document.documentElement, "dataset", { configurable: true, value: {} });
  document.addEventListener = document.removeEventListener = () => {};
  const window = {
    document,
    HTMLIFrameElement: class {},
    addEventListener() {},
    removeEventListener() {},
    requestAnimationFrame: () => 1,
    cancelAnimationFrame() {},
  };
  const values = {
    window,
    document,
    localStorage: {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => {
        stored.set(key, value);
      },
      removeItem: (key: string) => {
        stored.delete(key);
      },
    },
    requestAnimationFrame: window.requestAnimationFrame,
    cancelAnimationFrame: window.cancelAnimationFrame,
    IS_REACT_ACT_ENVIRONMENT: true,
  };
  const previous = new Map(
    Object.keys(values).map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]),
  );
  for (const [key, value] of Object.entries(values))
    Object.defineProperty(globalThis, key, { configurable: true, value });
  return {
    container,
    restore() {
      for (const [key, descriptor] of previous) {
        if (descriptor) Object.defineProperty(globalThis, key, descriptor);
        else Reflect.deleteProperty(globalThis, key);
      }
    },
  };
}

type Handlers = Record<string, (event?: unknown) => unknown>;
function handlers(element: Element): Handlers {
  const key = Object.keys(element).find((key) => key.startsWith("__reactProps"));
  assert.ok(key, "React mounted props must exist");
  return (element as unknown as Record<string, Handlers>)[key];
}
function button(container: Element, label: string): Element {
  const found = Array.from(container.getElementsByTagName("button")).find(
    (element) => element.getAttribute("aria-label") === label,
  );
  assert.ok(found, `Missing button: ${label}`);
  return found;
}
const image = (id: string): Attachment => ({
  id,
  kind: "image",
  name: `${id}.png`,
  mimeType: "image/png",
  size: 8 * 1024 * 1024,
  data: "AA==",
});
const text = (id: string): Attachment => ({
  id,
  kind: "text",
  name: `${id}.txt`,
  mimeType: "text/plain",
  size: 1,
  text: "x",
});

test("mounted established Composer blocks attachment intake until failed send restores its payload", async () => {
  const mounted = installDom();
  const calls = { picker: 0, drop: 0, clipboard: 0, arrayBuffer: 0 };
  let picked: Attachment[] = [];
  let browserEvent: (event: unknown) => void = () => {};
  const fixture = {
    api: {
      async pickAndRead() {
        calls.picker++;
        return { attachments: picked, skipped: 0 };
      },
      async readDroppedFiles() {
        calls.drop++;
        return [text("late-drop")];
      },
      async readClipboardImages() {
        calls.clipboard++;
        return [image("late-paste")];
      },
    },
    set browserEvent(callback: (event: unknown) => void) {
      browserEvent = callback;
    },
  };
  Object.assign(globalThis, { __composerAttachmentFixture: fixture });
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  try {
    for (const original of [
      Array.from({ length: 20 }, (_, index) => text(`original-${index}`)),
      [image("original-1"), image("original-2")],
    ]) {
      picked = original;
      let rejectSend!: (error: Error) => void;
      let submitted: Attachment[] = [];
      let submittedText = "";
      const inputRef = React.createRef<HTMLTextAreaElement>();
      await React.act(async () =>
        root.render(
          <loaded.Composer
            key={original.length}
            chatId="established"
            ready
            hasMessages
            initialText="Try this"
            freezeWhileSending={false}
            workspace={
              { id: "workspace", name: "Workspace", permission: "ask" } as React.ComponentProps<
                typeof Composer
              >["workspace"]
            }
            inputRef={inputRef}
            isGenerating={false}
            onStop={() => {}}
            onSend={(value, attachments) => {
              submittedText = value;
              submitted = attachments;
              return new Promise<void>((_resolve, reject) => {
                rejectSend = reject;
              });
            }}
          />,
        ),
      );
      await React.act(async () => {
        await handlers(button(mounted.container, "Attach files or images")).onClick();
      });
      const stalePicker = handlers(button(mounted.container, "Attach files or images")).onClick;
      let pending: unknown;
      await React.act(async () => {
        pending = handlers(button(mounted.container, "Send message")).onClick();
      });
      assert.deepEqual(submitted, original);
      assert.equal(
        Array.from(mounted.container.getElementsByTagName("button")).filter((element) =>
          element.getAttribute("aria-label")?.startsWith("Remove original-"),
        ).length,
        0,
        "send optimistically clears attachments",
      );
      const before = { ...calls };
      picked = [image("late-picker")];
      await React.act(async () => {
        // The pre-render handler exercises the same-tick path even though the latest button is disabled.
        await stalePicker();
        const drop = Array.from(mounted.container.getElementsByTagName("div")).find(
          (element) => handlers(element).onDrop,
        );
        assert.ok(drop);
        handlers(drop).onDrop({ preventDefault() {}, dataTransfer: { files: [{}] } });
      });
      await React.act(async () => {
        handlers(mounted.container.getElementsByTagName("textarea")[0]).onPaste({
          preventDefault() {},
          clipboardData: {
            getData: () => "",
            items: [
              {
                kind: "file",
                type: "image/png",
                getAsFile: () => ({
                  size: 1,
                  type: "image/png",
                  async arrayBuffer() {
                    calls.arrayBuffer++;
                    return new ArrayBuffer(1);
                  },
                }),
              },
            ],
          },
        });
        browserEvent({
          type: "annotation",
          workspaceId: "workspace",
          annotation: {
            url: "http://localhost/",
            comment: "Late annotation",
            elements: [],
            regions: [],
            strokes: [],
          },
        });
      });
      await React.act(async () => {
        rejectSend(new Error("append rejected"));
        await pending;
      });
      const restored = Array.from(mounted.container.getElementsByTagName("button")).filter(
        (element) => element.getAttribute("aria-label")?.startsWith("Remove "),
      );
      assert.equal(
        restored.length,
        original.length,
        "failed send must restore within the original count/byte budget",
      );
      assert.deepEqual(
        calls,
        before,
        "pending send must not admit picker, drop, or clipboard reads",
      );
      assert.equal(mounted.container.textContent?.includes("Late annotation"), false);
      // A second send observes the restored payload, with no late attachment or annotation additions.
      await React.act(async () => {
        pending = handlers(button(mounted.container, "Send message")).onClick();
      });
      assert.deepEqual(submitted, original);
      assert.equal(
        submittedText,
        "Try this",
        "pending browser annotations cannot change the restored draft",
      );
      assert.equal(
        attachmentInlineBytesRemaining(submitted),
        attachmentInlineBytesRemaining(original),
      );
      await React.act(async () => {
        rejectSend(new Error("append rejected again"));
        await pending;
      });
      picked = [];
      await React.act(async () => {
        await handlers(button(mounted.container, "Attach files or images")).onClick();
      });
      // A full restored draft stays at its limit without entering IPC.
      assert.deepEqual(calls, before);
      await React.act(async () => {
        handlers(button(mounted.container, `Remove ${original[0].name}`)).onClick();
      });
      await React.act(async () => {
        await handlers(button(mounted.container, "Attach files or images")).onClick();
      });
      assert.equal(
        calls.picker,
        before.picker + 1,
        "attachment intake resumes after the send settles and space is available",
      );
    }
  } finally {
    await React.act(async () => root.unmount());
    await loaded.cleanup();
    mounted.restore();
    Reflect.deleteProperty(globalThis, "__composerAttachmentFixture");
  }
});

test("mounted Composer for a remote chat offers no local attachment or workspace surface and sends plain text", async () => {
  const mounted = installDom();
  const calls = { picker: 0, drop: 0, clipboard: 0 };
  let picked: Attachment[] = [];
  Object.assign(globalThis, {
    __composerAttachmentFixture: {
      api: {
        async pickAndRead() {
          calls.picker++;
          return { attachments: picked, skipped: 0 };
        },
        async readDroppedFiles() {
          calls.drop++;
          return [];
        },
        async readClipboardImages() {
          calls.clipboard++;
          return [];
        },
      },
    },
  });
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  const labels = () =>
    Array.from(mounted.container.getElementsByTagName("button")).map((element) =>
      element.getAttribute("aria-label"),
    );
  const render = (
    surfaces: React.ComponentProps<typeof Composer>["surfaces"],
    onSend: React.ComponentProps<typeof Composer>["onSend"],
    chatId = "host-b/chat-1",
    workspace?: React.ComponentProps<typeof Composer>["workspace"],
  ) =>
    React.act(async () =>
      root.render(
        <loaded.Composer
          key={chatId}
          chatId={chatId}
          ready
          hasMessages
          initialText="Ship it"
          inputRef={React.createRef<HTMLTextAreaElement>()}
          isGenerating={false}
          onStop={() => {}}
          surfaces={surfaces}
          workspace={workspace}
          onSend={onSend}
        />,
      ),
    );
  // A workspace with its own approval mode, so this Mac's composer shows the approvals chip.
  const customized = {
    id: "ws",
    name: "Site",
    folderPath: "/tmp/site",
    permission: "ask",
    approvalMode: "ask",
  } as React.ComponentProps<typeof Composer>["workspace"];
  try {
    // This Mac's own chats keep the attachment button and the approvals chip.
    await render(LOCAL_COMPOSER_SURFACES, async () => {}, undefined, customized);
    assert.ok(labels().includes("Attach files or images"));
    assert.ok(labels().some((label) => label?.startsWith("Approvals:")));

    const sent: Array<{ text: string; attachments: number }> = [];
    const remoteCapabilities = new Set<HostChatCapability>(["send", "cancel", "respondApproval"]);
    await render(
      composerSurfacesFor(remoteCapabilities),
      async (value, attachments) => {
        sent.push({ text: value, attachments: attachments.length });
      },
      undefined,
      customized,
    );
    assert.equal(labels().includes("Attach files or images"), false);
    assert.equal(
      labels().some((label) => label?.startsWith("Approvals:")),
      false,
    );
    // A Finder drop is neither accepted nor read from this Mac.
    const dropZone = Array.from(mounted.container.getElementsByTagName("div")).find(
      (element) => handlers(element).onDrop,
    );
    assert.ok(dropZone);
    let dragAccepted = false;
    await React.act(async () => {
      handlers(dropZone).onDragOver({
        preventDefault() {
          dragAccepted = true;
        },
        dataTransfer: { types: ["Files"] },
      });
      handlers(dropZone).onDrop({ preventDefault() {}, dataTransfer: { files: [{}] } });
    });
    assert.equal(dragAccepted, false);

    // A pasted image is not read from this Mac's clipboard; the paste stays an ordinary text paste.
    let prevented = false;
    await React.act(async () => {
      handlers(mounted.container.getElementsByTagName("textarea")[0]).onPaste({
        preventDefault() {
          prevented = true;
        },
        clipboardData: {
          getData: () => "",
          items: [
            { kind: "file", type: "image/png", getAsFile: () => ({ size: 1, type: "image/png" }) },
          ],
        },
      });
    });
    assert.equal(prevented, false);

    await React.act(async () => {
      await handlers(button(mounted.container, "Send message")).onClick();
    });
    assert.deepEqual(sent, [{ text: "Ship it", attachments: 0 }]);
    assert.deepEqual(calls, { picker: 0, drop: 0, clipboard: 0 });

    // A host that stages uploads gets the attach button, still without this Mac's approvals chip.
    picked = [text("notes")];
    const attaching = new Set<HostChatCapability>(["send", "attach", "createChat"]);
    const uploaded: Attachment[][] = [];
    await render(
      composerSurfacesFor(attaching),
      async (_value, attachments) => {
        uploaded.push(attachments);
      },
      "host-b/draft:new-chat",
      customized,
    );
    assert.ok(labels().includes("Attach files or images"));
    assert.equal(
      labels().some((label) => label?.startsWith("Approvals:")),
      false,
    );
    await React.act(async () => {
      await handlers(button(mounted.container, "Attach files or images")).onClick();
    });
    await React.act(async () => {
      await handlers(button(mounted.container, "Send message")).onClick();
    });
    assert.deepEqual(
      uploaded.map((attachments) => attachments.map((attachment) => attachment.name)),
      [["notes.txt"]],
    );
  } finally {
    await React.act(async () => root.unmount());
    await loaded.cleanup();
    mounted.restore();
    Reflect.deleteProperty(globalThis, "__composerAttachmentFixture");
  }
});

test("mounted Composer reads this Mac's skills only for a local chat, and a remote chat's from its host", async () => {
  const mounted = installDom();
  Object.assign(globalThis, {
    __composerAttachmentFixture: { api: {} },
    __composerSkillScopes: [],
  });
  const scopes = () =>
    (globalThis as unknown as { __composerSkillScopes: Array<string | null> })
      .__composerSkillScopes;
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  const workspace = {
    id: "ws-local",
    name: "Local",
    permission: "ask",
    createdAt: 1,
    updatedAt: 1,
  } as React.ComponentProps<typeof Composer>["workspace"];
  const render = (props: Partial<React.ComponentProps<typeof Composer>>, chatId: string) =>
    React.act(async () =>
      root.render(
        <loaded.Composer
          key={chatId}
          chatId={chatId}
          ready
          hasMessages
          inputRef={React.createRef<HTMLTextAreaElement>()}
          isGenerating={false}
          onStop={() => {}}
          onSend={async () => {}}
          workspace={workspace}
          {...props}
        />,
      ),
    );
  try {
    await render({ surfaces: LOCAL_COMPOSER_SURFACES }, "chat-local");
    assert.ok(
      scopes().includes("ws-local"),
      "a local chat reads this Mac's catalog for its project",
    );

    scopes().length = 0;
    const hostSkills = {
      scopeId: "host-b/ws-b",
      data: [],
      isError: false,
      isFetching: false,
      isLoading: false,
      refetch() {},
    };
    await render(
      {
        surfaces: composerSurfacesFor(new Set<HostChatCapability>(["send", "skills"])),
        hostSkills,
      },
      "host-b/chat-1",
    );
    assert.ok(scopes().length > 0);
    assert.ok(
      scopes().every((scope) => scope === null),
      "a remote chat never asks this Mac for a project's skills",
    );
  } finally {
    await React.act(async () => root.unmount());
    await loaded.cleanup();
    mounted.restore();
    Reflect.deleteProperty(globalThis, "__composerAttachmentFixture");
    Reflect.deleteProperty(globalThis, "__composerSkillScopes");
  }
});

/** A paired Mac whose first answer to each send waits until the test gives it. */
class AnsweringHost {
  readonly hostId = "host-b";
  readonly turns: HostChatSendInput[] = [];
  private answer: ((outcome: "applied" | "lost" | "refused") => void) | null = null;
  capabilities() {
    return new Set<HostChatCapability>(["send", "steer"]);
  }
  status() {
    return { availability: "online" as const, generation: 1 };
  }
  onStatus() {
    return () => {};
  }
  send(_chatId: string, input: HostChatSendInput): Promise<HostChatTurnReceipt> {
    this.turns.push(input);
    // A same-key retry finds the turn the host already started.
    if (
      this.turns.some(
        (turn, index) =>
          index < this.turns.length - 1 && turn.idempotencyKey === input.idempotencyKey,
      )
    ) {
      return Promise.resolve({ turnId: "turn-1", streamId: "run-1" });
    }
    return new Promise((resolve, reject) => {
      this.answer = (outcome) => {
        if (outcome === "applied") resolve({ turnId: "turn-1", streamId: "run-1" });
        else if (outcome === "lost")
          reject(
            new HostChatControlError({ code: "outcome_unknown", message: "The answer was lost." }),
          );
        else
          reject(
            new HostChatControlError({
              code: "invalid_request",
              message: "That Mac refused the message.",
            }),
          );
      };
    });
  }
  give(outcome: "applied" | "lost" | "refused") {
    this.answer?.(outcome);
  }
}

test("a reopened remote chat's composer gets a message back only when the host refused it", async () => {
  const mounted = installDom();
  Object.assign(globalThis, {
    __composerAttachmentFixture: {
      api: {
        pickAndRead: async () => ({ attachments: [], skipped: 0 }),
        readDroppedFiles: async () => [],
        readClipboardImages: async () => [],
      },
    },
  });
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  const surfaces = composerSurfacesFor(new Set<HostChatCapability>(["send", "steer"]));
  const textarea = () => handlers(mounted.container.getElementsByTagName("textarea")[0]);
  const mount = (draftKey: string, control: ChatSessionControl, initialText?: string) =>
    React.act(async () =>
      root.render(
        <loaded.Composer
          key={`${draftKey}-${initialText ?? "reopened"}`}
          chatId={draftKey}
          ready
          hasMessages
          initialText={initialText}
          inputRef={React.createRef<HTMLTextAreaElement>()}
          isGenerating={false}
          onStop={() => {}}
          surfaces={surfaces}
          onSend={remoteComposerActions(control, null, "Studio").send}
        />,
      ),
    );
  try {
    for (const outcome of ["applied", "lost", "refused"] as const) {
      const ref = { hostId: "host-b", chatId: `chat-${outcome}` };
      const draftKey = hostResourceKey({ hostId: ref.hostId, resourceId: ref.chatId });
      const ledger = new ChatIntentLedger();
      const host = new AnsweringHost();
      const adapter = host as unknown as HostChatAdapter;

      // The earlier pane sends, and the person starts a new thought while it is in flight.
      const earlier = new ChatSessionControl(adapter, ref, ledger);
      const detach = earlier.attach();
      await mount(draftKey, earlier, "Tag the build");
      let pending: Promise<unknown> = Promise.resolve();
      await React.act(async () => {
        pending = Promise.resolve(
          handlers(button(mounted.container, "Send message")).onClick(),
        ).catch(() => {});
      });
      if (outcome === "applied") {
        await React.act(async () => {
          textarea().onChange({
            target: { value: "Also bump the version", selectionStart: 21, selectionEnd: 21 },
          });
        });
      }

      // Navigating away unmounts it before the host answers.
      await React.act(async () => root.render(<></>));
      detach();
      const reopened = new ChatSessionControl(adapter, ref, ledger);
      reopened.attach();
      const settled = reopened.submissionsSettled();
      assert.ok(settled, `${outcome}: the reopened composer waits for the host's answer`);

      await React.act(async () => {
        host.give(outcome);
        await settled;
        // The pane renders the composer in a later task, after the sending composer settled its draft.
        await pending;
      });
      await mount(draftKey, reopened);
      const expected = { applied: "Also bump the version", lost: "", refused: "Tag the build" }[
        outcome
      ];
      assert.equal(textarea().value, expected, `${outcome}: the reopened draft`);

      if (outcome === "lost") {
        // The notice holds the text; its same-key retry starts no second turn and leaves the draft empty.
        assert.equal(reopened.getSnapshot().unresolved?.text, "Tag the build");
        await React.act(async () => reopened.retryUnresolved());
        assert.equal(reopened.getSnapshot().unresolved, null);
        assert.equal(new Set(host.turns.map((turn) => turn.idempotencyKey)).size, 1);
        assert.equal(textarea().value, "");
      } else {
        assert.equal(host.turns.length, 1);
      }
    }
  } finally {
    await React.act(async () => root.unmount());
    await loaded.cleanup();
    mounted.restore();
    Reflect.deleteProperty(globalThis, "__composerAttachmentFixture");
  }
});

test("a blocked Composer shows its readiness message exactly once", async () => {
  const mounted = installDom();
  Object.assign(globalThis, {
    __composerAttachmentFixture: {
      api: {
        pickAndRead: async () => ({ attachments: [], skipped: 0 }),
        readDroppedFiles: async () => [],
        readClipboardImages: async () => [],
      },
    },
  });
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  // Everything a reader or screen reader is offered: visible text plus the
  // textarea placeholder.
  const occurrences = (needle: string) => {
    const placeholder =
      mounted.container.getElementsByTagName("textarea")[0]?.getAttribute("placeholder") ?? "";
    const surface = `${mounted.container.textContent ?? ""}\n${placeholder}`;
    return surface.split(needle).length - 1;
  };
  try {
    for (const readinessMessage of [BACKGROUND_RESPONSE_READINESS_MESSAGE, "Loading chat…"]) {
      await React.act(async () =>
        root.render(
          <loaded.Composer
            key={readinessMessage}
            chatId="blocked-chat"
            ready={false}
            readinessMessage={readinessMessage}
            hasMessages
            inputRef={React.createRef<HTMLTextAreaElement>()}
            isGenerating={false}
            onStop={() => {}}
            onSend={async () => {}}
          />,
        ),
      );
      assert.equal(occurrences(readinessMessage), 1, `${readinessMessage} should appear once`);
      const status = Array.from(mounted.container.getElementsByTagName("span")).find(
        (element) =>
          element.getAttribute("role") === "status" &&
          element.textContent?.includes(readinessMessage),
      );
      assert.ok(status, "the readiness message stays in the status region");
      assert.ok(mounted.container.getElementsByTagName("textarea")[0]?.getAttribute("placeholder"));
    }
  } finally {
    await React.act(async () => root.unmount());
    await loaded.cleanup();
    mounted.restore();
    Reflect.deleteProperty(globalThis, "__composerAttachmentFixture");
  }
});

test("with Let Live use the open chat off, the composer and Send are the user's alone", async () => {
  const mounted = installDom();
  Object.assign(globalThis, {
    __composerAttachmentFixture: {
      api: {
        pickAndRead: async () => ({ attachments: [], skipped: 0 }),
        readDroppedFiles: async () => [],
        readClipboardImages: async () => [],
      },
    },
  });
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  // The guard main reads: the nearest data-live-guard on the element or an ancestor.
  const guardOf = (element: Element | undefined): string | null => {
    for (
      let node: Element | null = element ?? null;
      node;
      node = node.parentNode as Element | null
    ) {
      const guard = node.getAttribute?.("data-live-guard");
      if (guard) return guard;
    }
    return null;
  };
  const composer = (chatAccess: boolean | undefined) => {
    Object.assign(globalThis, {
      __composerSettings:
        chatAccess === undefined ? undefined : { aidenLiveChatAccess: chatAccess },
    });
    return (
      <loaded.Composer
        key={String(chatAccess)}
        chatId="live-chat"
        ready
        hasMessages
        inputRef={React.createRef<HTMLTextAreaElement>()}
        isGenerating={false}
        onStop={() => {}}
        onSend={async () => {}}
      />
    );
  };
  try {
    await React.act(async () => root.render(composer(false)));
    assert.equal(guardOf(mounted.container.getElementsByTagName("textarea")[0]), "you");
    assert.equal(guardOf(button(mounted.container, "Send message")), "you");
    for (const chatAccess of [true, undefined]) {
      await React.act(async () => root.render(composer(chatAccess)));
      assert.equal(
        guardOf(mounted.container.getElementsByTagName("textarea")[0]),
        null,
        `chat access ${chatAccess}`,
      );
      assert.equal(
        guardOf(button(mounted.container, "Send message")),
        null,
        `chat access ${chatAccess}`,
      );
    }
  } finally {
    await React.act(async () => root.unmount());
    await loaded.cleanup();
    mounted.restore();
    Reflect.deleteProperty(globalThis, "__composerAttachmentFixture");
    Reflect.deleteProperty(globalThis, "__composerSettings");
  }
});

test("mounted Composer fills in an argument command when picked and runs it from Send", async () => {
  const mounted = installDom();
  // The slash palette times its exit animation and scrolls its active option into view.
  Object.assign(window, { setTimeout, clearTimeout });
  Object.getPrototypeOf(mounted.container).scrollIntoView = () => {};
  Object.assign(globalThis, { __composerToasts: [] });
  Object.assign(globalThis, {
    __composerAttachmentFixture: {
      api: {
        pickAndRead: async () => ({ attachments: [], skipped: 0 }),
        readDroppedFiles: async () => [],
        readClipboardImages: async () => [],
      },
    },
  });
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  const sent: Array<{ text: string; options?: { visualize?: boolean; btw?: boolean } }> = [];
  const toasts = () => ((globalThis as { __composerToasts?: string[] }).__composerToasts ??= []);
  const textarea = () => mounted.container.getElementsByTagName("textarea")[0];
  const draft = () => handlers(textarea()).value as unknown as string;
  const type = (value: string) =>
    React.act(async () => {
      handlers(textarea()).onChange({
        target: { value, selectionStart: value.length, selectionEnd: value.length },
      });
    });
  const pressEnter = () =>
    React.act(async () => {
      await handlers(textarea()).onKeyDown({
        key: "Enter",
        shiftKey: false,
        repeat: false,
        defaultPrevented: false,
        nativeEvent: { isComposing: false },
        preventDefault() {},
        stopPropagation() {},
      });
    });
  try {
    await React.act(async () =>
      root.render(
        <loaded.Composer
          chatId="slash-chat"
          ready
          hasMessages
          freezeWhileSending={false}
          sessionChat={
            {
              id: "slash-chat",
              title: "Chat",
              createdAt: 0,
              updatedAt: 0,
              messages: [],
            } as unknown as React.ComponentProps<typeof Composer>["sessionChat"]
          }
          inputRef={React.createRef<HTMLTextAreaElement>()}
          isGenerating={false}
          onStop={() => {}}
          onSend={async (value, _attachments, _skill, options) => {
            sent.push({ text: value, options });
          }}
        />,
      ),
    );

    // Picking Visualize from a partial token fills in the command and waits for the prompt.
    await type("/visua");
    await pressEnter();
    assert.equal(draft(), "/visualize ");
    assert.equal(sent.length, 0);
    assert.deepEqual(toasts(), []);

    // Send with nothing after the command explains what is missing, once.
    await pressEnter();
    assert.equal(sent.length, 0);
    assert.deepEqual(toasts(), ["Add what to visualize after /visualize, then send."]);
    toasts().length = 0;

    // Send with a prompt runs the command instead of sending "/visualize …" as chat text.
    await type("/visualize chart sales by month");
    await pressEnter();
    assert.equal(sent.length, 1);
    assert.equal(sent[0]?.text, "chart sales by month");
    assert.equal(sent[0]?.options?.visualize, true);
    assert.equal(draft(), "");

    // Text that only looks like a command is still an ordinary message.
    await type("/visualizer is a word I made up");
    await pressEnter();
    assert.equal(sent.length, 2);
    assert.equal(sent[1]?.text, "/visualizer is a word I made up");
    assert.equal(sent[1]?.options, undefined);

    // A remote host's chat has no Aiden slash commands, so the text goes to that host as written.
    await React.act(async () =>
      root.render(
        <loaded.Composer
          key="remote"
          chatId="host-b/chat-1"
          ready
          hasMessages
          freezeWhileSending={false}
          inputRef={React.createRef<HTMLTextAreaElement>()}
          isGenerating={false}
          onStop={() => {}}
          surfaces={composerSurfacesFor(new Set<HostChatCapability>(["send", "cancel"]))}
          onSend={async (value, _attachments, _skill, options) => {
            sent.push({ text: value, options });
          }}
        />,
      ),
    );
    await type("/btw what changed?");
    await pressEnter();
    assert.equal(sent.length, 3);
    assert.equal(sent[2]?.text, "/btw what changed?");
    assert.equal(sent[2]?.options, undefined);
  } finally {
    await React.act(async () => root.unmount());
    await loaded.cleanup();
    mounted.restore();
    Reflect.deleteProperty(globalThis, "__composerAttachmentFixture");
    Reflect.deleteProperty(globalThis, "__composerToasts");
  }
});

test("mounted Composer sets a /until goal only for a chat with folder access, and clears the command once it is set", async () => {
  const mounted = installDom();
  Object.assign(window, { setTimeout, clearTimeout });
  Object.getPrototypeOf(mounted.container).scrollIntoView = () => {};
  Object.assign(globalThis, {
    __composerToasts: [],
    __composerFollowThrough: [],
    __composerAttachmentFixture: {
      api: {
        pickAndRead: async () => ({ attachments: [], skipped: 0 }),
        readDroppedFiles: async () => [],
        readClipboardImages: async () => [],
      },
    },
  });
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  const sent: string[] = [];
  const toasts = () => ((globalThis as { __composerToasts?: string[] }).__composerToasts ??= []);
  const calls = () =>
    ((globalThis as { __composerFollowThrough?: unknown[][] }).__composerFollowThrough ??= []);
  const textarea = () => mounted.container.getElementsByTagName("textarea")[0];
  const draft = () => handlers(textarea()).value as unknown as string;
  const type = (value: string) =>
    React.act(async () => {
      handlers(textarea()).onChange({
        target: { value, selectionStart: value.length, selectionEnd: value.length },
      });
    });
  const pressEnter = () =>
    React.act(async () => {
      await handlers(textarea()).onKeyDown({
        key: "Enter",
        shiftKey: false,
        repeat: false,
        defaultPrevented: false,
        nativeEvent: { isComposing: false },
        preventDefault() {},
        stopPropagation() {},
      });
    });
  const renderWith = (permission: "none" | "full") =>
    React.act(async () =>
      root.render(
        <loaded.Composer
          chatId="until-chat"
          ready
          hasMessages
          freezeWhileSending={false}
          sessionChat={
            {
              id: "until-chat",
              title: "Chat",
              createdAt: 0,
              updatedAt: 0,
              messages: [],
            } as unknown as React.ComponentProps<typeof Composer>["sessionChat"]
          }
          workspace={
            {
              id: "workspace",
              name: "Workspace",
              folderPath: "/tmp/storefront",
              permission,
            } as React.ComponentProps<typeof Composer>["workspace"]
          }
          inputRef={React.createRef<HTMLTextAreaElement>()}
          isGenerating={false}
          onStop={() => {}}
          onSend={async (value) => {
            sent.push(value);
          }}
        />,
      ),
    );
  try {
    await renderWith("none");
    await type("/until npm test");
    await pressEnter();
    assert.deepEqual(calls(), [], "no check is set without folder access");
    assert.deepEqual(sent, [], "and the command is not sent as chat text");
    assert.ok(
      mounted.container.textContent?.includes("Turn on folder access for this chat first."),
      "the composer says why",
    );

    await renderWith("full");
    await type("/until npm test");
    await pressEnter();
    assert.deepEqual(calls(), [["until", "until-chat", "npm test"]]);
    assert.deepEqual(sent, []);
    assert.equal(draft(), "", "the command leaves the composer once the goal is set");
    assert.deepEqual(toasts(), [], "the goal bar shows the check, so no toast repeats it");
  } finally {
    await React.act(async () => root.unmount());
    await loaded.cleanup();
    mounted.restore();
    Reflect.deleteProperty(globalThis, "__composerAttachmentFixture");
    Reflect.deleteProperty(globalThis, "__composerToasts");
    Reflect.deleteProperty(globalThis, "__composerFollowThrough");
  }
});

test("queued design comments go with the next send as a text block and their pictures, then leave the tray", async () => {
  const mounted = installDom();
  Object.assign(globalThis, {
    __composerAttachmentFixture: {
      api: {
        pickAndRead: async () => ({ attachments: [], skipped: 0 }),
        readDroppedFiles: async () => [],
        readClipboardImages: async () => [],
      },
    },
  });
  const events: string[] = [];
  const tray = {
    chatId: "design-chat",
    comments: [
      { id: "c1", label: "Hero › h1", note: "Bigger" },
      { id: "c2", label: "Canvas", note: "Add a footer" },
    ],
    // The block lists the pictures it was told are attached, so the test sees which ones the send named.
    block: (pictures: Record<string, string> = {}) =>
      `<attached-design-comments>\n${JSON.stringify(pictures)}\n</attached-design-comments>`,
    crops: { c1: { mimeType: "image/png", data: "iVBORw0KGgoAAAA=" } },
    remove() {},
    open() {},
    async markSent(ids: string[]) {
      events.push(`marked ${ids.join(",")}`);
      return { done: () => events.push("done"), undo: () => events.push("undo") };
    },
  };
  Object.assign(globalThis, { __composerCommentTray: tray });
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  const sends: { text: string; attachments: Attachment[] }[] = [];
  try {
    for (const visionSupported of [true, false]) {
      await React.act(async () =>
        root.render(
          <loaded.Composer
            key={String(visionSupported)}
            chatId="design-chat"
            ready
            hasMessages
            visionSupported={visionSupported}
            inputRef={React.createRef<HTMLTextAreaElement>()}
            isGenerating={false}
            onStop={() => {}}
            onSend={async (value, attachments) => {
              events.push("send");
              sends.push({ text: value, attachments });
            }}
          />,
        ),
      );
      await React.act(async () => {
        await handlers(button(mounted.container, "Send 2 design comments")).onClick();
      });
    }
    assert.equal(sends.length, 2);
    assert.equal(
      sends[0]!.text,
      "Please make the changes in my design comments.",
      "an empty message still sends the comments",
    );
    assert.deepEqual(
      sends[0]!.attachments.map((attachment) => [attachment.name, attachment.kind]),
      [
        ["Design comments.txt", "text"],
        ["Design comment 1.png", "image"],
      ],
    );
    assert.equal(
      sends[0]!.attachments[0]!.text,
      tray.block({ c1: "Design comment 1.png" }),
      "the block names the picture of the one comment that has one",
    );
    assert.deepEqual(
      sends[1]!.attachments.map((attachment) => attachment.name),
      ["Design comments.txt"],
      "a model without images gets the words only",
    );
    assert.equal(
      sends[1]!.attachments[0]!.text,
      tray.block({}),
      "and a block that names no picture",
    );
    assert.deepEqual(
      events,
      ["marked c1,c2", "send", "done", "marked c1,c2", "send", "done"],
      "each send marks its comments sent before the message goes, so Aiden's turn finds them sent",
    );
  } finally {
    await React.act(async () => root.unmount());
    await loaded.cleanup();
    mounted.restore();
    Reflect.deleteProperty(globalThis, "__composerAttachmentFixture");
    Reflect.deleteProperty(globalThis, "__composerCommentTray");
  }
});

test("a failed send leaves design comments in the tray", async () => {
  const mounted = installDom();
  Object.assign(globalThis, {
    __composerAttachmentFixture: {
      api: {
        pickAndRead: async () => ({ attachments: [], skipped: 0 }),
        readDroppedFiles: async () => [],
        readClipboardImages: async () => [],
      },
    },
  });
  const events: string[] = [];
  Object.assign(globalThis, {
    __composerCommentTray: {
      chatId: "design-chat",
      comments: [{ id: "c1", label: "Canvas", note: "Bigger" }],
      block: () => "<attached-design-comments>\n[]\n</attached-design-comments>",
      remove() {},
      open() {},
      async markSent(ids: string[]) {
        events.push(`marked ${ids.join(",")}`);
        return { done: () => events.push("done"), undo: () => events.push("undo") };
      },
    },
  });
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  try {
    await React.act(async () =>
      root.render(
        <loaded.Composer
          chatId="design-chat"
          ready
          hasMessages
          initialText="Also tighten the spacing"
          inputRef={React.createRef<HTMLTextAreaElement>()}
          isGenerating={false}
          onStop={() => {}}
          onSend={async () => {
            events.push("send");
            throw new Error("offline");
          }}
        />,
      ),
    );
    await React.act(async () => {
      await handlers(button(mounted.container, "Send message")).onClick();
    });
    assert.deepEqual(
      events,
      ["marked c1", "send", "undo"],
      "the comments marked sent go back to the tray",
    );
  } finally {
    await React.act(async () => root.unmount());
    await loaded.cleanup();
    mounted.restore();
    Reflect.deleteProperty(globalThis, "__composerAttachmentFixture");
    Reflect.deleteProperty(globalThis, "__composerCommentTray");
  }
});

test("design comments that could not be saved hold the message back and keep the draft", async () => {
  const mounted = installDom();
  Object.assign(globalThis, {
    __composerAttachmentFixture: {
      api: {
        pickAndRead: async () => ({ attachments: [], skipped: 0 }),
        readDroppedFiles: async () => [],
        readClipboardImages: async () => [],
      },
    },
  });
  const events: string[] = [];
  Object.assign(globalThis, {
    __composerCommentTray: {
      chatId: "design-chat",
      comments: [{ id: "c1", label: "Canvas", note: "Bigger" }],
      block: () => "<attached-design-comments>\n[]\n</attached-design-comments>",
      remove() {},
      open() {},
      // The canvas save failed, so the tray has already put the comment back.
      async markSent(ids: string[]) {
        events.push(`marked ${ids.join(",")}`);
        return null;
      },
    },
  });
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  const inputRef = React.createRef<HTMLTextAreaElement>();
  try {
    await React.act(async () =>
      root.render(
        <loaded.Composer
          chatId="design-chat"
          ready
          hasMessages
          initialText="Also tighten the spacing"
          inputRef={inputRef}
          isGenerating={false}
          onStop={() => {}}
          onSend={async () => {
            events.push("send");
          }}
        />,
      ),
    );
    await React.act(async () => {
      await handlers(button(mounted.container, "Send message")).onClick();
    });
    assert.deepEqual(
      events,
      ["marked c1"],
      "nothing is sent while Aiden would still read the comments as drafts",
    );
    assert.equal(inputRef.current?.value, "Also tighten the spacing", "the typed message stays");
    assert.match(
      mounted.container.textContent ?? "",
      /Couldn't save your design comments, so nothing was sent/,
    );
  } finally {
    await React.act(async () => root.unmount());
    await loaded.cleanup();
    mounted.restore();
    Reflect.deleteProperty(globalThis, "__composerAttachmentFixture");
    Reflect.deleteProperty(globalThis, "__composerCommentTray");
  }
});

// Element chips (design mode v2 Phase 4a, S123, S144, S145): the real chip
// store, the real attachment fit and the real row; design mode and the flag
// are set on globalThis.
type ChipStore = typeof import("../design/element-chip-store.js");
type ChipInput = import("../shared/design-canvas/element-chips.js").DesignElementChip;
type ErrorChipInput = import("../shared/design-canvas/element-chips.js").DesignErrorChip;
const chipStore = () =>
  (globalThis as unknown as { __composerChipStore: ChipStore }).__composerChipStore;
/** Adds a chip from outside the mounted composer, inside act, as the canvas would. */
const addChip = (...args: Parameters<ChipStore["addDesignElementChip"]>) =>
  React.act(async () => {
    chipStore().addDesignElementChip(...args);
  });
const elementChip = (id: string, component = "PriceCard"): ChipInput => ({
  kind: "element",
  id,
  frameId: "app-1",
  frameTitle: "Pricing",
  frameKind: "app",
  route: "/pricing",
  viewport: { width: 1280, height: 800 },
  look: "light",
  component,
  owners: [],
  source: "web/src/Pricing.tsx:12",
  selector: `#${id}`,
  tag: "section",
  text: "Pro",
});
const CROP = "data:image/png;base64,iVBORw0KGgoAAAA=";

async function mountDesignComposer(
  options: { designLive?: boolean; on?: boolean; tray?: unknown } = {},
) {
  const mounted = installDom();
  Object.assign(globalThis, {
    __composerAttachmentFixture: {
      api: {
        pickAndRead: async () => ({ attachments: [text("notes")], skipped: 0 }),
        readDroppedFiles: async () => [],
        readClipboardImages: async () => [],
      },
    },
    __composerDesignLive: options.designLive ?? true,
    __composerDesignControls: {
      chatId: "design-chat",
      on: options.on ?? true,
      set() {},
      toggle() {},
    },
    ...(options.tray ? { __composerCommentTray: options.tray } : {}),
  });
  const loaded = await loadComposer();
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(mounted.container);
  const inputRef = React.createRef<HTMLTextAreaElement>();
  const labels = () =>
    Array.from(mounted.container.getElementsByTagName("button")).map((element) =>
      element.getAttribute("aria-label"),
    );
  const render = (props: Partial<React.ComponentProps<typeof Composer>> = {}) =>
    React.act(async () =>
      root.render(
        <loaded.Composer
          key={props.chatId ?? "design-chat"}
          chatId="design-chat"
          ready
          hasMessages
          visionSupported
          workspace={
            { id: "ws", name: "Site", permission: "ask" } as React.ComponentProps<
              typeof Composer
            >["workspace"]
          }
          inputRef={inputRef}
          isGenerating={false}
          onStop={() => {}}
          onSend={async () => {}}
          {...props}
        />,
      ),
    );
  const press = (label: string) =>
    React.act(async () => {
      await handlers(button(mounted.container, label)).onClick();
    });
  const keyDown = (event: Record<string, unknown>) =>
    React.act(async () => {
      handlers(mounted.container.getElementsByTagName("textarea")[0]!).onKeyDown({
        preventDefault() {},
        stopPropagation() {},
        currentTarget: inputRef.current ?? { readOnly: false, selectionStart: 0, selectionEnd: 0 },
        nativeEvent: { isComposing: false },
        altKey: false,
        metaKey: false,
        ctrlKey: false,
        shiftKey: false,
        repeat: false,
        ...event,
      });
    });
  return {
    mounted,
    inputRef,
    labels,
    render,
    press,
    keyDown,
    ids: () =>
      chipStore()
        .peekDesignElementChips("design-chat")
        ?.chips.map((entry) => entry.id) ?? [],
    async cleanup() {
      await React.act(async () => {
        chipStore()?.clearDesignElementChips("design-chat");
      });
      await React.act(async () => root.unmount());
      await loaded.cleanup();
      mounted.restore();
      for (const key of [
        "__composerAttachmentFixture",
        "__composerDesignLive",
        "__composerDesignControls",
        "__composerCommentTray",
        "__composerChipStore",
      ])
        Reflect.deleteProperty(globalThis, key);
    },
  };
}

test("a send carries Design elements.txt with the block and each chip's picture, then clears the chips", async () => {
  const composer = await mountDesignComposer();
  const sends: { text: string; attachments: Attachment[] }[] = [];
  try {
    await composer.render({
      initialText: "Make these bigger",
      onSend: async (value, attachments) => {
        sends.push({ text: value, attachments });
      },
    });
    await addChip("design-chat", "ws", elementChip("a"), CROP);
    await addChip("design-chat", "ws", elementChip("b", "Hero"));
    await composer.render({
      initialText: "Make these bigger",
      onSend: async (value, attachments) => {
        sends.push({ text: value, attachments });
      },
    });
    assert.ok(
      composer.labels().includes("Remove PriceCard on /pricing"),
      "the row shows each chip",
    );
    await composer.press("Send message");
    assert.equal(sends.length, 1);
    assert.equal(sends[0]!.text, "Make these bigger");
    assert.deepEqual(
      sends[0]!.attachments.map((attachment) => [attachment.name, attachment.kind]),
      [
        ["Design elements.txt", "text"],
        ["Design element 1.png", "image"],
      ],
    );
    const block = sends[0]!.attachments[0]!.text!;
    assert.ok(block.startsWith("<attached-design-elements>\n"));
    assert.match(block, /"source": "web\/src\/Pricing\.tsx:12"/u);
    assert.match(block, /"picture": "Design element 1\.png"/u);
    assert.deepEqual(composer.ids(), [], "the chips went with the message");
    assert.equal(composer.labels().includes("Remove PriceCard on /pricing"), false);
  } finally {
    await composer.cleanup();
  }
});

test("a failed send puts the chips back and leaves no Design elements.txt or crop in the attachment row", async () => {
  const composer = await mountDesignComposer();
  let attempts = 0;
  try {
    await composer.render({
      initialText: "Fix it",
      onSend: async () => {
        attempts += 1;
        throw new Error("offline");
      },
    });
    await composer.press("Attach files or images");
    await addChip("design-chat", "ws", elementChip("a"), CROP);
    await composer.press("Send message");
    assert.equal(attempts, 1);
    assert.deepEqual(composer.ids(), ["a"], "the chip is back");
    assert.ok(
      chipStore().peekDesignElementChips("design-chat")!.crops.get("a"),
      "with its picture",
    );
    const removable = composer
      .labels()
      .filter((label) => label?.startsWith("Remove "))
      .sort();
    assert.deepEqual(
      removable,
      ["Remove PriceCard on /pricing", "Remove notes.txt"],
      "the chip, and only the person's own file in the attachment row",
    );
  } finally {
    await composer.cleanup();
  }
});

test("a failed send with design comments leaves no Design comments.txt in the attachment row, and the person's own file comes back once", async () => {
  const events: string[] = [];
  const composer = await mountDesignComposer({
    tray: {
      chatId: "design-chat",
      comments: [{ id: "c1", label: "Canvas", note: "Bigger" }],
      block: () => "<attached-design-comments>\n[]\n</attached-design-comments>",
      crops: { c1: { mimeType: "image/png", data: "iVBORw0KGgoAAAA=" } },
      remove() {},
      open() {},
      async markSent() {
        return { done: () => events.push("done"), undo: () => events.push("undo") };
      },
    },
  });
  try {
    await composer.render({
      initialText: "Also this",
      onSend: async () => {
        throw new Error("offline");
      },
    });
    await composer.press("Attach files or images");
    await composer.press("Send message");
    assert.deepEqual(events, ["undo"]);
    assert.deepEqual(
      composer.labels().filter((label) => label?.startsWith("Remove ")),
      ["Remove notes.txt"],
    );
  } finally {
    await composer.cleanup();
  }
});

test("with only chips and no text, Send is offered, Return sends the singular sentence, and ↑ doesn't open prompt history", async () => {
  const composer = await mountDesignComposer();
  const sends: string[] = [];
  try {
    await addChip("design-chat", "ws", elementChip("a"));
    await composer.render({
      historyEntries: [
        {
          id: "h1",
          prompt: "an older prompt",
          promptPreview: "an older prompt",
          replyStatus: "answered",
        },
      ] as React.ComponentProps<typeof Composer>["historyEntries"],
      onSend: async (value) => {
        sends.push(value);
      },
    });
    // With history open, ↑ would put the older prompt in the draft and Return would send it.
    await composer.keyDown({ key: "ArrowUp" });
    const send = button(composer.mounted.container, "Send message");
    assert.equal(send.hasAttribute("disabled"), false);
    await composer.keyDown({ key: "Enter" });
    assert.deepEqual(sends, ["Please look at the design element I pointed at."]);

    await addChip("design-chat", "ws", elementChip("a"));
    await addChip("design-chat", "ws", elementChip("b", "Hero"));
    await composer.render({
      onSend: async (value) => {
        sends.push(value);
      },
    });
    await composer.press("Send message");
    assert.equal(sends[1], "Please look at the design elements I pointed at.");
  } finally {
    await composer.cleanup();
  }
});

test("Steer leaves the chips for the next send, and an empty-text Steer with chips sends nothing", async () => {
  const composer = await mountDesignComposer();
  const steered: { text: string; attachments: number }[] = [];
  try {
    await addChip("design-chat", "ws", elementChip("a"));
    const generating = (initialText?: string) =>
      composer.render({
        initialText,
        isGenerating: true,
        onQueue: async () => {},
        onSteer: async (value, attachments) => {
          steered.push({ text: value, attachments: attachments.length });
        },
      });
    await generating("Hurry up");
    await composer.keyDown({ key: "Enter", metaKey: true });
    assert.deepEqual(steered, [{ text: "Hurry up", attachments: 0 }]);
    assert.deepEqual(composer.ids(), ["a"]);

    await generating("");
    await composer.keyDown({ key: "Enter", metaKey: true });
    assert.equal(steered.length, 1, "nothing was steered");
    assert.deepEqual(composer.ids(), ["a"]);
  } finally {
    await composer.cleanup();
  }
});

test("a queued send carries the chips' Design elements.txt and clears them; a queue that fails puts them back", async () => {
  const composer = await mountDesignComposer();
  const queued: Attachment[][] = [];
  let fail = false;
  try {
    await addChip("design-chat", "ws", elementChip("a"), CROP);
    const generating = () =>
      composer.render({
        initialText: "Next, the footer",
        isGenerating: true,
        onSend: async () => {},
        onQueue: async (_value, attachments) => {
          if (fail) throw new Error("offline");
          queued.push(attachments);
        },
        onSteer: async () => {},
      });
    await generating();
    await composer.keyDown({ key: "Enter" });
    assert.equal(queued.length, 1);
    assert.deepEqual(
      queued[0]!.map((attachment) => attachment.name),
      ["Design elements.txt", "Design element 1.png"],
    );
    assert.deepEqual(composer.ids(), [], "the chips went with the queued message");

    fail = true;
    await addChip("design-chat", "ws", elementChip("b", "Hero"));
    await generating();
    await composer.keyDown({ key: "Enter" });
    assert.deepEqual(composer.ids(), ["b"], "the chip is back after the queue failed");
    assert.equal(composer.labels().includes("Remove Design elements.txt"), false);
  } finally {
    await composer.cleanup();
  }
});

test("comments and chips together: comments first, and when the elements don't fit the send blocks with the elements sentence", async () => {
  const events: string[] = [];
  const tray = {
    chatId: "design-chat",
    comments: [{ id: "c1", label: "Canvas", note: "Bigger" }],
    block: () => "<attached-design-comments>\n[]\n</attached-design-comments>",
    remove() {},
    open() {},
    async markSent() {
      events.push("marked");
      return { done: () => events.push("done"), undo: () => events.push("undo") };
    },
  };
  const composer = await mountDesignComposer({ tray });
  const sends: Attachment[][] = [];
  try {
    await addChip("design-chat", "ws", elementChip("a"));
    await composer.render({
      onSend: async (_value, attachments) => {
        sends.push(attachments);
      },
    });
    await composer.press("Send message");
    assert.deepEqual(
      sends[0]!.map((attachment) => attachment.name),
      ["Design comments.txt", "Design elements.txt"],
    );
    assert.deepEqual(events, ["marked", "done"]);

    // A full attachment row: the comments fit in the last slot, the elements don't.
    events.length = 0;
    await addChip("design-chat", "ws", elementChip("a"));
    const files = Array.from({ length: 19 }, (_, index) => text(`full-${index}`));
    // The bundled ipc stub holds the fixture's api object, so its picker is swapped in place.
    (
      globalThis as unknown as { __composerAttachmentFixture: { api: { pickAndRead: unknown } } }
    ).__composerAttachmentFixture.api.pickAndRead = async () => ({
      attachments: files,
      skipped: 0,
    });
    await composer.render({
      initialText: "Go",
      onSend: async (_value, attachments) => {
        sends.push(attachments);
      },
    });
    await composer.press("Attach files or images");
    await composer.press("Send message");
    assert.equal(sends.length, 1, "nothing was sent");
    assert.deepEqual(events, [], "no comment was marked sent");
    assert.deepEqual(composer.ids(), ["a"], "the chip stays");
    assert.match(
      composer.mounted.container.textContent ?? "",
      /Remove some attachments to send the design elements you pointed at\./u,
    );
  } finally {
    await composer.cleanup();
  }
});

test("a chip added while markSent is pending stays after the send and isn't in that send's Design elements.txt", async () => {
  let release!: () => void;
  const tray = {
    chatId: "design-chat",
    comments: [{ id: "c1", label: "Canvas", note: "Bigger" }],
    block: () => "<attached-design-comments>\n[]\n</attached-design-comments>",
    remove() {},
    open() {},
    markSent: () =>
      new Promise((resolve) => {
        release = () => resolve({ done() {}, undo() {} });
      }),
  };
  const composer = await mountDesignComposer({ tray });
  const sends: Attachment[][] = [];
  try {
    await addChip("design-chat", "ws", elementChip("a"));
    await composer.render({
      onSend: async (_value, attachments) => {
        sends.push(attachments);
      },
    });
    let pending: unknown;
    await React.act(async () => {
      pending = handlers(button(composer.mounted.container, "Send message")).onClick();
    });
    await addChip("design-chat", "ws", elementChip("late", "Nav"));
    await React.act(async () => {
      release();
      await pending;
    });
    const elements = sends[0]!.find((attachment) => attachment.name === "Design elements.txt")!;
    assert.match(elements.text!, /"elementId": "a"/u);
    assert.doesNotMatch(elements.text!, /"late"/u);
    assert.deepEqual(composer.ids(), ["late"]);
  } finally {
    await composer.cleanup();
  }
});

test("a send blocked by a failed markSent leaves every chip in place", async () => {
  const composer = await mountDesignComposer({
    tray: {
      chatId: "design-chat",
      comments: [{ id: "c1", label: "Canvas", note: "Bigger" }],
      block: () => "<attached-design-comments>\n[]\n</attached-design-comments>",
      remove() {},
      open() {},
      async markSent() {
        return null;
      },
    },
  });
  let sent = 0;
  try {
    await addChip("design-chat", "ws", elementChip("a"));
    await composer.render({
      onSend: async () => {
        sent += 1;
      },
    });
    await composer.press("Send message");
    assert.equal(sent, 0);
    assert.deepEqual(composer.ids(), ["a"]);
  } finally {
    await composer.cleanup();
  }
});

test("switching to another chat and back keeps the chips; a chat seen in another workspace loses them", async () => {
  const composer = await mountDesignComposer();
  try {
    await addChip("design-chat", "ws", elementChip("a"));
    await composer.render();
    await composer.render({ chatId: "other-chat" });
    await composer.render();
    assert.deepEqual(composer.ids(), ["a"]);
    await composer.render({
      workspace: { id: "ws-2", name: "Other", permission: "ask" } as React.ComponentProps<
        typeof Composer
      >["workspace"],
    });
    assert.deepEqual(composer.ids(), [], "the chips named the old workspace's frames");
  } finally {
    await composer.cleanup();
  }
});

test("with the flag off or design mode off: no row, and a send carries no elements attachment", async () => {
  for (const options of [{ designLive: false }, { on: false }]) {
    const composer = await mountDesignComposer(options);
    const sends: Attachment[][] = [];
    try {
      await addChip("design-chat", "ws", elementChip("a"));
      await composer.render({
        initialText: "Hello",
        onSend: async (_value, attachments) => {
          sends.push(attachments);
        },
      });
      assert.equal(composer.labels().includes("Remove PriceCard on /pricing"), false);
      await composer.press("Send message");
      assert.deepEqual(sends, [[]]);
      assert.deepEqual(
        composer.ids(),
        ["a"],
        "the store is untouched; design mode decides when they clear",
      );
    } finally {
      await composer.cleanup();
    }
  }
});

// Phase 4b (S161): error chips in the same row and the same block.
const serverChip = (id: string, appRoot = "web"): ErrorChipInput => ({
  kind: "error",
  id,
  origin: "server",
  appRoot,
  message: "The app's dev server stopped (exit code 1).",
  logs: [
    "Error: listen EADDRINUSE: address already in use :::5173",
    "    at Server.setupListenHandle",
  ],
});

test("chips of only errors with no text send Please fix this error.", async () => {
  const composer = await mountDesignComposer();
  const sends: string[] = [];
  try {
    await addChip("design-chat", "ws", serverChip("x1"));
    await composer.render({
      onSend: async (value) => {
        sends.push(value);
      },
    });
    await composer.press("Send message");
    assert.deepEqual(sends, ["Please fix this error."]);
    await addChip("design-chat", "ws", serverChip("x1"));
    await addChip("design-chat", "ws", serverChip("x2", "docs"));
    await composer.render({
      onSend: async (value) => {
        sends.push(value);
      },
    });
    await composer.press("Send message");
    assert.equal(sends[1], "Please fix these errors.");
  } finally {
    await composer.cleanup();
  }
});

test("a send carries the error entry with its log lines in Design elements.txt", async () => {
  const composer = await mountDesignComposer();
  const sends: { text: string; attachments: Attachment[] }[] = [];
  try {
    await addChip("design-chat", "ws", serverChip("x1"));
    await composer.render({
      initialText: "fix it",
      onSend: async (value, attachments) => {
        sends.push({ text: value, attachments });
      },
    });
    assert.ok(composer.labels().includes("Remove web server stopped"));
    await composer.press("Send message");
    assert.equal(sends[0]!.text, "fix it");
    assert.deepEqual(
      sends[0]!.attachments.map((attachment) => attachment.name),
      ["Design elements.txt"],
    );
    const block = sends[0]!.attachments[0]!.text!;
    assert.match(block, /"note": "Fix this error"/u);
    assert.match(block, /EADDRINUSE/u);
    assert.match(block, /"origin": "server"/u);
  } finally {
    await composer.cleanup();
  }
});

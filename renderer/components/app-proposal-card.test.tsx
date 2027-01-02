import "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createAidenReportProblemTool } from "../../main/services/report-problem-tool.js";
import { installBotTestIpc } from "../main/bots/test-dom";
import { NewChatActionsProvider, type NewChatActions } from "../lib/new-chat-actions";
import {
  isSafeProposalExternalUrl,
  parseAppProposalRefs,
  PROBLEM_REPORT_PROPOSAL_KIND,
  PROBLEM_REPORT_REPO_CLONE_URL,
  REMOTE_APP_PROPOSAL_KINDS,
  type AppProposalDecisionInput,
  type AppProposalRef,
  type AppProposalView,
} from "../shared/app-proposals";
import { AppProposalCard } from "./app-proposal-card";

afterEach(cleanup);

const DIGEST_FILE = "a".repeat(64);
const DIGEST_FIX = "b".repeat(64);
const DIGEST_WEB = "c".repeat(64);
const SCOPE_DIGESTS = [DIGEST_FILE, DIGEST_FIX, DIGEST_WEB] as const;

function problemReportRef(id = "prop_report_1"): AppProposalRef {
  return {
    version: 1,
    id,
    kind: PROBLEM_REPORT_PROPOSAL_KIND,
    title: "Broken bundled helper on Linux",
    summary: "Tool returned ENOENT when opening helper on Linux.",
    fallback: "Broken bundled helper on Linux — Tool returned ENOENT when opening helper on Linux.",
  };
}

async function buildRealPendingProblemReport(options?: {
  id?: string;
  authenticated?: boolean;
}): Promise<{ view: AppProposalView; ref: AppProposalRef }> {
  const id = options?.id ?? "prop_report_1";
  let createdView: AppProposalView | undefined;
  let presentedRef: AppProposalRef | undefined;

  const tool = createAidenReportProblemTool({
    mode: "proposal",
    chatId: "chat-1",
    context: {
      appVersion: "0.75.0",
      buildMode: "production",
      surface: "desktop-chat",
      homeDir: "/Users/alice",
      workspacePath: "/Users/alice/project",
    },
    checkGitHubAuth: async () => ({ authenticated: options?.authenticated ?? true }),
    hasLocalAidenWorkspace: async () => true,
    createProposal: async (input) => {
      const scopeOptions = input.scopeOptions?.map((opt, idx) => ({
        id: opt.id,
        label: opt.label,
        ...(opt.description ? { description: opt.description } : {}),
        digest: SCOPE_DIGESTS[idx] ?? "d".repeat(64),
      }));
      const view: AppProposalView = {
        version: 1,
        id,
        chatId: input.chatId,
        ...(input.workspaceId ? { workspaceId: input.workspaceId } : {}),
        kind: input.kind,
        status: "pending",
        title: input.title,
        summary: input.summary,
        details: input.details,
        ...(input.warnings?.length ? { warnings: input.warnings } : {}),
        digest: scopeOptions?.[0]?.digest ?? DIGEST_FILE,
        ...(scopeOptions ? { scopeOptions } : {}),
        ...(input.defaultScopeId ? { defaultScopeId: input.defaultScopeId } : {}),
        ...(input.approveLabel ? { approveLabel: input.approveLabel } : {}),
        createdAt: 1_700_000_000_000,
        remoteSupported: input.remoteSupported,
      };
      const ref: AppProposalRef = {
        version: 1,
        id,
        kind: input.kind,
        title: input.title,
        summary: input.summary,
        fallback: `${input.title} — ${input.summary}`,
      };
      createdView = view;
      return { view, ref };
    },
    present: (ref) => {
      presentedRef = ref;
    },
  });

  await tool.execute("call-1", {
    title: "Broken bundled helper on Linux",
    category: "broken_tool",
    severity: "high",
    affectedToolOrFeature: "aiden_mcp",
    summary: "Tool returned ENOENT when opening helper in /Users/alice/project.",
    stepsToReproduce: "1. Open a workspace chat.\n2. Run the helper tool.",
    errorExcerpt: "Error: ENOENT /Users/alice/project/helper.bin",
  });

  assert.ok(createdView, "createAidenReportProblemTool should create a proposal view");
  assert.ok(presentedRef, "createAidenReportProblemTool should present a proposal ref");
  return { view: createdView, ref: presentedRef };
}

function pendingProblemReportView(overrides: Partial<AppProposalView> = {}): AppProposalView {
  return {
    version: 1,
    id: "prop_report_1",
    chatId: "chat-1",
    kind: PROBLEM_REPORT_PROPOSAL_KIND,
    status: "pending",
    title: "Broken bundled helper on Linux",
    summary: "Tool returned ENOENT in ~/project.",
    details: [
      { label: "Repo", value: "sambitcreate/aiden-agent (public)", monospace: true },
      { label: "Type", value: "Broken built-in tool · high · aiden_mcp" },
      { label: "Includes", value: "Aiden 0.75.0 · linux/x64 · redacted diagnostics" },
      {
        label: "Preview full report",
        value: "### Summary\nTool returned ENOENT in <workspace>.\n\n### Steps\n1. Run helper.",
        multiline: true,
        collapsible: true,
      },
    ],
    digest: DIGEST_FILE,
    defaultScopeId: "file_issue",
    scopeOptions: [
      {
        id: "file_issue",
        label: "File GitHub issue",
        description: "Submits the redacted report to sambitcreate/aiden-agent.",
        digest: DIGEST_FILE,
      },
      {
        id: "file_and_fix",
        label: "File issue & open fix workspace",
        description: "Files the issue and opens a fix draft in your local Aiden workspace.",
        digest: DIGEST_FIX,
      },
      {
        id: "open_browser",
        label: "Open in browser",
        description: "Opens a pre-filled GitHub issue form in your browser.",
        digest: DIGEST_WEB,
      },
    ],
    approveLabel: "Submit report",
    createdAt: 1_700_000_000_000,
    remoteSupported: false,
    ...overrides,
  };
}

test("AppProposalCard renders real createAidenReportProblemTool output, submits exact digest, and settles without auto-opening fix workspace", async () => {
  const { view: pending, ref } = await buildRealPendingProblemReport();
  const settled: AppProposalView = {
    ...pending,
    status: "approved",
    settledAt: 1_700_000_001_000,
    outcomeMessage: "Filed issue #42 on sambitcreate/aiden-agent.",
    externalLink: {
      label: "View issue #42",
      url: "https://github.com/sambitcreate/aiden-agent/issues/42",
    },
    workspaceHandoff: {
      label: "Open fix workspace",
      workspaceId: "ws-aiden",
      initialText: "Investigate and fix issue #42.",
    },
  };

  let receivedDecision: AppProposalDecisionInput | undefined;
  const openedUrls: string[] = [];
  const openedChats: Array<{ workspaceId: string; initialText?: string; newWorktree?: boolean }> =
    [];
  const cloneCalls: Array<{ url?: string; initialText?: string } | undefined> = [];

  installBotTestIpc({
    "appProposals:get": () => pending,
    "appProposals:respond": (_chatId: unknown, input: unknown) => {
      receivedDecision = input as AppProposalDecisionInput;
      return settled;
    },
    "browser:open-external": (url: unknown) => {
      openedUrls.push(String(url));
    },
  });

  const newChatActions: NewChatActions = {
    openNewChatIn: async (workspaceId, options) => {
      openedChats.push({
        workspaceId,
        initialText: options?.initialText,
        newWorktree: options?.newWorktree,
      });
      return "draft-1";
    },
    openFolderForNewChat: async () => {},
    cloneRepositoryForNewChat: async (options) => {
      cloneCalls.push(options);
    },
  };

  render(
    <NewChatActionsProvider value={newChatActions}>
      <AppProposalCard proposalRef={ref} chatId="chat-1" />
    </NewChatActionsProvider>,
  );

  // Pending card renders the slim 3-row metadata, active scope description, and collapsed full report toggle.
  const repoLabel = await screen.findByText("Repo");
  assert.ok(screen.getByText("Broken bundled helper on Linux"));
  assert.equal(repoLabel.nextElementSibling?.textContent, "sambitcreate/aiden-agent (public)");
  assert.ok(screen.getByText("Type"));
  assert.ok(screen.getByText(/Broken built-in tool · high · aiden_mcp/u));
  assert.ok(screen.getByText("Includes"));
  assert.ok(screen.getByText(/Aiden 0\.75\.0/u));
  assert.ok(screen.getByText("Submits the redacted report to sambitcreate/aiden-agent."));

  const previewToggle = screen.getByRole("button", { name: "Preview full report" });
  assert.equal(previewToggle.getAttribute("aria-expanded"), "false");
  assert.equal(screen.queryByText(/Error: ENOENT/u), null);
  fireEvent.click(previewToggle);
  assert.equal(previewToggle.getAttribute("aria-expanded"), "true");
  const previewBlock = screen.getByText(/Error: ENOENT/u);
  assert.equal(previewBlock.textContent?.includes("/Users/alice/project"), false);
  fireEvent.click(previewToggle);
  assert.equal(previewToggle.getAttribute("aria-expanded"), "false");
  assert.equal(screen.queryByText(/Error: ENOENT/u), null);

  // Approve submits exact digest + default scope, settles to calm receipt, and NEVER auto-triggers openNewChatIn.
  fireEvent.click(screen.getByRole("button", { name: "Submit report" }));
  await screen.findByText("Filed issue #42 on sambitcreate/aiden-agent.");

  assert.deepEqual(receivedDecision, {
    proposalId: "prop_report_1",
    decision: "approve",
    digest: DIGEST_FILE,
    scopeId: "file_issue",
  });
  assert.equal(openedChats.length, 0, "settling a card must not auto-trigger openNewChatIn");
  assert.equal(cloneCalls.length, 0);

  // Manual click on external link button opens the validated issue URL via browser:open-external.
  fireEvent.click(screen.getByRole("button", { name: "View issue #42" }));
  await waitFor(() =>
    assert.deepEqual(openedUrls, ["https://github.com/sambitcreate/aiden-agent/issues/42"]),
  );

  // Manual click on fix workspace button opens a seeded draft in a new worktree of the local repo.
  fireEvent.click(screen.getByRole("button", { name: "Open fix workspace" }));
  await waitFor(() =>
    assert.deepEqual(openedChats, [
      {
        workspaceId: "ws-aiden",
        initialText: "Investigate and fix issue #42.",
        newWorktree: true,
      },
    ]),
  );
});

test("AppProposalCard collapses collapsible detail rows by default and expands/collapses cleanly", async () => {
  const ref = problemReportRef("prop_report_collapsible");
  const pending = pendingProblemReportView({
    id: ref.id,
    details: [
      { label: "Repo", value: "sambitcreate/aiden-agent (public)", monospace: true },
      { label: "Type", value: "Broken built-in tool · high" },
      { label: "Includes", value: "Aiden 0.75.0 · linux/x64 · redacted diagnostics" },
      {
        label: "Preview full report",
        value: "### Summary\nRedacted report body line.",
        multiline: true,
        collapsible: true,
      },
      {
        label: "Raw payload",
        value: '{"ok":true}',
        monospace: true,
        collapsible: true,
      },
    ],
  });

  installBotTestIpc({
    "appProposals:get": () => pending,
  });

  render(<AppProposalCard proposalRef={ref} chatId="chat-1" />);

  const reportToggle = await screen.findByRole("button", { name: "Preview full report" });
  const rawToggle = screen.getByRole("button", { name: "Raw payload" });

  assert.equal(reportToggle.getAttribute("type"), "button");
  assert.equal(reportToggle.getAttribute("aria-expanded"), "false");
  assert.equal(rawToggle.getAttribute("aria-expanded"), "false");
  assert.equal(screen.queryByText(/Redacted report body line\./u), null);
  assert.equal(screen.queryByText('{"ok":true}'), null);

  // Expanding sans-serif collapsible row renders text in a scrollable sans-serif block (not <pre>).
  fireEvent.click(reportToggle);
  assert.equal(reportToggle.getAttribute("aria-expanded"), "true");
  const expandedBody = screen.getByText(/Redacted report body line\./u);
  assert.equal(expandedBody.tagName, "DIV");

  // Collapsing hides the block again.
  fireEvent.click(reportToggle);
  assert.equal(reportToggle.getAttribute("aria-expanded"), "false");
  assert.equal(screen.queryByText(/Redacted report body line\./u), null);

  // Expanding monospace collapsible row renders inside a <pre> block.
  fireEvent.click(rawToggle);
  assert.equal(rawToggle.getAttribute("aria-expanded"), "true");
  const expandedRaw = screen.getByText('{"ok":true}');
  assert.equal(expandedRaw.tagName, "PRE");
});

test("AppProposalCard passes repo URL and initialText to cloneRepositoryForNewChat when workspaceId is absent and hides handoff outside NewChatActionsProvider", async () => {
  const ref = problemReportRef("prop_report_clone");
  const settledNoWorkspace: AppProposalView = {
    ...pendingProblemReportView({ id: ref.id }),
    status: "approved",
    settledAt: 1_700_000_002_000,
    outcomeMessage: "Opened pre-filled GitHub issue form.",
    externalLink: {
      label: "Open issue form",
      url: "https://github.com/sambitcreate/aiden-agent/issues/new?title=Bug&body=Details",
    },
    workspaceHandoff: {
      label: "Open fix workspace",
      initialText: "Fix bug.",
    },
  };

  const cloneCalls: Array<{ url?: string; initialText?: string } | undefined> = [];
  installBotTestIpc({
    "appProposals:get": () => settledNoWorkspace,
  });

  const actions: NewChatActions = {
    openNewChatIn: async () => undefined,
    openFolderForNewChat: async () => {},
    cloneRepositoryForNewChat: async (options) => {
      cloneCalls.push(options);
    },
  };

  const view = render(
    <NewChatActionsProvider value={actions}>
      <AppProposalCard proposalRef={ref} chatId="chat-1" />
    </NewChatActionsProvider>,
  );

  await screen.findByText("Opened pre-filled GitHub issue form.");
  fireEvent.click(screen.getByRole("button", { name: "Open fix workspace" }));
  await waitFor(() =>
    assert.deepEqual(cloneCalls, [
      {
        url: PROBLEM_REPORT_REPO_CLONE_URL,
        initialText: "Fix bug.",
      },
    ]),
  );

  // Outside NewChatActionsProvider (e.g. Quick Chat), handoff button is hidden while external link remains.
  view.unmount();
  render(<AppProposalCard proposalRef={ref} chatId="chat-1" />);
  await screen.findByText("Opened pre-filled GitHub issue form.");
  assert.ok(screen.getByRole("button", { name: "Open issue form" }));
  assert.equal(screen.queryByRole("button", { name: "Open fix workspace" }), null);
});

test("AppProposalCard refuses to render unsafe externalLink URLs and supports declining cleanly", async () => {
  const ref = problemReportRef("prop_report_unsafe");
  const settledEvilUrl: AppProposalView = {
    ...pendingProblemReportView({ id: ref.id }),
    status: "approved",
    settledAt: 1_700_000_003_000,
    outcomeMessage: "Filed.",
    externalLink: {
      label: "Evil Link",
      url: "https://github.com/evil/other-repo/issues/1",
    },
  };

  installBotTestIpc({
    "appProposals:get": () => settledEvilUrl,
  });

  const view = render(<AppProposalCard proposalRef={ref} chatId="chat-1" />);
  await screen.findByText("Filed.");
  assert.equal(screen.queryByRole("button", { name: "Evil Link" }), null);
  view.unmount();

  // Decline flow sends decision: "decline" with digest and renders declined receipt with no post-actions.
  const declineRef = problemReportRef("prop_report_decline");
  const pendingDecline = pendingProblemReportView({ id: declineRef.id });
  let declineInput: AppProposalDecisionInput | undefined;
  installBotTestIpc({
    "appProposals:get": () => pendingDecline,
    "appProposals:respond": (_chatId: unknown, input: unknown) => {
      declineInput = input as AppProposalDecisionInput;
      return {
        ...pendingDecline,
        status: "declined",
        settledAt: 1_700_000_004_000,
        outcomeMessage: "Declined.",
        externalLink: {
          label: "Should Not Render",
          url: "https://github.com/sambitcreate/aiden-agent/issues/99",
        },
      };
    },
  });

  render(<AppProposalCard proposalRef={declineRef} chatId="chat-1" />);
  await screen.findByRole("button", { name: "Decline" });
  fireEvent.click(screen.getByRole("button", { name: "Decline" }));
  await screen.findByText("Declined.");
  assert.equal(declineInput?.decision, "decline");
  assert.equal(declineInput?.digest, DIGEST_FILE);
  assert.equal(screen.queryByRole("button", { name: "Should Not Render" }), null);
});

test("shared app-proposals contract pins problem-report URLs and separates desktop-only kinds from Remote rev 75 allowlist", () => {
  assert.equal(REMOTE_APP_PROPOSAL_KINDS.has(PROBLEM_REPORT_PROPOSAL_KIND), false);
  assert.equal(REMOTE_APP_PROPOSAL_KINDS.has("system.spending"), true);

  const refs = [problemReportRef()];
  assert.equal(parseAppProposalRefs(refs)?.length, 1);
  assert.equal(parseAppProposalRefs(refs, { allowedKinds: REMOTE_APP_PROPOSAL_KINDS }), undefined);

  assert.equal(
    isSafeProposalExternalUrl(
      "https://github.com/sambitcreate/aiden-agent/issues/123",
      PROBLEM_REPORT_PROPOSAL_KIND,
    ),
    true,
  );
  assert.equal(
    isSafeProposalExternalUrl(
      "https://github.com/sambitcreate/aiden-agent/issues/new?title=Bug&body=Summary",
      PROBLEM_REPORT_PROPOSAL_KIND,
    ),
    true,
  );
  assert.equal(
    isSafeProposalExternalUrl(
      "https://github.com/sambitcreate/aiden-agent/issues/123?injected=1",
      PROBLEM_REPORT_PROPOSAL_KIND,
    ),
    false,
  );
  assert.equal(
    isSafeProposalExternalUrl(
      "https://github.com/other/aiden-agent/issues/123",
      PROBLEM_REPORT_PROPOSAL_KIND,
    ),
    false,
  );
  assert.equal(
    isSafeProposalExternalUrl(
      "https://user:pass@github.com/sambitcreate/aiden-agent/issues/123",
      PROBLEM_REPORT_PROPOSAL_KIND,
    ),
    false,
  );
  assert.equal(
    isSafeProposalExternalUrl("javascript:alert(1)", PROBLEM_REPORT_PROPOSAL_KIND),
    false,
  );
  assert.equal(
    isSafeProposalExternalUrl(
      "https://github.com/sambitcreate/aiden-agent/issues/new#frag",
      PROBLEM_REPORT_PROPOSAL_KIND,
    ),
    false,
  );
});

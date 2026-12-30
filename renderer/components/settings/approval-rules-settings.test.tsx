import "../../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import {
  describeToolApprovalRule,
  rememberableApprovalScopes,
  toolApprovalScopeLabel,
} from "../../shared/tool-approval-scope.js";
import type {
  ApprovalRuleAddInput,
  ApprovalRuleDecision,
  ApprovalRulePickerOption,
  ApprovalRuleRow,
} from "../../shared/approval-rules.js";
import {
  AddApprovalRuleDialog,
  ApprovalRulesSettings,
  ApprovalRulesSettingsView,
  approvalRuleRowKey,
  typedRuleOptions,
  type ApprovalRulesSettingsViewProps,
} from "./approval-rules-settings.js";
import { installBotTestIpc } from "../../main/bots/test-dom";
import { mountWithBotRouter } from "../../main/bots/test-providers";
import {
  AppCapabilitiesProvider,
  DISABLED_APP_CAPABILITIES,
  type AppCapabilities,
} from "../../lib/app-capabilities.js";
import { TooltipProvider } from "../ui.js";

afterEach(cleanup);

const ROWS: ApprovalRuleRow[] = [
  {
    ref: { source: "rule", id: "r1" },
    group: "allow",
    title: "Gmail",
    kind: "Connected app",
    scope: { kind: "mac" },
    decisions: ["allow", "ask", "block"],
    createdAt: "2026-11-01T00:00:00.000Z",
  },
  {
    ref: { source: "bot-allow", botId: "bot:ada", entryId: "e1" },
    group: "allow",
    title: "calendar.example",
    kind: "Site",
    scope: { kind: "bot", label: "Ada" },
    legacy: true,
    decisions: ["allow", "ask", "block"],
  },
  {
    ref: { source: "bot-rule", botId: "bot:ada", ruleId: "custom.1" },
    group: "ask",
    title: "Book a flight",
    kind: "When a Bot wants to",
    scope: { kind: "bot", label: "Ada" },
    legacy: true,
    decisions: ["ask", "block"],
    handOff: { on: true },
  },
  {
    ref: { source: "rule", id: "r2" },
    group: "block",
    title: "bank.example",
    kind: "Site",
    scope: { kind: "mac" },
    decisions: ["allow", "ask", "block"],
  },
  {
    ref: { source: "workspace-mac", workspaceId: "w1", grant: "shell" },
    group: "mac",
    title: "Run commands",
    kind: "Mac",
    scope: { kind: "workspace", label: "Aiden" },
    decisions: [],
  },
];

const MAC: Partial<AppCapabilities> = { platform: "darwin", computerUse: true, bots: true };

function view(
  extra: Partial<ApprovalRulesSettingsViewProps> = {},
  capabilities: Partial<AppCapabilities> = MAC,
) {
  const calls: string[] = [];
  const props: ApprovalRulesSettingsViewProps = {
    rows: ROWS,
    error: null,
    mode: "ask",
    pending: null,
    onDecide: (row, decision) => calls.push(`decide ${row.title} ${decision}`),
    onHandOff: (row, on) => calls.push(`handoff ${row.title} ${on}`),
    onRemove: (row) => calls.push(`remove ${row.title}`),
    onAdd: (decision) => calls.push(`add ${decision}`),
    onOpenSection: (section) => calls.push(`open ${section}`),
    onRetry: () => calls.push("retry"),
    ...extra,
  };
  render(
    <AppCapabilitiesProvider capabilities={{ ...DISABLED_APP_CAPABILITIES, ...capabilities }}>
      <TooltipProvider>
        <ApprovalRulesSettingsView {...props} />
      </TooltipProvider>
    </AppCapabilitiesProvider>,
  );
  return calls;
}

const group = (title: string) => screen.getByRole("heading", { name: title }).closest("section")!;

test("rows land in their group with who they answer for, and the Mac's grants read and remove only", () => {
  view();
  assert.ok(within(group("Always allow")).getByText("Gmail"));
  assert.ok(within(group("Always allow")).getByText(/Site · Only for Ada/u));
  assert.ok(
    within(group("Always ask")).getByText(
      /When a Bot wants to · Only for Ada · You do it yourself/u,
    ),
  );
  assert.ok(within(group("Blocked")).getByText("bank.example"));
  const mac = group("Allowed on this Mac");
  assert.equal(
    within(mac).queryAllByRole("radiogroup").length,
    0,
    "a Mac grant has no decision to change",
  );
  assert.ok(within(mac).getByRole("button", { name: "Remove: Run commands" }));
});

test("workspace Ask and Block rows say they also answer in its worktrees, while Allow stays scoped to the workspace", () => {
  const rows: ApprovalRuleRow[] = [
    {
      ref: { source: "rule", id: "w-allow" },
      group: "allow",
      title: "run_command",
      kind: "Tool",
      scope: { kind: "workspace", label: "Aiden" },
      decisions: ["allow", "ask", "block"],
    },
    {
      ref: { source: "rule", id: "w-ask" },
      group: "ask",
      title: "read_file",
      kind: "Tool",
      scope: { kind: "workspace", label: "Aiden" },
      decisions: ["allow", "ask", "block"],
    },
    {
      ref: { source: "rule", id: "w-block" },
      group: "block",
      title: "write_file",
      kind: "Tool",
      scope: { kind: "workspace", label: "Aiden" },
      decisions: ["allow", "ask", "block"],
    },
  ];
  view({ rows });
  assert.ok(within(group("Always allow")).getByText(/Tool · Only in Aiden$/u));
  assert.ok(within(group("Always ask")).getByText(/Tool · In Aiden and its worktrees$/u));
  assert.ok(within(group("Blocked")).getByText(/Tool · In Aiden and its worktrees$/u));
});

test("on Linux the grants are allowed on this computer, and their hint leaves out Computer Use", async () => {
  view({}, { platform: "linux" });
  const grants = group("Allowed on this computer");
  assert.ok(within(grants).getByRole("button", { name: "Remove: Run commands" }));
  assert.equal(screen.queryByRole("heading", { name: "Allowed on this Mac" }), null);
  fireEvent.click(screen.getByRole("button", { name: "About what you allowed" }));
  const hint = await screen.findByRole("tooltip");
  assert.match(hint.textContent ?? "", /^Commands and file changes you allowed/u);
});

test("the segmented control and Remove report the row they belong to", () => {
  const calls = view();
  const gmail = screen.getByRole("radiogroup", { name: "Decision for Gmail" });
  fireEvent.click(within(gmail).getByRole("radio", { name: "Block" }));
  fireEvent.click(screen.getByRole("button", { name: "Remove: calendar.example" }));
  fireEvent.click(within(group("Blocked")).getByRole("button", { name: "Add a rule to Blocked" }));
  assert.deepEqual(calls, ["decide Gmail block", "remove calendar.example", "add block"]);
  // A words rule offers only Ask and Block.
  const words = screen.getByRole("radiogroup", { name: "Decision for Book a flight" });
  assert.deepEqual(
    within(words)
      .getAllByRole("radio")
      .map((radio) => radio.textContent),
    ["Ask", "Block"],
  );
});

test("in Never ask only Block rules apply: Blocked stays expanded while inert groups fold and dim their rows", () => {
  view({ mode: "never" });
  assert.ok(screen.getByText(/In Never ask, only Block rules apply/u));
  assert.ok(within(group("Blocked")).getByText("bank.example"));
  const allowTrigger = screen.getByRole("button", { name: /^Always allow/u });
  const askTrigger = screen.getByRole("button", { name: /^Always ask/u });
  const allow = allowTrigger.closest("[data-state]") as HTMLElement;
  const ask = askTrigger.closest("[data-state]") as HTMLElement;
  assert.equal(allowTrigger.getAttribute("aria-expanded"), "false");
  assert.equal(askTrigger.getAttribute("aria-expanded"), "false");
  assert.equal(document.getElementById(allowTrigger.getAttribute("aria-controls")!)?.hidden, true);
  assert.equal(document.getElementById(askTrigger.getAttribute("aria-controls")!)?.hidden, true);
  within(allow).getByText("2 rules · Not applied in Never ask");
  within(ask).getByText("1 rule · Not applied in Never ask");
  fireEvent.click(allowTrigger);
  fireEvent.click(askTrigger);
  assert.equal(allowTrigger.getAttribute("aria-expanded"), "true");
  assert.equal(askTrigger.getAttribute("aria-expanded"), "true");
  assert.equal(document.getElementById(allowTrigger.getAttribute("aria-controls")!)?.hidden, false);
  assert.equal(document.getElementById(askTrigger.getAttribute("aria-controls")!)?.hidden, false);
  const dimmed = (title: string) =>
    screen.getByRole("group", { name: title }).className.includes("opacity-55");
  assert.equal(dimmed("Gmail"), true);
  assert.equal(
    dimmed("Book a flight"),
    false,
    "Do it myself still hands the step to the person in Never ask",
  );
  assert.equal(dimmed("bank.example"), false);
  assert.equal(dimmed("Run commands"), false);
});

test("in Never ask an empty Blocked group stays visible while populated inert groups fold", () => {
  const calls = view({ rows: [ROWS[0]!], mode: "never" });
  const blocked = group("Blocked");
  within(blocked).getByText(/Add a rule to stop something in every mode/u);
  fireEvent.click(within(blocked).getByRole("button", { name: "Add a rule to Blocked" }));
  const allowTrigger = screen.getByRole("button", { name: /^Always allow/u });
  const allow = allowTrigger.closest("[data-state]") as HTMLElement;
  assert.equal(allowTrigger.getAttribute("aria-expanded"), "false");
  within(allow).getByText("1 rule · Not applied in Never ask");
  fireEvent.click(allowTrigger);
  assert.equal(allowTrigger.getAttribute("aria-expanded"), "true");
  within(allow).getByText("Gmail");
  assert.deepEqual(calls, ["add block"]);
});

test("a save in flight disables every row's controls and names the busy row", () => {
  view({ pending: approvalRuleRowKey(ROWS[1]!.ref) });
  assert.equal(
    (screen.getByRole("button", { name: "Remove: calendar.example" }) as HTMLButtonElement)
      .disabled,
    true,
  );
  assert.ok(screen.getByText("Removing…"));
  for (const radio of screen.getAllByRole("radio"))
    assert.equal((radio as HTMLButtonElement).disabled, true);
});

test("loading and a failed read offer no rule actions; Try again reads again", () => {
  view({ rows: null });
  assert.ok(screen.getByRole("status"));
  assert.equal(screen.queryAllByRole("button", { name: /Remove|Add a rule/u }).length, 0);
  cleanup();
  const calls = view({ rows: null, error: "Aiden couldn’t read your rules." });
  assert.ok(screen.getByRole("alert"));
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  assert.deepEqual(calls, ["retry"]);
});

test("with zero standing rules, Rules and Also decides what runs start collapsed while the locked note stays visible", () => {
  const calls = view({ rows: [] });
  const rulesTrigger = screen.getByRole("button", {
    name: /Rules.*No standing rules yet · Add allow, ask, or block rules/u,
  });
  const rulesDisclosure = rulesTrigger.closest("[data-state]") as HTMLElement;
  assert.equal(rulesTrigger.getAttribute("aria-expanded"), "false");
  // Clicking Add rule in the disclosure header opens the add dialog without expanding the fold.
  fireEvent.click(within(rulesDisclosure).getByRole("button", { name: "Add rule" }));
  assert.equal(rulesTrigger.getAttribute("aria-expanded"), "false");
  assert.deepEqual(calls, ["add ask"]);

  const trustTrigger = screen.getByRole("button", {
    name: /Also decides what runs.*Hooks, Approved folders, Paired devices, and Bot messaging/u,
  });
  const trustDisclosure = trustTrigger.closest("[data-state]") as HTMLElement;
  assert.equal(trustTrigger.getAttribute("aria-expanded"), "false");
  fireEvent.click(trustTrigger);
  assert.equal(trustTrigger.getAttribute("aria-expanded"), "true");
  fireEvent.click(within(trustDisclosure).getByRole("button", { name: "Open Hooks" }));
  fireEvent.click(within(trustDisclosure).getByRole("button", { name: "Open Bot messaging" }));
  fireEvent.click(within(trustDisclosure).getByRole("button", { name: "Open Paired devices" }));
  assert.deepEqual(calls, ["add ask", "open hooks", "open bots", "open remoteAccess"]);

  const lockNote = screen.getByText(
    /Passwords and two-factor codes always come to you, in every mode\. Purchases and money do too, except in Never ask/u,
  );
  assert.equal(lockNote.closest("[data-state]"), null, "the locked note stays outside disclosures");
});

test("Add rule header action is a sibling button outside the disclosure trigger and never nested inside another button", () => {
  const emptyCalls = view({ rows: [] });
  const rulesTrigger = screen.getByRole("button", { name: /^Rules/u });
  const rulesAddButton = screen.getByRole("button", { name: "Add rule" });
  assert.equal(rulesTrigger.contains(rulesAddButton), false);
  assert.equal(rulesAddButton.parentElement?.closest("button"), null);
  assert.ok(rulesAddButton.closest("[data-disclosure-action]"));
  assert.equal(rulesTrigger.getAttribute("aria-expanded"), "false");
  const rulesPanel = document.getElementById(rulesTrigger.getAttribute("aria-controls")!);
  assert.ok(rulesPanel);
  assert.equal(rulesPanel.hidden, true);

  fireEvent.click(rulesAddButton);
  assert.equal(rulesTrigger.getAttribute("aria-expanded"), "false");
  assert.equal(rulesPanel.hidden, true);
  assert.deepEqual(emptyCalls, ["add ask"]);

  cleanup();
  const neverCalls = view({ mode: "never" });
  const allowTrigger = screen.getByRole("button", { name: /^Always allow/u });
  const allowAddButton = screen.getByRole("button", { name: "Add a rule to Always allow" });
  assert.equal(allowTrigger.contains(allowAddButton), false);
  assert.equal(allowAddButton.parentElement?.closest("button"), null);
  assert.ok(allowAddButton.closest("[data-disclosure-action]"));
  assert.equal(allowTrigger.getAttribute("aria-expanded"), "false");

  fireEvent.click(allowAddButton);
  assert.equal(allowTrigger.getAttribute("aria-expanded"), "false");
  assert.deepEqual(neverCalls, ["add allow"]);
});

test("when some rule groups are populated, populated groups stay expanded and empty groups fold behind a compact disclosure", () => {
  const calls = view({ rows: [ROWS[0]!] });
  assert.ok(within(group("Always allow")).getByText("Gmail"));
  assert.equal(screen.queryByRole("heading", { name: "Always ask" }), null);
  assert.equal(screen.queryByRole("heading", { name: "Blocked" }), null);
  const otherTrigger = screen.getByRole("button", {
    name: /Other rule groups.*Always ask, Blocked · No rules yet/u,
  });
  const otherDisclosure = otherTrigger.closest("[data-state]") as HTMLElement;
  assert.equal(otherTrigger.getAttribute("aria-expanded"), "false");
  fireEvent.click(otherTrigger);
  assert.equal(otherTrigger.getAttribute("aria-expanded"), "true");
  fireEvent.click(within(otherDisclosure).getByRole("button", { name: "Add a rule to Blocked" }));
  assert.deepEqual(calls, ["add block"]);
});

test("the Bot messaging trust link is hidden where Bots are unavailable", () => {
  view({ rows: [] }, { ...MAC, bots: false });
  assert.equal(screen.queryByRole("button", { name: "Open Bot messaging" }), null);
});

test("what the person types becomes a site or a sentence a Bot is held to", () => {
  assert.deepEqual(
    typedRuleOptions("https://www.Example.com/path").map((option) => option.target),
    [{ kind: "site", host: "example.com" }],
  );
  assert.deepEqual(
    typedRuleOptions("book a flight").map((option) => option.target),
    [{ kind: "text", text: "book a flight" }],
  );
  assert.deepEqual(typedRuleOptions("  "), []);
});

test("Add rule: pick a tool, choose Block, and the rule is added for the whole Mac", async () => {
  const options: ApprovalRulePickerOption[] = [
    {
      target: { kind: "tool", tool: "browser_click" },
      label: "Click on web pages",
      group: "Aiden",
    },
    { target: { kind: "connector", serverId: "gmail" }, label: "Gmail", group: "Connected apps" },
  ];
  const added: ApprovalRuleAddInput[] = [];
  let open = true;
  render(
    <AddApprovalRuleDialog
      open
      onOpenChange={(next) => {
        open = next;
      }}
      initialDecision={"allow" satisfies ApprovalRuleDecision}
      options={options}
      onAdd={async (input) => {
        added.push(input);
      }}
    />,
  );
  const confirm = () => screen.getByRole("button", { name: "Add rule" }) as HTMLButtonElement;
  assert.equal(confirm().disabled, true, "nothing is chosen yet");
  fireEvent.click(screen.getByText("Gmail"));
  fireEvent.click(
    within(screen.getByRole("radiogroup", { name: "Decision" })).getByRole("radio", {
      name: "Block",
    }),
  );
  fireEvent.click(confirm());
  await waitFor(() => assert.equal(added.length, 1));
  assert.deepEqual(added[0], {
    target: { kind: "connector", serverId: "gmail" },
    decision: "block",
    label: "Gmail",
  });
  await waitFor(() => assert.equal(open, false));
});

test("Add rule: sharing an image offers only Ask and Block, so an Allow chosen first becomes Ask", async () => {
  const added: ApprovalRuleAddInput[] = [];
  render(
    <AddApprovalRuleDialog
      open
      onOpenChange={() => {}}
      initialDecision="allow"
      options={[
        {
          target: { kind: "tool", tool: "share_image" },
          label: "Share an image in chat",
          group: "Aiden",
        },
      ]}
      onAdd={async (input) => {
        added.push(input);
      }}
    />,
  );
  fireEvent.click(screen.getByText("Share an image in chat"));
  const decision = screen.getByRole("radiogroup", { name: "Decision" });
  assert.deepEqual(
    within(decision)
      .getAllByRole("radio")
      .map((radio) => radio.textContent),
    ["Ask", "Block"],
  );
  fireEvent.click(screen.getByRole("button", { name: "Add rule" }));
  await waitFor(() => assert.equal(added.length, 1));
  assert.equal(added[0]!.decision, "ask");
});

test("approval cards offer broader scopes only when the approval can be allowed", () => {
  assert.deepEqual(rememberableApprovalScopes(["always", "once", "chat"], true), [
    "chat",
    "always",
  ]);
  assert.deepEqual(rememberableApprovalScopes(["once", "always", "bogus"], true), ["always"]);
  assert.deepEqual(rememberableApprovalScopes(["once", "chat", "always"], false), []);
  assert.deepEqual(rememberableApprovalScopes(undefined, true), []);
  assert.deepEqual(rememberableApprovalScopes(["once"], true), []);
  assert.deepEqual((["once", "chat", "always"] as const).map(toolApprovalScopeLabel), [
    "Allow once",
    "Allow in this chat",
    "Allow in this workspace",
  ]);
  assert.equal(
    describeToolApprovalRule({ toolName: "write_file", pattern: "out/report.txt" }),
    "Create or replace out/report.txt",
  );
});

test("a rules file that can't be read hides every rule, says what that means, and offers Try again or Start over", () => {
  const calls = view({
    unreadable: true,
    rows: [ROWS[4]!],
    onRefresh: () => calls.push("refresh"),
    onSetAside: () => calls.push("set aside"),
  });
  assert.match(
    screen.getByRole("alert").textContent ?? "",
    /every action asks first and Bots don’t act/u,
  );
  assert.equal(screen.queryByRole("heading", { name: "Always allow" }), null);
  assert.equal(screen.queryByRole("heading", { name: "Blocked" }), null);
  assert.equal(
    screen.queryAllByRole("button", { name: /Add a rule/u }).length,
    0,
    "nothing can be added over a file that can't be read",
  );
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  fireEvent.click(screen.getByRole("button", { name: "Start over" }));
  assert.deepEqual(calls, ["refresh", "set aside"]);
});

test("Block on a Bot's site allowance asks first, because it blocks the whole site", async () => {
  const calls = view();
  const site = screen.getByRole("radiogroup", { name: "Decision for calendar.example" });
  fireEvent.click(within(site).getByRole("radio", { name: "Block" }));
  assert.deepEqual(calls, [], "nothing changes before the person confirms");
  const dialog = await screen.findByRole("alertdialog");
  assert.match(
    dialog.textContent ?? "",
    /Ada will be blocked from every action on this site and its subdomains/u,
  );
  fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog"), null));
  assert.deepEqual(calls, []);

  fireEvent.click(within(site).getByRole("radio", { name: "Block" }));
  fireEvent.click(
    within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Block site" }),
  );
  assert.deepEqual(calls, ["decide calendar.example block"]);
  // Ask needs no warning: it narrows nothing.
  fireEvent.click(within(site).getByRole("radio", { name: "Ask" }));
  assert.deepEqual(calls, ["decide calendar.example block", "decide calendar.example ask"]);
});

test("adding the first rule from the header defaults to Ask and returns focus to the new group's Add rule trigger", async () => {
  let rows: ApprovalRuleRow[] = [];
  const added: ApprovalRuleAddInput[] = [];
  installBotTestIpc({
    "settings:get": () => ({ approvalMode: "ask" }),
    "providers:list": () => [],
    "chat:approvalRules:list": () => ({ rows }),
    "chat:approvalRules:picker": () => [
      {
        target: { kind: "tool", tool: "browser_click" },
        label: "Click on web pages",
        group: "Aiden",
      },
    ],
    "chat:approvalRules:add": (input) => {
      const next = input as ApprovalRuleAddInput;
      added.push(next);
      rows = [
        {
          ref: { source: "rule", id: "r1" },
          group: next.decision,
          title: "Click on web pages",
          kind: "Tool",
          scope: { kind: "mac" },
          decisions: ["allow", "ask", "block"],
        },
      ];
      return {};
    },
  });
  await mountWithBotRouter(
    <TooltipProvider>
      <ApprovalRulesSettings />
    </TooltipProvider>,
    { initialPath: "/settings" },
  );
  const trigger = await screen.findByRole("button", { name: "Add rule" });
  act(() => trigger.focus());
  fireEvent.click(trigger);
  const option = await screen.findByText("Click on web pages");
  fireEvent.click(option);
  const decision = screen.getByRole("radiogroup", { name: "Decision" });
  assert.equal(
    within(decision)
      .getAllByRole("radio")
      .find((radio) => radio.getAttribute("aria-checked") === "true")?.textContent,
    "Ask",
  );
  const dialog = screen.getByRole("dialog");
  await act(async () => {
    fireEvent.click(within(dialog).getByRole("button", { name: "Add rule" }));
  });
  await waitFor(() => assert.equal(screen.queryByRole("dialog"), null));
  assert.equal(added[0]?.decision, "ask");
  const groupTrigger = await screen.findByRole("button", { name: "Add a rule to Always ask" });
  await waitFor(() => assert.equal(document.activeElement, groupTrigger));
});

import assert from "node:assert/strict";
import test from "node:test";
import {
  TERMINAL_PANEL_TOOL_NAME,
  createTerminalPanelTool,
  terminalPanelRequiresApproval,
} from "./terminal-panel-tool.js";

test("terminal_panel lists, opens, reads truncated output, sends input, and closes sessions", async () => {
  const sent: Array<{ id: string; input: string }> = [];
  const closed: string[] = [];
  const sessions = [
    {
      id: "term-1",
      workspaceId: "ws-1",
      cwd: "/repo",
      resolvedShell: "/bin/zsh",
      foregroundCommand: "npm",
    },
  ];
  const tool = createTerminalPanelTool({
    list: () => sessions,
    open: async () => ({
      id: "term-2",
      workspaceId: "ws-1",
      cwd: "/repo",
      resolvedShell: "/bin/zsh",
    }),
    read: () => ({ buffer: "a".repeat(1000), sequence: 7 }),
    send: (id, input) => {
      sent.push({ id, input });
    },
    close: (id) => {
      closed.push(id);
    },
  });

  assert.equal(terminalPanelRequiresApproval(TERMINAL_PANEL_TOOL_NAME, { action: "list" }), false);
  assert.equal(terminalPanelRequiresApproval(TERMINAL_PANEL_TOOL_NAME, { action: "open" }), true);
  assert.equal(terminalPanelRequiresApproval(TERMINAL_PANEL_TOOL_NAME, { action: "read" }), true);
  assert.equal(terminalPanelRequiresApproval(TERMINAL_PANEL_TOOL_NAME, { action: "send" }), true);
  assert.equal(terminalPanelRequiresApproval(TERMINAL_PANEL_TOOL_NAME, { action: "close" }), true);

  const listRes = JSON.parse(
    (await tool.execute("c1", { action: "list" }, undefined, undefined)).content[0].type === "text"
      ? (
          (await tool.execute("c1", { action: "list" }, undefined, undefined)).content[0] as {
            text: string;
          }
        ).text
      : "{}",
  );
  assert.equal(listRes.sessions.length, 1);

  const readToolRes = await tool.execute(
    "c2",
    { action: "read", maxChars: 256 },
    undefined,
    undefined,
  );
  assert.deepEqual(readToolRes.details, { outside: true });
  const readRes = JSON.parse((readToolRes.content[0] as { text: string }).text);
  assert.equal(readRes.truncated, true);
  assert.equal(readRes.output.length, 256);

  // Sending never guesses a session: explicit sessionId is mandatory.
  await assert.rejects(
    tool.execute("c3-missing", { action: "send", input: "ls\n" }, undefined, undefined),
    /sessionId/u,
  );
  await tool.execute(
    "c3",
    { action: "send", sessionId: "term-1", input: "ls\n" },
    undefined,
    undefined,
  );
  assert.deepEqual(sent, [{ id: "term-1", input: "ls\n" }]);

  // Closing never guesses a session: the first one may run the person's dev server.
  await assert.rejects(tool.execute("c4", { action: "close" }, undefined, undefined), /sessionId/u);
  assert.deepEqual(closed, []);
  await tool.execute("c4", { action: "close", sessionId: "term-1" }, undefined, undefined);
  assert.deepEqual(closed, ["term-1"]);

  await assert.rejects(
    tool.execute("c5", { action: "send", sessionId: "term-1", input: "" }, undefined, undefined),
    /non-empty/u,
  );
});

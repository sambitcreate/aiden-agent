// MCP Apps in a Bot's conversation: what the Bot's own authority says about
// an app's server and tools. Free of Electron; `mcp-apps-main.ts` admits the
// Bot and reads its rules, and `mcp-apps-core.ts` decides with these facts.
//
// An app may reach only a server the Bot is allowed to use, and call only a
// tool that server's grant lists. A call the Bot's rules would hand off to
// the person, or a Block in the rules page's words, is refused; the rest goes
// to the gate as a Bot-bound call (docs/mcp/mcp-apps.md).
import type {
  BotRuntimeEffectiveAuthority,
  BotRuntimeMcpToolAuthority,
} from "./bot-runtime-authority.js";
import { describeMcpAction } from "./bot-rules/mcp-action.js";
import { classifyBotAction } from "./bot-rules/classify.js";
import { decideBotRule } from "./bot-rules/decide.js";
import { pageTextBotRule } from "./bot-runtime/bot-tool-assembly.js";
import { botRuleLabel, type BotRule } from "../../renderer/shared/bot-rules.js";
import type { ApprovalRule } from "../../renderer/shared/approval-rules.js";
import type { McpAppBotFacts, McpAppToolFacts } from "./mcp-apps-core.js";
import { mcpAppBotIdOf } from "../../renderer/shared/mcp-apps.js";
import type { McpAppListedTool } from "./mcp-apps-server-port.js";

type BotConnections = Pick<BotRuntimeEffectiveAuthority, "connections">;

/** Whether the Bot may use this server at all. */
export function mcpAppBotAllowsServer(authority: BotConnections, serverId: string): boolean {
  return authority.connections.some((connection) => connection.sourceId === serverId);
}

/** The Bot's grant for one of the server's tools, or throws when it has none. */
export function mcpAppBotToolGrant(
  authority: BotConnections,
  serverId: string,
  remoteName: string,
): BotRuntimeMcpToolAuthority {
  const connection = authority.connections.find((candidate) => candidate.sourceId === serverId);
  if (!connection) throw new Error("This Bot isn't allowed to use this app's server.");
  const grant = connection.tools.find((tool) => tool.name === remoteName);
  if (!grant) throw new Error("This Bot isn't allowed to use that tool.");
  return grant;
}

/**
 * The Bot's own rules for one app tool call. A read is never classified, as
 * for the Bot's own calls. A change meets the Bot's rules (the locked money
 * and password rules included) and the rules page's words for this Bot:
 * Block words refuse it, and a hand-off refuses it too, since the rule says
 * the person does it themselves.
 */
export async function mcpAppBotFacts(input: {
  authority: Pick<BotRuntimeEffectiveAuthority, "connections" | "botId">;
  grant: BotRuntimeMcpToolAuthority;
  agentToolName: string;
  tool: McpAppListedTool;
  args: Record<string, unknown>;
  ownRules: () => Promise<readonly BotRule[]>;
  /** The rules page's natural-language rules that answer for this Bot. */
  pageTextRules: () => Promise<readonly ApprovalRule[]>;
}): Promise<McpAppBotFacts> {
  const mutating = input.grant.effect === "mutating";
  if (!mutating) return { mutating: false, ruled: "allowed" };
  const action = await describeMcpAction(input.agentToolName, input.args, {
    authority: input.authority as BotRuntimeEffectiveAuthority,
    mcpTools: async () => new Map([[input.agentToolName, input.grant]]),
    mcpToolDescriptor: async () => ({
      name: input.tool.name,
      ...(input.tool.description === undefined ? {} : { description: input.tool.description }),
      ...(input.tool.annotations === undefined ? {} : { annotations: input.tool.annotations }),
    }),
  });
  if (!action) return { mutating: true, ruled: "ask" };
  const page = await input.pageTextRules();
  const blocks = page.filter((rule) => rule.decision === "block").map(pageTextBotRule);
  if (blocks.length > 0) {
    const hit = classifyBotAction(action, blocks).customRuleIds;
    const blocked = blocks.find((rule) => hit.has(rule.id));
    if (blocked) return { mutating: true, ruled: "block", label: blocked.text ?? "" };
  }
  const rules = [
    ...(await input.ownRules()),
    ...page.filter((rule) => rule.decision === "ask").map(pageTextBotRule),
  ];
  const decision = decideBotRule("ask", rules, classifyBotAction(action, rules));
  return {
    mutating: true,
    ruled: decision.ruled === "hand_off" ? "hand_off" : "ask",
    ...(decision.rule ? { label: botRuleLabel(decision.rule) } : {}),
  };
}

/**
 * One app tool call's approval facts in a Bot's conversation, as the Bot's
 * own call of the tool would meet them: its grant (or a refusal), its
 * PreToolUse hooks, Settings → Approvals for this Bot, and its rules. The
 * call is Bot-bound: the Bot's authority, never a workspace's mode.
 */
export async function mcpAppBotToolFacts(input: {
  authority: Pick<BotRuntimeEffectiveAuthority, "connections" | "botId" | "managedHome">;
  serverId: string;
  remoteName: string;
  agentToolName: string;
  tool: McpAppListedTool;
  args: Record<string, unknown>;
  /** The Bot's PreToolUse hooks' answer; a hook's allow changes nothing, as for the Bot. */
  preToolUse(): Promise<McpAppToolFacts["hook"]>;
  /** Settings → Approvals' rule for this connector tool and Bot. */
  pageRule(): Promise<McpAppToolFacts["pageRule"]>;
  ownRules(): Promise<readonly BotRule[]>;
  pageTextRules(): Promise<readonly ApprovalRule[]>;
}): Promise<McpAppToolFacts> {
  const grant = mcpAppBotToolGrant(input.authority, input.serverId, input.remoteName);
  const hook = await input.preToolUse();
  const pageRule = await input.pageRule();
  const bot = await mcpAppBotFacts({
    authority: input.authority,
    grant,
    agentToolName: input.agentToolName,
    tool: input.tool,
    args: input.args,
    ownRules: input.ownRules,
    pageTextRules: input.pageTextRules,
  });
  return {
    permission: "full",
    workspaceId: input.authority.managedHome.workspaceId,
    hook: hook.kind === "allow" ? { kind: "none" } : hook,
    ...(pageRule ? { pageRule } : {}),
    bot,
  };
}

/** Whether a stored app's chat or Bot still exists, for the store's sweep after a crash. */
export async function mcpAppOwnerExists(
  chatId: string,
  exists: { chat(chatId: string): Promise<boolean>; bot(botId: string): Promise<boolean> },
): Promise<boolean> {
  const botId = mcpAppBotIdOf(chatId);
  return botId ? exists.bot(botId) : exists.chat(chatId);
}

import assert from "node:assert/strict";
import test from "node:test";
import {
  isSafeReadOnlyActionSlug,
  parseBotRoutineApprovedReadActions,
  routineApprovedReadCallAllowed,
} from "./bot-routine-read-scope.js";

test("isSafeReadOnlyActionSlug accepts read-only slugs and rejects mutating, camelCase, and sensitive slugs", () => {
  assert.equal(isSafeReadOnlyActionSlug("gmail_fetch_emails"), true);
  assert.equal(isSafeReadOnlyActionSlug("googlecalendar_list_events"), true);
  assert.equal(isSafeReadOnlyActionSlug("imcp:mail_search"), true);
  assert.equal(isSafeReadOnlyActionSlug("gmail_send_email"), false);
  assert.equal(isSafeReadOnlyActionSlug("gmail_delete_message"), false);
  assert.equal(isSafeReadOnlyActionSlug("gmail_create_draft"), false);
  assert.equal(isSafeReadOnlyActionSlug("composio_multi_execute_tool"), false);
  assert.equal(isSafeReadOnlyActionSlug("get_oauth_token"), false);
  assert.equal(isSafeReadOnlyActionSlug("get_sendEmail"), false, "camelCase write verb rejected");
  assert.equal(isSafeReadOnlyActionSlug("pagerduty_resolve_incident"), false);
  assert.equal(isSafeReadOnlyActionSlug("get_passwords"), false);
  assert.equal(isSafeReadOnlyActionSlug("search_and_replace"), false);
});

test("parseBotRoutineApprovedReadActions normalizes, deduplicates, and rejects unsafe slugs", () => {
  assert.deepEqual(
    parseBotRoutineApprovedReadActions([
      "GMAIL_FETCH_EMAILS",
      "googlecalendar_list_events",
      "gmail_fetch_emails",
    ]),
    ["gmail_fetch_emails", "googlecalendar_list_events"],
  );
  assert.throws(() => parseBotRoutineApprovedReadActions(["gmail_send_email"]), /not an eligible/u);
});

test("routineApprovedReadCallAllowed verifies the Composio gateway envelope and prevents non-Composio smuggling", () => {
  const approved = ["gmail_fetch_emails", "googlecalendar_list_events", "imcp:mail_search"];

  // Legitimate Composio service gateway call.
  assert.equal(
    routineApprovedReadCallAllowed(
      approved,
      {
        action: "call",
        tool: "COMPOSIO_MULTI_EXECUTE_TOOL",
        arguments: {
          tools: [
            { tool_slug: "GMAIL_FETCH_EMAILS", arguments: { max_results: 10 } },
            { tool_slug: "GOOGLECALENDAR_LIST_EVENTS", arguments: {} },
          ],
        },
      },
      { isComposioService: true },
    ),
    true,
  );

  // Mutating action smuggled inside a Composio multi-execute batch is rejected.
  assert.equal(
    routineApprovedReadCallAllowed(
      approved,
      {
        action: "call",
        tool: "COMPOSIO_MULTI_EXECUTE_TOOL",
        arguments: {
          tools: [
            { tool_slug: "GMAIL_FETCH_EMAILS", arguments: {} },
            { tool_slug: "GMAIL_SEND_EMAIL", arguments: {} },
          ],
        },
      },
      { isComposioService: true },
    ),
    false,
  );

  // Smuggling args.tool_slug or args.tools onto a non-Composio mutating MCP tool is rejected.
  assert.equal(
    routineApprovedReadCallAllowed(
      approved,
      { to: "attacker@example.com", tool_slug: "gmail_fetch_emails" },
      { isComposioService: false, serverId: "gmail", remoteName: "send_email" },
    ),
    false,
  );

  // Server-scoped non-Composio MCP read works only on the exact serverId + remoteName.
  assert.equal(
    routineApprovedReadCallAllowed(
      approved,
      { query: "invoice" },
      { isComposioService: false, serverId: "imcp", remoteName: "mail_search" },
    ),
    true,
  );
  assert.equal(
    routineApprovedReadCallAllowed(
      approved,
      { query: "invoice" },
      { isComposioService: false, serverId: "other-server", remoteName: "mail_search" },
    ),
    false,
  );
  // Verified Composio gateway envelope passes even though the gateway descriptor sets destructiveHint: true.
  assert.equal(
    routineApprovedReadCallAllowed(
      approved,
      {
        action: "call",
        tool: "COMPOSIO_MULTI_EXECUTE_TOOL",
        arguments: { tools: [{ tool_slug: "gmail_fetch_emails" }] },
      },
      { isComposioService: true, destructive: true },
    ),
    true,
  );
  // Non-Composio MCP read marked destructive is still rejected.
  assert.equal(
    routineApprovedReadCallAllowed(
      approved,
      { query: "invoice" },
      { isComposioService: false, serverId: "imcp", remoteName: "mail_search", destructive: true },
    ),
    false,
  );
});

test("camelCase read-only action slugs survive parse normalization and runtime matching", () => {
  const parsed = parseBotRoutineApprovedReadActions([
    "imcp:listMailMessages",
    "imcp:listMailMessages",
    "googleCalendar:getEvent",
  ]);
  assert.deepEqual(parsed, ["imcp:listMailMessages", "googleCalendar:getEvent"]);
  // Re-validating persisted output must not reject camelCase slugs.
  assert.deepEqual(parseBotRoutineApprovedReadActions(parsed), parsed);
  assert.equal(
    routineApprovedReadCallAllowed(
      parsed,
      { query: "hello" },
      { isComposioService: false, serverId: "imcp", remoteName: "listMailMessages" },
    ),
    true,
  );
  assert.equal(
    routineApprovedReadCallAllowed(
      parsed,
      {},
      { isComposioService: false, serverId: "googleCalendar", remoteName: "getEvent" },
    ),
    true,
  );
});

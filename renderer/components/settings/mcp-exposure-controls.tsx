// Per-server model access for a connector's page in Settings → Connectors:
// how the model reaches a server's tools (on demand, always listed, or not at
// all) and which individual tools it may use. Changes save through
// `mcp:save`, which reconnects the server.

import * as React from "react";
import { Button, Switch, Text } from "../ui";
import { Segmented, type ChoiceOption } from "../ui-primitives";
import { mcpApi } from "../../lib/ipc-settings";
import { errorMessage } from "../../lib/ipc-error";
import { useMcpToolList } from "../../lib/queries-settings";
import type { McpServer, McpToolSummary } from "../../lib/types";
import { mcpServerExposure, type McpExposure } from "../../shared/mcp-exposure";
import {
  COMPOSIO_SERVICE_TOOL_NAME,
  composioServiceRequiresReview,
  isComposioServiceConnection,
} from "../../shared/composio-service";

const EXPOSURE_OPTIONS: readonly ChoiceOption<McpExposure>[] = [
  { value: "auto", label: "On demand" },
  { value: "direct", label: "Always visible" },
  { value: "hidden", label: "Off for the model" },
];

const EXPOSURE_HELP: Record<McpExposure, string> = {
  auto: "The model looks these tools up when it needs them, so they don’t take up room in every message.",
  direct:
    "Every message lists these tools to the model up front. Handy for tools you use constantly; uses more context.",
  hidden:
    "Chats, Bots, schedules and the Assistant can’t use this server. You can still test it and sign in here.",
};

/** Tools shown per group before "Show all". */
const TOOLS_SHOWN_FIRST = 5;

/** Inventory tools first, then hidden names the server no longer lists (so they can be shown again). */
function toolRows(
  inventory: readonly McpToolSummary[],
  hidden: readonly string[],
): McpToolSummary[] {
  const names = new Set(inventory.map(({ name }) => name));
  return [...inventory, ...hidden.filter((name) => !names.has(name)).map((name) => ({ name }))];
}

interface ToolGroup {
  key: string;
  /** Null for the one ungrouped list of a server that sends no read-only hints. */
  title: string | null;
  tools: McpToolSummary[];
}

/**
 * Tools that only look things up apart from the rest, when the server says
 * which is which (`readOnlyHint`). A server that marks none stays one list.
 */
function toolGroups(rows: readonly McpToolSummary[]): ToolGroup[] {
  if (!rows.some((tool) => tool.readOnly === true))
    return [{ key: "all", title: null, tools: [...rows] }];
  const reads = rows.filter((tool) => tool.readOnly === true);
  const changes = rows.filter((tool) => tool.readOnly !== true);
  return [
    { key: "read", title: "Look things up", tools: reads },
    { key: "change", title: "Make changes", tools: changes },
  ].filter((group) => group.tools.length > 0);
}

/** A model-access change: only these fields are saved, onto the latest stored server. */
export type McpAccessPatch = Pick<McpServer, "exposure" | "hiddenTools">;

/** How the model reaches this server's tools, with a line on what the choice means. */
export function McpModelAccess({
  server,
  disabled,
  onSave,
}: {
  server: McpServer;
  /** True while any model-access or tool save for this server is in flight. */
  disabled: boolean;
  onSave: (patch: McpAccessPatch) => void;
}) {
  const label = server.name || "MCP server";
  const exposure = mcpServerExposure(server);
  const helpId = React.useId();
  return (
    <div className="flex min-w-0 flex-col items-start gap-1.5">
      <Segmented
        aria-label={`Model access for ${label}`}
        aria-describedby={helpId}
        value={exposure}
        options={EXPOSURE_OPTIONS}
        disabled={disabled}
        onValueChange={(next) => onSave({ exposure: next === "auto" ? undefined : next })}
      />
      <Text id={helpId} variant="small" color="tertiary" className="block">
        {EXPOSURE_HELP[exposure]}
      </Text>
    </div>
  );
}

/** The connector's tool list: hiding one saves it in `hiddenTools`. */
export function McpToolsSection({
  server,
  toolsRevision,
  disabled,
  onSave,
}: {
  server: McpServer;
  /** Inventory revision from live status; a change refreshes the tool list. */
  toolsRevision: string | undefined;
  disabled: boolean;
  onSave: (patch: McpAccessPatch) => void;
}) {
  return (
    <McpToolSwitches
      server={server}
      toolsRevision={toolsRevision}
      disabled={disabled}
      onHiddenChange={(hiddenTools) =>
        onSave({ hiddenTools: hiddenTools.length ? hiddenTools : undefined })
      }
    />
  );
}

function McpToolSwitches({
  server,
  toolsRevision,
  disabled,
  onHiddenChange,
}: {
  server: McpServer;
  toolsRevision: string | undefined;
  disabled: boolean;
  onHiddenChange: (hiddenTools: string[]) => void;
}) {
  const list = useMcpToolList(server.id, toolsRevision);
  const [loaded, setLoaded] = React.useState<McpToolSummary[] | null>(null);
  const [loading, setLoading] = React.useState(false);
  const [loadError, setLoadError] = React.useState<string | null>(null);
  const hidden = server.hiddenTools ?? [];
  const inventory = list.data ?? loaded;
  const composio = isComposioServiceConnection(server);
  const requiresReview = composio && composioServiceRequiresReview(hidden);
  const [checkingWatch, setCheckingWatch] = React.useState(false);
  const [watchSupport, setWatchSupport] = React.useState<string | null>(null);
  const checkWatch = async () => {
    setCheckingWatch(true);
    setWatchSupport(null);
    try {
      setWatchSupport((await mcpApi.inspectComposioWatch()).message);
    } catch {
      setWatchSupport(
        "The check could not finish. Review the existing Composio connection and try again.",
      );
    } finally {
      setCheckingWatch(false);
    }
  };

  const [checkingCalendar, setCheckingCalendar] = React.useState(false);
  const [calendarSupport, setCalendarSupport] = React.useState<string | null>(null);
  const checkCalendar = async () => {
    setCheckingCalendar(true);
    setCalendarSupport(null);
    try {
      setCalendarSupport((await mcpApi.checkComposioCalendarReads()).message);
    } catch {
      setCalendarSupport(
        "The Calendar read check could not finish. Review the existing connection and try again.",
      );
    } finally {
      setCheckingCalendar(false);
    }
  };

  // Nothing discovered in this session yet: list the tools through the same
  // connection test Settings already offers (it never changes saved state).
  const loadTools = async () => {
    setLoading(true);
    setLoadError(null);
    try {
      const status = await mcpApi.testDraft(server);
      if (!status.connected) throw new Error(status.error ?? "Couldn’t connect to this server.");
      setLoaded(status.tools.map((name) => ({ name })));
    } catch (error) {
      setLoadError(errorMessage(error));
    } finally {
      setLoading(false);
    }
  };

  if (list.isPending) {
    return (
      <Text variant="small" color="tertiary" className="block py-1">
        Loading tools…
      </Text>
    );
  }
  if (!inventory && !composio) {
    return (
      <div className="flex min-w-0 flex-col items-start gap-1.5 py-1">
        <Text variant="small" color="tertiary" className="block">
          Tools appear here once Aiden connects to this server.
        </Text>
        <Button variant="filled" size="small" disabled={loading} onClick={() => void loadTools()}>
          {loading ? "Loading…" : "Load tools"}
        </Button>
        {loadError ? (
          <Text variant="small" color="red" role="alert" className="block break-words">
            Couldn’t load tools: {loadError}
          </Text>
        ) : null}
      </div>
    );
  }
  const rows = composio
    ? [{ name: COMPOSIO_SERVICE_TOOL_NAME, title: "Composio" }]
    : toolRows(inventory ?? [], hidden);
  if (rows.length === 0) {
    return (
      <Text variant="small" color="tertiary" className="block py-1">
        This server has no tools.
      </Text>
    );
  }
  const isShown = (name: string) => !requiresReview && !hidden.includes(name);
  const setShown = (names: readonly string[], next: boolean) => {
    if (composio) return onHiddenChange(next ? [] : [COMPOSIO_SERVICE_TOOL_NAME]);
    const without = hidden.filter((name) => !names.includes(name));
    onHiddenChange(next ? without : [...without, ...names]);
  };
  const groups = composio ? [{ key: "all", title: null, tools: rows }] : toolGroups(rows);
  return (
    <>
      {composio ? (
        <Text variant="small" color="tertiary" className="mb-2 block">
          {requiresReview
            ? "Your previous individual tool choices keep Composio off. Allow Composio to use the apps and tools you enable there."
            : "Manage enabled apps and tools in Composio. Aiden uses one Composio tool under its usual action rules."}
        </Text>
      ) : null}
      <div className="flex min-w-0 flex-col gap-4">
        {groups.map((group) => (
          <McpToolGroup
            key={group.key}
            serverName={server.name || "MCP server"}
            title={group.title}
            tools={group.tools}
            showTechnicalNames={!composio}
            disabled={disabled}
            isShown={isShown}
            onShownChange={setShown}
          />
        ))}
      </div>
      {composio && (
        <div className="mt-2 flex flex-col items-start gap-2">
          <Text variant="small" color="tertiary">
            Check whether this connection exposes the information connected-app watches need. This
            only inspects setup metadata.
          </Text>
          <Button
            size="small"
            variant="filled"
            disabled={
              disabled ||
              checkingWatch ||
              checkingCalendar ||
              requiresReview ||
              hidden.includes(COMPOSIO_SERVICE_TOOL_NAME)
            }
            onClick={() => void checkWatch()}
          >
            {checkingWatch ? "Checking watch support…" : "Check watch support"}
          </Button>
          {watchSupport && (
            <Text variant="small" color="secondary" role="status">
              {watchSupport}
            </Text>
          )}
          <Text variant="small" color="tertiary">
            Check account selection, read your Calendar list and preview up to one day of events.
            Uses your existing Composio access.
          </Text>
          <Button
            size="small"
            variant="filled"
            disabled={
              disabled ||
              checkingWatch ||
              checkingCalendar ||
              requiresReview ||
              hidden.includes(COMPOSIO_SERVICE_TOOL_NAME)
            }
            onClick={() => void checkCalendar()}
          >
            {checkingCalendar ? "Checking Calendar reads…" : "Check Calendar reads"}
          </Button>
          {calendarSupport && (
            <Text variant="small" color="secondary" role="status">
              {calendarSupport}
            </Text>
          )}
        </div>
      )}
    </>
  );
}

function McpToolGroup({
  serverName,
  title,
  tools,
  showTechnicalNames,
  disabled,
  isShown,
  onShownChange,
}: {
  serverName: string;
  title: string | null;
  tools: readonly McpToolSummary[];
  showTechnicalNames: boolean;
  disabled: boolean;
  isShown: (name: string) => boolean;
  onShownChange: (names: readonly string[], shown: boolean) => void;
}) {
  const [expanded, setExpanded] = React.useState(false);
  const titleId = React.useId();
  const countId = React.useId();
  const onCount = tools.filter((tool) => isShown(tool.name)).length;
  const visible = expanded ? tools : tools.slice(0, TOOLS_SHOWN_FIRST);
  const names = tools.map((tool) => tool.name);
  return (
    <section className="flex min-w-0 flex-col" aria-labelledby={title ? titleId : undefined}>
      {title ? (
        <div className="flex min-w-0 items-center gap-3 pb-1">
          <div className="min-w-0 flex-1">
            <Text id={titleId} variant="strong" className="block">
              {title}
            </Text>
            <Text id={countId} variant="small" color="tertiary" className="block">
              {onCount} of {tools.length} on
            </Text>
          </div>
          <Switch
            aria-label={`Let the model use every tool to ${title.toLocaleLowerCase()}`}
            aria-describedby={countId}
            checked={onCount === tools.length}
            disabled={disabled}
            onCheckedChange={(next) => onShownChange(names, next)}
          />
        </div>
      ) : null}
      <ul
        className="flex min-w-0 flex-col"
        aria-label={
          title ? `${serverName} tools to ${title.toLocaleLowerCase()}` : `${serverName} tools`
        }
      >
        {visible.map((tool) => {
          const label = tool.title || tool.name;
          const rawName =
            showTechnicalNames && tool.title && tool.title !== tool.name ? tool.name : undefined;
          const rawNameId = `${titleId}-${tool.name}`;
          return (
            <li key={tool.name} className="flex min-h-11 min-w-0 items-center gap-3 py-1">
              <div className="min-w-0 flex-1">
                {/* The server's own tool name stays one hover away for sight and is read with the switch, so each row reads as one line. */}
                <Text variant="small" truncate className="block" title={rawName}>
                  {label}
                </Text>
                {rawName ? (
                  <span id={rawNameId} className="sr-only">
                    {rawName}
                  </span>
                ) : null}
              </div>
              <Switch
                aria-label={`Let the model use ${label}`}
                aria-describedby={rawName ? rawNameId : undefined}
                checked={isShown(tool.name)}
                disabled={disabled}
                onCheckedChange={(next) => onShownChange([tool.name], next)}
              />
            </li>
          );
        })}
      </ul>
      {tools.length > TOOLS_SHOWN_FIRST ? (
        <Button
          variant="transparent"
          size="small"
          className="self-start text-secondary"
          aria-expanded={expanded}
          onClick={() => setExpanded((open) => !open)}
        >
          {expanded ? "Show fewer" : `Show all ${tools.length}`}
        </Button>
      ) : null}
    </section>
  );
}

// A saved connector's own page in Settings → Connectors. It opens from the
// connector's tile and shows the essentials first: what it is, whether it
// works, and its main switch. Tools come next, grouped and capped, and the
// rarely needed controls (model access, connection details, removal) wait
// under Advanced.

import * as React from "react";
import { ChevronLeft } from "lucide-react";
import { Badge, Button, Callout, Field, FieldSet, Switch, Text } from "../ui";
import { Disclosure } from "../ui-primitives";
import type { McpCardStatusColor } from "../../lib/mcp-preset-state";
import type { McpLiveStatus, McpServer } from "../../lib/types";
import { mcpServerOffersTools } from "../../shared/mcp-exposure";
import { McpPresetIcon } from "./mcp-preset-icons";
import { McpModelAccess, McpToolsSection } from "./mcp-exposure-controls";

export function McpConnectorDetail({
  server,
  description,
  status,
  live,
  toggling,
  catalogReady,
  approval,
  onBack,
  onToggle,
  onSave,
  onManage,
  onRemove,
}: {
  server: McpServer;
  /** The catalog tagline, or where a custom connector connects. */
  description: string;
  status: { label: string; color: McpCardStatusColor } | null;
  live: McpLiveStatus | undefined;
  toggling: boolean;
  /** False while a catalog connector's setup details load. */
  catalogReady: boolean;
  /** A launch review waiting for the person; it replaces the tool list. */
  approval: React.ReactNode;
  onBack: () => void;
  onToggle: (enabled: boolean) => void;
  onSave: (server: McpServer) => Promise<void>;
  onManage: () => void;
  onRemove: () => void;
}) {
  const name = server.name || "Untitled connector";
  const backRef = React.useRef<HTMLButtonElement>(null);
  React.useEffect(() => {
    backRef.current?.focus();
  }, []);
  const failure = server.enabled && !approval && live?.state === "failed" ? live.error : undefined;
  const offersTools = mcpServerOffersTools(server);

  return (
    <div className="flex flex-col gap-6">
      <Button ref={backRef} variant="transparent" size="small" className="self-start text-secondary" aria-label="Back to Connectors" onClick={onBack}>
        <ChevronLeft aria-hidden="true" className="size-4" />
        Connectors
      </Button>

      <div className="settings-page-heading flex items-center gap-4">
        <div
          aria-hidden
          className="flex size-16 shrink-0 items-center justify-center rounded-dialog bg-control text-heading1 font-semibold text-primary"
        >
          <McpPresetIcon presetId={server.presetId ?? ""} name={name} className="size-8" />
        </div>
        <div className="min-w-0 flex-1">
          <Text as="h1" variant="heading1" truncate className="block">
            {name}
          </Text>
          <Text variant="small" color="secondary" truncate className="mt-0.5 block">
            {description}
          </Text>
          <div className="mt-1.5 flex flex-wrap items-center gap-2" aria-label={`${name} status`} aria-live="polite">
            {status ? <Badge color={status.color}>{status.label}</Badge> : null}
            {live?.toolCount !== undefined ? (
              <Text variant="small" color="tertiary">
                {live.toolCount === 1 ? "1 tool" : `${live.toolCount} tools`}
                {live.resources ? " · Resources" : ""}
              </Text>
            ) : null}
          </div>
        </div>
        <Switch
          aria-label={`Enable ${server.name || "connector"}`}
          checked={server.enabled}
          disabled={toggling}
          aria-busy={toggling || undefined}
          onCheckedChange={onToggle}
        />
      </div>

      {failure ? (
        <Callout color="red" role="alert">
          <Text variant="small-strong">Couldn’t connect</Text>
          <Text variant="small" className="block break-words">{failure}</Text>
        </Callout>
      ) : null}

      {approval ?? (
        <FieldSet title="What it can do" className="mb-0">
          <div className="px-4 py-3">
            {offersTools ? (
              <McpToolsSection server={server} toolsRevision={live?.toolsRevision} onSave={onSave} />
            ) : (
              <Text variant="small" color="secondary" className="block">
                Off for the model. Chats, Bots and schedules can’t use it until you change Model access under Advanced.
              </Text>
            )}
          </div>
        </FieldSet>
      )}

      <Disclosure title="Advanced" contentClassName="pl-0 pt-2">
        <div className="settings-group-card rounded-card bg-well">
          {approval ? null : (
            <Field label="Model access" orientation="vertical">
              <McpModelAccess server={server} onSave={onSave} />
            </Field>
          )}
          <Field
            label="Connection"
            description={server.presetId ? "Address, sign-in and keys" : "Address, command, headers and sign-in"}
          >
            <Button
              variant="filled"
              size="small"
              disabled={Boolean(server.presetId) && !catalogReady}
              aria-label={`${server.presetId ? "Manage" : "Edit"} ${server.name || "untitled connector"}`}
              onClick={onManage}
            >
              {server.presetId ? "Manage" : "Edit"}
            </Button>
          </Field>
          <Field label="Remove this connector" description="Disconnects it and deletes its saved settings.">
            <Button
              variant="destructive"
              size="small"
              aria-label={`Remove ${server.name || "untitled connector"}`}
              onClick={onRemove}
            >
              Remove
            </Button>
          </Field>
        </div>
      </Disclosure>
    </div>
  );
}

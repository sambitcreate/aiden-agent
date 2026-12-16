// A saved connector's own page in Settings → Connectors. It opens from the
// connector's tile and shows the essentials first: what it is, whether it
// works, and its main switch. Tools come next, grouped and capped; model
// access and connection details wait under Advanced, and Remove stays visible
// outside the fold.

import * as React from "react";
import { ChevronLeft } from "lucide-react";
import { Badge, Button, Callout, Field, FieldSet, SettingsDisclosure, Switch, Text } from "../ui";
import type { McpCardStatusColor } from "../../lib/mcp-preset-state";
import type { McpLiveStatus, McpServer } from "../../lib/types";
import {
  mcpServerExposure,
  mcpServerOffersTools,
  type McpExposure,
} from "../../shared/mcp-exposure";
import { McpPresetIcon } from "./mcp-preset-icons";
import { McpModelAccess, McpToolsSection, type McpAccessPatch } from "./mcp-exposure-controls";

const EXPOSURE_SUMMARY_LABELS: Record<McpExposure, string> = {
  auto: "On demand",
  direct: "Always visible",
  hidden: "Off for the model",
};

export function McpConnectorDetail({
  server,
  description,
  status,
  live,
  toggling,
  saving,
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
  /** A model-access or tool save for this connector is in flight; it outlives this page. */
  saving: boolean;
  /** False while a catalog connector's setup details load. */
  catalogReady: boolean;
  /** A launch review waiting for the person; it replaces the tool list. */
  approval: React.ReactNode;
  onBack: () => void;
  onToggle: (enabled: boolean) => void;
  /** Saves model-access fields onto the latest stored server; the caller reports errors. */
  onSave: (patch: McpAccessPatch) => void;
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
  const exposure = mcpServerExposure(server);
  const connectionDescription = server.presetId
    ? "Address, sign-in and keys"
    : server.transport === "stdio"
      ? "Command, arguments and environment"
      : "Address, headers and sign-in";
  const advancedSummary = approval
    ? connectionDescription
    : `${EXPOSURE_SUMMARY_LABELS[exposure]} · ${connectionDescription}`;
  // One change at a time on this page (Enable, model access, tools, Manage or Fix), so none
  // saves over another's result. Both locks live with the overview, so leaving and reopening
  // the page mid-save keeps them.
  const busy = saving || toggling;
  const save = (patch: McpAccessPatch) => {
    if (!busy) onSave(patch);
  };
  const manageLabel = server.presetId ? "Manage" : "Edit";
  // A connector that needs sign-in, a key or repair offers its fix beside the status.
  const needsFix = !approval && (status?.color === "warning" || status?.color === "red");

  return (
    <div className="flex flex-col gap-6">
      <Button
        ref={backRef}
        variant="transparent"
        size="small"
        className="self-start text-secondary"
        aria-label="Back to Connectors"
        onClick={onBack}
      >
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
          <div
            className="mt-1.5 flex flex-wrap items-center gap-2"
            aria-label={`${name} status`}
            aria-live="polite"
          >
            {status ? <Badge color={status.color}>{status.label}</Badge> : null}
            {needsFix ? (
              <Button
                variant="filled"
                size="small"
                disabled={busy || (Boolean(server.presetId) && !catalogReady)}
                aria-label={`Fix ${name}`}
                onClick={onManage}
              >
                Fix
              </Button>
            ) : null}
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
          disabled={busy}
          aria-busy={busy || undefined}
          onCheckedChange={onToggle}
        />
      </div>

      {failure ? (
        <Callout color="red" role="alert">
          <Text variant="small-strong">Couldn’t connect</Text>
          <Text variant="small" className="block break-words">
            {failure}
          </Text>
        </Callout>
      ) : null}

      {approval ?? (
        <FieldSet title="What it can do" className="mb-0">
          <div className="px-4 py-3">
            {offersTools ? (
              <McpToolsSection
                server={server}
                toolsRevision={live?.toolsRevision}
                disabled={busy}
                onSave={save}
              />
            ) : (
              <Text variant="small" color="secondary" className="block">
                Off for the model. Chats, Bots and schedules can’t use it until you change Model
                access under Advanced.
              </Text>
            )}
          </div>
        </FieldSet>
      )}

      <SettingsDisclosure
        title="Advanced"
        summary={advancedSummary}
        defaultOpen={!offersTools}
        className="mb-0"
      >
        {approval ? null : (
          <Field label="Model access" orientation="vertical">
            <McpModelAccess server={server} disabled={busy} onSave={save} />
          </Field>
        )}
        <Field label="Connection" description={connectionDescription}>
          <Button
            variant="filled"
            size="small"
            disabled={busy || (Boolean(server.presetId) && !catalogReady)}
            aria-label={`${manageLabel} ${server.name || "untitled connector"}`}
            onClick={onManage}
          >
            {manageLabel}
          </Button>
        </Field>
      </SettingsDisclosure>

      <FieldSet className="mb-0">
        <Field
          label="Remove this connector"
          description="Disconnects it and deletes its saved settings."
        >
          <Button
            variant="destructive"
            size="small"
            aria-label={`Remove ${server.name || "untitled connector"}`}
            onClick={onRemove}
          >
            Remove
          </Button>
        </Field>
      </FieldSet>
    </div>
  );
}

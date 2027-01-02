// Settings → Connectors: the connectors you have as large tiles, then the
// catalog of ones you can add. A tile opens the connector's own page
// (`McpConnectorDetail`). Custom MCP servers (a local command or a remote URL)
// use the editor below; catalog connectors reuse the preset setup flow.

import * as React from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertDialog,
  Badge,
  type BadgeColor,
  Button,
  Callout,
  Dialog,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  Field,
  FieldSet,
  Input,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Switch,
  Text,
  Textarea,
  toast,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import { cn } from "../../lib/ui-utils";
import { ListSearchField } from "../list-search-field";
import { MoreHorizontal, Plus } from "lucide-react";
import { mcpApi } from "../../lib/ipc-settings";
import { errorMessage } from "../../lib/ipc-error";
import {
  mcpConnectionChanged,
  mcpDependentsSummary,
  mcpServerDraftForEditor,
  mcpServerEditorKind,
  mcpServerTileStatus,
} from "../../lib/mcp-preset-state";
import { queryKeys, useProviders } from "../../lib/queries";
import {
  useMcpDependents,
  useMcpLaunchApprovals,
  useMcpLiveStatus,
  useMcpPresets,
  useMcpServers,
} from "../../lib/queries-settings";
import type {
  McpPendingLaunchApproval,
  McpPresetState,
  McpServer,
  McpServerDependents,
  McpTransport,
} from "../../lib/types";
import {
  CONNECTOR_CATALOG,
  CONNECTOR_CATEGORIES,
  filterConnectorCatalog,
  getConnectorCatalogEntry,
  isConnectorAvailable,
  isConnectorOffered,
  type ConnectorCatalogEntry,
} from "../../shared/connector-catalog";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { McpPresetIcon } from "./mcp-preset-icons";
import { PresetSetupDialog } from "./mcp-preset-setup";
import { McpSignInControls } from "./mcp-sign-in-controls";
import { McpConnectorDetail } from "./mcp-connector-detail";
import { useSettingsSubpage } from "./settings-page";
import type { McpAccessPatch } from "./mcp-exposure-controls";
import { McpSecretFields, mcpSecretFieldDrafts, mcpSecretFieldRecord } from "./mcp-secret-fields";
import { McpProviderAuthFields, mcpShareableProviders } from "./mcp-provider-auth-fields";
import { McpOAuthMetadataField, mcpOAuthMetadataFieldError } from "./mcp-oauth-metadata-field";
import {
  McpOAuthClientFields,
  mcpOAuthClientSecretDraft,
  mcpOAuthClientSecretValue,
} from "./mcp-oauth-client-fields";
import { isEscapeKey } from "../../lib/dismiss-key";

/** Secret values typed into a custom connector never stay in config.json. */
const STORED_SECRET_DESCRIPTION =
  "Stored encrypted on this device, never in config.json, and never shown again.";

/** DOM id of a directory card, so another card can move focus to it. */
const connectorCardId = (id: string) => `connector-card-${id}`;

/** DOM id of a saved connector's tile, so leaving its page can return focus to it. */
const connectorTileId = (id: string) => `connector-tile-${id}`;

/** Catalog connectors listed before "Show all", when no search or category narrows the list. */
const DIRECTORY_SHOWN_FIRST = 6;

function newServer(): McpServer {
  return {
    id: `mcp-${Date.now().toString(36)}`,
    name: "",
    transport: "stdio",
    enabled: true,
    args: [],
  };
}

/** One argument per line, so arguments that contain spaces survive editing unchanged. */
function argsToLines(args: readonly string[] | undefined): string {
  return (args ?? []).join("\n");
}

function linesToArgs(text: string): string[] {
  return text
    .split("\n")
    .map((line) => line.replace(/\r$/u, ""))
    .filter((line) => line.trim().length > 0);
}

/**
 * A local server added or changed outside Aiden never runs until approved
 * here. Shows exactly what would run; approval binds to that launch.
 */
function McpLaunchApproval({
  server,
  approval,
  onApproved,
}: {
  server: McpServer;
  approval: McpPendingLaunchApproval;
  onApproved: () => Promise<void>;
}) {
  const [busy, setBusy] = React.useState(false);
  const label = server.name || "this connector";
  const approve = async () => {
    setBusy(true);
    try {
      await mcpApi.approveLaunch(approval.serverId, approval.fingerprint);
      toast.success(`${label} can run now.`);
    } catch (error) {
      toast.error(`Couldn’t approve ${label}: ${errorMessage(error)}`);
    } finally {
      await onApproved().catch(() => undefined);
      setBusy(false);
    }
  };
  return (
    <Callout
      color="warning"
      className="mt-2 flex-col items-start gap-2"
      role="group"
      aria-label={`${label} needs approval`}
    >
      <Text variant="small-strong">Added outside Aiden — Approve to run</Text>
      <Text variant="small" color="secondary" className="block">
        This command was added or changed outside Aiden. Review opens the exact launch and saved
        environment values before you approve it.
      </Text>
      <code className="block max-w-full whitespace-pre-wrap break-all rounded-control bg-well px-2 py-1 font-mono text-small text-primary">
        {[approval.command, ...approval.args].join("\n")}
      </code>
      {approval.env.length ? (
        <div className="flex max-w-full flex-col gap-1">
          <Text variant="small" color="secondary">
            Environment
          </Text>
          {/* Generic cards keep saved values masked; explicit foreground review shows the effective launch. */}
          <code
            aria-label={`${label} environment`}
            className="block max-w-full whitespace-pre-wrap break-all rounded-control bg-well px-2 py-1 font-mono text-small text-primary"
          >
            {approval.env
              .map(
                ({ name, value, unavailable }) =>
                  `${name}=${value ?? (unavailable ? "(not available — enter it again in Edit)" : "(saved value, not shown)")}`,
              )
              .join("\n")}
          </code>
        </div>
      ) : null}
      <Button
        variant="filled"
        size="small"
        disabled={busy}
        aria-label={`Review and approve ${label} to run`}
        onClick={() => void approve()}
      >
        {busy ? "Reviewing…" : "Review and approve"}
      </Button>
    </Callout>
  );
}

/** “Scheduled task … and Bot … use this server.” plus what the action does to them. */
function McpDependentsNote({
  dependents,
  consequence,
}: {
  dependents: McpServerDependents | undefined;
  consequence: string;
}) {
  const summary = mcpDependentsSummary(dependents);
  if (!summary) return null;
  return (
    <Text as="p" variant="small" className="mt-2 block" role="note">
      {summary} {dependents!.schedules.length + dependents!.bots.length === 1 ? "uses" : "use"} this
      connector. {consequence}
    </Text>
  );
}

export function McpSettings() {
  const qc = useQueryClient();
  const capabilities = useAppCapabilities();
  const servers = useMcpServers();
  const presets = useMcpPresets();
  const [editing, setEditing] = React.useState<McpServer | null>(null);
  const [setup, setSetup] = React.useState<{ state: McpPresetState; server?: McpServer } | null>(
    null,
  );
  const [removing, setRemoving] = React.useState<McpServer | null>(null);
  const [disabling, setDisabling] = React.useState<{
    server: McpServer;
    dependents: McpServerDependents;
  } | null>(null);
  const live = useMcpLiveStatus();
  // Same cache entry as useMcpLiveStatus; only its load state is read here.
  const liveLoaded = useQuery({
    queryKey: queryKeys.mcpLiveStatus,
    queryFn: mcpApi.liveStatus,
    staleTime: Infinity,
  }).isSuccess;
  const launchApprovals = useMcpLaunchApprovals();
  const removingDependents = useMcpDependents(removing?.id);
  const [search, setSearch] = React.useState("");
  const [category, setCategory] = React.useState<string | "all">("all");
  const [focusCard, setFocusCard] = React.useState<string | null>(null);
  const [showAllDirectory, setShowAllDirectory] = React.useState(false);
  const subpage = useSettingsSubpage();
  /** The saved connector whose page is open, or null for the overview. */
  const detailId = subpage.current?.id ?? null;
  const openDetail = (id: string) =>
    subpage.push(id, { returnFocus: () => document.getElementById(connectorTileId(id)) });
  /** A tile to focus as soon as it is on screen once a new connector is set up. */
  const [focusTile, setFocusTile] = React.useState<string | null>(null);
  /** Set once the open setup dialog saves its connector for good, not for a sign-in it may discard. */
  const setupConnected = React.useRef(false);
  const [toggling, setToggling] = React.useState<ReadonlySet<string>>(() => new Set());
  /** Connectors whose model-access or tool save is in flight, kept here so the lock survives leaving their page. */
  const [savingAccess, setSavingAccess] = React.useState<ReadonlySet<string>>(() => new Set());
  const [removeBusy, setRemoveBusy] = React.useState(false);
  const [removeError, setRemoveError] = React.useState<string | null>(null);
  const [resetting, setResetting] = React.useState(false);

  const invalidate = async () => {
    await Promise.all([
      qc.invalidateQueries({ queryKey: queryKeys.mcpServers }),
      qc.invalidateQueries({ queryKey: queryKeys.mcpPresets }),
      qc.invalidateQueries({ queryKey: queryKeys.mcpLaunchApprovals }),
    ]);
  };

  const latestServer = (serverId: string) =>
    (qc.getQueryData<McpServer[]>(queryKeys.mcpServers) ?? servers.data ?? []).find(
      (server) => server.id === serverId,
    );

  const toggle = async (server: McpServer, enabled: boolean, confirmed = false) => {
    if (toggling.has(server.id)) return;
    setToggling((current) => new Set(current).add(server.id));
    if (!enabled && !confirmed) {
      // Disabling breaks schedules and Bots that rely on this server: confirm first.
      const dependents = await qc
        .fetchQuery({
          queryKey: queryKeys.mcpDependents(server.id),
          queryFn: () => mcpApi.dependents(server.id),
          staleTime: 0,
        })
        .catch(() => null);
      if (dependents && mcpDependentsSummary(dependents)) {
        setToggling((current) => {
          const next = new Set(current);
          next.delete(server.id);
          return next;
        });
        setDisabling({ server, dependents });
        return;
      }
    }
    try {
      // Only the switch changes: everything else comes from the latest stored server.
      await mcpApi.save({ ...(latestServer(server.id) ?? server), enabled });
    } catch (error) {
      toast.error(
        `Couldn’t ${enabled ? "enable" : "disable"} ${server.name || "this connector"}: ${errorMessage(error)}`,
      );
    } finally {
      await invalidate().catch(() => undefined);
      setToggling((current) => {
        const next = new Set(current);
        next.delete(server.id);
        return next;
      });
    }
  };

  // Model access changes go through the ordinary save path (which reconnects).
  // The patch lands on the latest stored server, never on a copy from an older render.
  const saveAccess = async (serverId: string, patch: McpAccessPatch) => {
    const latest = latestServer(serverId);
    if (!latest || savingAccess.has(serverId)) return;
    setSavingAccess((current) => new Set(current).add(serverId));
    try {
      await mcpApi.save({ ...latest, ...patch });
    } catch (error) {
      toast.error(
        `Couldn’t change model access for ${latest.name || "this connector"}: ${errorMessage(error)}`,
      );
    } finally {
      await invalidate().catch(() => undefined);
      setSavingAccess((current) => {
        const next = new Set(current);
        next.delete(serverId);
        return next;
      });
    }
  };

  const resetConnections = async () => {
    setResetting(true);
    try {
      await mcpApi.reconnect();
      toast.success("Connections reset. Enabled connectors reconnect with your next message.");
    } catch (error) {
      toast.error(`Couldn’t reset connections: ${errorMessage(error)}`);
    } finally {
      setResetting(false);
    }
  };

  const confirmRemove = async () => {
    if (!removing) return;
    setRemoveBusy(true);
    setRemoveError(null);
    try {
      await mcpApi.remove(removing.id);
      setRemoving(null);
      if (detailId === removing.id) {
        subpage.reset({ focusTarget: () => document.getElementById("connectors-heading") });
      }
      await invalidate().catch(() => undefined);
    } catch (error) {
      // The confirmation stays open and shows the reason inline.
      setRemoveError(errorMessage(error));
    } finally {
      setRemoveBusy(false);
    }
  };

  const openServer = (server: McpServer) => {
    const kind = mcpServerEditorKind(server, presets.isSuccess, presets.data ?? []);
    if (kind === "loading") {
      toast.info("Connector details are still loading.");
      return;
    }
    if (kind === "missing-preset") {
      setEditing(mcpServerDraftForEditor(server, kind));
      return;
    }
    if (kind === "preset") {
      const state = presets.data!.find((p) => p.serverId === server.id)!;
      setSetup({ state, server });
      return;
    }
    setEditing(server);
  };

  /** Your saved connector for a catalog entry, once main confirms it is that preset's record. */
  const ownedServer = (entryId: string) =>
    (servers.data ?? []).find(
      (server) =>
        server.presetId === entryId &&
        (!presets.data ||
          presets.data.some(
            (state) =>
              state.preset.id === entryId && state.serverId === server.id && state.configured,
          )),
    );

  /** Open a connector you have; for one you don't, clear the filters so its card is shown and move focus to it. */
  const showCard = (id: string) => {
    const saved = ownedServer(id);
    if (saved) {
      openDetail(saved.id);
      return;
    }
    setSearch("");
    setCategory("all");
    setShowAllDirectory(true);
    setFocusCard(id);
  };
  const closeDetail = () => {
    subpage.pop({ fallbackFocus: () => document.getElementById("connectors-heading") });
  };
  React.useEffect(() => {
    if (!focusTile || detailId) return;
    const tile = document.getElementById(connectorTileId(focusTile));
    if (!tile) return;
    tile.focus();
    setFocusTile(null);
  }, [focusTile, detailId, servers.data]);
  React.useEffect(() => {
    if (!focusCard) return;
    // The card itself takes focus: its Set Up button may still be disabled while the catalog loads.
    const card = document.getElementById(connectorCardId(focusCard));
    card?.scrollIntoView?.({ block: "nearest" });
    card?.focus();
    setFocusCard(null);
  }, [focusCard]);

  const list = servers.data ?? [];
  const catalogReady = servers.isSuccess && presets.isSuccess;
  const loadErrors = [
    servers.isError ? { label: "your connectors", query: servers } : null,
    presets.isError ? { label: "connector details", query: presets } : null,
  ].filter((entry) => entry !== null);
  // Connectors served by a Mac app (iMCP) appear only where Aiden runs on a Mac.
  const offered = CONNECTOR_CATALOG.filter((entry) => isConnectorOffered(entry, capabilities));
  // Connectors you already have live in "Yours"; the directory lists the rest.
  // A search still finds them, with Open instead of Set Up.
  const narrowed = search.trim() !== "" || category !== "all";
  const results = filterConnectorCatalog(offered, search, category).filter(
    ({ entry }) => narrowed || !ownedServer(entry.id),
  );
  const shownResults =
    narrowed || showAllDirectory ? results : results.slice(0, DIRECTORY_SHOWN_FIRST);
  const presetStateFor = (server: McpServer) =>
    server.presetId
      ? presets.data?.find(
          (state) => state.serverId === server.id && state.preset.id === server.presetId,
        )
      : undefined;
  const tileStatus = (server: McpServer) =>
    mcpServerTileStatus({
      server,
      live: live.get(server.id),
      liveLoaded,
      presetState: catalogReady ? presetStateFor(server) : undefined,
      awaitingApproval: launchApprovals.has(server.id),
    });
  const detail = detailId ? list.find((server) => server.id === detailId) : undefined;
  // The open connector was removed elsewhere (another window, a cancelled setup): back to the overview.
  const detailGone = Boolean(detailId) && servers.isSuccess && !detail;
  React.useEffect(() => {
    if (!detailGone) return;
    subpage.reset({ focusTarget: () => document.getElementById("connectors-heading") });
  }, [detailGone, subpage]);

  return (
    <div className="flex flex-col gap-6">
      {detail ? (
        <McpConnectorDetail
          key={detail.id}
          server={detail}
          description={
            (detail.presetId ? getConnectorCatalogEntry(detail.presetId)?.tagline : undefined) ??
            (detail.transport === "stdio"
              ? [detail.command, ...(detail.args ?? [])].filter(Boolean).join(" ") || "No command"
              : detail.url || "No URL")
          }
          status={tileStatus(detail)}
          live={live.get(detail.id)}
          toggling={toggling.has(detail.id)}
          catalogReady={catalogReady}
          approval={
            launchApprovals.get(detail.id) ? (
              <McpLaunchApproval
                server={detail}
                approval={launchApprovals.get(detail.id)!}
                onApproved={invalidate}
              />
            ) : null
          }
          onBack={closeDetail}
          onToggle={(enabled) => void toggle(detail, enabled)}
          saving={savingAccess.has(detail.id)}
          onSave={(patch) => void saveAccess(detail.id, patch)}
          onManage={() => openServer(detail)}
          onRemove={() => {
            setRemoveError(null);
            setRemoving(detail);
          }}
        />
      ) : (
        <>
          <div className="mb-5 flex flex-wrap items-center justify-between gap-4 px-1">
            <div className="flex min-w-0 items-center gap-1.5">
              <Text
                as="h2"
                variant="heading2"
                id="connectors-heading"
                tabIndex={-1}
                className="outline-none"
              >
                Connectors
              </Text>
              <InfoHint topic="connectors">
                <p>
                  Enabled connectors give the assistant their tools. Tool inputs are sent to that
                  service.
                </p>
                <p>Folder access in a workspace is a separate permission.</p>
              </InfoHint>
            </div>
            <div className="flex shrink-0 items-center gap-1">
              <Button variant="filled" size="small" onClick={() => setEditing(newServer())}>
                <Plus className="size-4" />
                Add custom connector
              </Button>
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button
                    variant="transparent"
                    size="small"
                    iconOnly
                    aria-label="More connector actions"
                  >
                    <MoreHorizontal className="size-4" />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  <DropdownMenuItem disabled={resetting} onSelect={() => void resetConnections()}>
                    {resetting ? "Resetting…" : "Reset connections"}
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
          </div>

          {loadErrors.map(({ label, query }) => (
            <Callout
              key={label}
              color="red"
              role="alert"
              className="flex-row items-center justify-between gap-3"
            >
              <div className="min-w-0 flex-1">
                <Text variant="small-strong">Couldn’t load {label}</Text>
                <Text variant="small" className="mt-0.5 block">
                  {errorMessage(query.error)}
                </Text>
              </div>
              <Button
                variant="filled"
                size="small"
                className="shrink-0"
                disabled={query.isFetching}
                aria-label={`Retry loading ${label}`}
                onClick={() => void query.refetch()}
              >
                {query.isFetching ? "Retrying…" : "Retry"}
              </Button>
            </Callout>
          ))}

          {list.length > 0 ? (
            <section
              className="settings-group flex flex-col gap-3"
              aria-labelledby="connector-yours-title"
            >
              <h2
                id="connector-yours-title"
                className="settings-group-title px-4 text-large-strong text-primary"
              >
                Yours
              </h2>
              <ul className="settings-connector-tiles" aria-labelledby="connector-yours-title">
                {list.map((server) => (
                  <li key={server.id} className="flex min-w-0">
                    <ConnectorTile
                      server={server}
                      status={tileStatus(server)}
                      onOpen={() => openDetail(server.id)}
                    />
                  </li>
                ))}
              </ul>
            </section>
          ) : null}

          <section
            className="settings-group flex flex-col gap-3"
            aria-labelledby="connector-directory-title"
          >
            <div className="settings-group-title flex items-center gap-1.5 px-4">
              <h2 id="connector-directory-title" className="text-large-strong text-primary">
                {list.length > 0 ? "Add more" : "Add a connector"}
              </h2>
              <InfoHint topic="the connector directory">
                <p>
                  Hosted connectors sign in with your account or use an API key. Aiden stores it
                  encrypted on this device and sends it only to that service.
                </p>
                <p>Need something else? Add a custom connector for any MCP server.</p>
              </InfoHint>
            </div>
            <div
              onKeyDownCapture={(event) => {
                if (!isEscapeKey(event)) return;
                event.preventDefault();
                setSearch("");
              }}
            >
              <ListSearchField
                noun="connectors"
                value={search}
                onChange={setSearch}
                placeholder="Search connectors and apps…"
                fullWidth
                clearable
              />
            </div>
            <div
              className="flex flex-wrap gap-1.5"
              role="group"
              aria-label="Filter connectors by category"
            >
              {(["all", ...CONNECTOR_CATEGORIES] as const).map((option) => (
                <Button
                  key={option}
                  size="small"
                  variant={category === option ? "muted" : "transparent"}
                  aria-pressed={category === option}
                  className={
                    category === option ? "bg-list-selection text-primary" : "text-secondary"
                  }
                  onClick={() => setCategory(option)}
                >
                  {option === "all" ? "All categories" : option}
                </Button>
              ))}
            </div>
            <Text variant="small" color="tertiary" aria-live="polite" className="tabular-nums">
              {narrowed ? `${results.length} connector${results.length === 1 ? "" : "s"}` : null}
            </Text>
            <div className="settings-plugin-grid" id="connector-directory-list">
              {shownResults.map(({ entry, matchedAlias }) => {
                const state = presets.data?.find((candidate) => candidate.preset.id === entry.id);
                const saved = ownedServer(entry.id);
                return (
                  <ConnectorCard
                    key={entry.id}
                    entry={entry}
                    matchedAlias={matchedAlias}
                    catalogReady={catalogReady}
                    onOpen={saved ? () => openDetail(saved.id) : undefined}
                    onSetup={() => {
                      if (!state) {
                        toast.error(
                          "This connector’s details are unavailable. Reload Settings and try again.",
                        );
                        return;
                      }
                      setFocusTile(null);
                      setSetup({
                        state,
                        server: list.find(
                          (s) => s.id === state.serverId && s.presetId === state.preset.id,
                        ),
                      });
                    }}
                    onShowAlternative={showCard}
                  />
                );
              })}
            </div>
            {!narrowed && results.length > DIRECTORY_SHOWN_FIRST ? (
              <Button
                variant="transparent"
                size="small"
                className="self-center text-secondary"
                aria-expanded={showAllDirectory}
                aria-controls="connector-directory-list"
                onClick={() => setShowAllDirectory((open) => !open)}
              >
                {showAllDirectory ? "Show fewer" : `Show all ${results.length}`}
              </Button>
            ) : null}
          </section>
        </>
      )}

      {editing ? (
        <McpEditor
          server={editing}
          isNew={!list.some((s) => s.id === editing.id)}
          open={editing !== null}
          onOpenChange={(open) => !open && setEditing(null)}
          onSaved={invalidate}
        />
      ) : null}

      {setup ? (
        <PresetSetupDialog
          state={setup.state}
          server={setup.server}
          open={setup !== null}
          onConnected={() => {
            // A newly set-up connector leaves the directory, taking the Set Up button with it:
            // its new tile takes focus once it appears. A cancelled setup keeps the dialog's own
            // return of focus to Set Up.
            if (!setup.server) setupConnected.current = true;
          }}
          onOpenChange={(open) => {
            if (open) return;
            if (setupConnected.current) setFocusTile(setup.state.serverId);
            setupConnected.current = false;
            setSetup(null);
          }}
          onSaved={invalidate}
        />
      ) : null}

      <AlertDialog
        open={removing !== null}
        onOpenChange={(open) => !open && setRemoving(null)}
        title="Remove this connector?"
        description={
          removing ? (
            <>
              “{removing.name || "Untitled connector"}” will be disconnected and removed.
              <McpDependentsNote
                dependents={removingDependents.data}
                consequence="They will stop running with it until you choose another connector."
              />
              {removeError ? (
                <Text as="p" variant="small" color="red" role="alert" className="mt-2">
                  Couldn’t remove it: {removeError}
                </Text>
              ) : null}
            </>
          ) : null
        }
        confirmLabel={removeBusy ? "Removing…" : removeError ? "Try again" : "Remove"}
        confirmVariant="destructive"
        busy={removeBusy}
        keepOpenOnConfirm
        onConfirm={confirmRemove}
      />

      <AlertDialog
        open={disabling !== null}
        onOpenChange={(open) => !open && setDisabling(null)}
        title="Turn off this connector?"
        description={
          disabling ? (
            <>
              The assistant stops using “{disabling.server.name || "Untitled connector"}” until you
              turn it on again.
              <McpDependentsNote
                dependents={disabling.dependents}
                consequence="They cannot use it while it is off."
              />
            </>
          ) : null
        }
        confirmLabel="Turn off"
        confirmVariant="destructive"
        onConfirm={() => {
          if (!disabling) return;
          const { server } = disabling;
          setDisabling(null);
          void toggle(server, false, true);
        }}
      />
    </div>
  );
}

/** A saved connector on the overview: a large mark, its name and one status word. Opens its page. */
function ConnectorTile({
  server,
  status,
  onOpen,
}: {
  server: McpServer;
  status: { label: string; color: BadgeColor } | null;
  onOpen: () => void;
}) {
  const name = server.name || "Untitled connector";
  return (
    <button
      type="button"
      id={connectorTileId(server.id)}
      onClick={onOpen}
      className="settings-card flex min-w-0 flex-1 flex-col items-center gap-3 px-3 pt-5 pb-4 text-center focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
    >
      <span
        aria-hidden
        className={cn(
          "flex size-16 shrink-0 items-center justify-center rounded-dialog bg-control text-heading1 font-semibold text-primary",
          !server.enabled && "opacity-50",
        )}
      >
        <McpPresetIcon presetId={server.presetId ?? ""} name={name} className="size-8" />
      </span>
      <span className="flex min-w-0 max-w-full flex-col items-center gap-1.5">
        <Text variant="strong" truncate className="block max-w-full">
          {name}
        </Text>
        {status ? <Badge color={status.color}>{status.label}</Badge> : null}
      </span>
    </button>
  );
}

/** A catalog connector you don't have yet. */
function ConnectorCard({
  entry,
  matchedAlias,
  catalogReady,
  onOpen,
  onSetup,
  onShowAlternative,
}: {
  entry: ConnectorCatalogEntry;
  /** Set when a search found this card only through one of its aliases. */
  matchedAlias?: string;
  catalogReady: boolean;
  /** Set for a connector you already have: the card opens its page instead of setting it up. */
  onOpen?: () => void;
  onSetup: () => void;
  onShowAlternative: (id: string) => void;
}) {
  const available = isConnectorAvailable(entry);
  const alternative = entry.availability?.alternativeId
    ? getConnectorCatalogEntry(entry.availability.alternativeId)
    : undefined;
  return (
    <div
      id={connectorCardId(entry.id)}
      tabIndex={-1}
      role="group"
      aria-labelledby={`${connectorCardId(entry.id)}-name`}
      className="flex items-center gap-4 settings-card p-4 outline-none focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus-ring"
    >
      <div
        aria-hidden
        className="flex size-12 shrink-0 items-center justify-center self-start rounded-card bg-control text-large-strong text-primary"
      >
        <McpPresetIcon presetId={entry.id} name={entry.name} className="size-6" />
      </div>
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <Text variant="strong" truncate title={entry.name} id={`${connectorCardId(entry.id)}-name`}>
          {entry.name}
        </Text>
        <Text variant="small" color="secondary" className="block">
          {entry.tagline}
        </Text>
        {matchedAlias && entry.aliasHint ? (
          <Text variant="small" className="block text-accent-text">
            {entry.aliasHint}
          </Text>
        ) : null}
        {!available ? (
          <Text as="p" variant="small" color="secondary" role="note" className="block">
            {entry.availability!.reason}
          </Text>
        ) : null}
      </div>
      {onOpen ? (
        <Button
          variant="filled"
          size="small"
          className="shrink-0"
          aria-label={`Open ${entry.name}`}
          onClick={onOpen}
        >
          Open
        </Button>
      ) : available ? (
        <Button
          variant="filled"
          size="small"
          className="shrink-0"
          disabled={!catalogReady}
          aria-label={`Set Up ${entry.name}`}
          onClick={onSetup}
        >
          Set Up
        </Button>
      ) : alternative ? (
        <Button
          variant="filled"
          size="small"
          className="shrink-0"
          aria-label={`Use ${alternative.name} instead of ${entry.name}`}
          onClick={() => onShowAlternative(alternative.id)}
        >
          Use {alternative.name}
        </Button>
      ) : null}
    </div>
  );
}

function McpEditor({
  server,
  isNew,
  open,
  onOpenChange,
  onSaved,
}: {
  server: McpServer;
  /** Not saved yet: a sign-in may store it, and cancelling removes it again. */
  isNew: boolean;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onSaved: () => Promise<void> | void;
}) {
  const providers = useProviders();
  const [authProvider, setAuthProvider] = React.useState(server.authProvider ?? "");
  const [approvedProviderConnection, setApprovedProviderConnection] = React.useState<string>();
  const [providerAuthorizing, setProviderAuthorizing] = React.useState(false);
  const [name, setName] = React.useState(server.name);
  const [description, setDescription] = React.useState(server.description ?? "");
  const [oauthClientId, setOauthClientId] = React.useState(server.oauthClientId ?? "");
  const [oauthClientSecret, setOauthClientSecret] = React.useState(() =>
    mcpOAuthClientSecretDraft(server.oauthClientSecret),
  );
  const [transport, setTransport] = React.useState<McpTransport>(server.transport);
  const [command, setCommand] = React.useState(server.command ?? "");
  const [args, setArgs] = React.useState(argsToLines(server.args));
  const [env, setEnv] = React.useState(() => mcpSecretFieldDrafts(server.env));
  const [url, setUrl] = React.useState(server.url ?? "");
  const [headers, setHeaders] = React.useState(() => mcpSecretFieldDrafts(server.headers));
  const providerConnection = JSON.stringify([authProvider, url.trim(), transport]);
  const providerApproved = approvedProviderConnection === providerConnection;
  const [oauth, setOauth] = React.useState(Boolean(server.oauth));
  const [authServerMetadataUrl, setAuthServerMetadataUrl] = React.useState(
    server.authServerMetadataUrl ?? "",
  );
  const metadataError =
    transport !== "stdio" && oauth ? mcpOAuthMetadataFieldError(authServerMetadataUrl) : undefined;
  const [testing, setTesting] = React.useState(false);
  const [authorizing, setAuthorizing] = React.useState(false);
  const [authorized, setAuthorized] = React.useState(false);
  const [needsSignIn, setNeedsSignIn] = React.useState(false);
  const [hasSession, setHasSession] = React.useState(false);
  const [signingOut, setSigningOut] = React.useState(false);
  const [saving, setSaving] = React.useState(false);
  const [saveError, setSaveError] = React.useState<string | null>(null);
  // A new server stored only so it could sign in; removed if the dialog is cancelled.
  const storedForSignIn = React.useRef(false);
  const savedByUser = React.useRef(false);
  const cancelledSignIn = React.useRef(false);
  // Closing while the sign-in save is still in flight must not authorize, and
  // the provisional record is removed once that save settles.
  const closed = React.useRef(false);
  const signInSavePending = React.useRef(false);
  const dependents = useMcpDependents(isNew ? undefined : server.id);

  React.useEffect(() => {
    if (open) {
      setSaveError(null);
      setName(server.name);
      setAuthProvider(server.authProvider ?? "");
      setApprovedProviderConnection(undefined);
      setDescription(server.description ?? "");
      setOauthClientId(server.oauthClientId ?? "");
      setOauthClientSecret(mcpOAuthClientSecretDraft(server.oauthClientSecret));
      setTransport(server.transport);
      setCommand(server.command ?? "");
      setArgs(argsToLines(server.args));
      setEnv(mcpSecretFieldDrafts(server.env));
      setUrl(server.url ?? "");
      setHeaders(mcpSecretFieldDrafts(server.headers));
      setOauth(Boolean(server.oauth));
      setAuthServerMetadataUrl(server.authServerMetadataUrl ?? "");
      setAuthorized(false);
      setNeedsSignIn(false);
      setHasSession(false);
      storedForSignIn.current = false;
      savedByUser.current = false;
      closed.current = false;
      if (server.authProvider) {
        void mcpApi
          .oauthStatus(server.id)
          .then((status) =>
            setApprovedProviderConnection(
              status.providerAuthorized
                ? JSON.stringify([
                    server.authProvider ?? "",
                    server.url?.trim() ?? "",
                    server.transport,
                  ])
                : undefined,
            ),
          )
          .catch(() => setApprovedProviderConnection(undefined));
      }
      if (server.oauth) {
        void mcpApi
          .oauthStatus(server.id)
          .then((status) => {
            setAuthorized(status.authorized && !status.needsSignIn);
            setNeedsSignIn(Boolean(status.needsSignIn));
            setHasSession(Boolean(status.hasSession));
          })
          .catch(() => setAuthorized(false));
      }
    }
  }, [open, server]);

  const build = (): McpServer => ({
    id: server.id,
    name: name.trim(),
    description: description.trim() || undefined,
    oauthClientId:
      transport !== "stdio" && oauth && !authProvider
        ? oauthClientId.trim() || undefined
        : undefined,
    oauthClientSecret:
      transport !== "stdio" && oauth && !authProvider
        ? mcpOAuthClientSecretValue(oauthClientId, oauthClientSecret)
        : undefined,
    transport,
    enabled: server.enabled,
    command: transport === "stdio" ? command.trim() || undefined : undefined,
    args: transport === "stdio" ? linesToArgs(args) : undefined,
    env: transport === "stdio" ? mcpSecretFieldRecord(env) : undefined,
    url: transport !== "stdio" ? url.trim() || undefined : undefined,
    headers: transport !== "stdio" ? mcpSecretFieldRecord(headers) : undefined,
    oauth: transport !== "stdio" && !authProvider ? oauth || undefined : undefined,
    authProvider: transport === "http" ? authProvider || undefined : undefined,
    authServerMetadataUrl:
      transport !== "stdio" && oauth ? authServerMetadataUrl.trim() || undefined : undefined,
    // Model access is chosen on the connector's row; saving the editor keeps it.
    exposure: server.exposure,
    hiddenTools: server.hiddenTools,
  });

  const handleProviderConsent = async (allowed: boolean) => {
    setProviderAuthorizing(true);
    try {
      const record = await mcpApi.save(build(), { fromEditor: true });
      await mcpApi.providerAuth(record, allowed);
      setApprovedProviderConnection(
        allowed
          ? JSON.stringify([record.authProvider ?? "", record.url?.trim() ?? "", record.transport])
          : undefined,
      );
      onSaved();
      toast.success(
        allowed
          ? "Provider key approved for this connector on this device."
          : "Provider key sharing stopped.",
      );
    } catch (error) {
      setApprovedProviderConnection(undefined);
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setProviderAuthorizing(false);
    }
  };

  const handleAuthorize = async () => {
    if (!url.trim()) {
      toast.error("Add the server URL before authorizing.");
      return;
    }
    setAuthorizing(true);
    cancelledSignIn.current = false;
    try {
      const draft = { ...build(), oauth: true };
      // Tokens are stored against a saved endpoint. A new server is saved so it
      // can sign in (and removed again if the dialog is cancelled); an existing
      // one only takes the connection edits sign-in needs, never its other edits.
      const record: McpServer =
        isNew || storedForSignIn.current
          ? draft
          : {
              ...server,
              transport: draft.transport,
              url: draft.url,
              headers: draft.headers,
              oauth: true,
              authProvider: undefined,
              authServerMetadataUrl: draft.authServerMetadataUrl,
              oauthClientId: draft.oauthClientId,
              oauthClientSecret: draft.oauthClientSecret,
            };
      // Sign-in uses the stored record: its header values are markers once saved.
      let stored = record;
      // Header and env edits change the configured connection too
      // (mcpConnectionChanged covers them): sign-in is admitted only against the
      // saved record, so they must be saved first.
      if (isNew || storedForSignIn.current || mcpConnectionChanged(server, record)) {
        signInSavePending.current = isNew;
        try {
          stored = await mcpApi.save(record, { fromEditor: true });
        } finally {
          signInSavePending.current = false;
        }
        if (isNew) storedForSignIn.current = true;
      }
      if (closed.current || cancelledSignIn.current) return;
      const result = await mcpApi.authorize(stored);
      setOauth(true);
      setAuthorized(true);
      setNeedsSignIn(false);
      setHasSession(true);
      onSaved();
      if (result.connectionError)
        toast.error(`Signed in, but connecting failed: ${result.connectionError}`);
      else toast.success("Authorized — you're signed in.");
    } catch (error) {
      if (!cancelledSignIn.current && !closed.current)
        toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setAuthorizing(false);
      if (closed.current) discardSignInRecord();
    }
  };

  /** Removes a new server that was stored only so it could sign in. */
  const discardSignInRecord = () => {
    if (!storedForSignIn.current || savedByUser.current || signInSavePending.current) return;
    storedForSignIn.current = false;
    void mcpApi
      .remove(server.id)
      .catch(() => undefined)
      .then(() => onSaved());
  };

  const cancelSignIn = async () => {
    cancelledSignIn.current = true;
    await mcpApi.cancelAuthorize(server.id).catch(() => undefined);
  };

  const handleSignOut = async () => {
    setSigningOut(true);
    try {
      await mcpApi.signOut(server.id);
      setAuthorized(false);
      setNeedsSignIn(false);
      setHasSession(false);
      onSaved();
      toast.success("Signed out.");
    } catch (error) {
      toast.error(`Couldn’t sign out: ${errorMessage(error)}`);
    } finally {
      setSigningOut(false);
    }
  };

  const closeEditor = (next: boolean) => {
    if (!next) {
      closed.current = true;
      if (authorizing) void cancelSignIn();
      // Cancelling a new server that was stored only to sign in removes it again.
      discardSignInRecord();
    }
    onOpenChange(next);
  };

  const handleTest = async () => {
    setTesting(true);
    try {
      // Tests the draft as typed; nothing is saved until Save.
      const status = await mcpApi.testDraft(build());
      if (oauth && status.authorized !== undefined)
        setAuthorized(status.authorized && !status.needsSignIn);
      if (status.needsSignIn) setNeedsSignIn(true);
      if (status.hasSession) setHasSession(true);
      if (status.connected)
        toast.success(
          `Connected — ${status.toolCount} tool${status.toolCount === 1 ? "" : "s"} available.`,
        );
      else toast.error(`Connection failed: ${status.error ?? "unknown error"}`);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setTesting(false);
    }
  };

  const initialSnapshot = React.useMemo(
    () =>
      JSON.stringify({
        name: server.name,
        description: server.description ?? "",
        authProvider: server.authProvider ?? "",
        oauthClientId: server.oauthClientId ?? "",
        oauthClientSecret: mcpOAuthClientSecretDraft(server.oauthClientSecret),
        transport: server.transport,
        command: server.command ?? "",
        args: argsToLines(server.args),
        env: mcpSecretFieldDrafts(server.env),
        url: server.url ?? "",
        headers: mcpSecretFieldDrafts(server.headers),
        oauth: Boolean(server.oauth),
        authServerMetadataUrl: server.authServerMetadataUrl ?? "",
      }),
    [server],
  );
  const dirty =
    JSON.stringify({
      name,
      description,
      authProvider,
      oauthClientId,
      oauthClientSecret,
      transport,
      command,
      args,
      env,
      url,
      headers,
      oauth,
      authServerMetadataUrl,
    }) !== initialSnapshot;

  return (
    <Dialog
      open={open}
      onOpenChange={closeEditor}
      dirty={dirty}
      title={server.name ? `Edit ${server.name}` : "Add custom connector"}
      description="A local command or a remote MCP server whose tools the assistant can use."
      size="large"
      confirmLabel={saving ? "Saving…" : "Save"}
      busy={saving}
      submitOnEnter
      confirmDisabled={
        Boolean(metadataError) ||
        !name.trim() ||
        (transport === "stdio" ? !command.trim() : !url.trim())
      }
      confirmDisabledReason={
        metadataError
          ? metadataError
          : !name.trim()
            ? "Enter a name to save."
            : transport === "stdio" && !command.trim()
              ? "Enter a command to save."
              : transport !== "stdio" && !url.trim()
                ? "Enter a server URL to save."
                : undefined
      }
      onConfirm={async () => {
        setSaving(true);
        setSaveError(null);
        try {
          // Saving from the editor, which shows the command, approves a local server to run.
          await mcpApi.save(build(), { approveLaunch: true });
          savedByUser.current = true;
        } catch (error) {
          const message = errorMessage(error);
          setSaveError(message);
          toast.error(`Couldn’t save ${name.trim() || "this connector"}: ${message}`);
          return;
        } finally {
          setSaving(false);
        }
        await Promise.resolve(onSaved()).catch(() => undefined);
        onOpenChange(false);
      }}
    >
      {!isNew && mcpConnectionChanged(server, build()) && mcpDependentsSummary(dependents.data) ? (
        <Callout color="warning" className="mb-3">
          <Text variant="small">
            {mcpDependentsSummary(dependents.data)}{" "}
            {dependents.data!.schedules.length + dependents.data!.bots.length === 1
              ? "uses"
              : "use"}{" "}
            this server. Changing how Aiden connects to it asks for their approval again after you
            save.
          </Text>
        </Callout>
      ) : null}
      <FieldSet>
        <Field label="Name" description="Required.">
          <Input
            aria-label="Name"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="My connector"
            autoFocus
          />
        </Field>
        <Field
          label="Description"
          description="Optional context to help Aiden find this connector’s tools."
          orientation="vertical"
        >
          <Input
            aria-label="Connector description"
            value={description}
            onChange={(event) => setDescription(event.target.value)}
            maxLength={1024}
          />
        </Field>
        <Field label="Connection">
          <Select
            value={transport}
            onValueChange={(v) => {
              setTransport(v as McpTransport);
              setAuthProvider("");
              setApprovedProviderConnection(undefined);
            }}
          >
            <SelectTrigger size="small" aria-label="Connection">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="stdio">Local command (stdio)</SelectItem>
              <SelectItem value="http">Remote URL (Streamable HTTP)</SelectItem>
            </SelectContent>
          </Select>
        </Field>

        {transport === "stdio" ? (
          <>
            <Field label="Command" description="Required.">
              <Input
                aria-label="Command"
                value={command}
                onChange={(e) => setCommand(e.target.value)}
                placeholder="npx"
              />
            </Field>
            <Field
              label="Arguments"
              description="One argument per line, passed to the command exactly as written. Spaces inside a line stay part of that argument."
              orientation="vertical"
            >
              <Textarea
                aria-label="Arguments"
                value={args}
                onChange={(e) => setArgs(e.target.value)}
                placeholder={"-y\n@modelcontextprotocol/server-filesystem\n/Users/me/My Documents"}
                className="max-h-40 font-mono"
                spellCheck={false}
              />
            </Field>
            <Field
              label="Environment"
              description={STORED_SECRET_DESCRIPTION}
              orientation="vertical"
            >
              <McpSecretFields kind="env" fields={env} onChange={setEnv} />
            </Field>
          </>
        ) : (
          <>
            <Field label="Server URL" description="Required.">
              <Input
                aria-label="Server URL"
                value={url}
                onChange={(e) => {
                  setUrl(e.target.value);
                  setApprovedProviderConnection(undefined);
                }}
                placeholder="https://example.com/mcp"
              />
            </Field>
            <Field label="Headers" description={STORED_SECRET_DESCRIPTION} orientation="vertical">
              <McpSecretFields
                kind="headers"
                fields={headers}
                onChange={setHeaders}
                disabled={Boolean(authProvider)}
              />
            </Field>
            <Field
              label="OAuth sign-in"
              description="For hosted servers that require browser authorization instead of (or with) a key."
            >
              <Switch
                aria-label="OAuth sign-in"
                checked={oauth}
                disabled={Boolean(authProvider)}
                onCheckedChange={(value) => {
                  setOauth(value);
                  if (!value) setAuthorized(false);
                }}
              />
            </Field>
            {transport === "http" ? (
              <McpProviderAuthFields
                providerId={authProvider}
                endpoint={url.trim()}
                approved={providerApproved}
                busy={providerAuthorizing}
                disabled={
                  !name.trim() ||
                  !url.trim() ||
                  !authProvider ||
                  (!providerApproved &&
                    !mcpShareableProviders(providers.data ?? [], "").some(
                      (provider) => provider.id === authProvider,
                    ))
                }
                providers={mcpShareableProviders(providers.data ?? [], authProvider)}
                onProviderChange={(id) => {
                  setAuthProvider(id);
                  setApprovedProviderConnection(undefined);
                  if (id) {
                    setOauth(false);
                    setHeaders([]);
                    setAuthServerMetadataUrl("");
                    setOauthClientId("");
                    setOauthClientSecret({ value: "", saved: false });
                  }
                }}
                onConsent={(allowed) => {
                  void handleProviderConsent(allowed);
                }}
              />
            ) : null}
            {oauth ? (
              <>
                <McpOAuthClientFields
                  clientId={oauthClientId}
                  secret={oauthClientSecret}
                  onClientIdChange={(value) => {
                    setOauthClientId(value);
                    setAuthorized(false);
                    // A saved secret belongs to the previous client: it is never sent with another client ID.
                    setOauthClientSecret((secret) =>
                      secret.saved ? { value: "", saved: false } : secret,
                    );
                  }}
                  onSecretChange={setOauthClientSecret}
                />
                <McpOAuthMetadataField
                  value={authServerMetadataUrl}
                  onChange={(value) => {
                    setAuthServerMetadataUrl(value);
                    setAuthorized(false);
                  }}
                />
                <Field
                  label="Authorize"
                  description={
                    authorizing
                      ? "Finish signing in in your browser, or cancel."
                      : needsSignIn
                        ? "Your sign-in expired or was revoked. Sign in again to reconnect."
                        : authorized
                          ? "Signed in. Re-run to refresh access."
                          : "Opens your browser to sign in."
                  }
                >
                  <McpSignInControls
                    authorizing={authorizing}
                    authorized={authorized}
                    needsSignIn={needsSignIn}
                    hasSession={hasSession}
                    signingOut={signingOut}
                    disabled={!url.trim() || Boolean(metadataError)}
                    onAuthorize={() => void handleAuthorize()}
                    onCancel={() => void cancelSignIn()}
                    onSignOut={() => void handleSignOut()}
                  />
                </Field>
              </>
            ) : null}
          </>
        )}

        <Field label="Test">
          <Button
            size="small"
            variant="filled"
            onClick={handleTest}
            disabled={testing || !name.trim() || Boolean(metadataError)}
          >
            {testing ? "Connecting…" : "Test connection"}
          </Button>
        </Field>
      </FieldSet>
      {saveError ? (
        <Text as="p" variant="small" color="red" role="alert" className="mt-3">
          Couldn’t save: {saveError}
        </Text>
      ) : null}
    </Dialog>
  );
}

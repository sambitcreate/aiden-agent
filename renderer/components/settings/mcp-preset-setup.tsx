// Setup dialog for a catalog connector (Composio, Notion, Figma Desktop, …).
// Mirrors the custom connector editor but everything is prefilled from the
// catalog: API-key connectors collect a key stored encrypted on this device
// (never in config.json), OAuth connectors reuse the browser sign-in flow, and
// a connector running on this device needs only Test and Connect. A connector
// served by a Mac app (iMCP) has its own dialog (`mcp-mac-app-setup.tsx`).

import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  Badge,
  Button,
  Callout,
  Dialog,
  Field,
  FieldSet,
  Input,
  RadioChoiceCard,
  RadioGroup,
  SettingsDisclosure,
  Switch,
  Text,
  toast,
} from "../ui";
import { InfoHint } from "../ui-info-hint";
import {
  isConnectorAvailable,
  isSelfHostedConnectorUrl,
  normalizeConnectorUrl,
} from "../../shared/connector-catalog";
import { McpSignInControls } from "./mcp-sign-in-controls";
import { mcpApi } from "../../lib/ipc-settings";
import { queryKeys } from "../../lib/queries";
import { mcpPresetCredentialReady } from "../../lib/mcp-preset-state";
import type { McpPresetState, McpServer } from "../../lib/types";
import type { HttpMcpPreset } from "../../shared/connector-catalog";
import { McpPresetIcon } from "./mcp-preset-icons";
import { MacAppSetupDialog } from "./mcp-mac-app-setup";

export interface PresetSetupDialogProps {
  state: McpPresetState;
  /** Existing server record when the preset is already configured. */
  server?: McpServer;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Extra refresh after a save; server and preset caches are always refreshed. */
  onSaved?: () => Promise<void> | void;
  /** Called once Connect has saved the connector for good (not a record kept only for sign-in). */
  onConnected?: () => void;
}

export function PresetSetupDialog(props: PresetSetupDialogProps) {
  const { preset } = props.state;
  return preset.transport === "stdio" ? (
    <MacAppSetupDialog {...props} preset={preset} />
  ) : (
    <HttpPresetSetupDialog {...props} preset={preset} />
  );
}

function HttpPresetSetupDialog({
  state,
  preset,
  server,
  open,
  onOpenChange,
  onSaved,
  onConnected,
}: PresetSetupDialogProps & { preset: HttpMcpPreset }) {
  const available = isConnectorAvailable(preset);
  const queryClient = useQueryClient();
  // Every caller (Settings, Bot setup) must see the saved record and its new
  // credential state, so the dialog owns the shared cache refresh.
  const refresh = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: queryKeys.mcpServers }),
      queryClient.invalidateQueries({ queryKey: queryKeys.mcpPresets }),
    ]);
    await onSaved?.();
  };
  // A saved record that failed validation (e.g. a tampered origin) is repaired
  // by starting from the official address; valid custom paths are kept.
  const selfHostedOption = preset.selfHosted;
  const initialSelfHosted = Boolean(
    selfHostedOption && !state.invalidRecord && isSelfHostedConnectorUrl(preset, server?.url),
  );
  const initialCloudUrl =
    state.invalidRecord || initialSelfHosted ? preset.url : (server?.url ?? preset.url);
  const initialSelfHostedUrl = initialSelfHosted ? (server?.url ?? "") : "";
  const [name, setName] = React.useState(server?.name ?? preset.name);
  const [hosting, setHosting] = React.useState<"cloud" | "self-hosted">(
    initialSelfHosted ? "self-hosted" : "cloud",
  );
  const [cloudUrl, setCloudUrl] = React.useState(initialCloudUrl);
  const [selfHostedUrl, setSelfHostedUrl] = React.useState(initialSelfHostedUrl);
  const [key, setKey] = React.useState("");
  const [hasKey, setHasKey] = React.useState(state.ready);
  const [authorized, setAuthorized] = React.useState(state.ready);
  const [needsSignIn, setNeedsSignIn] = React.useState(Boolean(state.needsSignIn));
  const [hasSession, setHasSession] = React.useState(Boolean(state.hasSession));
  const [signingOut, setSigningOut] = React.useState(false);
  // Set up for sign-in only: removed again if the dialog closes without Connect.
  const storedForSignIn = React.useRef(false);
  const confirmed = React.useRef(false);
  const cancelledSignIn = React.useRef(false);
  // Closing while the sign-in save is still in flight must not authorize, and
  // the provisional record is removed once that save settles.
  const closed = React.useRef(false);
  const signInSavePending = React.useRef(false);
  const [connectionError, setConnectionError] = React.useState<string | null>(null);
  const [testing, setTesting] = React.useState(false);
  const [authorizing, setAuthorizing] = React.useState(false);
  const [saving, setSaving] = React.useState(false);
  const [toggling, setToggling] = React.useState(false);
  const [enabled, setEnabled] = React.useState(server?.enabled ?? true);

  React.useEffect(() => {
    if (open) {
      setConnectionError(null);
      setName(server?.name ?? preset.name);
      setHosting(initialSelfHosted ? "self-hosted" : "cloud");
      setCloudUrl(initialCloudUrl);
      setSelfHostedUrl(initialSelfHostedUrl);
      setKey("");
      setHasKey(state.ready);
      setAuthorized(state.ready);
      setNeedsSignIn(Boolean(state.needsSignIn));
      setHasSession(Boolean(state.hasSession));
      setEnabled(server?.enabled ?? true);
      storedForSignIn.current = false;
      confirmed.current = false;
      closed.current = false;
    }
  }, [
    open,
    server,
    preset,
    initialSelfHosted,
    initialCloudUrl,
    initialSelfHostedUrl,
    state.enabled,
    state.ready,
    state.needsSignIn,
    state.hasSession,
  ]);

  const isSelfHostedMode = Boolean(selfHostedOption && hosting === "self-hosted");
  const effectiveUrl = isSelfHostedMode
    ? normalizeConnectorUrl(selfHostedUrl, selfHostedOption?.defaultPath)
    : cloudUrl.trim() || preset.url;
  // Stored API keys are bound in main to the exact saved URL; changing the
  // endpoint requires entering a key for the new address.
  const hasKeyForDraft = hasKey && (!server || effectiveUrl === server.url);
  const activeDocsUrl = isSelfHostedMode
    ? (selfHostedOption?.selfHostedDocsUrl ?? preset.docsUrl)
    : (selfHostedOption?.cloudDocsUrl ?? preset.docsUrl);

  const build = (): McpServer => ({
    id: state.serverId,
    name: name.trim(),
    transport: "http",
    url: effectiveUrl,
    oauth: preset.auth.kind === "oauth" ? true : undefined,
    presetId: preset.id,
    enabled,
    // Model access is chosen elsewhere in Settings; saving here keeps it.
    exposure: server?.exposure,
    hiddenTools: server?.hiddenTools,
  });

  const credentialReady = mcpPresetCredentialReady({
    auth: preset.auth,
    hasStoredKey: hasKeyForDraft,
    draftKey: key,
    authorized,
  });

  const persistKey = async (): Promise<boolean> => {
    if (preset.auth.kind === "apiKey" && key.trim()) {
      const result = await mcpApi.setPresetKey(state.serverId, key.trim());
      setHasKey(result.hasKey);
      setKey("");
      return true;
    }
    return false;
  };

  const handleAuthorize = async () => {
    setAuthorizing(true);
    cancelledSignIn.current = false;
    try {
      // Tokens need a saved endpoint. A new preset is stored for sign-in and
      // removed again if the dialog is cancelled; a configured one only takes
      // an address change, never its other unsaved edits.
      const address = effectiveUrl;
      const record: McpServer =
        server && !storedForSignIn.current ? { ...server, url: address } : build();
      if (!server || storedForSignIn.current) {
        signInSavePending.current = true;
        try {
          await mcpApi.save(record);
        } finally {
          signInSavePending.current = false;
        }
        storedForSignIn.current = true;
      } else if (server.url !== address) {
        await mcpApi.save(record);
      }
      if (closed.current || cancelledSignIn.current) return;
      const result = await mcpApi.authorize(record);
      setAuthorized(true);
      setNeedsSignIn(false);
      setHasSession(true);
      await refresh();
      if (result.connectionError)
        toast.error(
          `Signed in to ${preset.name}, but connecting failed: ${result.connectionError}`,
        );
      else toast.success(`Authorized — you're signed in to ${preset.name}.`);
    } catch (error) {
      if (!cancelledSignIn.current && !closed.current)
        toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setAuthorizing(false);
      if (closed.current) discardSignInRecord();
    }
  };

  /** Removes a record stored only so a new preset could sign in. */
  const discardSignInRecord = () => {
    if (!storedForSignIn.current || confirmed.current || signInSavePending.current) return;
    storedForSignIn.current = false;
    void mcpApi
      .remove(state.serverId)
      .catch(() => undefined)
      .then(refresh);
  };

  const cancelSignIn = async () => {
    cancelledSignIn.current = true;
    await mcpApi.cancelAuthorize(state.serverId).catch(() => undefined);
  };

  const handleSignOut = async () => {
    setSigningOut(true);
    try {
      await mcpApi.signOut(state.serverId);
      setAuthorized(false);
      setNeedsSignIn(false);
      setHasSession(false);
      await refresh();
      toast.success(`Signed out of ${preset.name}.`);
    } catch (error) {
      toast.error(`Couldn’t sign out: ${error instanceof Error ? error.message : String(error)}`);
    } finally {
      setSigningOut(false);
    }
  };

  const closeDialog = (next: boolean) => {
    if (!next) {
      closed.current = true;
      if (authorizing) void cancelSignIn();
      discardSignInRecord();
    }
    onOpenChange(next);
  };

  const handleTest = async () => {
    setTesting(true);
    try {
      // Tests the draft (and any pasted key) without saving either.
      const status = await mcpApi.testDraft(
        build(),
        preset.auth.kind === "apiKey" && key.trim() ? key.trim() : undefined,
      );
      if (status.needsSignIn) {
        setNeedsSignIn(true);
        setAuthorized(false);
      }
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

  const clearKey = async () => {
    try {
      await mcpApi.setPresetKey(state.serverId, "");
      setHasKey(false);
      setKey("");
      await refresh();
      toast.success(`Removed the saved ${preset.name} key.`);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    }
  };

  const toggleEnabled = async (nextEnabled: boolean) => {
    if (!server) return;
    const previous = enabled;
    setEnabled(nextEnabled);
    setToggling(true);
    try {
      // Only the switch changes: an unsaved address edit (such as a hosting
      // switch) waits for Save, so it cannot drop the key bound to the saved one.
      await mcpApi.save({ ...server, enabled: nextEnabled });
      await refresh();
    } catch (error) {
      setEnabled(previous);
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setToggling(false);
    }
  };

  const initialName = server?.name ?? preset.name;
  const initialHosting: "cloud" | "self-hosted" = initialSelfHosted ? "self-hosted" : "cloud";
  const dirty =
    name !== initialName ||
    hosting !== initialHosting ||
    cloudUrl !== initialCloudUrl ||
    selfHostedUrl !== initialSelfHostedUrl ||
    key !== "";

  return (
    <Dialog
      submitOnEnter
      open={open}
      onOpenChange={closeDialog}
      dirty={dirty}
      title={
        <span className="flex items-center gap-2.5">
          <span
            aria-hidden
            className="flex size-7 shrink-0 items-center justify-center rounded-control bg-control text-primary"
          >
            <McpPresetIcon presetId={preset.id} name={preset.name} className="size-3.5" />
          </span>
          {server ? `Manage ${preset.name}` : `Set up ${preset.name}`}
        </span>
      }
      description={preset.tagline}
      size="large"
      busy={saving || testing || toggling}
      confirmLabel={saving ? "Saving…" : server ? "Save" : "Connect"}
      confirmDisabled={
        saving ||
        testing ||
        authorizing ||
        toggling ||
        !available ||
        !name.trim() ||
        !effectiveUrl ||
        !credentialReady
      }
      confirmDisabledReason={
        saving || testing || toggling
          ? undefined
          : authorizing
            ? "Finish signing in before connecting."
            : !available
              ? "This connector is unavailable on this computer."
              : !name.trim()
                ? "Enter a name to connect."
                : !effectiveUrl
                  ? "Enter a server address to connect."
                  : !credentialReady
                    ? "Enter the required credentials to connect."
                    : undefined
      }
      onConfirm={async () => {
        setSaving(true);
        setConnectionError(null);
        try {
          await mcpApi.save(build());
          confirmed.current = true;
          onConnected?.();
          await persistKey();
          await refresh();
          if (enabled) {
            const status = await mcpApi.status(build());
            if (!status.connected)
              throw new Error(
                status.error ?? "Saved, but the connection is not ready. Try connecting again.",
              );
            toast.success(`Connected — ${status.toolCount} tools available.`);
          }
          onOpenChange(false);
        } catch (error) {
          const message = error instanceof Error ? error.message : String(error);
          setConnectionError(message);
          toast.error(message);
        } finally {
          setSaving(false);
        }
      }}
    >
      {!available ? (
        <Callout color="warning" role="note" className="mb-3">
          <Text variant="small-strong">{preset.name} can’t be connected yet</Text>
          <Text variant="small">{preset.availability?.reason}</Text>
        </Callout>
      ) : state.error ? (
        <Callout color="red" role="alert" className="mb-3">
          <Text variant="small-strong">This saved connection needs repair</Text>
          <Text variant="small">
            {state.error}{" "}
            {state.invalidRecord
              ? `Saving here restores ${preset.name}’s official settings.`
              : "Try again, or re-enter your credentials below."}
          </Text>
        </Callout>
      ) : null}
      <FieldSet>
        {server ? (
          <Field
            label="Status"
            description={
              enabled
                ? "Tools from this server are available to the assistant."
                : "Disabled — the assistant cannot use this server."
            }
          >
            <Switch
              aria-label={`Enable ${preset.name}`}
              checked={enabled}
              disabled={saving || testing || authorizing || toggling}
              onCheckedChange={toggleEnabled}
            />
          </Field>
        ) : null}

        {selfHostedOption ? (
          <Field label="Hosting">
            <RadioGroup
              orientation="vertical"
              aria-label={`${preset.name} hosting`}
              value={hosting}
              onValueChange={(value) => {
                const next = value === "self-hosted" ? "self-hosted" : "cloud";
                setHosting(next);
                setConnectionError(null);
                if (preset.auth.kind === "oauth") setAuthorized(false);
              }}
              className="gap-1"
            >
              {[
                {
                  value: "cloud" as const,
                  label: selfHostedOption.cloudLabel,
                  description: selfHostedOption.cloudDescription,
                },
                {
                  value: "self-hosted" as const,
                  label: selfHostedOption.selfHostedLabel,
                  description: selfHostedOption.selfHostedDescription,
                },
              ].map((option) => (
                <RadioChoiceCard
                  key={option.value}
                  value={option.value}
                  title={option.label}
                  description={option.description}
                  radioProps={{ "aria-label": option.label }}
                />
              ))}
            </RadioGroup>
          </Field>
        ) : null}

        {isSelfHostedMode && selfHostedOption ? (
          <Field label="Server address" description={selfHostedOption.urlDescription}>
            <Input
              value={selfHostedUrl}
              onChange={(e) => {
                setSelfHostedUrl(e.target.value);
                setConnectionError(null);
                if (preset.auth.kind === "oauth") setAuthorized(false);
              }}
              placeholder={selfHostedOption.urlPlaceholder}
              autoComplete="off"
            />
          </Field>
        ) : null}

        <SettingsDisclosure variant="inset" title="Connection details">
          <Field label="Name">
            <Input
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={preset.name}
            />
          </Field>
          {!isSelfHostedMode ? (
            <Field
              label="Server address"
              description={
                preset.local
                  ? "Runs on this device."
                  : "The URL where this MCP server is available."
              }
            >
              <Input
                value={cloudUrl}
                onChange={(e) => {
                  setCloudUrl(e.target.value);
                  if (preset.auth.kind === "oauth") setAuthorized(false);
                }}
                placeholder={preset.url}
              />
            </Field>
          ) : null}
        </SettingsDisclosure>
        {preset.auth.kind === "none" ? (
          <Field
            label="Before you connect"
            description={`${preset.name} runs on this device and needs no sign-in. Start it, then test the connection.`}
          >
            <a
              href={preset.docsUrl}
              target="_blank"
              rel="noreferrer"
              className="w-fit rounded-xs text-small text-tertiary underline decoration-separator underline-offset-2 hover:text-secondary"
            >
              How to turn it on
            </a>
          </Field>
        ) : preset.auth.kind === "apiKey" ? (
          <Field
            label={
              <span className="inline-flex items-center gap-1.5">
                {isSelfHostedMode
                  ? (selfHostedOption?.selfHostedKeyLabel ?? preset.auth.keyLabel)
                  : (selfHostedOption?.cloudKeyLabel ?? preset.auth.keyLabel)}
                <ServiceAccessHint name={preset.name} />
              </span>
            }
            description={
              hasKeyForDraft
                ? "Saved encrypted on this device. Paste a new key to replace it."
                : hasKey
                  ? "Enter the API key for this server address. Saving replaces the key stored for the previous address."
                  : "Stored encrypted on this device, never in the app configuration."
            }
          >
            <div className="flex flex-col gap-1.5">
              <Input
                type="password"
                value={key}
                onChange={(e) => setKey(e.target.value)}
                placeholder={
                  hasKeyForDraft
                    ? "••••••••  (saved — paste to replace)"
                    : isSelfHostedMode
                      ? (selfHostedOption?.selfHostedKeyPlaceholder ?? "Paste your API key")
                      : (selfHostedOption?.cloudKeyPlaceholder ?? "Paste your API key")
                }
                autoComplete="off"
              />
              <a
                href={
                  isSelfHostedMode && selfHostedOption?.selfHostedKeyHelpUrl
                    ? selfHostedOption.selfHostedKeyHelpUrl
                    : preset.auth.keyHelpUrl
                }
                target="_blank"
                rel="noreferrer"
                className="w-fit text-small text-tertiary underline decoration-separator underline-offset-2 hover:text-secondary"
              >
                {isSelfHostedMode && selfHostedOption?.selfHostedKeyHelpLabel
                  ? selfHostedOption.selfHostedKeyHelpLabel
                  : `Get a key from ${preset.name}`}
              </a>
              {hasKeyForDraft ? (
                <Button
                  size="small"
                  variant="transparent"
                  className="w-fit"
                  disabled={saving || testing}
                  onClick={() => void clearKey()}
                >
                  Remove saved key
                </Button>
              ) : null}
            </div>
          </Field>
        ) : (
          <Field
            label={
              <span className="inline-flex items-center gap-1.5">
                Authentication
                <ServiceAccessHint name={preset.name} />
              </span>
            }
            description={
              authorizing
                ? "Finish signing in in your browser, or cancel."
                : needsSignIn
                  ? `Your ${preset.name} sign-in expired or was revoked. Sign in again to reconnect.`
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
              disabled={saving || testing || toggling || !available || !effectiveUrl}
              onAuthorize={() => void handleAuthorize()}
              onCancel={() => void cancelSignIn()}
              onSignOut={() => void handleSignOut()}
            />
          </Field>
        )}

        <Field label="Test">
          <div className="flex items-center gap-2">
            <Button
              size="small"
              variant="filled"
              onClick={handleTest}
              disabled={
                saving ||
                testing ||
                authorizing ||
                toggling ||
                !available ||
                !name.trim() ||
                !effectiveUrl ||
                !credentialReady
              }
            >
              {testing ? "Connecting…" : "Test connection"}
            </Button>
            {credentialReady && preset.auth.kind !== "none" ? (
              <Badge>Credentials saved</Badge>
            ) : null}
          </div>
        </Field>
      </FieldSet>

      {connectionError ? (
        <Text as="p" variant="small" color="red" role="alert" className="mt-3">
          {connectionError}
        </Text>
      ) : null}
      <Text variant="small" color="tertiary" className="mt-2 block">
        Learn more in the{" "}
        <a
          href={activeDocsUrl}
          target="_blank"
          rel="noreferrer"
          className="underline decoration-separator underline-offset-2 hover:text-secondary"
        >
          {preset.name} docs
        </a>
        .
      </Text>
    </Dialog>
  );
}

/** The service behind a connector receives what its tools send. */
function ServiceAccessHint({ name }: { name: string }) {
  return (
    <InfoHint topic={`what ${name} receives`}>
      {name} receives the requests made with its tools. Review its account permissions when you sign
      in.
    </InfoHint>
  );
}

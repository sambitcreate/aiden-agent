import { remoteDeviceTypeLabel } from "../../lib/remote-connection-status";
import { useAppCapabilities } from "../../lib/app-capabilities";
import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import QRCode from "qrcode";
import {
  CheckCircle2,
  ChevronDown,
  Folder,
  Loader2,
  Network,
  Plus,
  RefreshCw,
  Smartphone,
  Trash2,
  TriangleAlert,
} from "lucide-react";
import {
  AlertDialog,
  Badge,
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
  SettingsDisclosure,
  Switch,
  RadioChoiceCard,
  RadioGroup,
  Text,
  toast,
} from "../ui";
import { BotPageSkeleton } from "../../main/bots/bot-page-shell";
import { CopyButton } from "../copy-button";
import { InfoHint } from "../ui-info-hint";
import { AcceptConnectionRequestsField } from "./remote-connection-requests-field";
import { aidenRemoteApi } from "../../lib/ipc-remote";
import { queryKeys } from "../../lib/queries";
import { useAidenRemoteSettings } from "../../lib/queries-remote";
import type {
  AidenRemoteConnectionMode,
  AidenRemoteDeviceView,
  AidenRemotePairingBootstrapView,
  AidenRemoteSettingsSnapshot,
  AidenRemoteStatusView,
  AidenRemoteTailscaleTakeoverReviewView,
} from "../../shared/aiden-remote";
import { isAidenRemoteTlsEndpointFailure } from "../../shared/aiden-remote";
import {
  localComputerNoun,
  thisComputerLabel,
  type LocalComputerNoun,
} from "../../shared/computer-noun";
import {
  groupRemoteDevices,
  remoteConnectionSummary,
  type RemoteDeviceGroups,
} from "../../lib/remote-connection-status";
import {
  effectiveRemotePairingLifecycle,
  evaluateRemotePairingLifecycle,
  remotePairingPresentation,
} from "../../lib/remote-pairing-lifecycle";

const FRIENDLY_DATE_FORMATTER = new Intl.DateTimeFormat(undefined, {
  dateStyle: "medium",
  timeStyle: "short",
});

function friendlyDate(timestamp: number): string {
  return FRIENDLY_DATE_FORMATTER.format(new Date(timestamp));
}

function pairingVerificationCode(pairing: AidenRemotePairingBootstrapView): string {
  return pairing.serverSpkiSha256.slice(-9, -1).toUpperCase();
}

type TailscaleRouteAttention = "healthy" | "blocking" | "conflict";

/** Exhaustive over the route-state union so a new state cannot silently skip attention. */
const TAILSCALE_ROUTE_ATTENTION: Record<
  AidenRemoteStatusView["tailscaleRouteState"],
  TailscaleRouteAttention
> = {
  available: "healthy",
  owned: "healthy",
  unavailable: "blocking",
  other_aiden_live: "conflict",
  other_aiden_stale: "conflict",
  unrelated_conflict: "conflict",
  funnel_conflict: "conflict",
  reconciliation_required: "conflict",
};

function pairingTransportChoices(hostLabel: LocalComputerNoun) {
  return [
    ["tailscale", "Tailscale", `Away from home · Uses Tailscale on your ${hostLabel} and phone.`],
    ["lan", "Local Network", "On the same Wi-Fi · No Tailscale needed."],
  ] as const;
}

function connectionModeLabel(mode: AidenRemoteConnectionMode): string {
  switch (mode) {
    case "lan":
      return "Local Network";
    case "tailscale":
      return "Tailscale";
    case "both":
      return "Local Network + Tailscale";
  }
}

function tailscaleRouteCopy(
  status: AidenRemoteSettingsSnapshot["status"],
  hostLabel: LocalComputerNoun,
): {
  badge: string;
  description: string;
} {
  switch (status.tailscaleRouteState) {
    case "owned": {
      if (status.tailscaleErrorCode === "not_connected") {
        return {
          badge: "Configured",
          description:
            "This profile owns the route, but Tailscale is signed out. Sign in to make it reachable.",
        };
      }
      if (status.tailscaleErrorCode === "https_unavailable") {
        return {
          badge: "Configured",
          description:
            "This profile owns the route, but HTTPS is not available for this Tailscale name.",
        };
      }
      return {
        badge: status.enabled ? "Connected" : "Configured",
        description: "This Aiden profile owns the mobile route.",
      };
    }
    case "available":
      if (status.tailscaleErrorCode === "permission_denied") {
        return {
          badge: "Permission needed",
          description:
            "Run `sudo tailscale set --operator=$USER` in a terminal, then connect again.",
        };
      }
      return {
        badge: "Available",
        description: `The Aiden mobile route is available on this ${hostLabel}.`,
      };
    case "other_aiden_live":
      return {
        badge: "In use",
        description: `Another running Aiden profile owns this ${hostLabel}’s mobile route. Stop or disconnect it before connecting here.`,
      };
    case "other_aiden_stale":
      return {
        badge: "Previous route found",
        description:
          "A previous Aiden profile left this route behind. Review it before taking over.",
      };
    case "unrelated_conflict":
      return {
        badge: "Path unavailable",
        description:
          "The Aiden path has an unrecognized Serve configuration. Aiden will not replace it.",
      };
    case "funnel_conflict":
      return {
        badge: "Funnel conflict",
        description:
          "Tailscale Funnel is enabled on this HTTPS listener. Disable Funnel yourself before connecting Aiden.",
      };
    case "reconciliation_required":
      return {
        badge: "Verification needed",
        description:
          "Tailscale did not confirm the last route update. Verify its exact result before continuing.",
      };
    case "unavailable":
      return {
        badge:
          status.tailscaleErrorCode === "not_installed" || !status.tailscaleInstalled
            ? "Tailscale not found"
            : status.tailscaleErrorCode === "not_connected"
              ? "Sign in required"
              : status.tailscaleErrorCode === "https_unavailable"
                ? "HTTPS unavailable"
                : status.tailscaleErrorCode === "permission_denied"
                  ? "Permission needed"
                  : "Unavailable",
        description:
          status.tailscaleErrorCode === "not_installed" || !status.tailscaleInstalled
            ? "Install Tailscale to use this connection method."
            : status.tailscaleErrorCode === "not_connected"
              ? "Open Tailscale and sign in before connecting Aiden’s mobile route."
              : status.tailscaleErrorCode === "https_unavailable"
                ? "Enable HTTPS for this Tailscale device name, then try again."
                : status.tailscaleErrorCode === "permission_denied"
                  ? "Run `sudo tailscale set --operator=$USER` in a terminal, then connect again."
                  : "Aiden couldn’t safely inspect the current Tailscale Serve configuration.",
      };
  }
}

function friendlyTailscaleError(error: unknown, hostLabel: LocalComputerNoun): string {
  const message = (error instanceof Error ? error.message : "")
    .replace(/^Error invoking remote method ['"][^'"]+['"]:\s*/iu, "")
    .replace(/^Error:\s*/iu, "");
  if (message.includes("tailscale_route_live"))
    return "Another Aiden profile is active on this route. Nothing was changed.";
  if (
    message.includes("tailscale_takeover_changed") ||
    message.includes("tailscale_takeover_expired")
  )
    return "The route changed or this review expired. Review it again before taking over.";
  if (message.includes("tailscale_funnel_conflict"))
    return "Tailscale Funnel is using this listener. Aiden did not change it.";
  if (message.includes("tailscale_route_conflict"))
    return "This Serve path is already in use. Aiden did not change it.";
  if (message.includes("tailscale_ownership_commit_failed"))
    return "Aiden restored the previous route because it couldn’t save ownership.";
  if (message.includes("tailscale_route_recovery_failed"))
    return "Aiden couldn’t verify route recovery. Check Tailscale Serve before trying again.";
  if (message.includes("tailscale_route_outcome_unknown"))
    return "Tailscale reported an uncertain route update. Aiden did not save ownership; inspect Serve before retrying.";
  if (message.includes("tailscale_reconciliation_conflict"))
    return "The route changed after the uncertain update. Aiden left it untouched; inspect Tailscale Serve.";
  if (message.includes("tailscale_reconciliation_unhealthy"))
    return "The route exists but this Aiden service did not answer its health check. Nothing was claimed.";
  if (message.includes("tailscale_reconciliation_required"))
    return "Verify the previous Tailscale update before starting another route change.";
  if (message.includes("tailscale_not_installed"))
    return `Install Tailscale on this ${hostLabel} and your phone, then sign in to the same private network. You can also choose Local Network.`;
  if (message.includes("tailscale_not_connected"))
    return "Open Tailscale and sign in before connecting Aiden.";
  if (message.includes("tailscale_https_unavailable"))
    return "Enable HTTPS for this Tailscale device name before connecting Aiden.";
  if (message.includes("tailscale_permission_denied"))
    return "On Linux, allow your user to manage Tailscale once with: sudo tailscale set --operator=$USER";
  if (message.includes("tailscale_route_busy"))
    return `Another Aiden profile is updating this ${hostLabel}’s mobile route. Wait a moment and try again.`;
  return message && !message.startsWith("tailscale_")
    ? message
    : "Aiden couldn’t safely update the Tailscale route.";
}

function SettingsDeviceRow({
  device,
  state,
  onRevoke,
  highlighted = false,
}: {
  device: AidenRemoteDeviceView;
  state: keyof RemoteDeviceGroups;
  onRevoke?: () => void;
  highlighted?: boolean;
}) {
  const timestamp =
    state === "previous" ? (device.revokedAt ?? device.lastSeenAt) : device.lastSeenAt;
  return (
    <div
      data-remote-device-id={device.id}
      tabIndex={-1}
      className={`relative flex items-center gap-3 p-4 outline-none transition-colors after:absolute after:inset-x-4 after:bottom-0 after:h-px after:bg-separator last:after:hidden ${highlighted ? "bg-list-selection" : ""}`}
    >
      <Smartphone className="size-4 shrink-0 text-secondary" />
      <div className="min-w-0 flex-1">
        <Text variant="small-strong" truncate className="block">
          {device.name}
        </Text>
        <Text variant="small" color="secondary" className="block">
          {remoteDeviceTypeLabel(device.type)} ·{" "}
          {state === "pending"
            ? "Finishing connection"
            : `${state === "previous" ? "Removed" : "Last seen"} ${friendlyDate(timestamp)}`}
        </Text>
      </div>
      {state === "active" ? <Badge color="green">Active</Badge> : null}
      {state === "pending" ? <Badge color="blue">Finishing</Badge> : null}
      {state === "inactive" ? <Badge>Inactive</Badge> : null}
      {state === "previous" ? <Badge>Previous</Badge> : null}
      {onRevoke ? (
        <Button size="small" variant="transparent" onClick={onRevoke}>
          Remove access
        </Button>
      ) : null}
    </div>
  );
}

export function RemoteAccessSettings() {
  const capabilities = useAppCapabilities();
  const hostLabel = localComputerNoun(capabilities.platform);
  const tailscaleError = (error: unknown) => friendlyTailscaleError(error, hostLabel);
  const queryClient = useQueryClient();
  const settingsQuery = useAidenRemoteSettings(true);
  const [setupTransport, setSetupTransport] = React.useState<"lan" | "tailscale" | null>(null);
  const [setupReview, setSetupReview] = React.useState<{
    transport: "lan" | "tailscale";
    instanceId: string;
    enabled: boolean;
    connectionMode: AidenRemoteConnectionMode;
  } | null>(null);
  const [setupError, setSetupError] = React.useState<string | null>(null);
  const [busy, setBusy] = React.useState<string | null>(null);
  const [pairing, setPairing] = React.useState<AidenRemotePairingBootstrapView | null>(null);
  const completedPairingDeviceId = React.useRef<string | null>(null);
  const pairingRef = React.useRef<AidenRemotePairingBootstrapView | null>(null);
  const mounted = React.useRef(false);
  const pairingRequestGeneration = React.useRef(0);
  const observedPairingSession = React.useRef<string | null>(null);
  const [highlightedDeviceId, setHighlightedDeviceId] = React.useState<string | null>(null);
  const [pairingQr, setPairingQr] = React.useState<string | null>(null);
  const [pairingSeconds, setPairingSeconds] = React.useState(0);
  const [revokeDevice, setRevokeDevice] = React.useState<AidenRemoteDeviceView | null>(null);
  const [removeRootId, setRemoveRootId] = React.useState<string | null>(null);
  const [takeoverReview, setTakeoverReview] =
    React.useState<AidenRemoteTailscaleTakeoverReviewView | null>(null);
  const [movePortReview, setMovePortReview] = React.useState(false);
  const [displayNameDraft, setDisplayNameDraft] = React.useState("");

  React.useEffect(
    () =>
      aidenRemoteApi.onChanged(() => {
        void queryClient.invalidateQueries({ queryKey: queryKeys.aidenRemote });
      }),
    [queryClient],
  );

  React.useEffect(() => {
    if (settingsQuery.data?.displayName) {
      setDisplayNameDraft(settingsQuery.data.displayName);
    }
  }, [settingsQuery.data?.displayName]);

  React.useEffect(() => {
    if (settingsQuery.data?.status.tailscaleRouteState !== "other_aiden_stale") {
      setTakeoverReview(null);
    }
  }, [settingsQuery.data?.status.tailscaleRouteState]);

  React.useEffect(() => {
    if (!pairing) {
      setPairingQr(null);
      setPairingSeconds(0);
      return;
    }
    let current = true;
    void QRCode.toDataURL(pairing.qrPayload, {
      errorCorrectionLevel: "M",
      margin: 2,
      width: 512,
      color: { dark: "#000000", light: "#ffffff" },
    })
      .then((url) => current && setPairingQr(url))
      .catch(() => {
        if (current) toast.error("Aiden couldn't draw the pairing code.");
      });
    const updateRemaining = () => {
      setPairingSeconds(
        Math.max(0, Math.ceil((Date.parse(pairing.expiresAt) - Date.now()) / 1_000)),
      );
    };
    updateRemaining();
    const interval = window.setInterval(updateRemaining, 1_000);
    return () => {
      current = false;
      window.clearInterval(interval);
    };
  }, [pairing]);

  React.useEffect(() => {
    pairingRef.current = pairing;
  }, [pairing]);

  React.useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      pairingRequestGeneration.current += 1;
      const current = pairingRef.current;
      if (current)
        void aidenRemoteApi.closePairing(current.pairingSessionId).catch(() => undefined);
    };
  }, []);

  const pairingLifecycle = React.useMemo(
    () =>
      pairing && settingsQuery.data
        ? evaluateRemotePairingLifecycle({
            pairingSessionId: pairing.pairingSessionId,
            status: settingsQuery.data.pairing,
            devices: settingsQuery.data.devices,
          })
        : { state: "unrelated" as const },
    [pairing, settingsQuery.data],
  );

  React.useEffect(() => {
    if (!pairing || !settingsQuery.data) return;
    if (settingsQuery.data.pairing?.sessionId === pairing.pairingSessionId) {
      observedPairingSession.current = pairing.pairingSessionId;
    } else if (
      observedPairingSession.current === pairing.pairingSessionId &&
      settingsQuery.data.pairing?.sessionId !== pairing.pairingSessionId &&
      busy !== "closingPairing"
    ) {
      setPairing(null);
      toast.error(
        settingsQuery.data.pairing
          ? "This pairing code was replaced by a newer pairing window."
          : `This pairing window was closed on this ${hostLabel}.`,
      );
      return;
    }
    if (pairingLifecycle.state === "cancelled") {
      setPairing(null);
      void aidenRemoteApi.closePairing(pairing.pairingSessionId).catch(() => undefined);
      toast.error("Pairing was cancelled because this device was revoked.");
      return;
    }
    if (pairingLifecycle.state !== "connected") return;
    const connected = pairingLifecycle.device;
    if (completedPairingDeviceId.current === connected.id) return;
    completedPairingDeviceId.current = connected.id;
    setBusy("closingPairing");
    void aidenRemoteApi
      .closePairing(pairing.pairingSessionId)
      .then(() => {
        setPairing(null);
        setHighlightedDeviceId(connected.id);
        toast.success(`${connected.name} connected.`);
        window.requestAnimationFrame(() => {
          const row = document.querySelector<HTMLElement>(
            `[data-remote-device-id="${connected.id}"]`,
          );
          row?.scrollIntoView({ block: "nearest" });
          row?.focus({ preventScroll: true });
        });
        window.setTimeout(() => setHighlightedDeviceId(null), 3_000);
      })
      .catch(() => {
        toast.error("The device connected, but Aiden couldn't close the pairing window.");
      })
      .finally(() => setBusy(null));
  }, [busy, hostLabel, pairing, pairingLifecycle, settingsQuery.data]);

  const commit = React.useCallback(
    (next: AidenRemoteSettingsSnapshot) => {
      queryClient.setQueryData(queryKeys.aidenRemote, next);
    },
    [queryClient],
  );

  const mutate = async (
    operation: string,
    action: () => Promise<AidenRemoteSettingsSnapshot>,
    errorMessage?: (error: unknown) => string,
  ): Promise<boolean> => {
    if (busy) return false;
    setBusy(operation);
    try {
      commit(await action());
      return true;
    } catch (error) {
      toast.error(
        errorMessage
          ? errorMessage(error)
          : error instanceof Error
            ? error.message
            : "Remote Access couldn't be updated.",
      );
      await queryClient.invalidateQueries({ queryKey: queryKeys.aidenRemote });
      return false;
    } finally {
      setBusy(null);
    }
  };

  const beginPairing = async (
    transport: "lan" | "tailscale",
    review?: NonNullable<typeof setupReview>,
  ): Promise<boolean> => {
    if (busy) return false;
    setSetupError(null);
    setBusy("pairing");
    const requestGeneration = ++pairingRequestGeneration.current;
    try {
      completedPairingDeviceId.current = null;
      observedPairingSession.current = null;
      const nextPairing = review
        ? await aidenRemoteApi.setupPairing(transport, review)
        : await aidenRemoteApi.beginPairing(transport);
      if (isAidenRemoteTlsEndpointFailure(nextPairing)) {
        if (mounted.current && pairingRequestGeneration.current === requestGeneration) {
          toast.error(nextPairing.message);
        }
        return false;
      }
      if (!mounted.current || pairingRequestGeneration.current !== requestGeneration) {
        await aidenRemoteApi.closePairing(nextPairing.pairingSessionId).catch(() => undefined);
        return false;
      }
      observedPairingSession.current = nextPairing.pairingSessionId;
      queryClient.setQueryData<AidenRemoteSettingsSnapshot>(queryKeys.aidenRemote, (current) =>
        current
          ? {
              ...current,
              pairing: {
                sessionId: nextPairing.pairingSessionId,
                state: "awaiting_scan",
              },
            }
          : current,
      );
      setPairing(nextPairing);
      await queryClient.invalidateQueries({ queryKey: queryKeys.aidenRemote });
      return true;
    } catch (error) {
      if (mounted.current && pairingRequestGeneration.current === requestGeneration) {
        const message = tailscaleError(error);
        setSetupError(message);
        toast.error(message);
        await queryClient.invalidateQueries({ queryKey: queryKeys.aidenRemote });
      }
      return false;
    } finally {
      if (mounted.current && pairingRequestGeneration.current === requestGeneration) {
        setBusy(null);
      }
    }
  };

  const reviewTailscaleTakeover = async () => {
    if (busy) return;
    setBusy("tailscaleReview");
    try {
      setTakeoverReview(await aidenRemoteApi.reviewTailscaleTakeover());
    } catch (error) {
      toast.error(tailscaleError(error));
      await queryClient.invalidateQueries({ queryKey: queryKeys.aidenRemote });
    } finally {
      setBusy(null);
    }
  };

  const confirmTailscaleTakeover = async () => {
    if (!takeoverReview || busy) return;
    setBusy("tailscaleTakeover");
    try {
      commit(await aidenRemoteApi.takeOverTailscale(takeoverReview.token));
      setTakeoverReview(null);
      toast.success("This Aiden profile now owns the mobile route.");
    } catch (error) {
      toast.error(tailscaleError(error));
      setTakeoverReview(null);
      await queryClient.invalidateQueries({ queryKey: queryKeys.aidenRemote });
    } finally {
      setBusy(null);
    }
  };

  const closePairing = async (open: boolean) => {
    if (open) return;
    const current = pairing;
    if (!current || busy) return;
    setBusy("closingPairing");
    try {
      await aidenRemoteApi.closePairing(current.pairingSessionId);
      setPairing(null);
    } catch {
      toast.error("Aiden couldn't close this pairing window.");
    } finally {
      setBusy(null);
    }
  };

  if (settingsQuery.isLoading) {
    return <BotPageSkeleton label="Checking Remote Access" groups={[2, 2]} />;
  }

  if (!settingsQuery.data) {
    return (
      <Callout color="red" role="alert">
        <Text variant="strong">Remote Access is unavailable</Text>
        <Text variant="small" color="secondary">
          {settingsQuery.error instanceof Error
            ? settingsQuery.error.message
            : "Aiden couldn't read its remote settings."}
        </Text>
      </Callout>
    );
  }

  const snapshot = settingsQuery.data;
  const { status } = snapshot;
  const transportAllowsLan = status.connectionMode === "lan" || status.connectionMode === "both";
  const transportAllowsTailscale =
    status.connectionMode === "tailscale" || status.connectionMode === "both";
  const groups = groupRemoteDevices(snapshot.devices, { serviceRunning: status.running });
  const tailscalePresentation = tailscaleRouteCopy(status, hostLabel);
  const effectivePairingLifecycle = effectiveRemotePairingLifecycle(
    pairingLifecycle,
    pairingSeconds,
  );
  const pairingPresentation = remotePairingPresentation(effectivePairingLifecycle, pairingSeconds);
  const pairingTransport = pairing?.endpoint.includes(".ts.net/") ? "tailscale" : "lan";
  const canPairLan = transportAllowsLan && status.running;
  const canPairTailscale =
    status.enabled && status.running && transportAllowsTailscale && status.tailscaleConnected;
  const availablePairingTransports = [
    ...(canPairLan ? (["lan"] as const) : []),
    ...(canPairTailscale ? (["tailscale"] as const) : []),
  ];
  const summary = remoteConnectionSummary({
    enabled: status.enabled,
    running: status.running,
    error: status.error,
    activeDeviceCount: groups.active.length,
  });
  const localServiceOnly = status.running && transportAllowsTailscale && !status.tailscaleConnected;
  const connectionSummary = localServiceOnly
    ? `Local ready · ${tailscalePresentation.badge}`
    : status.running
      ? "Ready"
      : summary;
  const technicalStatus = localServiceOnly
    ? "Local service ready"
    : status.running
      ? "Ready"
      : summary;

  const selectedTransport =
    setupTransport ?? (status.connectionMode === "tailscale" ? "tailscale" : "lan");
  const selectedReady = selectedTransport === "lan" ? canPairLan : canPairTailscale;
  const hasPairedDevice = groups.active.length > 0 || groups.inactive.length > 0;
  const tailscaleRouteAttention = TAILSCALE_ROUTE_ATTENTION[status.tailscaleRouteState];
  const tailscaleNeedsAttention =
    status.enabled &&
    transportAllowsTailscale &&
    (tailscaleRouteAttention === "conflict" ||
      (status.connectionMode === "tailscale" &&
        (tailscaleRouteAttention === "blocking" || status.tailscaleErrorCode !== undefined)));
  const technicalNeedsAttention =
    status.errorCode === "remote_port_in_use" || tailscaleNeedsAttention;
  const technicalBadge =
    status.errorCode === "remote_port_in_use" ? (
      <Badge color="red">Port in use</Badge>
    ) : tailscaleNeedsAttention ? (
      <Badge
        color={
          status.tailscaleRouteState === "funnel_conflict" ||
          status.tailscaleRouteState === "unrelated_conflict"
            ? "red"
            : "warning"
        }
      >
        Needs attention
      </Badge>
    ) : undefined;
  const openSetupReview = (transport: "lan" | "tailscale") => {
    setSetupError(null);
    setSetupReview({
      transport,
      instanceId: snapshot.instanceId,
      enabled: status.enabled,
      connectionMode: status.connectionMode,
    });
  };
  const refreshSetupReview = (next: AidenRemoteSettingsSnapshot) => {
    setSetupReview((current) => {
      if (!current) return current;
      const allowsLan =
        next.status.connectionMode === "lan" || next.status.connectionMode === "both";
      const allowsTailscale =
        next.status.connectionMode === "tailscale" || next.status.connectionMode === "both";
      const transport =
        current.transport === "lan"
          ? allowsLan
            ? "lan"
            : "tailscale"
          : allowsTailscale
            ? "tailscale"
            : "lan";
      return {
        transport,
        instanceId: next.instanceId,
        enabled: next.status.enabled,
        connectionMode: next.status.connectionMode,
      };
    });
  };

  return (
    <>
      <FieldSet title={thisComputerLabel(capabilities.platform)}>
        <Field
          label={thisComputerLabel(capabilities.platform)}
          hint={
            <InfoHint topic="Remote Access security">
              Aiden On The Go uses only the capabilities and folders approved on this {hostLabel}.
              Provider keys never leave Aiden.
            </InfoHint>
          }
          description="Connect Aiden On The Go while Aiden is running."
        >
          <div className="flex items-center justify-end gap-2">
            {busy === "enabled" ? (
              <Loader2 className="size-4 text-secondary motion-safe:animate-spin" />
            ) : null}
            <Badge color={status.running ? "green" : status.error ? "red" : undefined}>
              {summary}
            </Badge>
            <Switch
              checked={status.enabled}
              onCheckedChange={(enabled) =>
                void mutate("enabled", () => aidenRemoteApi.setEnabled(enabled))
              }
              disabled={busy !== null}
              aria-label="Enable Aiden Remote Access"
              data-live-guard="you"
            />
          </div>
        </Field>
        <Field label="Connection method" description="Choose Local Network, Tailscale, or both.">
          <Select
            value={status.connectionMode}
            onValueChange={(value) =>
              void mutate("mode", () =>
                aidenRemoteApi.setConnectionMode(value as AidenRemoteConnectionMode),
              )
            }
            disabled={busy !== null}
          >
            <SelectTrigger size="small" aria-label="Remote Access connection mode">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="lan">Local Network</SelectItem>
              <SelectItem value="tailscale">Tailscale</SelectItem>
              <SelectItem value="both">Local Network + Tailscale</SelectItem>
            </SelectContent>
          </Select>
        </Field>
        {status.acceptPairingRequests !== undefined ? (
          <AcceptConnectionRequestsField
            accept={status.acceptPairingRequests}
            hostLabel={hostLabel}
            busy={busy === "pairingRequests"}
            disabled={busy !== null}
            onChange={(accept) =>
              void mutate("pairingRequests", () => aidenRemoteApi.setAcceptPairingRequests(accept))
            }
          />
        ) : null}
        {status.error ? (
          <div className="flex items-start gap-2 px-4 py-3 text-small text-status-red" role="alert">
            <TriangleAlert className="mt-0.5 size-4 shrink-0" />
            <span>{status.error}</span>
          </div>
        ) : null}
      </FieldSet>

      {!hasPairedDevice ? (
        <FieldSet title="Phone setup">
          <Field
            label="1. Connect your phone"
            orientation="vertical"
            description={`Use your ${capabilities.bots ? "Bots and workspaces" : "workspaces"} from your phone or tablet while Aiden runs on this ${hostLabel}.`}
          >
            <div className="flex flex-col gap-3">
              <RadioGroup
                value={selectedTransport}
                onValueChange={(value) => {
                  setSetupTransport(value as "lan" | "tailscale");
                  setSetupError(null);
                }}
                className="grid gap-2"
                aria-label="Where will you use Aiden?"
                disabled={busy !== null}
              >
                {pairingTransportChoices(hostLabel).map(([value, title, description]) => (
                  <RadioChoiceCard
                    key={value}
                    value={value}
                    title={title}
                    description={description}
                  />
                ))}
              </RadioGroup>
              <Button
                size="small"
                className="self-start"
                variant="accent"
                disabled={busy !== null}
                onClick={() => {
                  if (selectedReady) {
                    void beginPairing(selectedTransport);
                    return;
                  }
                  openSetupReview(selectedTransport);
                }}
              >
                {busy === "pairing" ? (
                  <Loader2 className="motion-safe:animate-spin" />
                ) : (
                  <Smartphone />
                )}
                {busy === "pairing" ? "Preparing connection…" : "Connect a device"}
              </Button>
              {setupError && setupReview === null ? (
                <Callout color="red" role="alert">
                  {setupError}
                </Callout>
              ) : null}
            </div>
          </Field>
          <Field
            label="2. Scan to finish"
            description="Aiden prepares the connection and shows a one-time code. Scan it in Aiden On The Go, or enter the setup code instead."
            orientation="vertical"
          >
            <Text variant="small" color="secondary">
              Keep Aiden running on your {hostLabel}. You can remove a device’s access below.
            </Text>
          </Field>
        </FieldSet>
      ) : null}

      <FieldSet
        title="Mobile devices"
        action={
          hasPairedDevice ? (
            availablePairingTransports.length > 1 ? (
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button size="small" variant="accent" disabled={busy !== null}>
                    {busy === "pairing" ? (
                      <Loader2 className="motion-safe:animate-spin" />
                    ) : (
                      <Plus />
                    )}
                    Add device <ChevronDown />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  <DropdownMenuItem onSelect={() => void beginPairing("lan")}>
                    <Network /> Local Network
                  </DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => void beginPairing("tailscale")}>
                    <Network /> Tailscale
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            ) : (
              <Button
                size="small"
                variant="accent"
                disabled={busy !== null}
                onClick={() => {
                  const [transport] = availablePairingTransports;
                  if (transport) {
                    void beginPairing(transport);
                    return;
                  }
                  openSetupReview(selectedTransport);
                }}
              >
                {busy === "pairing" ? <Loader2 className="motion-safe:animate-spin" /> : <Plus />}
                Add device
              </Button>
            )
          ) : undefined
        }
      >
        {groups.active.length === 0 &&
        groups.pending.length === 0 &&
        groups.inactive.length === 0 ? (
          <div className="p-4 text-small text-secondary">
            No devices are paired with this {hostLabel}.
          </div>
        ) : (
          <>
            {groups.active.map((device) => (
              <SettingsDeviceRow
                key={device.id}
                device={device}
                state="active"
                highlighted={highlightedDeviceId === device.id}
                onRevoke={() => setRevokeDevice(device)}
              />
            ))}
            {groups.pending.map((device) => (
              <SettingsDeviceRow
                key={device.id}
                device={device}
                state="pending"
                highlighted={highlightedDeviceId === device.id}
                onRevoke={() => setRevokeDevice(device)}
              />
            ))}
            {groups.inactive.map((device) => (
              <SettingsDeviceRow
                key={device.id}
                device={device}
                state="inactive"
                highlighted={highlightedDeviceId === device.id}
                onRevoke={() => setRevokeDevice(device)}
              />
            ))}
          </>
        )}
        {groups.previous.length > 0 ? (
          <details className="group relative before:pointer-events-none before:absolute before:inset-x-4 before:top-0 before:h-px before:bg-separator">
            <summary className="flex cursor-default list-none items-center justify-between px-4 py-3 text-small-strong text-secondary outline-none hover:bg-list-hover focus-visible:bg-list-selection [&::-webkit-details-marker]:hidden">
              <span>Previous connections</span>
              <span className="flex items-center gap-2 tabular-nums text-tertiary">
                {groups.previous.length}
                <ChevronDown className="size-4 transition-transform duration-(--motion-duration) ease-standard group-open:rotate-180 motion-reduce:transition-none" />
              </span>
            </summary>
            {groups.previous.map((device) => (
              <SettingsDeviceRow key={device.id} device={device} state="previous" />
            ))}
          </details>
        ) : null}
      </FieldSet>

      <SettingsDisclosure title="Computer identity" summary={snapshot.displayName}>
        <Field
          label="Computer name"
          description={`Shown on paired devices. Identity remains ${snapshot.instanceId.slice(-6)}.`}
        >
          <form
            className="flex w-full max-w-sm items-center justify-end gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              void mutate("displayName", () => aidenRemoteApi.setDisplayName(displayNameDraft));
            }}
          >
            <Input
              value={displayNameDraft}
              onChange={(event) => setDisplayNameDraft(event.target.value)}
              maxLength={80}
              aria-label="Computer display name"
              disabled={busy !== null}
            />
            <Button
              size="small"
              type="submit"
              disabled={
                busy !== null ||
                displayNameDraft.trim().length === 0 ||
                displayNameDraft.trim() === snapshot.displayName
              }
            >
              {busy === "displayName" ? <Loader2 className="motion-safe:animate-spin" /> : null}
              Save
            </Button>
          </form>
        </Field>
      </SettingsDisclosure>

      <SettingsDisclosure
        title="Technical details"
        summary={`${connectionModeLabel(status.connectionMode)} · ${connectionSummary}`}
        badge={technicalBadge}
        defaultOpen={technicalNeedsAttention}
        followDefaultOpen
      >
        <Field
          label="Local service"
          description={`Private API port ${status.lanPort}. Aiden keeps this port stable after a successful start.`}
          orientation="vertical"
        >
          <Callout aria-live="polite" color={status.error ? "red" : undefined}>
            <div className="flex items-center gap-2">
              {status.running ? (
                <CheckCircle2 className="size-4 text-status-green" />
              ) : status.error ? (
                <TriangleAlert className="size-4 text-status-red" />
              ) : (
                <Network className="size-4 text-tertiary" />
              )}
              <Text variant="small-strong">{technicalStatus}</Text>
            </div>
            {status.lanEndpoint ? (
              <Text as="p" variant="small" color="secondary" className="mt-1 break-all">
                Local: {status.lanEndpoint}
              </Text>
            ) : null}
            {status.tailscaleEndpoint ? (
              <Text as="p" variant="small" color="secondary" className="mt-1 break-all">
                Tailscale: {status.tailscaleEndpoint}
              </Text>
            ) : null}
            {status.errorCode === "remote_port_in_use" ? (
              <div className="mt-1 flex flex-wrap items-end justify-between gap-3">
                <Text as="p" variant="small" color="secondary" className="min-w-0 flex-1">
                  Another local Aiden profile is using this saved endpoint. Stop that profile and
                  try again, or explicitly move this profile; Aiden will never move a saved mobile
                  connection silently.
                </Text>
                <Button
                  size="small"
                  variant="filled"
                  disabled={busy !== null}
                  onClick={() => setMovePortReview(true)}
                >
                  Use another port
                </Button>
              </div>
            ) : null}
          </Callout>
        </Field>
        {transportAllowsTailscale ? (
          <Field
            label="Tailscale Serve"
            description="Aiden inspects the existing Serve configuration first, never enables Funnel, and never resets unrelated routes."
            orientation="vertical"
          >
            <Callout>
              <code className="block overflow-x-auto whitespace-pre-wrap break-all font-mono text-small text-secondary">
                {status.tailscaleRoutePreview ?? "Preparing the loopback route…"}
              </code>
              <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
                <div className="min-w-0 flex-1">
                  <Badge color={status.tailscaleConnected ? "green" : undefined}>
                    {tailscalePresentation.badge}
                  </Badge>
                  <Text as="p" variant="small" color="secondary" className="mt-1">
                    {tailscalePresentation.description}
                  </Text>
                </div>
                {status.tailscaleRouteState === "owned" ? (
                  <Button
                    size="small"
                    variant="filled"
                    disabled={!status.enabled || busy !== null}
                    onClick={() =>
                      void mutate("tailscale", aidenRemoteApi.disconnectTailscale, tailscaleError)
                    }
                  >
                    {busy === "tailscale" ? (
                      <Loader2 className="motion-safe:animate-spin" />
                    ) : (
                      <Network />
                    )}
                    Disconnect
                  </Button>
                ) : status.tailscaleRouteState === "available" ? (
                  <Button
                    size="small"
                    variant="accent"
                    disabled={!status.enabled || busy !== null || !status.tailscaleInstalled}
                    onClick={() =>
                      void mutate("tailscale", aidenRemoteApi.connectTailscale, tailscaleError)
                    }
                  >
                    {busy === "tailscale" ? (
                      <Loader2 className="motion-safe:animate-spin" />
                    ) : (
                      <Network />
                    )}
                    Connect
                  </Button>
                ) : status.tailscaleRouteState === "other_aiden_stale" ? (
                  <Button
                    size="small"
                    variant="accent"
                    disabled={!status.enabled || busy !== null}
                    onClick={() => void reviewTailscaleTakeover()}
                  >
                    {busy === "tailscaleReview" ? (
                      <Loader2 className="motion-safe:animate-spin" />
                    ) : (
                      <TriangleAlert />
                    )}
                    Review takeover
                  </Button>
                ) : status.tailscaleRouteState === "reconciliation_required" ? (
                  <Button
                    size="small"
                    variant="accent"
                    disabled={!status.enabled || busy !== null}
                    onClick={() =>
                      void mutate("tailscale", aidenRemoteApi.reconcileTailscale, tailscaleError)
                    }
                  >
                    {busy === "tailscale" ? (
                      <Loader2 className="motion-safe:animate-spin" />
                    ) : (
                      <RefreshCw />
                    )}
                    Verify update
                  </Button>
                ) : null}
              </div>
            </Callout>
          </Field>
        ) : null}
      </SettingsDisclosure>

      <SettingsDisclosure
        title="Workspace access"
        summary={
          snapshot.approvedRoots.length === 0
            ? "No folders approved"
            : `${snapshot.approvedRoots.length} approved folder${snapshot.approvedRoots.length === 1 ? "" : "s"}`
        }
      >
        <Field
          label="Approved folders"
          description="Paired devices can explore only these roots. Hidden and system folders remain excluded. Roots cannot overlap."
        >
          <div className="flex justify-end @max-[540px]:justify-start">
            <Button
              size="small"
              disabled={busy !== null}
              onClick={() => void mutate("addRoot", aidenRemoteApi.addApprovedRoot)}
            >
              {busy === "addRoot" ? <Loader2 className="motion-safe:animate-spin" /> : <Plus />} Add
              folder
            </Button>
          </div>
        </Field>
        {snapshot.approvedRoots.length === 0 ? (
          <div className="p-4 text-small text-secondary">
            No folders are approved for remote browsing.
          </div>
        ) : (
          snapshot.approvedRoots.map((root) => (
            <div
              key={root.id}
              className="relative flex items-center gap-3 p-4 after:absolute after:inset-x-4 after:bottom-0 after:h-px after:bg-separator last:after:hidden"
            >
              <Folder className="size-4 shrink-0 text-secondary" />
              <div className="min-w-0 flex-1">
                <Text variant="small-strong" truncate className="block">
                  {root.label}
                </Text>
                <Text
                  variant="small"
                  color="secondary"
                  truncate
                  className="block"
                  title={root.folderPath}
                >
                  {root.folderPath}
                </Text>
              </div>
              <Button
                iconOnly
                size="small"
                variant="transparent"
                aria-label={`Remove ${root.label}`}
                onClick={() => setRemoveRootId(root.id)}
              >
                <Trash2 />
              </Button>
            </div>
          ))
        )}
      </SettingsDisclosure>

      <Dialog
        open={setupReview !== null}
        onOpenChange={(open) => {
          if (!open && !busy) setSetupReview(null);
        }}
        title={`Connect your phone to this ${hostLabel}?`}
        description={
          setupReview?.transport === "tailscale"
            ? "Aiden will turn on phone access, prepare its private connection through Tailscale, and show a one-time code."
            : `Aiden will turn on phone access over your local network and show a one-time code. Your phone and ${hostLabel} need to be on the same network.`
        }
        confirmLabel={busy === "pairing" ? "Preparing connection…" : "Enable and show code"}
        busy={busy !== null}
        dismissDisabled={busy !== null}
        onConfirm={async () => {
          if (!setupReview) return;
          if (await beginPairing(setupReview.transport, setupReview)) {
            setSetupReview(null);
            return;
          }
          const latest = queryClient.getQueryData<AidenRemoteSettingsSnapshot>(
            queryKeys.aidenRemote,
          );
          if (latest) refreshSetupReview(latest);
        }}
      >
        {setupReview && transportAllowsLan && transportAllowsTailscale ? (
          <div className="mb-3 flex flex-col gap-1.5">
            <Text variant="small-strong" id="remote-setup-transport-label">
              Connection method
            </Text>
            <RadioGroup
              orientation="vertical"
              aria-labelledby="remote-setup-transport-label"
              value={setupReview.transport}
              onValueChange={(value) => {
                setSetupError(null);
                setSetupReview((current) =>
                  current ? { ...current, transport: value as "lan" | "tailscale" } : current,
                );
              }}
              className="gap-2"
              disabled={busy !== null}
            >
              {pairingTransportChoices(hostLabel).map(([value, title, description]) => (
                <RadioChoiceCard
                  key={value}
                  value={value}
                  title={title}
                  description={description}
                />
              ))}
            </RadioGroup>
          </div>
        ) : null}
        <Text as="p" variant="small" color="secondary">
          Paired devices can use the workspaces and capabilities this {hostLabel} allows. Your AI
          keys stay on this {hostLabel}; requests still go to the AI service you choose.
        </Text>
        <Text as="p" variant="small" color="secondary" className="mt-3">
          Keep Aiden running. Remove a device’s access here at any time. Closing the code window
          stops pairing; phone access stays on until you turn it off.
        </Text>
        <details className="mt-3 text-small">
          <summary className="rounded-xs">Review folder browsing access</summary>
          <Text as="p" variant="small" color="secondary" className="mt-2">
            {snapshot.approvedRoots.length
              ? snapshot.approvedRoots.map((root) => root.label).join(", ")
              : "No additional folders approved for browsing."}{" "}
            Existing permitted workspaces{capabilities.bots ? " and Bot access" : ""} stay
            unchanged.
          </Text>
        </details>
        {setupError ? (
          <Callout color="red" role="alert" className="mt-3">
            {setupError}
          </Callout>
        ) : null}
      </Dialog>

      <Dialog
        open={pairing !== null}
        onOpenChange={(open) => void closePairing(open)}
        title="Pair Aiden On The Go"
        description={
          effectivePairingLifecycle.state === "finishing"
            ? "The code was accepted. Keep Aiden On The Go open while it finishes connecting."
            : effectivePairingLifecycle.state === "failed"
              ? "This one-time code was consumed, but Aiden couldn't create the connection. Close and try again."
              : effectivePairingLifecycle.state === "expired"
                ? "This one-time code expired. Create a new code to continue."
                : "Scan the QR or enter the one-time setup code in Aiden On The Go. Do not share either one."
        }
        confirmHidden
        busy={busy === "closingPairing"}
      >
        {pairing ? (
          <div className="flex flex-col items-center gap-3 text-center">
            {pairingQr ? (
              <div className="relative size-64 max-w-full">
                <img
                  src={pairingQr}
                  alt={
                    pairingPresentation.qrDisabled
                      ? "Consumed Aiden pairing QR code"
                      : "One-time Aiden pairing QR code"
                  }
                  className={`size-64 max-w-full rounded-card ${pairingPresentation.qrDisabled ? "opacity-30" : ""}`}
                />
                {effectivePairingLifecycle.state === "finishing" ? (
                  <div
                    className="absolute inset-0 flex flex-col items-center justify-center gap-3"
                    role="status"
                    aria-live="polite"
                  >
                    <Loader2 className="size-8 text-accent-text motion-safe:animate-spin" />
                    <Text variant="strong">Finishing connection</Text>
                  </div>
                ) : null}
              </div>
            ) : (
              <div className="flex size-64 items-center justify-center rounded-card bg-well">
                <Loader2 className="motion-safe:animate-spin" />
              </div>
            )}
            <Badge color={pairingPresentation.tone}>{pairingPresentation.badge}</Badge>
            <div className="w-full rounded-control bg-well px-4 py-3 text-left">
              <Text variant="small" color="secondary" className="block">
                {pairingTransport === "tailscale"
                  ? "Private Tailscale address"
                  : "Nearby computer address"}
              </Text>
              <div className="mt-1 flex items-center justify-between gap-3">
                <code className="min-w-0 break-all font-mono text-small text-primary">
                  {pairing.endpoint}
                </code>
                <CopyButton text={pairing.endpoint} label="Copy computer address" />
              </div>
            </div>
            <div
              className={`w-full rounded-control bg-well px-4 py-3 text-left ${pairingPresentation.qrDisabled ? "opacity-50" : ""}`}
              aria-label="Manual pairing setup code"
              aria-disabled={pairingPresentation.qrDisabled}
            >
              <div className="flex items-center justify-between gap-3">
                <div className="min-w-0">
                  <Text variant="small" color="secondary" className="block">
                    Enter this code instead
                  </Text>
                  <code
                    className={`mt-1 block break-all font-mono text-heading2 font-semibold tracking-wider text-primary ${pairingPresentation.qrDisabled ? "select-none" : "select-all"}`}
                  >
                    {pairingPresentation.qrDisabled ? "Code unavailable" : pairing.manualCode}
                  </code>
                </div>
                {!pairingPresentation.qrDisabled ? (
                  <CopyButton text={pairing.manualCode} label="Copy setup code" />
                ) : null}
              </div>
              <Text variant="small" color="secondary" className="mt-2 block">
                {pairingTransport === "tailscale"
                  ? "Enter this private address and the setup code on your phone or tablet."
                  : `Select this discovered ${hostLabel}, then enter the setup code on your phone or tablet.`}
              </Text>
            </div>
            <Text variant="small" color="secondary" role="status" aria-live="polite">
              Certificate check {pairingVerificationCode(pairing)} ·{" "}
              {pairingPresentation.qrDisabled ? (
                pairingPresentation.badge
              ) : (
                <>
                  Expires in{" "}
                  <span className="inline-block min-w-[3ch] text-right tabular-nums">
                    {pairingSeconds}
                  </span>{" "}
                  seconds
                </>
              )}
              .
            </Text>
            {effectivePairingLifecycle.state === "expired" ||
            effectivePairingLifecycle.state === "failed" ? (
              <Button
                size="small"
                variant="accent"
                disabled={busy !== null}
                onClick={() => void beginPairing(pairingTransport)}
              >
                <RefreshCw /> Create new code
              </Button>
            ) : null}
          </div>
        ) : null}
      </Dialog>

      <AlertDialog
        open={movePortReview}
        onOpenChange={setMovePortReview}
        title="Move this Remote Access endpoint?"
        description={`Aiden will choose an available private port and keep your device credentials. Previously paired devices may need to discover this ${hostLabel} again on the local network. If this profile owns a Tailscale Serve route, disconnect that route first.`}
        confirmLabel="Use Another Port"
        busy={busy === "movePort"}
        keepOpenOnConfirm
        onConfirm={async () => {
          if (await mutate("movePort", aidenRemoteApi.moveToAvailablePort)) {
            setMovePortReview(false);
          }
        }}
      />

      <AlertDialog
        open={takeoverReview !== null}
        onOpenChange={(open) => !open && setTakeoverReview(null)}
        title="Take over Aiden’s mobile route?"
        description="The previous Aiden target did not answer two bounded health checks. Aiden will replace only /api/aiden/v1, preserve every other Serve handler, and leave Funnel unchanged. Local Network access is unaffected."
        confirmLabel="Take Over"
        busy={busy === "tailscaleTakeover"}
        keepOpenOnConfirm
        onConfirm={confirmTailscaleTakeover}
      />

      <AlertDialog
        open={revokeDevice !== null}
        onOpenChange={(open) => !open && setRevokeDevice(null)}
        title="Remove this device’s access?"
        description={
          revokeDevice
            ? `“${revokeDevice.name}” will immediately lose Remote Access. Pair it again to restore access.`
            : undefined
        }
        confirmLabel="Remove access"
        confirmVariant="destructive"
        busy={busy === "revoke"}
        keepOpenOnConfirm
        onConfirm={async () => {
          if (!revokeDevice) return;
          await mutate("revoke", () => aidenRemoteApi.revokeDevice(revokeDevice.id));
          setRevokeDevice(null);
        }}
      />

      <AlertDialog
        open={removeRootId !== null}
        onOpenChange={(open) => !open && setRemoveRootId(null)}
        title="Remove this approved folder?"
        description="Paired devices will no longer be able to explore or add workspaces from this root. Existing Aiden workspaces are unchanged."
        confirmLabel="Remove"
        confirmVariant="destructive"
        busy={busy === "removeRoot"}
        keepOpenOnConfirm
        onConfirm={async () => {
          if (!removeRootId) return;
          await mutate("removeRoot", () => aidenRemoteApi.removeApprovedRoot(removeRootId));
          setRemoveRootId(null);
        }}
      />
    </>
  );
}

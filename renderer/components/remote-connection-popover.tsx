import * as React from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Smartphone } from "lucide-react";
import { Button } from "./ui-core";
import { Popover, PopoverTrigger } from "./ui-overlays";
import { useAppCapabilities } from "../lib/app-capabilities";
import { aidenRemoteApi } from "../lib/ipc-remote";
import { useAidenRemoteSettings } from "../lib/queries-remote";
import { queryKeys } from "../lib/query-keys";
import { groupRemoteDevices, remoteConnectionSummary } from "../lib/remote-connection-status";

const LazyRemoteConnectionPopoverBody = React.lazy(() =>
  import("./remote-connection-popover-body").then((module) => ({
    default: module.RemoteConnectionPopoverBody,
  })),
);

export function RemoteConnectionPopover({
  settingsBlockedReason,
  onManage,
}: {
  settingsBlockedReason?: string;
  onManage: () => void;
}) {
  const queryClient = useQueryClient();
  const [open, setOpen] = React.useState(false);
  const settings = useAidenRemoteSettings(open);
  const { platform } = useAppCapabilities();

  React.useEffect(
    () =>
      aidenRemoteApi.onChanged(() => {
        void queryClient.invalidateQueries({ queryKey: queryKeys.aidenRemote });
      }),
    [queryClient],
  );

  const snapshot = settings.data;
  const groups = snapshot
    ? groupRemoteDevices(snapshot.devices, { serviceRunning: snapshot.status.running })
    : { active: [], pending: [], inactive: [], previous: [] };
  const summary = snapshot
    ? remoteConnectionSummary({
        enabled: snapshot.status.enabled,
        running: snapshot.status.running,
        error: snapshot.status.error,
        activeDeviceCount: groups.active.length,
      })
    : settings.isLoading
      ? "Checking"
      : "Unavailable";
  const statusTone =
    snapshot?.status.error || (snapshot?.status.enabled && !snapshot.status.running)
      ? "bg-red"
      : groups.active.length > 0
        ? "bg-green"
        : snapshot?.status.running
          ? "bg-accent"
          : "bg-tertiary";

  const manage = () => {
    setOpen(false);
    onManage();
  };

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          iconOnly
          size="large"
          variant="transparent"
          aria-label={`Device connections · ${summary}`}
          title="Device connections"
          className="relative size-9"
        >
          <Smartphone />
          <span
            aria-hidden="true"
            className={`absolute bottom-1 right-1 size-2 rounded-pill ring-2 ring-sidebar ${statusTone}`}
          />
        </Button>
      </PopoverTrigger>
      {open ? (
        <React.Suspense fallback={null}>
          <LazyRemoteConnectionPopoverBody
            summary={summary}
            statusTone={statusTone}
            snapshot={snapshot}
            isLoading={settings.isLoading}
            groups={groups}
            platform={platform}
            settingsBlockedReason={settingsBlockedReason}
            onManage={manage}
          />
        </React.Suspense>
      ) : null}
    </Popover>
  );
}

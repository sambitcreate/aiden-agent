import { ChevronDown, Laptop, Smartphone, Tablet } from "lucide-react";
import { remoteDeviceTypeLabel, type RemoteDeviceGroups } from "../lib/remote-connection-status";
import type { AidenRemoteDeviceView, AidenRemoteSettingsSnapshot } from "../shared/aiden-remote";
import { localComputerNoun } from "../shared/computer-noun";
import { Button, Text } from "./ui-core";
import { PopoverContent } from "./ui-overlays";

function relativeSeen(timestamp: number, now = Date.now()): string {
  const elapsed = Math.max(0, now - timestamp);
  if (elapsed < 60_000) return "Just now";
  const minutes = Math.floor(elapsed / 60_000);
  if (minutes < 60) return `${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} hr${hours === 1 ? "" : "s"} ago`;
  const days = Math.floor(hours / 24);
  return `${days} day${days === 1 ? "" : "s"} ago`;
}

export function DeviceRow({
  device,
  state,
}: {
  device: AidenRemoteDeviceView;
  state: keyof RemoteDeviceGroups;
}) {
  const Icon =
    device.type === "mac" || device.type === "linux"
      ? Laptop
      : device.type === "ipad"
        ? Tablet
        : Smartphone;
  const timestamp =
    state === "previous" ? (device.revokedAt ?? device.lastSeenAt) : device.lastSeenAt;
  const detail =
    state === "previous"
      ? `Removed ${relativeSeen(timestamp)}`
      : state === "pending"
        ? "Finishing connection"
        : `Last seen ${relativeSeen(timestamp)}`;

  return (
    <div className="flex min-w-0 items-center gap-2.5 rounded-lg px-3 py-1.5">
      <Icon className="size-4 shrink-0 text-secondary" aria-hidden="true" />
      <div className="min-w-0 flex-1">
        <Text variant="small-strong" truncate className="block">
          {device.name}
        </Text>
        <Text
          variant="small"
          color="secondary"
          truncate
          className="block"
          title={
            state === "pending"
              ? "Waiting for the first authenticated connection"
              : new Date(timestamp).toLocaleString()
          }
        >
          {remoteDeviceTypeLabel(device.type)} · {detail}
        </Text>
      </div>
      <span
        aria-hidden="true"
        className={
          state === "active" ? "size-2 rounded-full bg-green" : "size-2 rounded-full bg-tertiary"
        }
      />
    </div>
  );
}

function DeviceGroup({
  label,
  devices,
  state,
}: {
  label: string;
  devices: AidenRemoteDeviceView[];
  state: keyof RemoteDeviceGroups;
}) {
  if (devices.length === 0) return null;
  return (
    <section aria-label={label}>
      <div className="flex items-center justify-between px-2 pb-1 pt-2 text-small-strong text-tertiary">
        <span>{label}</span>
        <span>{devices.length}</span>
      </div>
      {devices.map((device) => (
        <DeviceRow key={device.id} device={device} state={state} />
      ))}
    </section>
  );
}

export function RemoteConnectionPopoverBody({
  summary,
  statusTone,
  snapshot,
  isLoading,
  groups,
  platform,
  settingsBlockedReason,
  onManage,
}: {
  summary: string;
  statusTone: string;
  snapshot: AidenRemoteSettingsSnapshot | undefined;
  isLoading: boolean;
  groups: RemoteDeviceGroups;
  platform: string | null | undefined;
  settingsBlockedReason?: string;
  onManage: () => void;
}) {
  return (
    <PopoverContent
      side="top"
      align="end"
      sideOffset={8}
      collisionPadding={{ top: 8, right: 8, bottom: 8, left: 14 }}
      className="w-80 p-0"
    >
      <div className="border-b border-separator px-5 py-3">
        <div className="flex items-start justify-between gap-3">
          <div>
            <Text variant="strong">Device connections</Text>
            <Text as="p" variant="small" color="secondary" className="mt-0.5">
              {summary}
            </Text>
          </div>
          <span
            className={`mt-1.5 size-2.5 shrink-0 rounded-pill ${statusTone}`}
            aria-hidden="true"
          />
        </div>
        {snapshot?.status.error ? (
          <Text as="p" variant="small" color="red" className="mt-2">
            {snapshot.status.error}
          </Text>
        ) : null}
      </div>

      <div className="max-h-72 overflow-y-auto px-2 py-2">
        {isLoading ? (
          <p className="px-3 py-3 text-small text-secondary">Checking device connections…</p>
        ) : !snapshot ? (
          <p className="px-3 py-3 text-small text-secondary">Connection status is unavailable.</p>
        ) : snapshot.devices.length === 0 ? (
          <p className="px-3 py-3 text-small text-secondary">
            No devices have been paired with this {localComputerNoun(platform)}.
          </p>
        ) : (
          <>
            <DeviceGroup label="Recently active" devices={groups.active} state="active" />
            <DeviceGroup label="Finishing" devices={groups.pending} state="pending" />
            <DeviceGroup label="Inactive" devices={groups.inactive} state="inactive" />
            {groups.previous.length > 0 ? (
              <details className="group mt-1">
                <summary className="flex cursor-default list-none items-center justify-between rounded-menu px-2 py-2 text-small-strong text-tertiary outline-none hover:bg-list-hover focus-visible:bg-list-selection [&::-webkit-details-marker]:hidden">
                  <span>Previous</span>
                  <span className="flex items-center gap-1.5">
                    {groups.previous.length}
                    <ChevronDown className="size-3.5 transition-transform duration-(--motion-duration) ease-standard group-open:rotate-180" />
                  </span>
                </summary>
                {groups.previous.map((device) => (
                  <DeviceRow key={device.id} device={device} state="previous" />
                ))}
              </details>
            ) : null}
          </>
        )}
      </div>

      <div className="border-t border-separator px-3 py-2.5">
        <Button
          variant="transparent"
          className="w-full justify-start"
          disabled={Boolean(settingsBlockedReason)}
          title={settingsBlockedReason}
          onClick={onManage}
        >
          <Smartphone /> Add or manage connections
        </Button>
      </div>
    </PopoverContent>
  );
}

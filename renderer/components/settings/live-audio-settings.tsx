import * as React from "react";
import { playLiveConnectionCue } from "../../lib/dictation-sounds";
import {
  readLiveAudioDevices,
  saveLiveAudioDevices,
  type LiveAudioDevices,
} from "../../lib/live-audio-devices";
import {
  Badge,
  Button,
  Callout,
  Field,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  SettingsDisclosure,
  Text,
  Tooltip,
} from "../ui";

import { useAppCapabilities } from "../../lib/app-capabilities";
import { localComputerNoun } from "../../shared/computer-noun";

const GENERIC_DEVICE_IDS = ["default", "communications"];

function identifiableAudioDevice(device: MediaDeviceInfo): boolean {
  return (
    (device.kind === "audioinput" || device.kind === "audiooutput") &&
    Boolean(device.deviceId) &&
    !GENERIC_DEVICE_IDS.includes(device.deviceId)
  );
}

function describeAudioDevice(
  direction: "input" | "output",
  selectedId: string,
  devices: MediaDeviceInfo[] | null,
): { label: string; missing: boolean; available: MediaDeviceInfo[] } {
  if (devices === null) {
    return {
      available: [],
      missing: false,
      label: selectedId === "default" ? "System default" : "Checking device…",
    };
  }
  // Without microphone permission, Chromium hides every device ID. Treat that as
  // unknown rather than claiming a saved selection is unavailable.
  if (!devices.some(identifiableAudioDevice)) {
    return {
      available: [],
      missing: false,
      label: selectedId === "default" ? "System default" : "Saved device",
    };
  }
  const available = devices.filter(
    (device) => device.kind === `audio${direction}` && identifiableAudioDevice(device),
  );
  const missing =
    selectedId !== "default" && !available.some((device) => device.deviceId === selectedId);
  const selectedIndex = available.findIndex((device) => device.deviceId === selectedId);
  const label =
    selectedId === "default"
      ? "System default"
      : missing
        ? "Selected device unavailable"
        : available[selectedIndex].label ||
          `${direction === "input" ? "Microphone" : "Speaker"} ${selectedIndex + 1}`;
  return { label, missing, available };
}

// Extend the existing quiet settings rows; routing is local to Live and session-scoped.
export function LiveAudioDeviceFields({
  value,
  devices,
  onChange,
  outputSupported = true,
}: {
  value: LiveAudioDevices;
  devices: MediaDeviceInfo[] | null;
  onChange: (next: LiveAudioDevices) => void;
  outputSupported?: boolean;
}): React.ReactElement {
  return (
    <>
      {(["input", "output"] as const).map((direction) => {
        const described = describeAudioDevice(direction, value[direction], devices);
        const { missing, available } = described;
        const selectedLabel =
          direction === "output" && !outputSupported && value[direction] !== "default"
            ? "System default only"
            : described.label;
        return (
          <Field
            key={direction}
            label={direction === "input" ? "Input device" : "Output device"}
            description={
              direction === "input"
                ? "Microphone used for your voice."
                : "Speaker used for replies and start/stop sounds."
            }
          >
            <Select
              value={value[direction]}
              onValueChange={(id) => onChange({ ...value, [direction]: id })}
            >
              <Tooltip content={selectedLabel}>
                <SelectTrigger
                  size="small"
                  className="live-audio-device-select w-56 max-w-full"
                  aria-label={direction === "input" ? "Live input device" : "Live output device"}
                >
                  <SelectValue>{selectedLabel}</SelectValue>
                </SelectTrigger>
              </Tooltip>
              <SelectContent>
                <SelectItem value="default">System default</SelectItem>
                {missing && (
                  <SelectItem value={value[direction]} disabled>
                    Selected device unavailable
                  </SelectItem>
                )}
                {available.map((device, index) => (
                  <SelectItem
                    key={device.deviceId}
                    value={device.deviceId}
                    disabled={direction === "output" && !outputSupported}
                  >
                    {device.label ||
                      `${direction === "input" ? "Microphone" : "Speaker"} ${index + 1}`}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
        );
      })}
    </>
  );
}

export function LiveAudioSettings(): React.ReactElement {
  const { platform } = useAppCapabilities();
  const [value, setValue] = React.useState(readLiveAudioDevices);
  const [devices, setDevices] = React.useState<MediaDeviceInfo[] | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [testing, setTesting] = React.useState(false);
  const mounted = React.useRef(false);
  const refreshGeneration = React.useRef(0);
  const outputSupported =
    typeof AudioContext !== "undefined" && "setSinkId" in AudioContext.prototype;
  const refresh = React.useCallback(async () => {
    const generation = ++refreshGeneration.current;
    try {
      const next = await navigator.mediaDevices.enumerateDevices();
      if (mounted.current && generation === refreshGeneration.current) {
        setDevices(next);
        setError(null);
      }
    } catch {
      if (mounted.current && generation === refreshGeneration.current) {
        setDevices((current) => current ?? []);
        setError("Could not list audio devices. Check microphone permission, then refresh.");
      }
    }
  }, []);
  React.useEffect(() => {
    mounted.current = true;
    void refresh();
    navigator.mediaDevices?.addEventListener("devicechange", refresh);
    return () => {
      mounted.current = false;
      refreshGeneration.current += 1;
      navigator.mediaDevices?.removeEventListener("devicechange", refresh);
    };
  }, [refresh]);
  const change = (next: LiveAudioDevices) => {
    try {
      saveLiveAudioDevices(next);
      setValue(next);
      setError(null);
    } catch {
      setError("Could not save the audio device selection. Try again.");
    }
  };
  const testOutput = async () => {
    setTesting(true);
    setError(null);
    try {
      await playLiveConnectionCue("connected", value.output);
    } catch {
      if (mounted.current)
        setError("Could not play the test sound. Reconnect your speaker or choose System default.");
    } finally {
      if (mounted.current) setTesting(false);
    }
  };
  const inputInfo = describeAudioDevice("input", value.input, devices);
  const outputInfo = describeAudioDevice("output", value.output, devices);
  const outputUnsupported = !outputSupported && value.output !== "default";
  const deviceListLimited = devices !== null && !devices.some(identifiableAudioDevice);
  const hasIssue = Boolean(error) || outputUnsupported || inputInfo.missing || outputInfo.missing;
  const audioSummary = `Input: ${inputInfo.label} · Output: ${outputUnsupported ? "System default only" : outputInfo.label}`;

  return (
    <>
      <SettingsDisclosure
        title="Audio devices"
        summary={audioSummary}
        badge={hasIssue ? <Badge color="red">Needs attention</Badge> : undefined}
        defaultOpen={hasIssue}
      >
        <LiveAudioDeviceFields
          value={value}
          devices={devices}
          onChange={change}
          outputSupported={outputSupported}
        />
        <Field
          label="Check audio"
          description={`Saved on this ${localComputerNoun(platform)}. Changes apply the next time you start Live. Allow microphone access to see available device names.`}
        >
          <div className="flex flex-wrap gap-2">
            <Button size="small" variant="filled" onClick={() => void refresh()}>
              Refresh devices
            </Button>
            <Button
              size="small"
              variant="filled"
              disabled={testing}
              onClick={() => void testOutput()}
            >
              {testing ? "Playing…" : "Test speaker"}
            </Button>
          </div>
        </Field>
        {!outputSupported && (
          <Text as="p" variant="small" color="secondary" className="px-4 pb-3">
            This runtime supports system-default output only.
          </Text>
        )}
        {deviceListLimited && !error && (
          <Text as="p" variant="small" color="secondary" className="px-4 pb-3">
            Device names aren’t available. Allow microphone access, then refresh to check the saved
            devices.
          </Text>
        )}
      </SettingsDisclosure>
      {error && (
        <Callout color="red" role="alert" className="mb-7">
          <Text variant="small" color="status-red">
            {error}
          </Text>
        </Callout>
      )}
    </>
  );
}

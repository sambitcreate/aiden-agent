// Linux only: how a finished dictation reaches the focused app, and which
// keystroke tool main found on PATH to send it.

import * as React from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Field,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Text,
  toast,
} from "../ui";
import { dictationApi, settingsApi } from "../../lib/ipc";
import { queryKeys, useSettings } from "../../lib/queries";
import {
  DICTATION_LINUX_PASTE_METHODS,
  isDictationLinuxPasteMethod,
  resolveDictationLinuxPasteMethod,
  type DictationLinuxPasteMethod,
} from "../../shared/dictation-preferences";
import { parseLinuxPasteStatus, type LinuxPasteStatus } from "../../shared/dictation-linux-paste";

export const LINUX_PASTE_STATUS_QUERY_KEY = ["dictationLinuxPasteStatus"] as const;

const METHOD_LABEL: Record<DictationLinuxPasteMethod, string> = {
  auto: "Ctrl+V",
  "ctrl-shift-v": "Ctrl+Shift+V",
  "shift-insert": "Shift+Insert",
  "super-v": "Super+V",
  type: "Type the text",
  copy: "Copy only",
};

const METHOD_DESCRIPTION: Record<DictationLinuxPasteMethod, string> = {
  auto: "Puts the transcript on the clipboard, presses Ctrl+V, then puts your previous clipboard text back.",
  "ctrl-shift-v": "Like Ctrl+V, for terminals that paste with Ctrl+Shift+V.",
  "shift-insert": "Presses Shift+Insert, which many terminals read from the primary selection.",
  "super-v":
    "Puts the transcript on the clipboard, presses Super+V (Omarchy universal paste), then puts your previous clipboard text back.",
  type: "Types the transcript key by key and leaves the clipboard alone. Slower, and some characters may not type.",
  copy: "Only copies the transcript. Paste it yourself with Ctrl+V.",
};

const SESSION_LABEL: Record<LinuxPasteStatus["session"], string> = {
  x11: "X11",
  wayland: "Wayland",
  unknown: "unknown",
};

function toolDescription(status: LinuxPasteStatus | null | undefined, loading: boolean): string {
  if (loading) return "Looking for a keystroke tool on PATH.";
  if (!status)
    return "Aiden couldn’t check for keystroke tools. Transcripts are copied when pasting fails.";
  const session = `${SESSION_LABEL[status.session]} session`;
  if (status.tool) {
    return `Found ${status.installed.join(", ")} for this ${session}. If a tool fails, Aiden tries the next, then copies the transcript.`;
  }
  const uinputOnly =
    status.session === "wayland" && status.desktop !== "other"
      ? " GNOME and KDE on Wayland need dotool or ydotool (with ydotoold running)."
      : "";
  return `Install ${status.installHint ?? "ydotool"} to paste automatically on this ${session}; until then transcripts are copied.${uinputOnly}`;
}

export function DictationLinuxPasteSettings() {
  const qc = useQueryClient();
  const settings = useSettings();
  const method = resolveDictationLinuxPasteMethod(settings.data?.dictationLinuxPasteMethod);
  const [busy, setBusy] = React.useState(false);
  const status = useQuery({
    queryKey: LINUX_PASTE_STATUS_QUERY_KEY,
    queryFn: async () => parseLinuxPasteStatus(await dictationApi.linuxPasteStatus()),
  });

  const choose = async (next: DictationLinuxPasteMethod) => {
    setBusy(true);
    try {
      await settingsApi.set({ dictationLinuxPasteMethod: next });
      await qc.invalidateQueries({ queryKey: queryKeys.settings });
    } catch {
      toast.error("Couldn’t change the paste method.");
    } finally {
      setBusy(false);
    }
  };

  const tool = status.data?.tool ?? null;
  return (
    <>
      <Field label="Paste method" description={METHOD_DESCRIPTION[method]}>
        <Select
          value={method}
          onValueChange={(value) => {
            if (!busy && isDictationLinuxPasteMethod(value)) void choose(value);
          }}
        >
          <SelectTrigger
            size="small"
            className="w-44 max-w-full"
            aria-label="Dictation paste method"
            aria-busy={busy}
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {DICTATION_LINUX_PASTE_METHODS.map((choice) => (
              <SelectItem key={choice} value={choice}>
                {METHOD_LABEL[choice]}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </Field>
      {method === "copy" ? null : (
        <Field label="Paste tool" description={toolDescription(status.data, status.isPending)}>
          <Text
            as="p"
            variant="small"
            color="secondary"
            className="text-right @max-[540px]:text-left"
          >
            {status.isPending ? "Checking…" : (tool ?? "None found")}
          </Text>
        </Field>
      )}
    </>
  );
}

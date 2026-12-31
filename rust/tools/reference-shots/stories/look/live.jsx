// Aiden Live's own surfaces for the picture walk: the setup dialog, the ribbon in each state, the
// error card and the screen picker, over one still controller. The `live-*` stops say which.
import * as React from "react";
import {
  AssistantLiveHud,
  AssistantLiveSetupDialog,
  LiveScreenSourcePicker,
} from "../../../../../renderer/components/assistant/assistant-live";
import { idleLiveController } from "../../../../../renderer/components/assistant/assistant-live-test-fixture";
import { LiveRibbon } from "../../../../../renderer/components/assistant/live-ribbon";

const open = { ...idleLiveController, active: true, state: "open", microphoneActive: true };
const none = () => undefined;
const captions = [
  { id: 1, direction: "input", final: true, sealed: true, text: "What is on my plate today?" },
  { id: 2, direction: "output", final: false, sealed: false, text: "Two reviews and the launch checklist. The checklist is due at five." },
];
const ribbon = {
  listening: { live: open, mark: "listening" },
  captions: { live: { ...open, captions, screenActive: true, screenSourceLabel: "Editor" }, mark: "speaking" },
  acting: { live: open, mark: "acting", activity: { kind: "acting", label: "Opening Settings", takeOver: none } },
  approval: {
    live: open,
    mark: "listening",
    activity: { kind: "approval", id: "a", title: "Run npm test", chatTitle: "Plan the launch checklist", voice: true, allow: none, deny: none },
  },
  confirm: {
    live: open,
    mark: "listening",
    activity: { kind: "confirm", id: "c", label: "Delete the chat “Fix login”", confirm: none, cancel: none },
  },
  error: { live: { ...open, error: "The connection to Google was lost." }, mark: "error" },
};
const sources = [
  { id: "screen:0:0", name: "Entire screen", kind: "screen", thumbnail: "" },
  { id: "window:9:0", name: "Editor", kind: "window", thumbnail: "" },
  { id: "window:12:0", name: "Notes", kind: "window", thumbnail: "" },
];
const lacking = {
  ...idleLiveController,
  setupOpen: true,
  setupComplete: false,
  available: false,
  availabilityDetail: "Add a Google API key to use Aiden Live.",
  microphonePermission: "not-determined",
  microphonePermissionDetail: "Aiden asks the first time you start Live.",
  screenShareAvailable: true,
};

export default function Story() {
  const state = (new URLSearchParams(location.search).get("path") ?? "").replace("/#", "");
  if (state === "setup" || state === "setup-lacking") {
    const live = state === "setup" ? { ...idleLiveController, setupOpen: true } : lacking;
    return <AssistantLiveSetupDialog live={live} onOpenSettings={none} />;
  }
  if (state === "picker") return <LiveScreenSourcePicker live={{ screenSourceChoices: sources, pickScreenSource: none }} />;
  if (state === "hud") {
    return (
      <div style={{ position: "fixed", right: 16, bottom: 16 }}>
        <AssistantLiveHud live={{ ...open, active: false, state: "failed", captions, error: "The connection to Google was lost." }} markState="error" />
      </div>
    );
  }
  const { live, mark, activity = null } = ribbon[state];
  return (
    <LiveRibbon
      live={live}
      markState={mark}
      activity={activity}
      preferences={{ voice: "Puck", speed: 1, ribbonColors: "spectrum" }}
      onPreferencesChange={none}
    />
  );
}

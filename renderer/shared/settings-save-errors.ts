// `settings:set` persists before running side effects. When a side effect fails
// the value is already on disk, so the renderer must not roll it back or claim
// the change was not saved. The marker survives Electron's IPC error
// serialization (the message prefix is normalized at the IPC boundary).
const SETTINGS_EFFECTS_FAILURE_MARKER = "AIDEN_SETTINGS_EFFECTS_FAILED:";

export function settingsEffectsFailureError(error: unknown): Error {
  const detail =
    error instanceof Error && error.message.trim()
      ? error.message.trim()
      : typeof error === "string" && error.trim()
        ? error.trim()
        : "Unknown error";
  return new Error(`${SETTINGS_EFFECTS_FAILURE_MARKER} ${detail}`);
}

/** Returns the post-persistence effect failure detail, or null for an ordinary save failure. */
export function settingsEffectsFailureDetail(message: string): string | null {
  const markerIndex = message.indexOf(SETTINGS_EFFECTS_FAILURE_MARKER);
  if (markerIndex < 0) return null;
  return (
    message.slice(markerIndex + SETTINGS_EFFECTS_FAILURE_MARKER.length).trim() || "Unknown error"
  );
}

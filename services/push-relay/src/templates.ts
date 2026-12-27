// Fixed alert copy per push kind. The relay never reads or invents visible
// copy from request payloads — real text arrives only inside `sealed`.

import type { PushAlertKind } from "../../../main/services/push/push-relay-contract.js";

export const ALERT_TEMPLATES: Record<PushAlertKind, { title: string; body: string }> = {
  approval: { title: "Aiden", body: "Needs your approval" },
  question: { title: "Aiden", body: "Has a question for you" },
  completed: { title: "Aiden", body: "Response complete" },
  failed: { title: "Aiden", body: "Response failed" },
  bot_needs_you: { title: "Aiden", body: "A Bot needs you" },
  bot_handoff: { title: "Aiden", body: "A Bot needs you" },
  scheduled_run: { title: "Aiden", body: "Scheduled task finished" },
  test: { title: "Aiden", body: "Test notification" },
};

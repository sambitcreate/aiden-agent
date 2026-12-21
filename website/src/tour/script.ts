export type TourStopId = "morning" | "fix" | "helpers" | "limit" | "phone";

export type TourStop = {
  id: TourStopId;
  time: string;
  label: string;
  title: string;
  story: string;
  hint: string;
};

export const tourStops: readonly TourStop[] = [
  {
    id: "morning",
    time: "8:00",
    label: "Bot routine",
    title: "Your morning brief",
    story:
      "Your Chief of Staff Bot pulls your day together and drafts replies. Before it repeats anything, it asks you first.",
    hint: "Answer the Bot: should it send this brief every weekday?",
  },
  {
    id: "fix",
    time: "10:15",
    label: "Workspace",
    title: "Fix a slow page",
    story:
      "Ask in plain words. This folder is set to Ask first, so Aiden shows you the exact change and waits for your OK.",
    hint: "Send the message, then allow the edit.",
  },
  {
    id: "helpers",
    time: "13:40",
    label: "Helpers",
    title: "Three helpers, one bigger job",
    story:
      "A scout, a planner and a reviewer split the work while you watch. Then Aiden follows the pull request until the checks pass.",
    hint: "When the pull request is open, ask Aiden to follow it.",
  },
  {
    id: "limit",
    time: "16:05",
    label: "Limits",
    title: "A usage limit hits",
    story:
      "You signed in with ChatGPT. When the plan says slow down, Aiden waits for the reset and carries on with the same model.",
    hint: "Wait for the reset, or press Retry now.",
  },
  {
    id: "phone",
    time: "19:30",
    label: "Phone · beta",
    title: "Away from your desk",
    story:
      "A Bot hit its monthly spending cap. Your phone gets the question, and the work keeps running on your own computer.",
    hint: "Open the notification and decide.",
  },
];

export const tourChips = [
  "Find why Settings is slow and fix it",
  "Follow my PR until the checks pass",
  "Every weekday at 8, send me a morning brief",
  "Wait for my limit to reset, don’t switch models",
] as const;

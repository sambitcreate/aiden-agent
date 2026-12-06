// Not a story (no default export): shared model and slider fixtures for models-ui stories,
// matching rust/features/models/tests/golden/main.rs.
import * as React from "react";
import { AgentModelPopover } from "../../../../../renderer/components/agent-model-popover";

export const PROVIDERS = [
  {
    id: "acme",
    kind: "openai",
    label: "Acme Cloud",
    baseUrl: "https://acme.invalid/v1",
    needsKey: false,
    hasKey: true,
    models: ["fast-model", "mid-model", "smart-model", "other-model"],
  },
  {
    id: "local",
    kind: "openai",
    label: "LM Studio",
    baseUrl: "http://127.0.0.1:1234/v1",
    needsKey: false,
    hasKey: false,
    models: ["qwen-coder", "llama-small"],
  },
];

export const SLIDER = {
  stops: [
    { id: "fast", label: "Fast", providerId: "acme", model: "fast-model" },
    { id: "balanced", label: "Balanced", providerId: "acme", model: "mid-model" },
    { id: "smart", label: "Smart", providerId: "acme", model: "smart-model", thinkingLevel: "high" },
  ],
  homeStopId: "balanced",
};

export function AgentPopoverStory() {
  const [selection, setSelection] = React.useState({
    providerId: "acme",
    model: "mid-model",
    thinkingLevel: undefined,
  });
  return (
    <div
      data-reference-story
      className="flex items-end justify-end bg-background p-6"
      style={{ width: 720, height: 560 }}
      data-reduce-motion="true"
    >
      <AgentModelPopover
        providers={PROVIDERS}
        providerId={selection.providerId}
        model={selection.model}
        thinkingLevel={selection.thinkingLevel}
        slider={SLIDER}
        settingsLoaded
        onChange={(providerId, model) => setSelection({ providerId, model, thinkingLevel: undefined })}
        onSelectStop={(providerId, model, thinkingLevel) =>
          setSelection({ providerId, model, thinkingLevel })
        }
        onOpenSettings={() => undefined}
      />
    </div>
  );
}

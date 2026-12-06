// Reference story: a Bot's model picker (rust/features/models/tests/golden `picker-search`);
// the capture opens it and types "model" into the filter.
import * as React from "react";
import { ModelPicker } from "../../../../../renderer/components/model-picker";

const providers = [
  { id: "acme", kind: "openai", label: "Acme Cloud", baseUrl: "https://acme.invalid/v1", needsKey: false, hasKey: true,
    models: ["fast-model", "mid-model", "smart-model", "other-model"] },
  { id: "local", kind: "openai", label: "LM Studio", baseUrl: "http://127.0.0.1:1234/v1", needsKey: false, hasKey: false,
    models: ["qwen-coder", "llama-small"] },
];

export default function Story() {
  const [value, setValue] = React.useState(["acme", "mid-model"]);
  return (
    <div data-reference-story className="flex items-end justify-end bg-background p-6" style={{ width: 720, height: 560 }}>
      <ModelPicker providers={providers} providerId={value[0]} model={value[1]} onChange={(p, m) => setValue([p, m])} />
    </div>
  );
}

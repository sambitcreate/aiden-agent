// Reference story: thinking control hovered/expanded (rust/features/models/tests/golden `thinking-expanded`).
import * as React from "react";
import { ThinkingControl } from "../../../../../renderer/components/thinking-control";

export default function Story() {
  const [level, setLevel] = React.useState("medium");
  return (
    <div data-reference-story className="flex items-end justify-end bg-background" style={{ width: 240, height: 220, padding: 40 }}>
      <ThinkingControl level={level} levels={["off", "low", "medium", "high"]} providerLabel="Acme Cloud" onChange={setLevel} />
    </div>
  );
}

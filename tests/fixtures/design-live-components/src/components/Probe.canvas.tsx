import * as React from "react";

export const meta = {
  title: "Probe",
  width: 260,
  height: 140,
};

export function ExternalFetch() {
  const [state, setState] = React.useState<"pending" | "blocked" | "allowed">("pending");
  React.useEffect(() => {
    fetch("https://example.com/probe")
      .then(() => setState("allowed"))
      .catch(() => setState("blocked"));
  }, []);
  return <div data-testid="fetch-status">{state}</div>;
}

export function ThrowingCard(): React.ReactElement {
  throw new Error("Card crashed intentionally");
}

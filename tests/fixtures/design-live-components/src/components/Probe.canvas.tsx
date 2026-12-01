import * as React from "react";

export const meta = {
  title: "Probe",
  width: 260,
  height: 140,
};

export function ExternalFetch() {
  const [fetchState, setFetchState] = React.useState<"pending" | "blocked" | "allowed">("pending");
  const [imgState, setImgState] = React.useState<"pending" | "blocked" | "allowed">("pending");
  React.useEffect(() => {
    fetch("https://example.com/probe")
      .then(() => setFetchState("allowed"))
      .catch(() => setFetchState("blocked"));
  }, []);
  const state =
    fetchState === "allowed" || imgState === "allowed"
      ? "allowed"
      : fetchState === "blocked" && imgState === "blocked"
        ? "blocked"
        : "pending";
  return (
    <div>
      <div data-testid="fetch-status">{state}</div>
      <img
        src="https://example.com/pixel.png"
        alt=""
        width={1}
        height={1}
        onLoad={() => setImgState("allowed")}
        onError={() => setImgState("blocked")}
      />
    </div>
  );
}

export function ThrowingCard(): React.ReactElement {
  throw new Error("Card crashed intentionally");
}

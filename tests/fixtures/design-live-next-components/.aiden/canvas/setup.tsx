import * as React from "react";

export default function CanvasSetup({ children }: { children: React.ReactNode }) {
  return (
    <div data-next-setup="v1" style={{ padding: 12, fontFamily: "system-ui, sans-serif" }}>
      {children}
    </div>
  );
}

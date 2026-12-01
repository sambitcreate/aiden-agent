import type * as React from "react";

export function CanvasSetup({
  children,
  colorScheme = "light",
}: {
  children: React.ReactNode;
  colorScheme?: "light" | "dark";
}) {
  return (
    <div
      data-setup-wrapper="v1"
      data-color-scheme={colorScheme}
      style={{
        padding: 16,
        fontFamily: "system-ui, -apple-system, sans-serif",
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        minHeight: "100vh",
        boxSizing: "border-box",
        background: colorScheme === "dark" ? "#111827" : "#ffffff",
        color: colorScheme === "dark" ? "#f9fafb" : "#111827",
      }}
    >
      {children}
    </div>
  );
}

export default CanvasSetup;

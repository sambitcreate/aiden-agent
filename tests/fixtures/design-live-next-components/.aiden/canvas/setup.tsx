import * as React from "react";

export default function CanvasSetup({
  children,
  colorScheme = "light",
}: {
  children: React.ReactNode;
  colorScheme?: "light" | "dark";
}) {
  const dark = colorScheme === "dark";
  return (
    <div
      data-next-setup="v1"
      data-color-scheme={colorScheme}
      style={{
        padding: 16,
        minHeight: "100vh",
        boxSizing: "border-box",
        fontFamily: "system-ui, -apple-system, sans-serif",
        background: dark ? "#111827" : "#ffffff",
        color: dark ? "#f9fafb" : "#111827",
      }}
    >
      <style>{`[data-next-setup] a { color: ${dark ? "#93c5fd" : "#2563eb"}; }`}</style>
      {children}
    </div>
  );
}

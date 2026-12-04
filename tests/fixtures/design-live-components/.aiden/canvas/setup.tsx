import type * as React from "react";

const WRAPPER_CSS = `
[data-setup-wrapper][data-color-scheme="dark"] { background: #111827; }
[data-setup-wrapper][data-color-scheme="light"] { background: #dbeafe; }
@media (max-width: 320px) {
  [data-setup-wrapper][data-color-scheme="light"] { background: #fef3c7; }
}
@media (min-width: 321px) and (max-width: 1400px) {
  [data-setup-wrapper][data-color-scheme="light"] { background: #dbeafe; }
}
@media (min-width: 1401px) {
  [data-setup-wrapper][data-color-scheme="light"] { background: #ede9fe; }
}
`;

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
        color: colorScheme === "dark" ? "#f9fafb" : "#111827",
      }}
    >
      <style>{WRAPPER_CSS}</style>
      {children}
    </div>
  );
}

export default CanvasSetup;

import type * as React from "react";

export interface ButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: "primary" | "secondary" | "danger" | "ghost";
  size?: "xs" | "sm" | "md" | "lg";
  loading?: boolean;
}

const STYLES: Record<NonNullable<ButtonProps["variant"]>, React.CSSProperties> = {
  primary: { background: "#2563eb", color: "#ffffff", border: "none" },
  secondary: { background: "#e5e7eb", color: "#111827", border: "none" },
  danger: { background: "#dc2626", color: "#ffffff", border: "none" },
  ghost: { background: "transparent", color: "#111827", border: "1px solid #d1d5db" },
};

const SIZES: Record<NonNullable<ButtonProps["size"]>, React.CSSProperties> = {
  xs: { padding: "4px 8px", fontSize: 12 },
  sm: { padding: "6px 12px", fontSize: 13 },
  md: { padding: "8px 16px", fontSize: 14 },
  lg: { padding: "12px 22px", fontSize: 16 },
};

export function Button({
  variant = "primary",
  size = "md",
  loading = false,
  disabled,
  children,
  style,
  ...rest
}: ButtonProps) {
  return (
    <button
      type="button"
      data-testid="fixture-button"
      data-variant={variant}
      disabled={disabled || loading}
      style={{
        borderRadius: 10,
        fontWeight: 600,
        cursor: disabled || loading ? "not-allowed" : "pointer",
        opacity: disabled || loading ? 0.55 : 1,
        ...STYLES[variant],
        ...SIZES[size],
        ...style,
      }}
      {...rest}
    >
      {loading ? "Working…" : children}
    </button>
  );
}

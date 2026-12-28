import { screenshots, type ScreenshotKey } from "../content";

type ScreenshotProps = {
  name: ScreenshotKey;
  className?: string;
  loading?: "eager" | "lazy";
};

export function Screenshot({ name, className, loading = "lazy" }: ScreenshotProps) {
  const shot = screenshots[name];

  return (
    <img
      className={["app-shot", className].filter(Boolean).join(" ")}
      src={shot.src}
      alt={shot.alt}
      width={shot.width}
      height={shot.height}
      loading={loading}
      fetchPriority={loading === "eager" ? "high" : undefined}
      decoding="async"
    />
  );
}

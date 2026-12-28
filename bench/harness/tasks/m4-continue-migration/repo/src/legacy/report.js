// Old reporting job.
export function reportTarget(cfg) {
  return cfg.get("report.bucket") ?? "reports";
}

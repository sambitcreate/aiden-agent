export function metricsPrefix(cfg) {
  const prefix = cfg.get("metrics.prefix");
  return prefix ? `${prefix}.` : "";
}

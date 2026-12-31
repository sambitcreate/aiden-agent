export function authSettings(cfg) {
  return {
    issuer: cfg.get("auth.issuer"),
    ttl: cfg.get("auth.ttlSeconds") ?? 3600,
  };
}

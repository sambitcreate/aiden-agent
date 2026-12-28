export function cacheOptions(cfg) {
  return { size: cfg.get("cache.size") ?? 100, ttl: cfg.get("cache.ttl") };
}

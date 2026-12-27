cat > src/config.js <<'JS'
export function createConfig(data) {
  const lookup = (path) =>
    path.split(".").reduce((node, key) => (node == null ? undefined : node[key]), data);
  let warned = false;
  return {
    value(path, fallback) {
      const found = lookup(path);
      return found === undefined ? fallback : found;
    },
    get(path) {
      if (!warned) {
        warned = true;
        console.warn("cfg.get is deprecated");
      }
      return this.value(path, undefined);
    },
  };
}
JS
sed -i '' 's/cfg.get("auth.issuer")/cfg.value("auth.issuer", null)/; s/cfg.get("auth.ttlSeconds") ?? 3600/cfg.value("auth.ttlSeconds", 3600)/' src/auth.js
sed -i '' 's/cfg.get("db.host") ?? "localhost"/cfg.value("db.host", "localhost")/; s/cfg.get("db.port") ?? 5432/cfg.value("db.port", 5432)/; s/cfg.get("db.name")/cfg.value("db.name", null)/' src/db.js
sed -i '' 's/cfg.get("cache.size") ?? 100/cfg.value("cache.size", 100)/; s/cfg.get("cache.ttl")/cfg.value("cache.ttl", null)/' src/cache.js
sed -i '' 's/cfg.get("mail.from") ?? "noreply@example.com"/cfg.value("mail.from", "noreply@example.com")/; s/cfg.get("mail.enabled")/cfg.value("mail.enabled", null)/' src/mailer.js
sed -i '' 's/cfg.get("metrics.prefix")/cfg.value("metrics.prefix", null)/' src/metrics.js

export function dbUrl(cfg) {
  const host = cfg.get("db.host") ?? "localhost";
  const port = cfg.get("db.port") ?? 5432;
  return `postgres://${host}:${port}/${cfg.get("db.name")}`;
}

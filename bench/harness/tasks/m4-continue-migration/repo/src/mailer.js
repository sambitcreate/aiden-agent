export function mailerFrom(cfg) {
  return cfg.get("mail.from") ?? "noreply@example.com";
}

export function mailerEnabled(cfg) {
  return Boolean(cfg.get("mail.enabled"));
}

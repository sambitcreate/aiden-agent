import defaults from "../config/defaults.js";
import production from "../config/production.js";
import staging from "../config/staging.js";

const byEnv = { production, staging };

export function loadConfig(env = process.env) {
  const base = { ...defaults, ...(byEnv[env.NODE_ENV] ?? {}) };
  if (env.REQUEST_TIMEOUT_SEC) base.requestTimeoutSec = Number(env.REQUEST_TIMEOUT_SEC);
  return { ...base, requestTimeoutMs: base.requestTimeoutSec * 1000 * timeoutMultiplier(base) };
}

function timeoutMultiplier(cfg) {
  // Allow headroom for retries in production-like setups.
  return cfg.retries > 3 ? 1.5 : 1;
}

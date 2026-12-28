// Pure custom subagent name validator.
// Kept in a zero-dependency leaf module so main-process startup config validation
// does not pull in the full custom-agent definition parser or Markdown/entity sanitizers.

export const MAX_CUSTOM_AGENT_NAME_CHARS = 64;

export const CUSTOM_AGENT_NAME_PATTERN = /^[a-z0-9][a-z0-9_-]{0,63}$/u;

export function isValidCustomAgentName(value: unknown): value is string {
  return (
    typeof value === "string" &&
    value.length >= 1 &&
    value.length <= MAX_CUSTOM_AGENT_NAME_CHARS &&
    CUSTOM_AGENT_NAME_PATTERN.test(value)
  );
}

import * as path from "node:path";

/** GUI launches on macOS often inherit launchd's short PATH rather than the user's shell PATH. */
export function agentCommandEnvironment(
  parent: NodeJS.ProcessEnv = process.env,
  platform: NodeJS.Platform = process.platform,
): NodeJS.ProcessEnv {
  const env = { ...parent };
  if (platform !== "darwin") return env;

  const home = parent.HOME;
  const candidates = [
    ...(home && path.isAbsolute(home) ? [path.join(home, ".local", "bin")] : []),
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/opt/local/bin",
  ];
  const inherited = (parent.PATH ?? "/usr/bin:/bin:/usr/sbin:/sbin").split(path.delimiter);
  const missing = candidates.filter((candidate) => !inherited.includes(candidate));
  env.PATH = [...inherited, ...missing].join(path.delimiter);
  return env;
}

const SECRET_NAME = /KEY|SECRET|TOKEN|PASSWORD|CREDENTIAL/i;

/**
 * Non-interactive defaults for pipe-backed agent shell commands. Prevents
 * pagers, editors, credential prompts, ANSI color codes, and progress bars
 * from hanging or polluting captured output while leaving interactive PTYs
 * (which use `agentCommandEnvironment`) unchanged.
 */
export const NON_INTERACTIVE_SHELL_ENV: Readonly<Record<string, string>> = Object.freeze({
  TERM: "dumb",
  NO_COLOR: "1",
  COLORTERM: "",
  PAGER: "cat",
  GIT_PAGER: "cat",
  GH_PAGER: "cat",
  GIT_TERMINAL_PROMPT: "0",
  GIT_EDITOR: "false",
  GIT_SEQUENCE_EDITOR: "false",
  DEBIAN_FRONTEND: "noninteractive",
  CARGO_TERM_PROGRESS_WHEN: "never",
  PIP_NO_INPUT: "1",
  PIP_PROGRESS_BAR: "off",
});

/**
 * Environment for shell commands the agent runs. Aiden's own credentials (such
 * as its image-generation keys) authorize only
 * Aiden, so they are withheld from workspace commands. Other variables stay,
 * including tooling credentials such as GH_TOKEN or NPM_TOKEN that builds and
 * package managers authenticate with. Non-interactive defaults are merged on
 * top so inherited host terminal settings do not trigger pagers or prompts.
 */
export function agentShellCommandEnvironment(
  parent: NodeJS.ProcessEnv = process.env,
  platform: NodeJS.Platform = process.platform,
): NodeJS.ProcessEnv {
  const env = agentCommandEnvironment(parent, platform);
  for (const name of Object.keys(env)) {
    if (name.toUpperCase().startsWith("AIDEN_") && SECRET_NAME.test(name)) delete env[name];
  }
  return { ...env, ...NON_INTERACTIVE_SHELL_ENV };
}

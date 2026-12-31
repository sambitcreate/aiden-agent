import assert from "node:assert/strict";
import test from "node:test";
import {
  NON_INTERACTIVE_SHELL_ENV,
  agentCommandEnvironment,
  agentShellCommandEnvironment,
} from "./agent-command-environment.js";
import { runBoundedShellCommand } from "./bounded-shell-command.js";

const posixOnly = { skip: process.platform === "win32" ? "POSIX shell syntax test" : false };

test("NON_INTERACTIVE_SHELL_ENV is frozen and defines all non-interactive defaults", () => {
  assert.equal(Object.isFrozen(NON_INTERACTIVE_SHELL_ENV), true);
  assert.deepEqual(NON_INTERACTIVE_SHELL_ENV, {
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
});

test("agentShellCommandEnvironment overrides inherited host terminal, pager, editor, and package manager settings", () => {
  const parent: NodeJS.ProcessEnv = {
    PATH: "/usr/bin:/bin",
    HOME: "/Users/example",
    TERM: "xterm-256color",
    NO_COLOR: "0",
    COLORTERM: "truecolor",
    PAGER: "less",
    GIT_PAGER: "delta",
    GH_PAGER: "less -R",
    GIT_TERMINAL_PROMPT: "1",
    GIT_EDITOR: "vim",
    GIT_SEQUENCE_EDITOR: "code --wait",
    DEBIAN_FRONTEND: "dialog",
    CARGO_TERM_PROGRESS_WHEN: "always",
    PIP_NO_INPUT: "0",
    PIP_PROGRESS_BAR: "on",
    GH_TOKEN: "ghp_tooling",
    NPM_TOKEN: "npm_tooling",
  };
  const snapshot = { ...parent };

  const result = agentShellCommandEnvironment(parent, "linux");

  for (const [key, value] of Object.entries(NON_INTERACTIVE_SHELL_ENV)) {
    assert.equal(result[key], value, `expected ${key} to equal ${JSON.stringify(value)}`);
  }
  assert.equal(result.GH_TOKEN, "ghp_tooling");
  assert.equal(result.NPM_TOKEN, "npm_tooling");
  assert.equal(result.PATH, "/usr/bin:/bin");
  assert.deepEqual(parent, snapshot, "parent environment must not be mutated");
});

test("agentShellCommandEnvironment strips AIDEN_* secrets while keeping non-secret AIDEN_* vars and macOS PATH", () => {
  const parent: NodeJS.ProcessEnv = {
    HOME: "/Users/example",
    PATH: "/usr/bin:/bin",
    AIDEN_IMAGE_FAL_KEY: "secret-key",
    AIDEN_API_SECRET: "secret-value",
    aiden_custom_token: "lower-token",
    AIDEN_PASSWORD: "pw",
    AIDEN_CREDENTIAL: "cred",
    AIDEN_CONFIG_DIR: "/tmp/aiden-config",
    GH_TOKEN: "gh-token",
    NPM_TOKEN: "npm-token",
  };
  const snapshot = { ...parent };

  const result = agentShellCommandEnvironment(parent, "darwin");

  assert.equal(result.AIDEN_IMAGE_FAL_KEY, undefined);
  assert.equal(result.AIDEN_API_SECRET, undefined);
  assert.equal(result.aiden_custom_token, undefined);
  assert.equal(result.AIDEN_PASSWORD, undefined);
  assert.equal(result.AIDEN_CREDENTIAL, undefined);
  assert.equal(result.AIDEN_CONFIG_DIR, "/tmp/aiden-config");
  assert.equal(result.GH_TOKEN, "gh-token");
  assert.equal(result.NPM_TOKEN, "npm-token");
  assert.ok(result.PATH?.includes("/opt/homebrew/bin"));
  assert.ok(result.PATH?.includes("/Users/example/.local/bin"));
  assert.equal(result.TERM, "dumb");
  assert.equal(result.GIT_TERMINAL_PROMPT, "0");
  assert.deepEqual(parent, snapshot, "parent environment must not be mutated");
});

test("agentCommandEnvironment leaves host terminal variables untouched for interactive PTYs", () => {
  const parent: NodeJS.ProcessEnv = {
    PATH: "/usr/bin:/bin",
    TERM: "xterm-256color",
    COLORTERM: "truecolor",
    PAGER: "less",
    GIT_EDITOR: "vim",
    AIDEN_SAMPLE_TOKEN: "kept-in-base-env",
  };
  const snapshot = { ...parent };

  const result = agentCommandEnvironment(parent, "linux");

  assert.equal(result.TERM, "xterm-256color");
  assert.equal(result.COLORTERM, "truecolor");
  assert.equal(result.PAGER, "less");
  assert.equal(result.GIT_EDITOR, "vim");
  assert.equal(result.NO_COLOR, undefined);
  assert.equal(result.GIT_TERMINAL_PROMPT, undefined);
  assert.equal(result.AIDEN_SAMPLE_TOKEN, "kept-in-base-env");
  assert.notEqual(result, parent);
  assert.deepEqual(parent, snapshot, "parent environment must not be mutated");
});

test("caller overrides merged after agentShellCommandEnvironment take precedence", () => {
  const base = agentShellCommandEnvironment(
    { PATH: "/usr/bin:/bin", TERM: "xterm-256color" },
    "linux",
  );
  const merged: NodeJS.ProcessEnv = {
    ...base,
    TERM: "xterm-256color",
    PAGER: "less",
    NO_COLOR: "",
  };

  assert.equal(merged.TERM, "xterm-256color");
  assert.equal(merged.PAGER, "less");
  assert.equal(merged.NO_COLOR, "");
  assert.equal(merged.GIT_TERMINAL_PROMPT, "0");
  assert.equal(base.TERM, "dumb");
});

test(
  "inline shell variable assignments override inherited non-interactive defaults",
  posixOnly,
  async () => {
    const env = agentShellCommandEnvironment(
      {
        PATH: process.env.PATH,
        TERM: "xterm-256color",
        PAGER: "less",
      },
      process.platform,
    );

    const defaultsResult = await runBoundedShellCommand({
      command: 'printf "%s|%s|%s" "$TERM" "$PAGER" "$GIT_TERMINAL_PROMPT"',
      cwd: process.cwd(),
      env,
      timeoutMs: 10_000,
      maxOutputBytes: 64 * 1024,
    });
    assert.equal(defaultsResult.exitCode, 0);
    assert.equal(defaultsResult.stdout, "dumb|cat|0");

    const overrideResult = await runBoundedShellCommand({
      command:
        'TERM=xterm-256color PAGER=less /bin/sh -c \'printf "%s|%s|%s" "$TERM" "$PAGER" "$GIT_TERMINAL_PROMPT"\'',
      cwd: process.cwd(),
      env,
      timeoutMs: 10_000,
      maxOutputBytes: 64 * 1024,
    });
    assert.equal(overrideResult.exitCode, 0);
    assert.equal(overrideResult.stdout, "xterm-256color|less|0");
  },
);

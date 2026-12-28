// Harness definitions: how to launch each agent CLI headlessly in an isolated
// config home, and how to turn its JSONL stream into normalized bench events.
import {
  existsSync,
  readFileSync,
  writeFileSync,
  mkdirSync,
  chmodSync,
  readdirSync,
  statSync,
} from "node:fs";
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
export const BENCH_DIR = join(here, "..");
export const REPO_DIR = join(BENCH_DIR, "..", "..");
const PROJECTS = join(homedir(), "projects");
const WORKTREES = process.env.HARNESS_BENCH_WORKTREES ?? join(PROJECTS, "harness-bench-worktrees");

const PI_AUTH = join(homedir(), ".pi", "agent", "auth.json");
const OPENCODE_AUTH = join(homedir(), ".local", "share", "opencode", "auth.json");

/** Pi's environment variable for each provider's API key (subset the bench needs). */
const PI_ENV_KEYS = {
  "opencode-go": "OPENCODE_API_KEY",
  opencode: "OPENCODE_API_KEY",
  deepseek: "DEEPSEEK_API_KEY",
  zai: "ZAI_API_KEY",
  anthropic: "ANTHROPIC_API_KEY",
  openai: "OPENAI_API_KEY",
  openrouter: "OPENROUTER_API_KEY",
  google: "GEMINI_API_KEY",
};

const readJson = (file) => {
  try {
    return JSON.parse(readFileSync(file, "utf8"));
  } catch {
    return {};
  }
};

/** The one provider entry a trial needs, never the whole credential file. */
function piCredential(provider) {
  const auth = readJson(PI_AUTH);
  const entry = auth[provider] ?? (provider === "opencode" ? auth["opencode-go"] : undefined);
  return entry?.type === "api_key" && entry.key ? entry : undefined;
}
function opencodeCredential(provider) {
  return readJson(OPENCODE_AUTH)[provider];
}

const splitModel = (model) => {
  const at = model.indexOf("/");
  return { provider: model.slice(0, at), id: model.slice(at + 1) };
};

const shortArgs = (value) => {
  if (value === undefined || value === null) return undefined;
  const text = typeof value === "string" ? value : JSON.stringify(value);
  return text.length > 400 ? `${text.slice(0, 400)}…` : text;
};

const version = (command, args) => {
  try {
    return execFileSync(command, args, { encoding: "utf8", timeout: 30_000 })
      .trim()
      .split("\n")
      .pop();
  } catch {
    return undefined;
  }
};

const SHELL_TOOLS = new Set(["bash", "shell", "run_command"]);
const isShellTool = (name) => SHELL_TOOLS.has(String(name ?? "").toLowerCase());

/** Pi's JSON mode, shared by stock pi builds. */
function parsePiLine(json) {
  const out = [];
  switch (json.type) {
    case "tool_execution_start":
      out.push({
        kind: "tool_call",
        tool: json.toolName,
        id: json.toolCallId,
        args: shortArgs(json.args),
      });
      break;
    case "tool_execution_end": {
      const ok = !json.isError;
      out.push({
        kind: "tool_result",
        tool: json.toolName,
        id: json.toolCallId,
        ok,
        ...(!ok ? { errorKind: isShellTool(json.toolName) ? "shell" : "harness" } : {}),
      });
      break;
    }
    case "turn_end": {
      const message = json.message ?? {};
      const stamp = typeof message.timestamp === "number" ? { t: message.timestamp } : {};
      for (const block of message.content ?? []) {
        if (block.type === "text" && block.text?.trim())
          out.push({ ...stamp, kind: "text", text: block.text });
        if (block.type === "thinking" && block.thinking?.trim())
          out.push({ ...stamp, kind: "thinking", text: block.thinking });
      }
      if (message.stopReason === "error" || message.errorMessage)
        out.push({ ...stamp, kind: "error", text: message.errorMessage ?? "error" });
      out.push({ ...stamp, ...turnFromPiUsage(message.usage, message.usage?.cost?.total) });
      break;
    }
    default:
  }
  return out;
}

const turnFromPiUsage = (usage = {}, reportedCost) => ({
  kind: "turn",
  tokens: {
    input: usage.input ?? 0,
    output: usage.output ?? 0,
    cacheRead: usage.cacheRead ?? 0,
    cacheWrite: usage.cacheWrite ?? 0,
    reasoning: usage.reasoning ?? 0,
  },
  reportedCostUsd: reportedCost ?? 0,
});

function parseOpencodeLine(json) {
  const part = json.part ?? {};
  switch (json.type) {
    case "tool_use": {
      const state = part.state ?? {};
      const meta = state.metadata && typeof state.metadata === "object" ? state.metadata : {};
      const innerMeta = meta.metadata && typeof meta.metadata === "object" ? meta.metadata : {};
      const executed = Array.isArray(innerMeta.toolCalls) ? innerMeta.toolCalls : [];
      // OpenCode's code mode: one `execute` call runs a script that calls tools.*;
      // prefer actual executed inner tool calls when present, else static regex scan.
      const staticInner =
        part.tool === "execute" && typeof state.input?.code === "string"
          ? [...state.input.code.matchAll(/\btools\.([A-Za-z_]\w*)\s*\(/g)].map((match) => match[1])
          : undefined;
      const inner =
        part.tool === "execute"
          ? executed.length
            ? executed.map((c) => c?.tool).filter(Boolean)
            : staticInner
          : undefined;

      // Detect execute JS sandbox crashes and inner tool errors masked by status === "completed".
      const outerError =
        state.status === "error" ||
        innerMeta.error === true ||
        meta.error === true ||
        (typeof meta.error === "string" && meta.error.length > 0);
      const outerHarnessError = outerError && !isShellTool(part.tool);
      const outerShellError = outerError && isShellTool(part.tool);
      const failedInner = executed.filter((c) => c?.status === "error" || Boolean(c?.error));
      const innerHarnessError = failedInner.some((c) => !isShellTool(c.tool));
      const innerShellError = failedInner.some((c) => isShellTool(c.tool));
      const ranShell = isShellTool(part.tool) || (inner ?? []).some(isShellTool);
      const outputText = typeof state.output === "string" ? state.output : "";
      const shellNonZeroOutput = ranShell && /"exitCode"\s*:\s*[1-9]\d*/.test(outputText);

      const ok = !outerError && !innerHarnessError && !innerShellError;
      const errorKind = !ok
        ? outerHarnessError || innerHarnessError
          ? "harness"
          : "shell"
        : undefined;
      const shellNonZero =
        outerShellError ||
        innerShellError ||
        (!outerHarnessError && !innerHarnessError && shellNonZeroOutput);

      const callStamp = typeof state.time?.start === "number" ? { t: state.time.start } : {};
      const resStamp = typeof state.time?.end === "number" ? { t: state.time.end } : {};
      return [
        {
          ...callStamp,
          kind: "tool_call",
          tool: part.tool,
          id: part.id,
          args: shortArgs(part.tool === "execute" ? state.input?.code : state.input),
          ...(inner?.length ? { inner } : {}),
        },
        {
          ...resStamp,
          kind: "tool_result",
          tool: part.tool,
          id: part.id,
          ok,
          ...(errorKind ? { errorKind } : {}),
          ...(shellNonZero ? { shellNonZero: true } : {}),
        },
      ];
    }
    case "text":
      return part.text?.trim() ? [{ kind: "text", text: part.text }] : [];
    case "reasoning":
      return part.text?.trim() ? [{ kind: "thinking", text: part.text }] : [];
    case "step_finish": {
      const tokens = part.tokens ?? {};
      return [
        {
          kind: "turn",
          tokens: {
            input: tokens.input ?? 0,
            // OpenCode reports visible output only; reasoning is billed as output too.
            output: (tokens.output ?? 0) + (tokens.reasoning ?? 0),
            cacheRead: tokens.cache?.read ?? 0,
            cacheWrite: tokens.cache?.write ?? 0,
            reasoning: tokens.reasoning ?? 0,
          },
          reportedCostUsd: part.cost ?? 0,
        },
      ];
    }
    case "error":
      return [{ kind: "error", text: json.error?.message ?? JSON.stringify(json.error) }];
    default:
      return [];
  }
}

/** Aiden driver: live tool events, phases/prompt metadata, then the Pi journal for usage and text. */
function parseAidenLine(json) {
  switch (json.type) {
    case "aiden_tool": {
      const { toolName, phase, toolCallId, args } = json.value ?? {};
      if (phase === "call") {
        return [
          {
            kind: "tool_call",
            tool: toolName,
            ...(toolCallId ? { id: toolCallId } : {}),
            ...(args !== undefined ? { args: shortArgs(args) } : {}),
          },
        ];
      }
      const ok = phase !== "error";
      return [
        {
          kind: "tool_result",
          tool: toolName,
          ...(toolCallId ? { id: toolCallId } : {}),
          ok,
          ...(!ok ? { errorKind: isShellTool(toolName) ? "shell" : "harness" } : {}),
        },
      ];
    }
    case "aiden_turn_end": {
      if (!json.usage) return [];
      const stamp = typeof json.timestamp === "number" ? { t: json.timestamp } : {};
      return [
        { ...stamp, ...turnFromPiUsage(json.usage, json.usage?.cost?.total), kind: "turn_live" },
      ];
    }
    case "aiden_phases":
      return json.phases ? [{ kind: "phases", phases: json.phases }] : [];
    case "aiden_prompt_breakdown":
      return json.promptBreakdown
        ? [{ kind: "prompt_breakdown", promptBreakdown: json.promptBreakdown }]
        : [];
    case "aiden_approval":
      return [{ kind: "error", text: `approval requested: ${shortArgs(json.value)}` }];
    case "aiden_end":
      return json.ok ? [] : [{ kind: "error", text: json.text ?? "turn failed" }];
    case "aiden_journal": {
      const message = json.entry?.type === "message" ? json.entry.message : undefined;
      if (message?.role !== "assistant") return [];
      const stamp = typeof message.timestamp === "number" ? { t: message.timestamp } : {};
      const out = [];
      for (const block of message.content ?? []) {
        if (block.type === "text" && block.text?.trim())
          out.push({ ...stamp, kind: "text", text: block.text, replay: true });
        if (block.type === "thinking" && block.thinking?.trim())
          out.push({ ...stamp, kind: "thinking", text: block.thinking, replay: true });
      }
      if (message.stopReason === "error" || message.errorMessage)
        out.push({ ...stamp, kind: "error", text: message.errorMessage ?? "error" });
      out.push({ ...stamp, ...turnFromPiUsage(message.usage, message.usage?.cost?.total) });
      return out;
    }
    default:
      return [];
  }
}

function piHarness({ id, label, description, cli, runtime = "node" }) {
  return {
    id,
    label,
    description,
    available: () => (existsSync(cli) ? true : `not built: ${cli}`),
    version: () => version(runtime, [cli, "--version"]),
    prepare({ home, model, thinking, prompt }) {
      const { provider } = splitModel(model);
      const agentDir = join(home, "pi-agent");
      mkdirSync(agentDir, { recursive: true });
      const credential = piCredential(provider);
      if (credential)
        writeFileSync(join(agentDir, "auth.json"), JSON.stringify({ [provider]: credential }), {
          mode: 0o600,
        });
      return {
        command: runtime,
        args: [
          cli,
          "--print",
          "--mode",
          "json",
          "--model",
          model,
          ...(thinking ? ["--thinking", thinking] : []),
          "--session-dir",
          join(home, "sessions"),
          "--approve",
          "--",
          prompt,
        ],
        env: { PI_CODING_AGENT_DIR: agentDir },
      };
    },
    parse: parsePiLine,
  };
}

function opencodeHarness({
  id,
  label,
  description,
  command,
  prefixArgs = [],
  check,
  extraEnv = () => ({}),
  source,
}) {
  return {
    id,
    label,
    description,
    available: check,
    version: () =>
      source
        ? `${readJson(join(source, "packages", "cli", "package.json")).version} @ ${version("git", ["-C", source, "log", "-1", "--format=%h"])}`
        : version(command, [...prefixArgs, "--version"]),
    prepare({ home, model, thinking, prompt }) {
      const { provider } = splitModel(model);
      const config = join(home, "xdg-config"),
        data = join(home, "xdg-data");
      mkdirSync(join(config, "opencode"), { recursive: true });
      mkdirSync(join(data, "opencode"), { recursive: true });
      const credential = opencodeCredential(provider);
      if (credential)
        writeFileSync(
          join(data, "opencode", "auth.json"),
          JSON.stringify({ [provider]: credential }),
          {
            mode: 0o600,
          },
        );
      // Stock settings: no plugins, no global rules, no auto-update or sharing.
      writeFileSync(
        join(config, "opencode", "opencode.json"),
        JSON.stringify({
          $schema: "https://opencode.ai/config.json",
          autoupdate: false,
          share: "disabled",
        }),
      );
      const variant = thinking && thinking !== "off" ? `#${thinking}` : "";
      return {
        command,
        args: [
          ...prefixArgs,
          "run",
          "--standalone",
          "--auto",
          "--format",
          "json",
          "-m",
          `${model}${variant}`,
          prompt,
        ],
        env: {
          XDG_CONFIG_HOME: config,
          XDG_DATA_HOME: data,
          XDG_STATE_HOME: join(home, "xdg-state"),
          XDG_CACHE_HOME: join(home, "xdg-cache"),
          OPENCODE_DISABLE_AUTOUPDATE: "1",
          OPENCODE_DISABLE_CLAUDE_CODE: "1",
          ...extraEnv(),
        },
      };
    },
    parse: parseOpencodeLine,
  };
}

const AIDEN_CLI_DIST = join(REPO_DIR, "packages", "cli", "dist");
const PI_LATEST_CLI = join(WORKTREES, "pi", "packages", "coding-agent", "dist", "cli.js");
const PI_AIDEN_PIN_CLI = join(
  REPO_DIR,
  "packages",
  "cli",
  "node_modules",
  "@earendil-works",
  "pi-coding-agent",
  "dist",
  "cli.js",
);
const OPENCODE_LATEST = join(WORKTREES, "opencode", "packages", "cli", "src", "index.ts");
let preloadPath;
function opencodePreload() {
  preloadPath ??= execFileSync(
    which("bun") ?? "bun",
    ["-e", 'console.log(require.resolve("@opentui/solid/preload"))'],
    {
      cwd: join(WORKTREES, "opencode", "packages", "cli"),
      encoding: "utf8",
    },
  ).trim();
  return preloadPath;
}
const which = (name) => {
  try {
    return execFileSync("/usr/bin/which", [name], { encoding: "utf8" }).trim();
  } catch {
    return undefined;
  }
};

/** The pi-coding-agent version Aiden's CLI actually installs (its pin), read from node_modules. */
function aidenPiVersion() {
  return (
    readJson(
      join(
        REPO_DIR,
        "packages",
        "cli",
        "node_modules",
        "@earendil-works",
        "pi-coding-agent",
        "package.json",
      ),
    ).version ?? "?"
  );
}

/** `git <sha>[+dirty] build <bundle hash>[ STALE]` for the Aiden CLI bundle in `dist`. */
function aidenBuildId(dist) {
  const bundle = join(dist, "parity-test-api.js");
  if (!existsSync(bundle)) return undefined;
  const sha = version("git", ["-C", REPO_DIR, "rev-parse", "--short", "HEAD"]);
  const dirty = version("git", [
    "-C",
    REPO_DIR,
    "status",
    "--porcelain",
    "--",
    "main",
    "packages/cli/src",
  ]);
  const hash = createHash("sha256").update(readFileSync(bundle)).digest("hex").slice(0, 8);
  return `git ${sha ?? "?"}${dirty ? "+dirty" : ""} build ${hash}${aidenBundleStale(bundle) ? " STALE" : ""}`;
}

/** True when Aiden sources changed after the CLI bundle was built (results would test old code). */
export function aidenBundleStale(bundle = join(AIDEN_CLI_DIST, "parity-test-api.js")) {
  if (!existsSync(bundle)) return false;
  const built = statSync(bundle).mtimeMs;
  const newer = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      if (entry.name === "node_modules" || entry.name.startsWith(".")) continue;
      const path = join(dir, entry.name);
      if (
        entry.isDirectory()
          ? newer(path)
          : /\.(ts|tsx|mjs|js)$/.test(entry.name) && statSync(path).mtimeMs > built
      )
        return true;
    }
    return false;
  };
  return newer(join(REPO_DIR, "main")) || newer(join(REPO_DIR, "packages", "cli", "src"));
}

function aidenHarness({ id = "aiden", label = "Aiden", description, flags, dist } = {}) {
  const resolveDist = (overrideDist) =>
    dist ?? overrideDist ?? process.env.AIDEN_BENCH_DIST ?? AIDEN_CLI_DIST;
  return {
    id,
    label,
    description:
      description ??
      `Aiden CLI daemon turn engine (Pi ${aidenPiVersion()} core + Aiden tools, prompt and extensions)`,
    available: () => {
      const target = join(resolveDist(), "parity-test-api.js");
      return existsSync(target)
        ? true
        : `missing ${target} (run \`npm run cli:install && npm run cli:build\`)`;
    },
    version: () => {
      const pkg = readJson(join(REPO_DIR, "package.json"));
      const base = `${pkg.version ?? "?"} (pi ${aidenPiVersion()})`;
      // The package version doesn't change while the harness is being tuned, so name
      // the exact build benchmarked: git HEAD (+dirty) and a hash of the bundle.
      const build = aidenBuildId(resolveDist());
      const full = build ? `${base} ${build}` : base;
      return flags ? `${full} [${flags}]` : full;
    },
    prepare({ home, model, thinking, cwd, promptFile, aidenFlags, aidenDist }) {
      const { provider, id: modelId } = splitModel(model);
      const agentDir = join(home, "aiden-agent");
      mkdirSync(agentDir, { recursive: true, mode: 0o700 });
      chmodSync(home, 0o700);
      chmodSync(agentDir, 0o700);
      const credential = piCredential(provider);
      const envKey = PI_ENV_KEYS[provider];
      const effectiveDist = resolveDist(aidenDist);
      const effectiveFlags = flags ?? aidenFlags ?? process.env.AIDEN_BENCH_FLAGS;
      return {
        command: process.execPath,
        args: [
          join(BENCH_DIR, "adapters", "aiden-driver.mjs"),
          "--cwd",
          cwd,
          "--agent-dir",
          agentDir,
          "--provider",
          provider,
          "--model",
          modelId,
          ...(thinking ? ["--thinking", thinking] : []),
          ...(effectiveFlags ? ["--flags", String(effectiveFlags)] : []),
          ...(effectiveDist !== AIDEN_CLI_DIST ? ["--aiden-dist", effectiveDist] : []),
          "--prompt-file",
          promptFile,
        ],
        env: {
          AIDEN_CODING_AGENT_DIR: agentDir,
          AIDEN_ANALYTICS: "0",
          ...(effectiveFlags ? { AIDEN_BENCH_FLAGS: String(effectiveFlags) } : {}),
          ...(effectiveDist !== AIDEN_CLI_DIST ? { AIDEN_BENCH_DIST: effectiveDist } : {}),
          ...(id.startsWith("aiden:") ? { AIDEN_BENCH_VARIANT: id.slice("aiden:".length) } : {}),
          ...(credential && envKey ? { [envKey]: credential.key } : {}),
        },
      };
    },
    parse: parseAidenLine,
  };
}

export const HARNESSES = [
  aidenHarness(),
  piHarness({
    id: "pi-pin",
    label: `Pi ${aidenPiVersion()} (Aiden's pin)`,
    description:
      "Stock pi at the exact version Aiden's CLI bundles: the baseline Aiden builds on (same as `pi` when the pin matches pi main)",
    cli: PI_AIDEN_PIN_CLI,
  }),
  piHarness({
    id: "pi",
    label: "Pi (latest main)",
    description: "Stock pi built from earendil-works/pi main",
    cli: PI_LATEST_CLI,
  }),
  opencodeHarness({
    id: "opencode",
    label: "OpenCode (latest dev)",
    description: "Stock OpenCode run from anomalyco/opencode dev via bun",
    command: which("bun") ?? "bun",
    prefixArgs: [OPENCODE_LATEST],
    source: join(WORKTREES, "opencode"),
    check: () => (existsSync(OPENCODE_LATEST) ? true : `missing worktree: ${OPENCODE_LATEST}`),
    // Source runs need the TUI's JSX preload, which bun normally finds through the
    // package's bunfig.toml; the task cwd has none, and the standalone server is a
    // child bun process, so pass it to every bun invocation.
    extraEnv: () => ({ BUN_OPTIONS: `--preload ${opencodePreload()}` }),
  }),
  opencodeHarness({
    id: "opencode-installed",
    label: "OpenCode (installed)",
    description: "The opencode binary on PATH",
    command: which("opencode") ?? "opencode",
    check: () => (which("opencode") ? true : "opencode not on PATH"),
  }),
  {
    ...piHarness({
      id: "pi-installed",
      label: "Pi (installed)",
      description: "The pi binary on PATH",
      cli: which("pi") ?? "pi",
      runtime: which("pi") ?? "pi",
    }),
  },
];

// The installed pi is its own executable, not a script for node.
{
  const installed = HARNESSES.find((harness) => harness.id === "pi-installed");
  const prepare = installed.prepare;
  installed.version = () => version(which("pi") ?? "pi", ["--version"]);
  installed.available = () => (which("pi") ? true : "pi not on PATH");
  installed.prepare = (options) => {
    const plan = prepare(options);
    return { ...plan, command: plan.args[0], args: plan.args.slice(1) };
  };
}

// Runs recorded before the pin became version-neutral call it `pi-1.8`.
const LEGACY_IDS = { "pi-1.8": "pi-pin" };

export function harnessById(id) {
  const found = HARNESSES.find((harness) => harness.id === (LEGACY_IDS[id] ?? id));
  if (found) return found;
  if (typeof id === "string" && id.startsWith("aiden:") && id.length > "aiden:".length) {
    const variant = id.slice("aiden:".length);
    const envKey = variant.toUpperCase().replace(/[^A-Z0-9]+/g, "_");
    const envFlags = process.env[`AIDEN_BENCH_VARIANT_${envKey}_FLAGS`];
    const envDist = process.env[`AIDEN_BENCH_VARIANT_${envKey}_DIST`];
    const flags = envFlags ?? (variant === "custom" ? undefined : variant.replace(/\+/g, ","));
    return aidenHarness({
      id,
      label: `Aiden (${variant})`,
      description: `Aiden ablation variant "${variant}"`,
      flags,
      dist: envDist,
    });
  }
  return undefined;
}

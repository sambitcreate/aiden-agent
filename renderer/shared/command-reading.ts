// What a command approval card says in plain words (the "flip" card):
//
// - `explanation` is the model's own one-sentence description of the command
//   (`run_command`'s `description`). It is model-written, so it is display
//   text only: the card always keeps the exact command one flip away, and
//   remembered rules never read it.
// - `tags` are Aiden's own reading of the command text, worked out here
//   without any model. A model that was tricked into describing something
//   harmful as harmless cannot hide a "Deletes files" tag. They are a heads-up,
//   not a sandbox: a command Aiden can't fully read gets a tag saying so.
//
// The main process (and the `aiden serve` daemon) builds the reading when an
// approval is asked, because only it knows the workspace folder. Renderers and
// the Aiden Remote card (`approval:plain-words`) re-validate what they receive.

export type CommandTagTone = "calm" | "risk";

export interface CommandTag {
  label: string;
  tone: CommandTagTone;
}

export interface CommandReading {
  /** The model's plain-words description, one line. Absent when the call gave none. */
  explanation?: string;
  /** Aiden's own tags, risky ones first. */
  tags: CommandTag[];
}

export const COMMAND_READING_LIMITS = {
  explanation: 400,
  tags: 8,
  tagLabel: 80,
  /** Longest file name a calm tag spells out. */
  name: 40,
  /** Commands longer than this are not read; the card says so instead. */
  command: 16_000,
} as const;

// Bidi overrides and zero-width characters can make shown text read
// differently from what it is; the description never needs them.
const HIDDEN_CHARACTERS = new RegExp(
  `[${(
    [
      [0x00, 0x08],
      [0x0b, 0x1f],
      [0x7f, 0x9f],
      [0x200b, 0x200f],
      [0x2028, 0x202e],
      [0x2060, 0x2069],
      [0xfeff, 0xfeff],
    ] as const
  )
    .map(([from, to]) => `${String.fromCodePoint(from)}-${String.fromCodePoint(to)}`)
    .join("")}]`,
  "gu",
);

function clip(text: string, max: number): string {
  const points = [...text];
  return points.length <= max
    ? text
    : `${points
        .slice(0, max - 1)
        .join("")
        .trimEnd()}…`;
}

/** The model's description as the card shows it: one trimmed line, bounded, or undefined. */
export function commandExplanation(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const line = value.replace(HIDDEN_CHARACTERS, " ").replace(/\s+/gu, " ").trim();
  return line ? clip(line, COMMAND_READING_LIMITS.explanation) : undefined;
}

// ---------------------------------------------------------------------------
// A small, conservative reading of POSIX shell text
// ---------------------------------------------------------------------------

interface ParsedShell {
  /** Simple commands in order, as their words (quotes removed). */
  /** Each simple command, with the files its own redirections write. */
  commands: Array<{ words: string[]; pipedFrom: boolean; writes: string[] }>;
  /** Files written by `>`/`>>` (and `&>`), with whether they append. */
  writes: Array<{ path: string; append: boolean }>;
  /** `$( … )`, backtick and `<( … )` bodies, read separately. */
  substitutions: string[];
  /** False when quotes or substitutions are left open. */
  complete: boolean;
}

const OPERATOR_START = new Set([";", "&", "|", "\n", "(", ")"]);

/** Finds the `)` that closes a `$(` or `<(` opened just before `start`, quote-aware. */
function closingParen(text: string, start: number): number {
  let depth = 1;
  for (let index = start; index < text.length; index += 1) {
    const char = text[index]!;
    if (char === "\\") {
      index += 1;
    } else if (char === "'") {
      const end = text.indexOf("'", index + 1);
      if (end < 0) return -1;
      index = end;
    } else if (char === '"') {
      let end = index + 1;
      while (end < text.length && text[end] !== '"') end += text[end] === "\\" ? 2 : 1;
      if (end >= text.length) return -1;
      index = end;
    } else if (char === "#" && (index === start || /[\s;&|()]/u.test(text[index - 1]!))) {
      // A comment runs to the end of its line; a `)` inside it closes nothing.
      const end = text.indexOf("\n", index);
      if (end < 0) return -1;
      index = end;
    } else if (char === "(") {
      depth += 1;
    } else if (char === ")") {
      depth -= 1;
      if (depth === 0) return index;
    }
  }
  return -1;
}

/**
 * Collects the command substitutions an expanding text runs (an unquoted
 * here-document body). Returns false when one is left unfinished.
 */
function expandedSubstitutions(text: string, into: string[]): boolean {
  for (let index = 0; index < text.length; index += 1) {
    const char = text[index]!;
    if (char === "\\") {
      index += 1;
    } else if (char === "$" && text[index + 1] === "(") {
      const close = closingParen(text, index + 2);
      if (close < 0) return false;
      into.push(text.slice(index + 2, close));
      index = close;
    } else if (char === "`") {
      const close = text.indexOf("`", index + 1);
      if (close < 0) return false;
      into.push(text.slice(index + 1, close));
      index = close;
    }
  }
  return true;
}

function parseShell(text: string): ParsedShell {
  const parsed: ParsedShell = { commands: [], writes: [], substitutions: [], complete: true };
  let words: string[] = [];
  let word: string | null = null;
  let pipedFrom = false;
  let pendingRedirect:
    | { kind: "write"; append: boolean }
    | { kind: "read" }
    | { kind: "heredoc" }
    | undefined;
  // A quoted delimiter (`<<'EOF'`) keeps the body literal; an unquoted one expands `$(…)` and backticks in it.
  const heredocs: Array<{ delimiter: string; expands: boolean; stripTabs: boolean }> = [];
  let commandWrites: string[] = [];
  let wordQuoted = false;

  const endWord = () => {
    if (word === null) return;
    const value = word;
    const quoted = wordQuoted;
    word = null;
    wordQuoted = false;
    if (pendingRedirect) {
      const redirect = pendingRedirect;
      pendingRedirect = undefined;
      if (redirect.kind === "write" && !value.startsWith("&")) {
        parsed.writes.push({ path: value, append: redirect.append });
        commandWrites.push(value);
      }
      if (redirect.kind === "heredoc") {
        heredocs.push({
          delimiter: value.replace(/^-/u, ""),
          expands: !quoted,
          stripTabs: value.startsWith("-"),
        });
      }
      return;
    }
    words.push(value);
  };
  const endCommand = (pipeNext: boolean) => {
    endWord();
    if (words.length > 0 || commandWrites.length > 0)
      parsed.commands.push({ words, pipedFrom, writes: commandWrites });
    words = [];
    commandWrites = [];
    pipedFrom = pipeNext;
  };
  const append = (value: string) => {
    word = (word ?? "") + value;
  };

  let index = 0;
  while (index < text.length) {
    const char = text[index]!;
    const next = text[index + 1];
    if (char === "\\") {
      if (next === "\n") index += 2;
      else {
        wordQuoted = true;
        if (next !== undefined) append(next);
        index += 2;
      }
      continue;
    }
    if (char === "'") {
      const end = text.indexOf("'", index + 1);
      if (end < 0) {
        parsed.complete = false;
        append(text.slice(index + 1));
        break;
      }
      append(text.slice(index + 1, end));
      wordQuoted = true;
      index = end + 1;
      continue;
    }
    if (char === '"') {
      let end = index + 1;
      let value = "";
      while (end < text.length && text[end] !== '"') {
        if (text[end] === "\\" && end + 1 < text.length) {
          // `\<newline>` inside double quotes is a line continuation: both go.
          if (text[end + 1] !== "\n") value += text[end + 1];
          end += 2;
          continue;
        }
        if (text[end] === "$" && text[end + 1] === "(") {
          const close = closingParen(text, end + 2);
          if (close < 0) {
            parsed.complete = false;
            end = text.length;
            break;
          }
          parsed.substitutions.push(text.slice(end + 2, close));
          value += "$(…)";
          end = close + 1;
          continue;
        }
        if (text[end] === "`") {
          const close = text.indexOf("`", end + 1);
          if (close < 0) {
            parsed.complete = false;
            end = text.length;
            break;
          }
          parsed.substitutions.push(text.slice(end + 1, close));
          value += "`…`";
          end = close + 1;
          continue;
        }
        value += text[end];
        end += 1;
      }
      if (end >= text.length) parsed.complete = false;
      append(value);
      wordQuoted = true;
      index = end + 1;
      continue;
    }
    if (
      (char === "$" || char === "<" || char === ">") &&
      next === "(" &&
      (char === "$" || word === null)
    ) {
      const close = closingParen(text, index + 2);
      if (close < 0) {
        parsed.complete = false;
        break;
      }
      parsed.substitutions.push(text.slice(index + 2, close));
      append(char === "$" ? "$(…)" : "<(…)");
      index = close + 1;
      continue;
    }
    if (char === "`") {
      const close = text.indexOf("`", index + 1);
      if (close < 0) {
        parsed.complete = false;
        break;
      }
      parsed.substitutions.push(text.slice(index + 1, close));
      append("`…`");
      index = close + 1;
      continue;
    }
    if (char === "#" && word === null) {
      const end = text.indexOf("\n", index);
      index = end < 0 ? text.length : end;
      continue;
    }
    if (char === " " || char === "\t" || char === "\r") {
      endWord();
      index += 1;
      continue;
    }
    if (char === ">" || char === "<" || (char === "&" && next === ">")) {
      // A bare file descriptor before the operator ("2>") is not a word.
      if (word !== null && /^\d+$/u.test(word)) word = null;
      endWord();
      if (char === "<") {
        if (next === "<" && text[index + 2] === "<") {
          pendingRedirect = { kind: "read" };
          index += 3;
        } else if (next === "<") {
          pendingRedirect = { kind: "heredoc" };
          index += 2;
        } else {
          pendingRedirect = { kind: "read" };
          index += next === "&" ? 2 : 1;
        }
        continue;
      }
      let cursor = char === "&" ? index + 2 : index + 1;
      let appendMode = false;
      if (text[cursor] === ">") {
        appendMode = true;
        cursor += 1;
      } else if (text[cursor] === "|") {
        cursor += 1;
      }
      if (text[cursor] === "&") {
        // `>&2`: a descriptor, not a file.
        cursor += 1;
        while (cursor < text.length && /[\d-]/u.test(text[cursor]!)) cursor += 1;
        index = cursor;
        continue;
      }
      pendingRedirect = { kind: "write", append: appendMode };
      index = cursor;
      continue;
    }
    if (OPERATOR_START.has(char)) {
      if (char === "|") {
        if (next === "|") {
          endCommand(false);
          index += 2;
        } else {
          endCommand(true);
          index += next === "&" ? 2 : 1;
        }
        continue;
      }
      if (char === "&" && next === "&") {
        endCommand(false);
        index += 2;
        continue;
      }
      endCommand(false);
      if (char === "\n" && heredocs.length > 0) {
        // A here-document's body is data, not commands, except what an
        // unquoted delimiter lets the shell expand in it: `$(…)` and backticks run.
        let cursor = index + 1;
        for (const { delimiter, expands, stripTabs } of heredocs.splice(0)) {
          let found = false;
          const body: string[] = [];
          while (cursor <= text.length) {
            const lineEnd = text.indexOf("\n", cursor);
            const line = text.slice(cursor, lineEnd < 0 ? text.length : lineEnd);
            cursor = lineEnd < 0 ? text.length + 1 : lineEnd + 1;
            // The shell ends the body only on the delimiter alone on its line
            // (`<<-` first drops leading tabs); a looser match would desync.
            if ((stripTabs ? line.replace(/^\t+/u, "") : line) === delimiter) {
              found = true;
              break;
            }
            body.push(line);
          }
          if (!found) parsed.complete = false;
          if (expands && !expandedSubstitutions(body.join("\n"), parsed.substitutions))
            parsed.complete = false;
        }
        index = cursor;
        continue;
      }
      index += 1;
      continue;
    }
    append(char);
    index += 1;
  }
  if (heredocs.length > 0) parsed.complete = false;
  endCommand(false);
  return parsed;
}

// ---------------------------------------------------------------------------
// Reading the commands
// ---------------------------------------------------------------------------

const SHELLS = new Set(["sh", "bash", "zsh", "dash", "ksh", "fish"]);
const INTERPRETERS = new Set([
  ...SHELLS,
  "python",
  "python2",
  "python3",
  "node",
  "nodejs",
  "ruby",
  "perl",
  "php",
  "deno",
  "bun",
  "tsx",
  "ts-node",
  "osascript",
]);
const SCRIPT_RUNNERS: Record<string, string> = {
  python: "Python",
  python2: "Python",
  python3: "Python",
  node: "Node",
  nodejs: "Node",
  ruby: "Ruby",
  perl: "Perl",
  php: "PHP",
  deno: "Deno",
  bun: "Bun",
  tsx: "Node",
  "ts-node": "Node",
  sh: "the shell",
  bash: "the shell",
  zsh: "the shell",
  dash: "the shell",
};
const FETCHERS = new Set(["curl", "wget"]);
const NETWORK_COMMANDS = new Set([
  "curl",
  "wget",
  "ssh",
  "scp",
  "sftp",
  "ftp",
  "nc",
  "ncat",
  "netcat",
  "telnet",
  "http",
  "https",
  "xh",
  "ping",
  "dig",
  "nslookup",
  "host",
  "npx",
  "bunx",
  "pnpx",
  "gh",
]);
const NETWORK_SUBCOMMANDS: Record<string, ReadonlySet<string>> = {
  git: new Set(["push", "pull", "fetch", "clone", "ls-remote", "submodule", "remote"]),
  npm: new Set([
    "install",
    "i",
    "add",
    "ci",
    "publish",
    "update",
    "upgrade",
    "exec",
    "create",
    "init",
    "login",
    "unpublish",
    "dist-tag",
  ]),
  pnpm: new Set(["install", "i", "add", "update", "up", "upgrade", "publish", "dlx", "create"]),
  yarn: new Set(["install", "add", "upgrade", "up", "publish", "dlx", "create"]),
  bun: new Set(["install", "i", "add", "update", "upgrade", "publish", "create", "x"]),
  pip: new Set(["install", "download"]),
  pip3: new Set(["install", "download"]),
  uv: new Set(["add", "sync", "pip", "tool", "lock"]),
  pipx: new Set(["install", "run", "upgrade"]),
  poetry: new Set(["install", "add", "update", "publish"]),
  brew: new Set(["install", "upgrade", "update", "tap", "reinstall", "fetch"]),
  gem: new Set(["install", "update", "push"]),
  cargo: new Set(["install", "add", "update", "publish", "fetch"]),
  go: new Set(["get", "install", "mod"]),
  docker: new Set(["pull", "push", "login"]),
  apt: new Set(["install", "update", "upgrade"]),
  "apt-get": new Set(["install", "update", "upgrade"]),
  softwareupdate: new Set(["--install", "-i", "--download", "-d", "--list", "-l"]),
};
const DELETERS = new Set(["rm", "rmdir", "unlink", "shred", "srm", "trash"]);
const STOPPERS = new Set(["kill", "pkill", "killall"]);
const LAUNCHCTL_STOPS = new Set(["unload", "stop", "remove", "bootout", "kill", "disable"]);
const POWER = new Set(["shutdown", "reboot", "halt", "poweroff"]);
const ADMIN = new Set(["sudo", "doas", "su", "pkexec"]);
const PERMISSIONS = new Set(["chmod", "chown", "chgrp", "chflags"]);
const TEMP_ROOTS = ["/tmp", "/private/tmp", "/var/tmp", "/var/folders", "/private/var/folders"];
const DEVICE_FILES = /^\/dev\/(null|zero|stdin|stdout|stderr|tty|u?random|fd\/\d+)$/u;

/**
 * Variables that make the next program load code or run a command Aiden can't
 * see in the command text: `LD_PRELOAD=./x.so ls`, `GIT_SSH_COMMAND='…' git fetch`.
 */
const CODE_LOADING_VARIABLES =
  /^(?:LD_PRELOAD|LD_LIBRARY_PATH|LD_AUDIT|DYLD_[A-Z_]+|GIT_SSH_COMMAND|GIT_SSH|GIT_EXTERNAL_DIFF|GIT_ASKPASS|SSH_ASKPASS|GIT_PAGER|PAGER|GIT_EDITOR|EDITOR|VISUAL|GIT_CONFIG_[A-Z_0-9]+|GIT_EXEC_PATH|BASH_ENV|ENV|PROMPT_COMMAND|ZDOTDIR|NODE_OPTIONS|NODE_PATH|PERL5OPT|PERL5LIB|PERLLIB|PYTHONSTARTUP|PYTHONPATH|PYTHONHOME|PYTHONUSERBASE|PYTHONINSPECT|RUBYOPT|RUBYLIB|GEM_PATH|GEM_HOME|JAVA_TOOL_OPTIONS|_JAVA_OPTIONS|JDK_JAVA_OPTIONS|CLASSPATH|GCONV_PATH|LUA_PATH|LUA_CPATH|LUA_INIT|NPM_CONFIG_[A-Z_]+|npm_config_[a-z_]+|MAKEFILES|MAKEFLAGS|GNUMAKEFLAGS)=/u;

/** Shell reserved words that only open or close a compound command: `{ rm -rf .; }`, `if …; then rm …; fi`. */
const RESERVED_PREFIXES = new Set([
  "!",
  "{",
  "}",
  "if",
  "then",
  "else",
  "elif",
  "fi",
  "do",
  "done",
  "while",
  "until",
]);

/** git's own options before the subcommand that take a value: `git -C dir clean`. */
const GIT_VALUE_OPTIONS = new Set([
  "-C",
  "-c",
  "--git-dir",
  "--work-tree",
  "--namespace",
  "--exec-path",
  "--config-env",
]);

/**
 * Words that only start another command: `sudo env FOO=1 nohup npm test`.
 * A command string a wrapper runs itself (`env -S '…'`) goes to `scripts`.
 */
function stripWrappers(words: readonly string[], seen: Set<string>, scripts?: string[]): string[] {
  let rest = [...words];
  for (;;) {
    while (
      rest.length > 0 &&
      (/^[A-Za-z_][A-Za-z0-9_]*=/u.test(rest[0]!) || RESERVED_PREFIXES.has(rest[0]!))
    ) {
      if (CODE_LOADING_VARIABLES.test(rest[0]!)) seen.add("unread");
      rest = rest.slice(1);
    }
    const name = baseName(rest[0] ?? "");
    if (ADMIN.has(name)) {
      seen.add("admin");
      rest = rest.slice(1);
      // sudo's own options, and the user an `-u` names.
      while (rest[0]?.startsWith("-"))
        rest = /^-[ugCDhpRrTt]$/u.test(rest[0]) ? rest.slice(2) : rest.slice(1);
      continue;
    }
    if (name === "env") {
      rest = rest.slice(1);
      while (rest[0]?.startsWith("-")) {
        const option = rest[0];
        // `env -S 'rm -rf .'` splits its value into the command it runs.
        const split = /^(?:-S|--split-string)$/u.test(option)
          ? rest[1]
          : option.startsWith("--split-string=")
            ? option.slice("--split-string=".length)
            : /^-S./u.test(option)
              ? option.slice(2)
              : undefined;
        if (split !== undefined) {
          const after = rest.slice(
            option.startsWith("--split-string=") || /^-S./u.test(option) ? 1 : 2,
          );
          // env splits on its own escapes (`\_` is a space), not the shell's: decode
          // the separators, and call any other escape or `${…}` unreadable.
          const decoded = split.replace(/\\_/gu, " ");
          if (/[\\$]/u.test(decoded)) seen.add("unread");
          if (scripts)
            scripts.push(
              [decoded, ...after.map((word) => `'${word.replace(/'/gu, "'\\''")}'`)].join(" "),
            );
          else seen.add("unread");
          return [];
        }
        rest = /^-[uC]$/u.test(option) ? rest.slice(2) : rest.slice(1);
      }
      continue;
    }
    if (
      [
        "nohup",
        "time",
        "command",
        "exec",
        "builtin",
        "caffeinate",
        "stdbuf",
        "unbuffer",
        "noglob",
      ].includes(name)
    ) {
      rest = rest.slice(1);
      while (rest[0]?.startsWith("-")) rest = rest.slice(1);
      continue;
    }
    if (name === "nice" || name === "ionice") {
      rest = rest.slice(1);
      while (rest[0]?.startsWith("-"))
        rest = /^-[nc]$/u.test(rest[0]) ? rest.slice(2) : rest.slice(1);
      continue;
    }
    if (name === "timeout" || name === "gtimeout") {
      rest = rest.slice(1);
      while (rest[0]?.startsWith("-"))
        rest = /^-[sk]$/u.test(rest[0]) ? rest.slice(2) : rest.slice(1);
      rest = rest.slice(1);
      continue;
    }
    if (name === "xargs") {
      rest = rest.slice(1);
      while (rest[0]?.startsWith("-"))
        rest = /^-[nIiLPdsEa]$/u.test(rest[0]) ? rest.slice(2) : rest.slice(1);
      continue;
    }
    return rest;
  }
}

function baseName(path: string): string {
  const parts = path.split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

function shownName(path: string): string {
  const name = baseName(path).replace(HIDDEN_CHARACTERS, "") || path;
  return clip(name, COMMAND_READING_LIMITS.name);
}

/** The words after the first `-c` of a shell (`bash -lc "…"`), or undefined. */
function shellScript(args: readonly string[]): string | undefined {
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index]!;
    if (!arg.startsWith("-") || arg === "--") return undefined;
    if (/^-[a-z]*c[a-z]*$/u.test(arg)) return args[index + 1];
  }
  return undefined;
}

/** The script file an interpreter runs, when it runs one (not `-c`, `-e`, `-m` or stdin). */
function scriptFile(args: readonly string[]): string | undefined {
  for (const arg of args) {
    if (arg === "-" || /^-[a-zA-Z]*[cemr]$/u.test(arg) || arg === "--eval" || arg === "--print")
      return undefined;
    if (arg.startsWith("-")) continue;
    return /[./]/u.test(arg) ? arg : undefined;
  }
  return undefined;
}

interface Reader {
  root?: string;
  home?: string;
  found: Set<string>;
  calm: Map<string, true>;
  depth: number;
  /** Names of files an earlier step downloaded, so running one later is a downloaded script. */
  downloads: Set<string>;
}

/** A path the command reaches outside the workspace folder (and outside temp folders). */
function outsideProject(word: string, reader: Reader): boolean {
  let path = word.includes("=") && word.startsWith("-") ? word.slice(word.indexOf("=") + 1) : word;
  if (path.includes("://")) return false;
  // A home path is the person's own files, even when the home folder itself sits under a temp root.
  let fromHome = false;
  if (path === "~" || path.startsWith("~/") || path.startsWith("~")) {
    if (!reader.home) return true;
    path =
      path === "~" ? reader.home : path.startsWith("~/") ? `${reader.home}${path.slice(1)}` : path;
    if (path.startsWith("~")) return true;
    fromHome = true;
  } else if (/^\$\{?HOME\}?(\/|$)/u.test(path)) {
    if (!reader.home) return true;
    path = path.replace(/^\$\{?HOME\}?/u, reader.home);
    fromHome = true;
  }
  // Relative paths start at the project folder; `src/../../x` still climbs out of it.
  if (!path.startsWith("/")) return climbsOut(path);
  if (DEVICE_FILES.test(path)) return false;
  if (!fromHome && TEMP_ROOTS.some((root) => path === root || path.startsWith(`${root}/`)))
    return false;
  const root = reader.root?.replace(/\/+$/u, "");
  if (root && (path === root || path.startsWith(`${root}/`))) {
    // `/project/../elsewhere` climbs back out.
    return climbsOut(path.slice(root.length));
  }
  return true;
}

/** Whether a path, read from a folder, ends up above that folder at any step. */
function climbsOut(path: string): boolean {
  let depth = 0;
  for (const segment of path.split("/")) {
    if (segment === "..") depth -= 1;
    else if (segment !== "" && segment !== ".") depth += 1;
    if (depth < 0) return true;
  }
  return false;
}

/** The file name a URL saves as (`curl -O`, a bare `wget`). */
function urlFileName(url: string): string | undefined {
  const match = /^[a-z][a-z0-9+.-]*:\/\/[^/?#]*(\/[^?#]*)?/iu.exec(url);
  const name = match?.[1] ? baseName(match[1]) : "";
  return name && name !== "/" ? name : undefined;
}

/** wget's short options that take a value, so a cluster such as `-qO file` ends at one. */
const WGET_VALUE_OPTIONS = new Set([
  "O",
  "o",
  "a",
  "P",
  "t",
  "T",
  "w",
  "e",
  "i",
  "U",
  "Q",
  "D",
  "B",
  "l",
  "A",
  "R",
  "I",
  "X",
]);

/** The files a `curl` or `wget` call saves what it downloads to. */
function fetchedFiles(name: string, args: readonly string[]): string[] {
  const files: string[] = [];
  const urls = args.filter((arg) => /^[a-z][a-z0-9+.-]*:\/\//iu.test(arg));
  let remoteName = false;
  let explicit = false;
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index]!;
    if (name === "curl") {
      if (arg === "--output" || arg === "-o") {
        if (args[index + 1]) files.push(args[index + 1]!);
        index += 1;
      } else if (arg.startsWith("--output=")) {
        files.push(arg.slice("--output=".length));
      } else if (arg === "--remote-name" || arg === "--remote-name-all") {
        remoteName = true;
      } else if (/^-[a-zA-Z]+$/u.test(arg)) {
        if (arg.includes("O")) remoteName = true;
        // `-fsSLo file`: the file follows the flag that takes it.
        if (arg.endsWith("o") && args[index + 1]) {
          files.push(args[index + 1]!);
          index += 1;
        }
      } else if (/^-[a-zA-Z]*o./u.test(arg) && !arg.startsWith("--")) {
        files.push(arg.slice(arg.indexOf("o") + 1));
      }
    } else {
      if (arg === "-O" || arg === "--output-document") {
        if (args[index + 1]) files.push(args[index + 1]!);
        explicit = true;
        index += 1;
      } else if (arg.startsWith("--output-document=")) {
        files.push(arg.slice("--output-document=".length));
        explicit = true;
      } else if (/^-[a-zA-Z]/u.test(arg)) {
        // A short-option cluster (`-qO file`, `-qOfile`): the first option that takes a value ends it.
        for (let at = 1; at < arg.length; at += 1) {
          const option = arg[at]!;
          if (!WGET_VALUE_OPTIONS.has(option)) continue;
          const value = arg.slice(at + 1) || args[index + 1];
          if (!arg.slice(at + 1)) index += 1;
          if (option === "O" && value) {
            files.push(value);
            explicit = true;
          }
          break;
        }
      }
    }
  }
  // A bare `wget URL` saves under the URL's own file name, as `curl -O` does.
  if (remoteName || (name === "wget" && !explicit)) {
    for (const url of urls) {
      const file = urlFileName(url);
      if (file) files.push(file);
    }
  }
  return files.filter((file) => file !== "-");
}

/**
 * git's subcommand after its own options (`git -C . clean -fdx`). A `-c` that
 * sets something git runs as a command (`core.sshCommand`, `core.fsmonitor`,
 * a pager, an editor, a `!` alias) is something Aiden can't read.
 */
function gitConfigRunsCode(setting: string): boolean {
  const equals = setting.indexOf("=");
  const key = (equals < 0 ? setting : setting.slice(0, equals)).toLowerCase();
  const value = equals < 0 ? "" : setting.slice(equals + 1);
  if (key.startsWith("alias.")) return value.trimStart().startsWith("!");
  return /^(?:core\.(?:sshcommand|fsmonitor|pager|editor|hookspath|askpass|gitproxy)|pager\..+|sequence\.editor|diff\.external|.+\.(?:command|cmd|program|helper|textconv|clean|smudge|process))$/u.test(
    key,
  );
}

function gitSubcommand(args: readonly string[], found: Set<string>): string | undefined {
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index]!;
    if (!arg.startsWith("-")) return arg;
    let value: string | undefined;
    if (GIT_VALUE_OPTIONS.has(arg)) {
      value = args[index + 1];
      index += 1;
    } else if (/^-c./u.test(arg)) {
      value = arg.slice(2);
    } else if (/^--(?:git-dir|work-tree|namespace|exec-path|config-env)=/u.test(arg)) {
      // Attached spellings take their value with them.
      if (arg.startsWith("--config-env=")) found.add("unread");
      continue;
    }
    if ((arg === "-c" || /^-c./u.test(arg)) && value !== undefined && gitConfigRunsCode(value))
      found.add("unread");
    if (arg === "--config-env") found.add("unread");
  }
  return undefined;
}

function readCommands(text: string, reader: Reader): void {
  if (reader.depth > 4) {
    reader.found.add("unread");
    return;
  }
  const parsed = parseShell(text);
  if (!parsed.complete) reader.found.add("unread");
  const nested = { ...reader, depth: reader.depth + 1 };
  for (const substitution of parsed.substitutions) readCommands(substitution, nested);
  for (const write of parsed.writes) {
    if (DEVICE_FILES.test(write.path)) continue;
    if (outsideProject(write.path, reader)) reader.found.add("outside");
    reader.calm.set(`${write.append ? "Edits" : "Writes"} ${shownName(write.path)}`, true);
  }
  // A fetch earlier in a pipeline, and whether it reaches a shell.
  let fetchInPipeline = false;
  const fetchSubstitution = parsed.substitutions.some((body) =>
    parseShell(body).commands.some(({ words }) =>
      FETCHERS.has(baseName(stripWrappers(words, new Set())[0] ?? "")),
    ),
  );
  for (const { words: raw, pipedFrom, writes } of parsed.commands) {
    if (!pipedFrom) fetchInPipeline = false;
    const wrapped: string[] = [];
    const words = stripWrappers(raw, reader.found, wrapped);
    for (const script of wrapped) readCommands(script, nested);
    if (words.length === 0) continue;
    const name = baseName(words[0]!);
    const args = words.slice(1);
    // `export LD_PRELOAD=…` loads code into every later program just the same.
    if (
      ["export", "declare", "typeset", "local", "readonly"].includes(name) &&
      args.some((arg) => CODE_LOADING_VARIABLES.test(arg))
    ) {
      reader.found.add("unread");
    }
    // A downloaded file run later in the same command: `curl -o x.sh URL && sh x.sh`, `wget URL/x.sh && ./x.sh`.
    const ran = INTERPRETERS.has(name)
      ? (scriptFile(args) ?? args.find((arg) => !arg.startsWith("-")))
      : name === "source" || name === "."
        ? args[0]
        : words[0]!.includes("/")
          ? words[0]
          : undefined;
    if (ran && reader.downloads.has(baseName(ran))) reader.found.add("downloaded");
    if (FETCHERS.has(name)) {
      for (const file of [...fetchedFiles(name, args), ...writes])
        reader.downloads.add(baseName(file));
    }
    for (const arg of args) if (outsideProject(arg, reader)) reader.found.add("outside");
    if (words[0]!.startsWith("~") || words[0]!.startsWith("..")) reader.found.add("outside");
    // What runs is only known when it runs: `$CMD`, `$(…)`, or `eval "$(…)"`.
    if (/[$`]/u.test(words[0]!)) reader.found.add(fetchSubstitution ? "downloaded" : "unread");

    if (
      INTERPRETERS.has(name) &&
      ((pipedFrom && fetchInPipeline && !scriptFile(args)) || fetchSubstitution)
    ) {
      reader.found.add("downloaded");
    }
    if (FETCHERS.has(name)) fetchInPipeline = true;

    if (NETWORK_COMMANDS.has(name)) reader.found.add("internet");
    const subcommand =
      name === "git" ? gitSubcommand(args, reader.found) : args.find((arg) => !arg.startsWith("-"));
    if (subcommand && NETWORK_SUBCOMMANDS[name]?.has(subcommand)) reader.found.add("internet");
    if (
      name === "softwareupdate" &&
      args.some((arg) => NETWORK_SUBCOMMANDS.softwareupdate!.has(arg))
    )
      reader.found.add("internet");
    if (name === "yarn" && !subcommand) reader.found.add("internet");
    if (
      (name === "python" || name === "python3") &&
      args[0] === "-m" &&
      (args[1] === "pip" || args[1] === "ensurepip") &&
      args.includes("install")
    ) {
      reader.found.add("internet");
    }
    if (
      name === "rsync" &&
      args.some((arg) => arg.startsWith("rsync://") || /^(?:[\w.-]+@)?[\w.-]+:/u.test(arg))
    )
      reader.found.add("internet");
    if (name === "rsync" && args.some((arg) => arg.startsWith("--delete")))
      reader.found.add("deletes");

    if (DELETERS.has(name)) reader.found.add("deletes");
    if (name === "git" && (subcommand === "clean" || subcommand === "rm"))
      reader.found.add("deletes");
    if (name === "find") {
      if (args.includes("-delete")) reader.found.add("deletes");
      const exec = args.findIndex((arg) => arg === "-exec" || arg === "-execdir" || arg === "-ok");
      if (exec >= 0) {
        const end = args.findIndex((arg, index) => index > exec && (arg === ";" || arg === "+"));
        const inner = args.slice(exec + 1, end < 0 ? undefined : end);
        readWords(inner, nested);
      }
    }
    if (STOPPERS.has(name)) reader.found.add("stops");
    if (name === "launchctl" && subcommand && LAUNCHCTL_STOPS.has(subcommand))
      reader.found.add("stops");
    if (POWER.has(name)) reader.found.add("power");
    if (name === "osascript") {
      const script = args.join(" ");
      if (/administrator privileges/iu.test(script)) reader.found.add("admin");
      if (/\bto quit\b|\bquit app\b/iu.test(script)) reader.found.add("stops");
    }
    if (PERMISSIONS.has(name)) reader.calm.set("Changes file permissions", true);

    if (SHELLS.has(name) || name === "eval") {
      const script =
        name === "eval" ? (args[0] === "--" ? args.slice(1) : args).join(" ") : shellScript(args);
      if (script !== undefined) readCommands(script, nested);
    }

    // Calm steps, named the way the person sees the files.
    const operands = args.filter((arg) => !arg.startsWith("-"));
    if (name === "mkdir")
      for (const folder of operands) reader.calm.set(`Makes folder ${shownName(folder)}`, true);
    if (name === "touch")
      for (const file of operands) reader.calm.set(`Creates ${shownName(file)}`, true);
    if (name === "mv") reader.calm.set("Moves or renames files", true);
    if (name === "cp" || name === "ditto") reader.calm.set("Copies files", true);
    if (
      (name === "sed" || name === "gsed") &&
      args.some(
        (arg) =>
          arg === "-i" || arg.startsWith("-i") || arg === "--in-place" || /^-[a-zA-Z]*i/u.test(arg),
      )
    ) {
      const file = operands[operands.length - 1];
      if (file && operands.length >= 2) reader.calm.set(`Edits ${shownName(file)}`, true);
    }
    if (name === "perl" && args.some((arg) => /^-[a-zA-Z]*i/u.test(arg))) {
      const file = operands[operands.length - 1];
      if (file && operands.length >= 2) reader.calm.set(`Edits ${shownName(file)}`, true);
    }
    if (name === "tee") {
      const appending = args.includes("-a") || args.includes("--append");
      for (const file of operands) {
        if (DEVICE_FILES.test(file)) continue;
        reader.calm.set(`${appending ? "Edits" : "Writes"} ${shownName(file)}`, true);
      }
    }
    if (SCRIPT_RUNNERS[name]) {
      const file = scriptFile(args);
      if (file) reader.calm.set(`Runs ${shownName(file)} with ${SCRIPT_RUNNERS[name]}`, true);
    }
  }
}

function readWords(words: readonly string[], reader: Reader): void {
  // Already split: quote each word so it is read back as one.
  readCommands(words.map((word) => `'${word.replace(/'/gu, "'\\''")}'`).join(" "), reader);
}

const RISK_LABELS: Array<[string, string]> = [
  ["unread", "Aiden can’t read all of this command"],
  ["downloaded", "Runs a script from the internet"],
  ["deletes", "Deletes files"],
  ["admin", "Needs admin rights"],
  ["outside", "Uses files outside this project"],
  ["internet", "Uses the internet"],
  ["stops", "Stops programs"],
  ["power", "Shuts down or restarts the computer"],
];

/**
 * Aiden's own tags for a shell command: what it would do that the person
 * should know, read from the command text alone. Risky tags come first and are
 * never dropped; calm ones fill what room is left.
 */
export function commandTags(
  command: string,
  options: { workspaceRoot?: string; home?: string } = {},
): CommandTag[] {
  const reader: Reader = {
    ...(options.workspaceRoot ? { root: options.workspaceRoot } : {}),
    ...(options.home ? { home: options.home.replace(/\/+$/u, "") } : {}),
    found: new Set(),
    calm: new Map(),
    depth: 0,
    downloads: new Set(),
  };
  if (command.length > COMMAND_READING_LIMITS.command) reader.found.add("unread");
  else readCommands(command, reader);
  const risky = RISK_LABELS.filter(([key]) => reader.found.has(key)).map(([, label]) => ({
    label,
    tone: "risk" as const,
  }));
  const room = Math.max(0, COMMAND_READING_LIMITS.tags - risky.length);
  const calm = [...reader.calm.keys()].slice(0, room).map((label) => ({
    label: clip(label, COMMAND_READING_LIMITS.tagLabel),
    tone: "calm" as const,
  }));
  return [...risky, ...calm];
}

/** The plain-words reading for one approval: the model's description and Aiden's tags. */
export function commandReading(
  command: string,
  description: unknown,
  options: { workspaceRoot?: string; home?: string } = {},
): CommandReading {
  const explanation = commandExplanation(description);
  return { ...(explanation ? { explanation } : {}), tags: commandTags(command, options) };
}

/**
 * The reading for a tool call that needs approval, when the call runs a shell
 * command (`run_command`). Anything else has none.
 */
export function commandReadingForCall(
  toolName: string,
  args: unknown,
  options: { workspaceRoot?: string; home?: string } = {},
): CommandReading | undefined {
  if (
    toolName !== "run_command" ||
    typeof args !== "object" ||
    args === null ||
    Array.isArray(args)
  )
    return undefined;
  const { command, description } = args as Record<string, unknown>;
  if (typeof command !== "string" || !command.trim()) return undefined;
  return commandReading(command, description, options);
}

/** Validates a reading received over IPC or from a journal. Anything malformed is dropped, never repaired. */
export function parseCommandReading(value: unknown): CommandReading | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  if (Object.keys(record).some((key) => key !== "explanation" && key !== "tags")) return undefined;
  if (!Array.isArray(record.tags) || record.tags.length > COMMAND_READING_LIMITS.tags)
    return undefined;
  const tags: CommandTag[] = [];
  for (const entry of record.tags as unknown[]) {
    if (typeof entry !== "object" || entry === null || Array.isArray(entry)) return undefined;
    const { label, tone, ...rest } = entry as Record<string, unknown>;
    if (Object.keys(rest).length > 0) return undefined;
    if (
      typeof label !== "string" ||
      !label.trim() ||
      [...label].length > COMMAND_READING_LIMITS.tagLabel
    )
      return undefined;
    if (tone !== "calm" && tone !== "risk") return undefined;
    tags.push({ label, tone });
  }
  if (record.explanation !== undefined) {
    const explanation = commandExplanation(record.explanation);
    if (!explanation || explanation !== record.explanation) return undefined;
    return { explanation, tags };
  }
  return { tags };
}

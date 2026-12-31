// Pure main-thread-safe language resolution for syntax highlighting.
//
// Keeps grammar name validation and file-extension mapping completely free of
// highlight.js imports so the main window initial JS closure never pulls in
// highlight.js core or any grammar chunks.

export const SUPPORTED_HIGHLIGHT_LANGUAGES = [
  "bash",
  "c",
  "cpp",
  "csharp",
  "css",
  "dart",
  "diff",
  "dockerfile",
  "elixir",
  "go",
  "graphql",
  "haskell",
  "ini",
  "java",
  "javascript",
  "json",
  "kotlin",
  "less",
  "lua",
  "makefile",
  "markdown",
  "objectivec",
  "perl",
  "php",
  "plaintext",
  "powershell",
  "protobuf",
  "python",
  "r",
  "ruby",
  "rust",
  "scala",
  "scss",
  "shell",
  "sql",
  "swift",
  "typescript",
  "xml",
  "yaml",
] as const;

export type HighlightLanguage = (typeof SUPPORTED_HIGHLIGHT_LANGUAGES)[number];

const SUPPORTED_SET: ReadonlySet<string> = new Set<string>(SUPPORTED_HIGHLIGHT_LANGUAGES);

// Fence labels and file extensions models/files commonly use, mapped onto one
// of the 39 supported highlight.js grammars.
const ALIASES: Readonly<Record<string, HighlightLanguage>> = {
  atom: "xml",
  "c++": "cpp",
  "c#": "csharp",
  cc: "cpp",
  cfg: "ini",
  cjs: "javascript",
  conf: "ini",
  console: "shell",
  cs: "csharp",
  cts: "typescript",
  cxx: "cpp",
  docker: "dockerfile",
  ex: "elixir",
  exs: "elixir",
  gemspec: "ruby",
  golang: "go",
  gql: "graphql",
  h: "c",
  hh: "cpp",
  hpp: "cpp",
  hs: "haskell",
  htm: "xml",
  html: "xml",
  hxx: "cpp",
  js: "javascript",
  jsonc: "json",
  jsx: "javascript",
  kt: "kotlin",
  kts: "kotlin",
  m: "objectivec",
  make: "makefile",
  md: "markdown",
  mjs: "javascript",
  mk: "makefile",
  mkdown: "markdown",
  mm: "objectivec",
  mts: "typescript",
  objc: "objectivec",
  patch: "diff",
  pl: "perl",
  plist: "xml",
  pm: "perl",
  proto: "protobuf",
  ps: "powershell",
  ps1: "powershell",
  psm1: "powershell",
  py: "python",
  rb: "ruby",
  rs: "rust",
  rss: "xml",
  sh: "bash",
  shellsession: "shell",
  svg: "xml",
  text: "plaintext",
  toml: "ini",
  ts: "typescript",
  tsx: "typescript",
  txt: "plaintext",
  xhtml: "xml",
  yml: "yaml",
  zsh: "bash",
};

const SPECIAL_FILENAMES: Readonly<Record<string, HighlightLanguage>> = {
  dockerfile: "dockerfile",
  makefile: "makefile",
  gnumakefile: "makefile",
  gemfile: "ruby",
  rakefile: "ruby",
  podfile: "ruby",
  ".bashrc": "bash",
  ".zshrc": "bash",
  ".bash_profile": "bash",
  ".zprofile": "bash",
};

/** Map a fence label to a supported grammar name, or `undefined` for plain text. */
export function resolveHighlightLanguage(label: string | undefined): HighlightLanguage | undefined {
  if (!label) return undefined;
  const normalized = label.trim().toLowerCase();
  if (!normalized) return undefined;
  const aliased = Object.prototype.hasOwnProperty.call(ALIASES, normalized)
    ? ALIASES[normalized]
    : undefined;
  const candidate = aliased ?? normalized;
  return SUPPORTED_SET.has(candidate) ? (candidate as HighlightLanguage) : undefined;
}

/** Map a workspace file path (extension or well-known filename) to a supported grammar name. */
export function resolveHighlightLanguageForPath(
  filePath: string | undefined,
): HighlightLanguage | undefined {
  if (!filePath) return undefined;
  const trimmed = filePath.trim();
  if (!trimmed) return undefined;
  const basename = trimmed.split(/[\\/]/u).pop()?.toLowerCase() ?? "";
  if (!basename) return undefined;

  if (Object.prototype.hasOwnProperty.call(SPECIAL_FILENAMES, basename)) {
    return SPECIAL_FILENAMES[basename];
  }
  if (basename.startsWith("dockerfile.")) {
    return "dockerfile";
  }

  const lastDot = basename.lastIndexOf(".");
  if (lastDot <= 0 || lastDot === basename.length - 1) return undefined;
  return resolveHighlightLanguage(basename.slice(lastDot + 1));
}

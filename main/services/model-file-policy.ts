import * as path from "node:path";

const PROTECTED_CREDENTIAL_FILE_NAMES = new Set([
  "auth.json",
  "credentials",
  "credentials.json",
  "id_dsa",
  "id_ecdsa",
  "id_ed25519",
  "id_rsa",
  "identity",
  "service-account.json",
  "service_account.json",
  ".git-credentials",
  ".gitconfig",
  ".bunfig.toml",
  ".netrc",
  ".npmrc",
  ".pnpmrc",
  ".pypirc",
  ".sentryclirc",
  ".terraformrc",
  ".vault-token",
  ".yarnrc",
  ".yarnrc.yml",
  "_netrc",
]);
const PROTECTED_CREDENTIAL_FILE_EXTENSIONS = new Set([
  ".asc",
  ".der",
  ".jks",
  ".kdbx",
  ".key",
  ".keystore",
  ".p12",
  ".pem",
  ".pfx",
  ".ppk",
]);
const PROTECTED_CREDENTIAL_DATA_EXTENSIONS = new Set([
  ".conf",
  ".config",
  ".ini",
  ".json",
  ".toml",
  ".txt",
  ".xml",
  ".yaml",
  ".yml",
]);
const SAFE_CREDENTIAL_FAMILY_SOURCE_EXTENSIONS = new Set([
  ".c",
  ".cjs",
  ".cpp",
  ".cs",
  ".go",
  ".h",
  ".hpp",
  ".java",
  ".js",
  ".jsx",
  ".kt",
  ".kts",
  ".md",
  ".mjs",
  ".php",
  ".py",
  ".rb",
  ".rs",
  ".swift",
  ".ts",
  ".tsx",
]);
const CREDENTIAL_WRAPPER_EXTENSIONS = new Set([
  ...PROTECTED_CREDENTIAL_DATA_EXTENSIONS,
  ".backup",
  ".bak",
  ".bz2",
  ".copy",
  ".gz",
  ".old",
  ".orig",
  ".original",
  ".save",
  ".saved",
  ".swp",
  ".temp",
  ".tar",
  ".tgz",
  ".tmp",
  ".7z",
  ".rar",
  ".xz",
  ".zip",
  ".zst",
]);
const PROTECTED_CREDENTIAL_DIRECTORY_NAMES = new Set([
  ".aws",
  ".azure",
  ".bundle",
  ".cargo",
  ".dbt",
  ".docker",
  ".gem",
  ".git",
  ".gnupg",
  ".gradle",
  ".hex",
  ".kube",
  ".m2",
  ".nuget",
  ".password-store",
  ".ssh",
  ".terraform",
  ".terraform.d",
]);
const PROTECTED_CREDENTIAL_PATH_PREFIXES = [
  ".config/gcloud",
  ".config/composer",
  ".config/doctl",
  ".config/gh",
  ".config/heroku",
  ".config/hub",
  ".config/op",
  ".config/pypoetry",
  ".config/rclone",
  ".config/containers",
  ".local/share/keyrings",
] as const;
const SAFE_HIDDEN_DIRECTORY_NAMES = new Set([
  ".changeset",
  ".circleci",
  ".claude",
  ".devcontainer",
  ".github",
  ".husky",
  ".storybook",
  ".vscode",
]);
const SAFE_ENVIRONMENT_FILE_NAMES = new Set([".env.example"]);
const SAFE_HIDDEN_FILE_NAMES = new Set([
  ".browserslistrc",
  ".commitlintrc",
  ".dockerignore",
  ".editorconfig",
  ".env.example",
  ".eslintignore",
  ".eslintrc",
  ".gitattributes",
  ".gitignore",
  ".lintstagedrc",
  ".markdownlint",
  ".markdownlintignore",
  ".node-version",
  ".npmignore",
  ".nvmrc",
  ".prettierignore",
  ".prettierrc",
  ".python-version",
  ".ruby-version",
  ".swiftlint.yml",
  ".stylelintrc",
  ".tool-versions",
  ".watchmanconfig",
]);
const SAFE_HIDDEN_CONFIG_EXTENSIONS = [".cjs", ".js", ".json", ".mjs", ".yaml", ".yml"] as const;
const SAFE_HIDDEN_CONFIG_BASES = [
  ".commitlintrc",
  ".eslintrc",
  ".lintstagedrc",
  ".markdownlint",
  ".prettierrc",
  ".stylelintrc",
] as const;

function isSafeEnvironmentExample(segment: string): boolean {
  return SAFE_ENVIRONMENT_FILE_NAMES.has(segment.toLocaleLowerCase("en-US"));
}

function isSafeHiddenFileName(segment: string): boolean {
  if (SAFE_HIDDEN_FILE_NAMES.has(segment)) return true;
  return SAFE_HIDDEN_CONFIG_BASES.some((base) =>
    SAFE_HIDDEN_CONFIG_EXTENSIONS.some((extension) => segment === `${base}${extension}`),
  );
}

/** Separators folded to `_` before the family patterns run. */
const CREDENTIAL_SEPARATORS = /[\p{Z}\p{Pd}\p{Pc}\u00b7\u2022\u2219]+/gu;
/** Names in a credential family: a match with a data or unknown extension is protected. */
const CREDENTIAL_FAMILY_PATTERNS: readonly RegExp[] = [
  /(?:^|[._-])(?:auth|oauth|credentials?|creds?|passwords?|secrets?|tokens?)(?:[._-]|$)/u,
  /(?:^|[._-])(?:htpasswd|passwd|pw|pwd|shadow)(?:[._-]|$)/u,
  /(?:^|[._-])(?:(?:key|trust)[._-]?store|keychain|keyring|vault|wallet|logins?|kubeconfig|dockerconfigjson)(?:[._-]|$)/u,
  /(?:^|[._-])client[._-]?secret(?:[._-]|$)/u,
  /(?:^|[._-])service[._-]?account(?:[._-]|$)/u,
  /(?:^|[._-])(?:adc|sp|service[._-]?principal)(?:[._-]|$)/u,
  /(?:^|[._-])(?:pat|personal[._-]?access[._-]?tokens?)(?:[._-]|$)/u,
  /(?:^|[-_])(?:gpg|pgp|putty)(?:[-_]|$)/u,
  /(?:^|[._-])(?:(?:api|access|auth|bearer|consumer|private|refresh|secret)[._-]?)?(?:keys?|tokens?)(?:[._-]|$)/u,
];
/** Backup and editor suffixes dropped before a name is checked. */
const CREDENTIAL_BACKUP_SUFFIX = /[._-](?:backup|bak|copy|old|orig|original|save|saved|swp|temp|tmp)(?=[._-]|$)/gu;
/** A public SSH key, which is never protected. */
const PUBLIC_SSH_KEY = /^id_(?:dsa|ecdsa|ed25519|rsa)(?:_sk)?\.pub$/u;
/** A numbered rotation extension (`.1`, `.20261129`), unwrapped like a backup. */
const NUMBERED_EXTENSION = /^\.\d{1,14}$/u;

function containsCredentialFamily(value: string): boolean {
  const candidate = value.normalize("NFKC").replace(CREDENTIAL_SEPARATORS, "_");
  return CREDENTIAL_FAMILY_PATTERNS.some((pattern) => pattern.test(candidate));
}

function isProtectedCredentialFileName(segment: string): boolean {
  let candidate = segment.replace(/~/gu, "").replace(CREDENTIAL_BACKUP_SUFFIX, "");
  for (;;) {
    if (PROTECTED_CREDENTIAL_FILE_NAMES.has(candidate)) return true;
    const extension = path.extname(candidate);
    const stem = extension ? candidate.slice(0, -extension.length) : candidate;
    const credentialFamily = containsCredentialFamily(candidate) || containsCredentialFamily(stem);
    if (
      credentialFamily &&
      (extension.length === 0 ||
        extension === ".pub" ||
        PROTECTED_CREDENTIAL_DATA_EXTENSIONS.has(extension) ||
        !SAFE_CREDENTIAL_FAMILY_SOURCE_EXTENSIONS.has(extension))
    ) {
      return true;
    }
    if (PUBLIC_SSH_KEY.test(candidate)) return false;
    if (PROTECTED_CREDENTIAL_FILE_EXTENSIONS.has(extension)) return true;
    if (
      !extension ||
      (!CREDENTIAL_WRAPPER_EXTENSIONS.has(extension) && !NUMBERED_EXTENSION.test(extension))
    ) {
      return false;
    }
    candidate = stem;
  }
}

export type ProtectedPathFinalKind = "directory" | "file" | "unknown";

/** Keep common credential-bearing paths out of every model-visible filesystem result. */
export function isProtectedCredentialPath(
  relativePath: string,
  finalKind: ProtectedPathFinalKind = "unknown",
): boolean {
  const rawSegments = relativePath
    .split(/[\\/]/)
    .filter((segment) => segment.length > 0 && segment !== "." && segment !== "..");
  const segments = rawSegments.map((segment) => segment.toLocaleLowerCase("en-US"));
  if (
    segments.some(
      (segment) =>
        segment === ".env" ||
        (segment.startsWith(".env.") && !isSafeEnvironmentExample(segment)) ||
        segment === ".envrc" ||
        segment.startsWith(".envrc.") ||
        isProtectedCredentialFileName(segment) ||
        PROTECTED_CREDENTIAL_DIRECTORY_NAMES.has(segment),
    )
  ) {
    return true;
  }
  for (let index = 0; index < segments.length; index += 1) {
    const segment = segments[index] ?? "";
    if (!segment.startsWith(".")) continue;
    const isFinalSegment = index === segments.length - 1;
    if (
      SAFE_HIDDEN_DIRECTORY_NAMES.has(segment) &&
      (!isFinalSegment || finalKind === "directory")
    ) {
      continue;
    }
    if (isFinalSegment && finalKind === "file" && isSafeHiddenFileName(segment)) continue;
    return true;
  }
  const normalized = segments.join("/");
  return PROTECTED_CREDENTIAL_PATH_PREFIXES.some((prefix) =>
    `/${normalized}/`.includes(`/${prefix}/`),
  );
}

/** Preserve the parent agent's established narrow `.env*` read/search exclusion. */
export function isEnvironmentSecretPath(relativePath: string): boolean {
  return relativePath
    .split(/[\\/]/)
    .some((segment) => {
      const normalized = segment.toLocaleLowerCase("en-US");
      return (
        normalized === ".env" ||
        (normalized.startsWith(".env.") && !isSafeEnvironmentExample(normalized))
      );
    });
}


const pattern = (expression: RegExp) => ({ source: expression.source, flags: expression.flags });

/**
 * The credential rule as JSON-safe data: every list and pattern
 * `isProtectedCredentialPath` uses. The design app template's vite.config.js
 * carries a generated copy (`npm run design-app:credential-rule`), since it
 * can't import Aiden's code; its tests require the two to agree.
 */
export const PROTECTED_CREDENTIAL_RULE = Object.freeze({
  fileNames: [...PROTECTED_CREDENTIAL_FILE_NAMES],
  fileExtensions: [...PROTECTED_CREDENTIAL_FILE_EXTENSIONS],
  dataExtensions: [...PROTECTED_CREDENTIAL_DATA_EXTENSIONS],
  safeFamilySourceExtensions: [...SAFE_CREDENTIAL_FAMILY_SOURCE_EXTENSIONS],
  wrapperExtensions: [...CREDENTIAL_WRAPPER_EXTENSIONS],
  directoryNames: [...PROTECTED_CREDENTIAL_DIRECTORY_NAMES],
  pathPrefixes: [...PROTECTED_CREDENTIAL_PATH_PREFIXES],
  safeHiddenDirectoryNames: [...SAFE_HIDDEN_DIRECTORY_NAMES],
  safeEnvironmentFileNames: [...SAFE_ENVIRONMENT_FILE_NAMES],
  safeHiddenFileNames: [...SAFE_HIDDEN_FILE_NAMES],
  safeHiddenConfigBases: [...SAFE_HIDDEN_CONFIG_BASES],
  safeHiddenConfigExtensions: [...SAFE_HIDDEN_CONFIG_EXTENSIONS],
  separators: pattern(CREDENTIAL_SEPARATORS),
  familyPatterns: CREDENTIAL_FAMILY_PATTERNS.map(pattern),
  backupSuffix: pattern(CREDENTIAL_BACKUP_SUFFIX),
  publicSshKey: pattern(PUBLIC_SSH_KEY),
  numberedExtension: pattern(NUMBERED_EXTENSION),
});

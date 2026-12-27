/**
 * Canonical private wire-key sets and key normalizer shared across main,
 * renderer, and CLI boundaries. Keep this module free of Node and Electron
 * imports so it bundles cleanly in Vite and the CLI build.
 */

export function normalizePrivateWireKey(key: string): string {
  return key.replace(/[-_.\s]/gu, "").toLocaleLowerCase("en-US");
}

const PRIVATE_BOT_WIRE_KEYS = [
  "credential",
  "credentials",
  "secret",
  "secrets",
  "apikey",
  "token",
  "accesstoken",
  "refreshtoken",
  "header",
  "headers",
  "endpoint",
  "path",
  "prompt",
  "instructions",
  "openinggreeting",
  "argument",
  "arguments",
  "args",
  "toolargument",
  "toolarguments",
  "toolargs",
  "result",
  "results",
  "toolresult",
  "toolresults",
  "reasoning",
  "reasoningcontent",
] as const;

const BASE_FORBIDDEN_WIRE_KEYS = [
  "authorization",
  "credentialDigest",
  "providerFingerprint",
  "mcpServerBindings",
  "folderPath",
  "repositoryPath",
  "worktreePath",
  "worktreeGitDir",
  "ownershipToken",
  "worktreeDevice",
  "worktreeInode",
  "createdFromHead",
  "canonicalPath",
  "absolutePath",
  "scriptPath",
  "managedHomePath",
  "managedWorkspacePath",
  "workspacePath",
  "botHomePath",
  "systemPrompt",
  "skillContent",
  "skillContents",
  "skillPath",
  "skillPaths",
  "providerCredential",
  "mcpCredential",
  "connectionCredential",
  "authorizationHeader",
  "providerHeaders",
  "mcpHeaders",
  "connectionHeaders",
  "providerApiKey",
  "mcpApiKey",
  "connectionApiKey",
  "credentialMaterial",
  "assetFilename",
  "avatarAssetFilename",
  "temporaryAssetURL",
  "temporaryURL",
  "environment",
  "stdout",
  "stderr",
] as const;

const AGENT_FORBIDDEN_WIRE_KEYS = [
  "modelResponseAliases",
  "modelScope",
  "watchdogGuidance",
  "watchdogFindings",
  "watchdogDigest",
  "watchdogPrompt",
  "watchdogReason",
  "skipReason",
  "stageHandoff",
  "handoffText",
  "workflowHandoff",
  "replaySummary",
  "replayStructuredOutputJson",
  "definitionDigest",
  "worktreeHeadSha",
  "activeClaim",
  "sanitizedPayloadJson",
  "reusableAuthority",
] as const;

export const AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS: Set<string> = new Set([
  ...BASE_FORBIDDEN_WIRE_KEYS,
  ...AGENT_FORBIDDEN_WIRE_KEYS,
]);

export const BASE_PRIVATE_WIRE_KEYS: ReadonlySet<string> = new Set([
  ...PRIVATE_BOT_WIRE_KEYS,
  ...BASE_FORBIDDEN_WIRE_KEYS.map(normalizePrivateWireKey),
]);

export const REMOTE_PRIVATE_BOT_WIRE_KEYS: ReadonlySet<string> = new Set([
  ...BASE_PRIVATE_WIRE_KEYS,
  ...AGENT_FORBIDDEN_WIRE_KEYS.map(normalizePrivateWireKey),
]);

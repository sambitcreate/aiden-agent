//! The one list of object keys that never cross a public boundary (the Remote wire, the Bot
//! capability catalog, native visuals), and the key normalizer they share
//! (newer main's `main/shared/private-wire-keys.ts`, #1103).

/// `BASE_PRIVATE_WIRE_KEYS`, already normalized.
pub const BASE_PRIVATE_WIRE_KEYS: [&str; 69] = [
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
    "authorization",
    "credentialdigest",
    "providerfingerprint",
    "mcpserverbindings",
    "folderpath",
    "repositorypath",
    "worktreepath",
    "worktreegitdir",
    "ownershiptoken",
    "worktreedevice",
    "worktreeinode",
    "createdfromhead",
    "canonicalpath",
    "absolutepath",
    "scriptpath",
    "managedhomepath",
    "managedworkspacepath",
    "workspacepath",
    "bothomepath",
    "systemprompt",
    "skillcontent",
    "skillcontents",
    "skillpath",
    "skillpaths",
    "providercredential",
    "mcpcredential",
    "connectioncredential",
    "authorizationheader",
    "providerheaders",
    "mcpheaders",
    "connectionheaders",
    "providerapikey",
    "mcpapikey",
    "connectionapikey",
    "credentialmaterial",
    "assetfilename",
    "avatarassetfilename",
    "temporaryasseturl",
    "temporaryurl",
    "environment",
    "stdout",
    "stderr",
];

/// `normalizePrivateWireKey`: lower-case, with `-`, `_`, `.` and whitespace removed.
pub fn normalize_private_wire_key(key: &str) -> String {
    key.chars()
        .filter(|c| !matches!(c, '-' | '_' | '.') && !crate::js::is_js_whitespace(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether `key`, however it is spelled, is one of [`BASE_PRIVATE_WIRE_KEYS`].
pub fn is_base_private_wire_key(key: &str) -> bool {
    BASE_PRIVATE_WIRE_KEYS.contains(&normalize_private_wire_key(key).as_str())
}

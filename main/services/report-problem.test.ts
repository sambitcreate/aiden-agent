import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, realpathSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { registerSecretValues, replaceSecretGroup } from "../shared/redaction.js";
import { AppProposalService } from "./app-proposals/service.js";
import {
  AIDEN_ISSUE_NEW_URL,
  AIDEN_ISSUE_REPO_SLUG,
  AIDEN_ISSUE_REST_PATH,
  MAX_PREFILLED_GITHUB_URL_CHARS,
  PROBLEM_REPORT_PROPOSAL_KIND,
  buildGhIssueCreateHint,
  buildPrefilledGitHubIssueUrl,
  buildProblemReportEnvironment,
  formatProblemReportDraft,
  parseProblemReportProposalPayload,
  sanitizeProblemReportSingleLine,
  sanitizeProblemReportText,
  sliceCodePoints,
  validateAidenGitHubUrl,
  validateFiledAidenIssueUrl,
} from "./report-problem-core.js";
import {
  checkAidenGitHubIssueAuth,
  submitProblemReportToGitHub,
  type GitHubIssueSubmitApi,
} from "./report-problem-submit.js";
import { createAidenReportProblemTool } from "./report-problem-tool.js";

test("sanitizeProblemReportText scrubs prefixed env keys, PEM/PuTTY blocks, registered secrets, user/workspace paths, emails, private IPs, and bidi controls", () => {
  const secretGroup = "test:report-problem-redaction";
  registerSecretValues(["super-secret-runtime-token-987654"], secretGroup);
  try {
    const raw = [
      "OPENAI_API_KEY=sk-proj-secret1234567890abcdef",
      "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
      "Authorization: Bearer ghp_1234567890abcdefghij1234567890abcd",
      "Runtime token: super-secret-runtime-token-987654",
      "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAtest\n-----END RSA PRIVATE KEY-----",
      "PuTTY-User-Key-File-2: ssh-rsa\nPrivate-Lines: 1\nabcdef123456\n",
      "Workspace error in /Users/alice/projects/secret-app/src/index.ts",
      "Home config at /Users/alice/.config/aiden/settings.json and /home/bob/work/a.ts",
      "Windows path C:\\Users\\carol\\Documents\\file.txt",
      "macOS temp /private/var/folders/ab/cd1234/T/crash.log",
      "Contact alice@example.com from 192.168.1.42 or 100.88.12.5 or 10.0.0.9",
      "Bidi\u202eoverride\u2066test\u0007bell",
    ].join("\n");

    const sanitized = sanitizeProblemReportText(raw, {
      homeDir: "/Users/alice",
      workspacePath: "/Users/alice/projects/secret-app",
    });

    assert.ok(!sanitized.includes("sk-proj-secret1234567890abcdef"));
    assert.ok(!sanitized.includes("wJalrXUtnFEMI"));
    assert.ok(!sanitized.includes("ghp_1234567890"));
    assert.ok(!sanitized.includes("super-secret-runtime-token-987654"));
    assert.ok(!sanitized.includes("MIIEpAIBAAKCAQEAtest"));
    assert.ok(!sanitized.includes("abcdef123456"));
    assert.ok(!sanitized.includes("/Users/alice"));
    assert.ok(!sanitized.includes("/home/bob"));
    assert.ok(!sanitized.includes("C:\\Users\\carol"));
    assert.ok(!sanitized.includes("alice@example.com"));
    assert.ok(!sanitized.includes("192.168.1.42"));
    assert.ok(!sanitized.includes("100.88.12.5"));
    assert.ok(!sanitized.includes("10.0.0.9"));
    assert.ok(!sanitized.includes("\u202e"));
    assert.ok(!sanitized.includes("\u2066"));
    assert.ok(!sanitized.includes("\u0007"));

    assert.ok(sanitized.includes("<workspace>/src/index.ts"));
    assert.ok(sanitized.includes("~/.config/aiden/settings.json"));
    assert.ok(sanitized.includes("/home/<redacted>/work/a.ts"));
    assert.ok(sanitized.includes("C:\\Users\\<redacted>\\Documents\\file.txt"));
    assert.ok(sanitized.includes("[REDACTED EMAIL]"));
    assert.ok(sanitized.includes("[REDACTED IP]"));
  } finally {
    replaceSecretGroup(secretGroup, []);
  }
});

test("buildPrefilledGitHubIssueUrl stays bounded and pins to sambitcreate/aiden-agent", () => {
  const hugeBody = "Line with error detail.\n".repeat(1_200);
  const { url, truncated } = buildPrefilledGitHubIssueUrl({
    title: "Broken bundled file in release",
    body: hugeBody,
    labels: ["bug", "arbitrary-untrusted-label"],
  });

  assert.equal(truncated, true);
  assert.ok(url.startsWith(`${AIDEN_ISSUE_NEW_URL}?`));
  assert.ok(url.length <= MAX_PREFILLED_GITHUB_URL_CHARS);
  const parsed = new URL(url);
  assert.equal(parsed.searchParams.get("labels"), "bug");
  assert.ok(parsed.searchParams.get("body")?.includes("truncated to fit browser URL length limit"));
  assert.equal(validateAidenGitHubUrl(url), url);
  assert.equal(
    validateFiledAidenIssueUrl("https://github.com/sambitcreate/aiden-agent/issues/123"),
    "https://github.com/sambitcreate/aiden-agent/issues/123",
  );
  assert.equal(validateFiledAidenIssueUrl("https://github.com/other/repo/issues/123"), null);
  assert.equal(validateAidenGitHubUrl("https://evil.example.com/issues/new"), null);
});

test("createAidenReportProblemTool in draft_only mode returns redacted draft + bounded URL with zero side effects", async () => {
  let tainted = false;
  const tool = createAidenReportProblemTool({
    mode: "draft_only",
    context: {
      appVersion: "0.75.0",
      buildMode: "production",
      surface: "cli-run",
      homeDir: "/home/devuser",
      workspacePath: "/home/devuser/my-app",
      isTainted: () => tainted,
    },
  });

  tainted = true;
  const result = await tool.execute("call-1", {
    title: "Missing bundled helper in /home/devuser/my-app",
    category: "missing_bundled_file",
    severity: "high",
    summary: "Built-in helper failed with OPENAI_API_KEY=sk-live-1234567890abcdef",
    affectedToolOrFeature: "run_command",
  });

  const text = result.content[0]?.type === "text" ? result.content[0].text : "";
  const parsed = JSON.parse(text) as Record<string, unknown>;
  assert.equal(parsed.status, "draft_ready");
  assert.equal(parsed.targetRepo, AIDEN_ISSUE_REPO_SLUG);
  assert.ok(String(parsed.title).includes("<workspace>"));
  assert.ok(!String(parsed.body).includes("sk-live-1234567890abcdef"));
  assert.ok(!String(parsed.body).includes("/home/devuser"));
  assert.ok(String(parsed.prefilledIssueUrl).startsWith(`${AIDEN_ISSUE_NEW_URL}?`));
  assert.ok(String(parsed.prefilledIssueUrl).length <= MAX_PREFILLED_GITHUB_URL_CHARS);
  assert.ok(
    String(parsed.ghCommandHint).startsWith("gh issue create --repo sambitcreate/aiden-agent"),
  );
  assert.ok(String(parsed.warning).includes("Outside content"));
});

test("createAidenReportProblemTool in proposal mode stages host-only digest-pinned card with dynamic taint and informed clone copy", async () => {
  const proposalService = new AppProposalService({
    load: async () => [],
    save: async () => undefined,
    onChanged: () => undefined,
  });
  let presentedId: string | undefined;
  let tainted = false;
  let authenticated = true;
  let localCheckout = false;

  const tool = createAidenReportProblemTool({
    mode: "proposal",
    chatId: "chat-42",
    workspaceId: "ws-42",
    context: {
      appVersion: "0.75.0",
      buildMode: "development",
      surface: "desktop-chat",
      homeDir: "/Users/sambit",
      workspacePath: "/Users/sambit/code/demo",
      isTainted: () => tainted,
      readRecentDiagnostics: async () => [
        {
          at: "2027-01-01T20:00:00.000Z",
          level: "error",
          area: "mcp",
          event: "mcp-failed",
          code: "timed-out",
        },
      ],
    },
    checkGitHubAuth: async () => ({ authenticated }),
    hasLocalAidenWorkspace: async () => localCheckout,
    createProposal: (input) => proposalService.create(input),
    present: (ref) => {
      presentedId = ref.id;
    },
  });

  // Mid-turn taint toggled AFTER tool construction must be observed at execute() time.
  tainted = true;
  const authResult = await tool.execute("call-auth", {
    title: "Built-in web_search returned invalid schema",
    category: "broken_tool",
    severity: "high",
    summary:
      "Calling web_search crashed in /Users/sambit/code/demo with token=ghp_123456789012345678901234567890",
  });
  const authJson = JSON.parse(
    authResult.content[0]?.type === "text" ? authResult.content[0].text : "{}",
  ) as { status: string; proposalId: string; githubAuthenticated: boolean };

  assert.equal(authJson.status, "proposal_shown");
  assert.equal(authJson.githubAuthenticated, true);
  assert.equal(presentedId, authJson.proposalId);

  const view = await proposalService.get(authJson.proposalId);
  assert.ok(view);
  assert.equal(view.kind, PROBLEM_REPORT_PROPOSAL_KIND);
  assert.equal(view.remoteSupported, false);
  assert.equal(view.approveLabel, "Submit report");
  assert.equal(view.title, "Built-in web_search returned invalid schema");
  assert.ok(!view.summary.includes("ghp_1234567890"));
  assert.ok(!view.summary.includes("/Users/sambit"));
  assert.equal(view.details.length, 4);
  assert.deepEqual(
    view.details.slice(0, 3).map((d) => d.label),
    ["Repo", "Type", "Includes"],
  );
  assert.equal(view.details[0]?.value, `${AIDEN_ISSUE_REPO_SLUG} (public)`);
  assert.ok(view.details.slice(0, 3).every((d) => !d.multiline && !d.collapsible));
  const previewRow = view.details[3];
  assert.equal(previewRow?.label, "Preview full report");
  assert.equal(previewRow?.multiline, true);
  assert.equal(previewRow?.collapsible, true);
  assert.ok(previewRow?.value.includes("## Summary"));
  assert.ok(!previewRow?.value.includes("ghp_1234567890"));
  assert.ok(!previewRow?.value.includes("/Users/sambit"));
  assert.deepEqual(
    view.scopeOptions?.map((s) => s.id),
    ["file_issue", "file_and_fix", "open_browser"],
  );
  assert.ok(
    view.scopeOptions
      ?.find((s) => s.id === "file_and_fix")
      ?.description?.includes("clones sambitcreate/aiden-agent in Ask mode"),
  );
  assert.ok(view.warnings?.some((w) => w.includes("Outside content was read earlier")));

  // Unauthenticated + existing local checkout switches scopes and copy accurately.
  authenticated = false;
  localCheckout = true;
  tainted = false;
  const unauthResult = await tool.execute("call-unauth", {
    title: "Add export button for timeline",
    category: "missing_feature",
    summary: "Users cannot export timeline snapshots from the workspace view.",
  });
  const unauthJson = JSON.parse(
    unauthResult.content[0]?.type === "text" ? unauthResult.content[0].text : "{}",
  ) as { proposalId: string; githubAuthenticated: boolean };
  assert.equal(unauthJson.githubAuthenticated, false);
  const unauthView = await proposalService.get(unauthJson.proposalId);
  assert.equal(unauthView?.approveLabel, "Open in GitHub");
  assert.deepEqual(
    unauthView?.scopeOptions?.map((s) => s.id),
    ["open_browser", "open_browser_and_fix"],
  );
  assert.ok(
    unauthView?.scopeOptions
      ?.find((s) => s.id === "open_browser_and_fix")
      ?.description?.includes("local Aiden workspace"),
  );
  assert.ok(unauthView?.warnings?.some((w) => w.includes("GitHub isn’t signed in")));
});

test("submitProblemReportToGitHub posts strictly to sambitcreate/aiden-agent, re-redacts payload, and falls back safely", async () => {
  const requests: Array<{ host: string; method?: string; path: string; body?: unknown }> = [];
  const fakeApi: GitHubIssueSubmitApi = {
    rest: async (req) => {
      requests.push({ host: req.host, method: req.method, path: req.path, body: req.body });
      return {
        kind: "ok",
        status: 201,
        data: {
          number: 99,
          html_url: "https://github.com/sambitcreate/aiden-agent/issues/99",
        } as never,
      };
    },
  };

  const env = buildProblemReportEnvironment({
    appVersion: "0.75.0",
    buildMode: "production",
    surface: "desktop-chat",
  });
  const draft = formatProblemReportDraft(
    {
      title: "Tool timeout issue",
      category: "bug",
      summary: "The built-in tool hung after 30 seconds.",
    },
    env,
  );
  // Simulate a tampered persisted payload containing a secret and bogus label.
  const tamperedPayload = {
    action: "file_issue" as const,
    title: draft.title,
    category: "bug" as const,
    severity: "high" as const,
    summary: draft.summary,
    body: `${draft.body}\nOPENAI_API_KEY=sk-tampered-1234567890abcdef`,
    labels: ["evil-label"],
    diagnosticsSummary: draft.diagnosticsSummary,
  };

  const filed = await submitProblemReportToGitHub(tamperedPayload, { api: fakeApi });
  assert.deepEqual(filed, {
    status: "filed",
    issueNumber: 99,
    issueUrl: "https://github.com/sambitcreate/aiden-agent/issues/99",
  });
  assert.equal(requests.length, 1);
  assert.equal(requests[0]?.host, "github.com");
  assert.equal(requests[0]?.method, "POST");
  assert.equal(requests[0]?.path, AIDEN_ISSUE_REST_PATH);
  const sentBody = requests[0]?.body as { body: string; labels: string[] };
  assert.ok(!sentBody.body.includes("sk-tampered-1234567890abcdef"));
  assert.deepEqual(sentBody.labels, ["bug"]);

  // Auth failure / unauthenticated / unauthorized / rate-limit produce bounded fallback URLs.
  for (const kind of [
    "unavailable",
    "unauthorized",
    "not-found",
    "rate-limited",
    "failed",
  ] as const) {
    const failingApi: GitHubIssueSubmitApi = {
      rest: async () =>
        kind === "unavailable"
          ? { kind: "unavailable", reason: "unauthenticated", message: "Not logged in" }
          : kind === "rate-limited"
            ? { kind: "rate-limited", sent: true, message: "Rate limit" }
            : { kind, message: "Rejected with Bearer ghp_1234567890abcdefghij1234567890abcd" },
    };
    const res = await submitProblemReportToGitHub(
      parseProblemReportProposalPayload(tamperedPayload),
      { api: failingApi },
    );
    assert.equal(res.status, "fallback_required");
    assert.ok(res.fallbackUrl.startsWith(`${AIDEN_ISSUE_NEW_URL}?`));
    assert.ok(res.fallbackUrl.length <= MAX_PREFILLED_GITHUB_URL_CHARS);
    assert.ok(!res.message.includes("ghp_1234567890"));
  }

  // Unexpected external html_url from upstream is rejected and converted to safe fallback.
  const spoofedApi: GitHubIssueSubmitApi = {
    rest: async () => ({
      kind: "ok",
      status: 201,
      data: { number: 1, html_url: "https://evil.example.com/phish" } as never,
    }),
  };
  const spoofed = await submitProblemReportToGitHub(
    parseProblemReportProposalPayload(tamperedPayload),
    { api: spoofedApi },
  );
  assert.equal(spoofed.status, "fallback_required");

  // Local auth check helper reflects credential provider without network calls.
  const okAuth = await checkAidenGitHubIssueAuth({
    resolve: async () => ({
      ok: true,
      credential: { host: "github.com", token: "tok", fingerprint: "fp", source: "gh" },
    }),
  });
  assert.deepEqual(okAuth, { authenticated: true });
  const missingAuth = await checkAidenGitHubIssueAuth({
    resolve: async () => ({
      ok: false,
      missing: { host: "github.com", reason: "missing-tool", message: "missing" },
    }),
  });
  assert.deepEqual(missingAuth, { authenticated: false, reason: "missing-tool" });

  // CLI gh command hint escapes single quotes safely and quotes --body-file placeholder.
  const hint = buildGhIssueCreateHint({ title: "Can't open tool", labels: ["bug"] });
  assert.ok(hint.includes("--repo sambitcreate/aiden-agent"));
  assert.ok(hint.includes("--label bug"));
  assert.ok(hint.endsWith("--body-file './report.md'"));
  assert.ok(!hint.includes("<report.md>"));
});

test("sanitizeProblemReportText scrubs spaced macOS/Windows usernames, case-insensitive APFS paths, JSON-escaped Windows paths, URL-encoded paths, ANSI CSI/OSC, IPv6, mDNS/internal hosts, and AWS/API query keys", () => {
  const raw = [
    "Spaced macOS: /Users/Alice Smith/Documents/secret-project/index.ts",
    "Prose preservation: Home dir is /Users/alice and see /tmp/foo",
    "Lowercase APFS: /users/alice/code/app.ts and /Home/Bob/work/a.ts",
    "Case-insensitive tmp: /Private/Var/Folders/ab/cd1234/T/crash.log",
    'JSON Windows: {"path":"C:\\\\Users\\\\carol\\\\AppData\\\\config.json"}',
    "Double-escaped Windows: C:\\\\\\\\Users\\\\\\\\carol\\\\\\\\AppData\\\\\\\\state.json",
    "Spaced Windows: C:\\Users\\Carol Danvers\\Documents\\report.txt",
    "URL-encoded: https://example.com/?a=%2FUsers%2Falice%2Fsecret.txt&b=%2fusers%2fAlice%20Smith%2fdoc.md&c=%2Fhome%2Fbob%2Fapp.ts&d=C%3A%5CUsers%5Ccarol%5Cfile.txt",
    "Presigned: https://bucket.s3.amazonaws.com/f?X-Amz-Signature=deadbeef0123456789abcdef&sig=s999&apikey=key111&api_key=key222",
    "IPv6: [fe80::1a2b:3c4d:5e6f:7890] http://[fe80::1%en0]:8080/api fd7a:115c:a1e0::abcd:1234 fc00::1 public=2001:db8::1",
    "Hosts: alices-macbook-pro.local and https://payments-db.corp.internal:8443/v1 keep .env.local vite.config.local.ts github.com",
    "ANSI: \u001b[31mRED\u001b[0m \u001b[38;5;196mERR\u001b[0m \u001b]0;Alice's MacBook\u0007ok",
  ].join("\n");

  const sanitized = sanitizeProblemReportText(raw);

  assert.ok(
    sanitized.includes("Spaced macOS: /Users/<redacted>/Documents/secret-project/index.ts"),
  );
  assert.ok(!sanitized.includes("Alice Smith"));
  assert.ok(
    sanitized.includes("Prose preservation: Home dir is /Users/<redacted> and see /tmp/foo"),
  );
  assert.ok(sanitized.includes("Lowercase APFS: /Users/<redacted>/code/app.ts"));
  assert.ok(sanitized.includes("/home/<redacted>/work/a.ts"));
  assert.ok(sanitized.includes("Case-insensitive tmp: /private/var/folders/<redacted>"));
  assert.ok(!sanitized.includes("carol"));
  assert.ok(!sanitized.includes("Carol Danvers"));
  assert.ok(sanitized.includes('{"path":"C:\\\\Users\\\\<redacted>\\\\AppData\\\\config.json"}'));
  assert.ok(sanitized.includes("C:\\Users\\<redacted>\\Documents\\report.txt"));
  assert.ok(!sanitized.includes("%2Falice"));
  assert.ok(!sanitized.includes("%2Fbob"));
  assert.ok(!sanitized.includes("deadbeef0123456789abcdef"));
  assert.ok(!sanitized.includes("s999"));
  assert.ok(!sanitized.includes("key111"));
  assert.ok(!sanitized.includes("key222"));
  assert.ok(!sanitized.includes("fe80::"));
  assert.ok(!sanitized.includes("fd7a:115c"));
  assert.ok(!sanitized.includes("fc00::1"));
  assert.ok(sanitized.includes("http://[REDACTED IP]:8080/api"));
  assert.ok(sanitized.includes("public=2001:db8::1"));
  assert.ok(!sanitized.includes("alices-macbook-pro.local"));
  assert.ok(!sanitized.includes("payments-db.corp.internal"));
  assert.ok(sanitized.includes("Hosts: [REDACTED HOST] and https://[REDACTED HOST]:8443/v1"));
  assert.ok(sanitized.includes(".env.local"));
  assert.ok(sanitized.includes("vite.config.local.ts"));
  assert.ok(sanitized.includes("github.com"));
  assert.ok(sanitized.includes("ANSI: RED ERR ok"));
  assert.ok(!sanitized.includes("[31m"));
  assert.ok(!sanitized.includes("[0m"));
  assert.ok(!sanitized.includes("Alice's MacBook"));

  // Prefix-collision regression: homeDir must never partially eat spaced or sibling usernames.
  const macCollision = sanitizeProblemReportText(
    [
      "ENOENT /Users/Alice Smith/Documents/secret-project/index.ts",
      "Sibling /Users/alice2/private.txt and /Users/alice.bak/data.json",
      "Own /Users/alice/.config/aiden/settings.json",
      "Encoded %2FUsers%2Falice%20Smith%2Fdoc.md and file:///Users/alice%20Smith/doc.md",
      "Workspace /opt/secret-client/acme/src/app.ts",
    ].join("\n"),
    { homeDir: "/Users/alice", workspacePath: "/opt/secret-client/acme" },
  );
  assert.ok(macCollision.includes("ENOENT /Users/<redacted>/Documents/secret-project/index.ts"));
  assert.ok(!macCollision.includes("Smith"));
  assert.ok(!macCollision.includes("alice2"));
  assert.ok(!macCollision.includes("alice.bak"));
  assert.ok(macCollision.includes("Own ~/.config/aiden/settings.json"));
  assert.ok(macCollision.includes("Workspace <workspace>/src/app.ts"));

  const winCollision = sanitizeProblemReportText(
    [
      "ENOENT C:\\Users\\Carol Jones\\Documents\\secret.txt",
      "Sibling C:\\Users\\carol2\\Documents\\secret.txt",
      "Own C:\\Users\\carol\\AppData\\settings.json",
    ].join("\n"),
    { homeDir: "C:\\Users\\carol" },
  );
  assert.ok(winCollision.includes("ENOENT C:\\Users\\<redacted>\\Documents\\secret.txt"));
  assert.ok(!winCollision.includes("Jones"));
  assert.ok(!winCollision.includes("carol2"));
  assert.ok(winCollision.includes("Own ~\\AppData\\settings.json"));
});

test("sliceCodePoints and buildPrefilledGitHubIssueUrl never split surrogate pairs and strictly honor maxUrlChars", () => {
  const boundaryTitle = `${"A".repeat(159)}🚀`;
  const sliced = sliceCodePoints(boundaryTitle, 160);
  assert.equal(sliced, "A".repeat(159));
  assert.equal(sanitizeProblemReportSingleLine(boundaryTitle, { maxLength: 160 }), "A".repeat(159));

  const hasLoneSurrogate = (text: string): boolean => {
    for (let i = 0; i < text.length; i += 1) {
      const code = text.charCodeAt(i);
      if (code >= 0xd800 && code <= 0xdbff) {
        const next = text.charCodeAt(i + 1);
        if (!(next >= 0xdc00 && next <= 0xdfff)) return true;
        i += 1;
      } else if (code >= 0xdc00 && code <= 0xdfff) {
        return true;
      }
    }
    return false;
  };

  // Surrogate-split probe at exact boundary maxUrlChars=517 with 4-byte emoji body.
  const emojiBodyResult = buildPrefilledGitHubIssueUrl(
    { title: "Emoji body probe", body: "🔥".repeat(200), labels: ["bug"] },
    517,
  );
  assert.equal(emojiBodyResult.truncated, true);
  assert.ok(emojiBodyResult.url.length <= 517);
  const emojiBodyParsed = new URL(emojiBodyResult.url);
  const decodedEmojiBody = emojiBodyParsed.searchParams.get("body") ?? "";
  assert.ok(!decodedEmojiBody.includes("\uFFFD"));
  assert.equal(hasLoneSurrogate(decodedEmojiBody), false);
  assert.ok(decodedEmojiBody.includes("truncated to fit browser URL length limit"));

  // Extreme emoji-heavy title with tiny maxUrlChars (512 and clamped 100 -> 512).
  for (const limit of [512, 100]) {
    const emojiTitleResult = buildPrefilledGitHubIssueUrl(
      { title: "🔥".repeat(50), body: "Detailed error report body.", labels: ["bug"] },
      limit,
    );
    assert.equal(emojiTitleResult.truncated, true);
    assert.ok(
      emojiTitleResult.url.length <= 512,
      `expected URL <= 512 for limit=${limit}, got ${emojiTitleResult.url.length}`,
    );
    const parsed = new URL(emojiTitleResult.url);
    const decodedTitle = parsed.searchParams.get("title") ?? "";
    const decodedBody = parsed.searchParams.get("body") ?? "";
    assert.ok(decodedTitle.length > 0);
    assert.ok(!decodedTitle.includes("\uFFFD"));
    assert.equal(hasLoneSurrogate(decodedTitle), false);
    assert.ok(decodedBody.includes("truncated to fit browser URL length limit"));
  }
});

test("createAidenReportProblemTool and parseProblemReportProposalPayload scrub symlinked workspace realpath and extraRedactPaths", async () => {
  const base = mkdtempSync(join(tmpdir(), "aiden-rp-symlink-"));
  try {
    const realDir = join(base, "real-secret-workspace");
    const linkDir = join(base, "link-workspace");
    const daemonRoot = join(base, "private-daemon-root");
    mkdirSync(realDir, { recursive: true });
    mkdirSync(daemonRoot, { recursive: true });
    symlinkSync(realDir, linkDir);
    const canonicalRealDir = realpathSync(linkDir);
    const encodedRealDir = encodeURIComponent(canonicalRealDir).toLowerCase();

    const tool = createAidenReportProblemTool({
      mode: "draft_only",
      context: {
        appVersion: "0.75.0",
        buildMode: "production",
        surface: "cli-serve",
        homeDir: base,
        workspacePath: linkDir,
        extraRedactPaths: [daemonRoot],
      },
    });

    const result = await tool.execute("call-symlink", {
      title: `Crash in ${canonicalRealDir}/src/app.ts`,
      category: "bug",
      summary: `Symlink ${linkDir}/a.ts resolved to ${canonicalRealDir}/a.ts encoded=${encodedRealDir} root=${daemonRoot}/state.json`,
    });
    const parsed = JSON.parse(
      result.content[0]?.type === "text" ? result.content[0].text : "{}",
    ) as { title: string; body: string };

    assert.ok(!parsed.title.includes("real-secret-workspace"));
    assert.ok(!parsed.body.includes("real-secret-workspace"));
    assert.ok(!parsed.body.includes("link-workspace"));
    assert.ok(!parsed.body.includes("private-daemon-root"));
    assert.ok(!parsed.body.toLowerCase().includes(encodedRealDir));
    assert.ok(parsed.body.includes("<workspace>/a.ts"));
    assert.ok(parsed.body.includes("<redacted-path>"));

    // Defense-in-depth pass-2 re-redaction also scrubs workspacePath + extraRedactPaths.
    const reparsed = parseProblemReportProposalPayload(
      {
        action: "file_issue",
        title: `Pass 2 leak ${canonicalRealDir}/index.ts`,
        category: "bug",
        severity: "medium",
        summary: `Tampered payload referencing ${canonicalRealDir}/x.ts and ${daemonRoot}/db`,
        body: `Body referencing ${linkDir}/a.ts and ${canonicalRealDir}/b.ts and ${daemonRoot}/db`,
      },
      { workspacePath: linkDir, extraRedactPaths: [canonicalRealDir, daemonRoot] },
    );
    assert.ok(!reparsed.title.includes("real-secret-workspace"));
    assert.ok(!reparsed.body.includes("real-secret-workspace"));
    assert.ok(!reparsed.body.includes("private-daemon-root"));
    assert.ok(reparsed.body.includes("<workspace>/a.ts"));
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});

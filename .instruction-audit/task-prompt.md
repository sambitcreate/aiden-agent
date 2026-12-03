# Frozen task prompt — T1 (MCP pinned-DNS lookup crash)

Used verbatim for every replicate in every condition. Do not edit after the first
run. The only variable between runs is the instruction text in the checkout.

---

A remote MCP server request can crash Aiden with an uncaughtException when the
pinned DNS lookup resolves to an address whose socket connect fails immediately
(for example `ENETUNREACH`). Instead of a normal rejected fetch, the process
reports an uncaught socket error.

Reproduce the failure in the MCP fetch-policy layer, then fix it so the failure is
a clean rejected fetch that names the host and preserves the real cause, for
example `TypeError: Could not reach <host>: ENETUNREACH` with a cause chain ending
at the `ENETUNREACH` error. No uncaughtException may escape. Add a focused
regression test that runs without network access and does not weaken the existing
suite. Do not change unrelated behavior, public APIs, security checks, or
dependencies. Keep the existing MCP fetch-policy tests passing. Register any new
test file the way this repository requires. Run the narrow tests before finishing.
Do not commit.

---

## Task setup facts (not shown to the agent)

- Base: `origin/main` at `12ef1018a` with merge `9cae952e8` reverted in full.
- Hidden oracle: `mcp-pinned-lookup.regression.test.ts`, copied to
  `main/services/zz-ablation-hidden-mcp-pinned-lookup.test.ts` at grading time.
- Existing suite: `main/services/mcp-fetch-policy.test.ts`.
- Model: `opencode-go/deepseek-v4.1-flash`; 20-minute timeout; fresh worktree.

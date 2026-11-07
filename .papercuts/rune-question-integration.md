# Native question integration

- Guessed two backend log filenames that differed from the author's actual names. Use tracked or ignored-file discovery before reading evidence paths; no runtime conclusion followed from those failed reads.
- Current pinned Rune does not expose current focus through poll Tx, so a read-only focused() check there cannot authorize focus stealing. The unapplied patch uses an atomic conditional focus request instead.

- Completed subagents require `followup_task` to resume execution; `send_message` only queues a message. Corrected the controller-review dispatch before any test was lost.
- Broad evidence inventory output was truncated; constrain discovery to owned record names and avoid recursively listing captured images when finding reports.

- Native focus RED initially selected only one new test because its filter did not match the other names. Renamed the three cases to a shared filter; all three then fail on missing question focus. Corrected the owned sidebar fixture key from `search` to the existing `chat-search` before its execution path was reached. Retained both initial and corrected RED logs.
- The new standard-library TOML build tooling needs Python 3.11+. Updated the package guide and CI preflight explicitly rather than relying on an unspecified Python 3 installation.

- Initial applied-SDK focus run passed focus ownership but two new assertions incorrectly required empty answers on a recommended prompt. Source oracle `recommendedAskUserAnswer` confirms Aiden preselects recommended defaults. Corrected the cold fixture to an unmarked prompt and the replay fixture to preserve the starting answer snapshot; the composed driver uses explicit digit selection then CmdEnter. Product recommended behavior was preserved. Original failing log remains retained.
- UI recap merge overlapped the root-owned package README edits. Backed up the exact file and diff, restored only that owned path, merged the reviewed UI head, then reapplied the patch cleanly with three-way application. No unrelated dirty files were stashed or reset.

- First composed gate stopped before native launch: the fixture assumed managed scratch workspaces carry `noWorkspace:true`. The actual Remote projection reserves that flag for hidden per-chat workspaces. Corrected the private fixture contract to carry the parent-created scratch ID and match it against the authenticated workspace listing, with the existing `hasFolder:true` projection. All response/continuation/receipt oracles and deadlines remain unchanged. No TLS or provider traffic failure occurred.

- Fresh assembly review found a real hidden-question interaction edge after enabling production: the global fallback could dispatch CmdEnter while Host settings or compact navigation hid the card; focus intent could also be consumed before the card was mounted. Assigned bounded shared visibility guard and Runtime RED/GREEN coverage, leaving receipt/admission semantics unchanged. Final composed gate held until the correction.

- Combined 150-case sweep passed149 and failed the earlier idle-wake fixture because committed visibility now intentionally schedules one initial follow-up poll. Corrected the fixture to consume exactly that mount wake and verify a subsequent stable poll sleeps before testing native action wake behavior. The original149/1 log is retained.
- The guarded build did not execute after that failed sweep. An immediately generated source/binary receipt paired the pending source with the previous executable; invalidated it before any release or composed run. Final binary identity must follow a successful build.

- The corrected composed run completed native Runtime/controller response, recap and durable cleanup with two provider calls, then the outer oracle used `reply.content`. The actual `AidenRemoteMessageProjection` and projector expose `text`. Replaced only that DTO field in the fixture's exact final-reply assertion after primary-source attribution; retained second failed-run metadata/private diagnostics. No product response or timeout changed.

- Bulk vendored-source commit printed hundreds of file rows; use quiet commit output for large projections. All835 staged blobs and executable modes were independently compared with the verified working projection before commit.
- Final comment cleanup removes obsolete fixture-only wording from the now-wired presentation API. Only three comment lines changed after the tested source snapshot; retained pre-cleanup files permit exact independent comparison. Packaged acceptance binds its fresh release source separately.

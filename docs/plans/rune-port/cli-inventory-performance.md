# CLI Bot inventory preparation repair

Current result, 2026-11-06: resumed canonical validation passes at source head `2ae50eeefa458db58d85f1ac1b0c32b55f8efafe`; fresh final independent review is clear; root integration acceptance remains separate. Earlier failed runs below remain evidence.

Working base: `19d92d581b83b6c31f18d2aa777834b2765d7c52`, authorized by root for gate repairs only. This is not a new accepted baseline. Native question/scoped-response wiring remains deferred.

## Original failure and measurement

The original canonical package-directory CLI run had252passed,2failed,3skipped. [Retained original log](evidence/cli-gates/original-cli-package-tests.log.txt) records both failures. `durable CLI Bots can message each other` missed its unchanged10-second reply deadline. Root's retained synthetic SQLite inspection found Alpha finished at1793989728262, Beta's answer was saved at1793989736854, and Alpha's reply submission arrived at1793989742259,13.997seconds after Alpha's original completion. The first failing assertion preceded that submission. Root performed one focused rerun, which passed; that did not resolve the bug.

One instrumented execution of the existing synthetic journey, with its original assertions/deadlines, measured175ModelRuntime constructions, including144from `listCliProviders`, and355refreshes. It passed but took44.2seconds overall. The before/after measurements include five identical microbenchmark constructions in each run. They are supporting profiles, not a production latency benchmark or an independent CI budget.

| One instrumented journey | Before | After inventory-only reuse |
| --- | ---: | ---: |
| Full runtime constructions | 175 | 33 |
| Refresh calls | 355 | 215 |
| Aggregate construction duration, overlapping work | 18.08s | 1.83s |
| Overall test duration | 44.2s | 24.2s |

[Measurements](evidence/cli-gates/runtime-measurements.json) retain counts, medians and timing limitations. Aggregated asynchronous durations must not be added as wall time. The performance fixture was an instrumented copy of the actual existing journey; it did not stub authorization, providers or tool responses beyond that journey's existing synthetic provider.

## Change and preserved behavior

A Bot host reuses its provider-inventory runtime while the local catalog content is unchanged. Every inventory read still reopens current configuration, offline cached catalogs and credentials through a fresh offline refresh. A changed or deleted catalog rebuilds the runtime so native providers cannot retain removed models. Content hashes before and after refresh reject a mismatched catalog snapshot; the SDK's first-read creation of an empty `{}` store is equivalent to absence. Unreadable stores fail closed. Reads are serialized, including native-registration refreshes, so older refresh work cannot overwrite a newer result. Both returned refresh errors and runtime errors are surfaced rather than returning an earlier successful DTO. Failed passes discard the possibly mutated runtime and do not advance the accepted content fingerprint. A later valid read reconstructs it and can recover after a failed one. A fresh standalone runtime may omit a model from an unreadable cache; the authority inventory intentionally reports that read failure instead of claiming identical successful output.

There is no TTL and no cached authority/approval result. Runtime admission, identity, policy, managed-home, credential-fingerprint and revocation checks remain in their original paths. Execution and provider sign-in continue to construct their separate runtimes. Each host/profile owns a separate inventory instance. Models.dev, benchmark and image catalog policies, provider pins and wire contracts are unchanged; the new inventory path cannot request a network refresh.

## Behavioral evidence

The added case in the already registered CLI parity suite changes actual model configuration, removes/replaces credentials, removes a provider, corrupts and restores configuration, reads concurrently after recovery, and checks profile isolation. A previously admitted Bot lease is rejected after its model inventory changes. Fetch is guarded and remains unused. A construction budget supplements these behavioral assertions; it is not the sole oracle.

[RED](evidence/cli-gates/provider-inventory-red.log.txt) failed before the change because three fresh inventories constructed four full runtimes. [GREEN](evidence/cli-gates/provider-inventory-green.log.txt) passes with current configuration/credential observation and one full inventory construction across ordinary reads with unchanged catalog contents. Catalog edits and failed refreshes require reconstruction. The original messaging deadline remains10seconds. The post-change canonical journey passes without instrumentation,22.7seconds overall.

The combined performance plus separate TLS repair working tree passed canonical `npm test` from `packages/cli` under bundled Node22.23.4:255passed,0failed,3platform skips, about170seconds. [Combined log](evidence/cli-gates/canonical-cli-after.log.txt) is evidence for that combined state, not proof that the original TLS failure's cause was identified. Root and CLI type-checks passed. Source/test fixes are committed separately for independent adoption/review.

The earlier unmodified focused rerun and the64valid newly generated TLS identities do not erase either original failure. [TLS validation repair](cli-tls-validation.md) is a separate deterministic correction, with the original fresh-profile TLS root cause explicitly unresolved.

## Review corrections

Independent review of the first implementation found two P2 paths: returned `refresh.errors` were ignored for an unreadable models store, and a reused Concentrate native provider retained models when its cache entry disappeared. Both were reproduced before correction: [corrupt native cache RED](evidence/cli-gates/provider-catalog-red.log.txt) and [removed Concentrate cache RED](evidence/cli-gates/native-catalog-red.log.txt). The repair is CLI-only; shared provider implementations and pins are unchanged.

The extended behavioral suite checks a cached-only OpenAI model, an admitted Bot losing authority on corruption, exact valid-byte restoration, native replacement/removal, Concentrate overlays and environment credential changes, deleted files, concurrent recovery, and catalog mutation during a refresh. The ordinary-read construction budget excludes required rebuilds after errors or catalog edits. The existing Aiden `withPiRemoteCatalog` registration branch is inactive for the pinned runtime's native objects; review verified the active Concentrate registration and native configuration/cache updates instead. Historical instrumented timings above predate these review corrections; the final canonical gate is recorded separately below.

The corrected canonical run again missed the unchanged messaging reply deadline; Beta's answer was persisted but Alpha's reply effect had not been submitted in time. The earlier green canonical result does not establish resolution. The current candidate remains held while the remaining courier preparation latency is attributed. Four focused inventory cases pass ([log](evidence/cli-gates/provider-catalog-green.log.txt)); this proves the bounded correctness repair, not messaging performance acceptance.

Corrected canonical `npm test` from `packages/cli` on Node22.23.4 completed with261total,256passed,2failed,3platform skips in163.9s ([retained log](evidence/cli-gates/canonical-cli-review-fix.log.txt)). Both original cases failed again: Bot messaging and default Remote startup `CERT_SIGNATURE_FAILURE`. The new public-only TLS retention helper captured this actual failure; root is examining the handshake evidence. Neither original failure is waived. Root and CLI type-checks passed on the correction.

## Fixture isolation and timing attribution (pending runtime validation)

The original journey imported the developer's real HOME skills despite using a synthetic agent directory. One diagnostic window opened4352skill files (34snapshots of128skills) between Alpha's initial completion and its reply request. The journey now runs in a child process with owned HOME and agent-directory environment values, without changing production `allowHomeSkills` defaults or mutating the parent's environment. Its extracted test statement, including all assertions and10-second reply deadline, is byte-identical ([move receipt](evidence/cli-gates/messaging-extraction.json)). The registered parity suite invokes the child fixture. A separate child case verifies default global-home skill discovery, real returned instructions, and live admission/tool revocation after edits and deletion; that case passed.

The first owned-HOME journey still missed the deadline ([log](evidence/cli-gates/hermetic-bot-fixture.log.txt)). Ambient skills were not the sole cause. One ambient instrumented journey passed with a9.067-second reply window; one controlled-HOME instrumented journey reached the reply provider at9.981seconds, then failed later because the extracted fixture lacked the `readdirSync` import. The import was corrected afterward without another run. The latter execution remains failed, and the corrected fixture's complete runtime validation is pending.

[Compact timing attribution](evidence/cli-gates/timing-attribution.json) records critical spans and limitations. Model preparation, extension refresh, repeated authority snapshots and state-time model resolution dominate the measured path; durable submit/write awaits were about1ms in the ambient sample. Inventory outer reads peaked near172ms there, and only7runtime constructions occurred in its reply window. These overlapping spans cannot be summed as elapsed time. The controlled run eliminated skill file opens, but the host's load average had risen to~941 on18logicalCPUs; it does not support a controlled latency comparison or another production optimization. Raw diagnostic traces remain in `build/rune-cli-gates/` and retained logs are linked here ([ambient](evidence/cli-gates/detailed-timing.log.txt), [controlled](evidence/cli-gates/controlled-timing.log.txt)).

Both original gate failures remain open. No authority check, timeout, retry count, provider network policy, native contract or installed app changed in this fixture work. Further timed/full validation waits for root's resource check and authorization.

Fresh source-only review independently confirmed the extracted journey, imports, owned child HOME/agent directory, unchanged parent environment and synthetic skill revocation coverage. Corrected-fixture runtime validation remains pending. Three trailing-whitespace lines in the retained verbatim hermetic failure log are preserved as raw evidence; they are not source formatting changes.

## Resumed validation, 2026-11-06

Root lifted the runtime hold after the host load fell from roughly941 to15.4. Validation ran sequentially with Node22.23.4 and no concurrent heavy work from this lane: the corrected strict TLS capture/probe case passed, both owned-HOME cases passed, then the lane rebuilt its own CLI and ran canonical `npm test` once from `packages/cli`. The canonical result was263total,260passed,0failed,3platform skips in166.9seconds ([log](evidence/cli-gates/canonical-cli-resumed.log.txt), [summary](evidence/cli-gates/resumed-validation.json)). Load observations for that run were15.97/12.70/11.67 at the start and24.12/16.89/13.52 later ([load log](evidence/cli-gates/canonical-resumed-load.log.txt)). No timeout, assertion deadline, retry count or test concurrency changed.

The original messaging case passed in20.512seconds overall; its10-second reply deadline remains unchanged. The default Remote startup case passed in4.597seconds, and the corrected strict TLS capture/probe passed in539ms inside the full run. The separate corrected narrow checks passed too ([TLS](evidence/cli-gates/tls-capture-resumed.log.txt), [messaging and global skills](evidence/cli-gates/hermetic-bot-resumed.log.txt)). The three skips are unchanged macOS omissions of util-linux `script` pseudo-terminal cases. The owned bundle contains345files/63.7MiB ([build log](evidence/cli-gates/cli-build-resumed.log.txt)).

These results close the corrected-fixture runtime-validation hold. The prior failures and high-load timing limitations remain recorded; the fresh-profile TLS failure's cause is still unproven. The runtime/fixture source is unchanged from `2ae50eeef`. Final fresh independent review and root acceptance remain separate from this validation result. No installation, push or baseline advancement occurred.

## Final independent review

A fresh GPT-6.1 Sol high reviewer found no actionable findings in `19d92d581..2c6780cef`. It independently passed the corrected strict TLS capture/probe case, synthetic global-home skill revocation case, and all four inventory correctness cases, and confirmed the byte-identical messaging statement and retained canonical totals ([receipt](evidence/cli-gates/final-review.json)). It used the existing rebuilt bundle and did not repeat the full suite, messaging, mobile tests or app launch. Root owns bounded prototype integration. The intermittent fresh-profile TLS cause remains unknown; this review does not establish full parity or release acceptance.

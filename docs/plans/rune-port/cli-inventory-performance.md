# CLI Bot inventory preparation repair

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

A Bot host now owns one provider-inventory runtime. Every inventory read still reopens current configuration, offline cached catalogs and credentials through a fresh offline refresh. Reads are serialized, including native-registration refreshes, so older refresh work cannot overwrite a newer result. Errors are surfaced rather than returning an earlier successful DTO. A later valid read can recover after a failed one.

There is no TTL and no cached authority/approval result. Runtime admission, identity, policy, managed-home, credential-fingerprint and revocation checks remain in their original paths. Execution and provider sign-in continue to construct their separate runtimes. Each host/profile owns a separate inventory instance. Models.dev, benchmark and image catalog policies, provider pins and wire contracts are unchanged; the new inventory path cannot request a network refresh.

## Behavioral evidence

The added case in the already registered CLI parity suite changes actual model configuration, removes/replaces credentials, removes a provider, corrupts and restores configuration, reads concurrently after recovery, and checks profile isolation. A previously admitted Bot lease is rejected after its model inventory changes. Fetch is guarded and remains unused. A construction budget supplements these behavioral assertions; it is not the sole oracle.

[RED](evidence/cli-gates/provider-inventory-red.log.txt) failed before the change because three fresh inventories constructed four full runtimes. [GREEN](evidence/cli-gates/provider-inventory-green.log.txt) passes with current configuration/credential observation and no more than one full inventory construction per host. The original messaging deadline remains10seconds. The post-change canonical journey passes without instrumentation,22.7seconds overall.

The combined performance plus separate TLS repair working tree passed canonical `npm test` from `packages/cli` under bundled Node22.23.4:255passed,0failed,3platform skips, about170seconds. [Combined log](evidence/cli-gates/canonical-cli-after.log.txt) is evidence for that combined state, not proof that the original TLS failure's cause was identified. Root and CLI type-checks passed. Source/test fixes are committed separately for independent adoption/review.

The earlier unmodified focused rerun and the64valid newly generated TLS identities do not erase either original failure. [TLS validation repair](cli-tls-validation.md) is a separate deterministic correction, with the original fresh-profile TLS root cause explicitly unresolved.

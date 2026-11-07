# TLS identity validation repair and unresolved startup failure

Current result, 2026-11-06: corrected capture/probe checks and the resumed canonical CLI run pass at source head `2ae50eeefa458db58d85f1ac1b0c32b55f8efafe`. The original fresh-profile TLS cause remains unproven; fresh final independent review is clear; root acceptance remains separate.

Working base `19d92d581b83b6c31f18d2aa777834b2765d7c52`, 2026-11-06. This is separate from the [Bot inventory performance repair](cli-inventory-performance.md). Root assigned the small LAN guide update in `docs/aiden-on-the-go-remote-access.md`; plan/index and baseline acceptance remain root-owned.

## Original failure remains unexplained

The original canonical CLI run failed the first default Remote startup request with `CERT_SIGNATURE_FAILURE`. Its fixture removed the certificates during cleanup. The single permitted focused rerun passed. No retained certificate from that original failure exists, so neither a signer defect, an identity race nor a trust-store cause is established. The new production correction below must not be described as that fresh-profile failure's proven cause or fix.

A separate diagnostic generated64owned synthetic identities,48using PATH OpenSSL4.1.0 and16using system LibreSSL3.3.6. Node22X509 verification and both OpenSSL command-line verifiers accepted all64CA/leaf signatures and chains. [Summary](evidence/cli-gates/tls-generation-diagnostic.json). This narrows the evidence only; it does not erase or resolve the original failure.

The default-startup test now retains only public certificates from its owned temporary profile if the request fails. It records Node signature checks and independent `openssl verify`, and asks the still-running loopback listener for its chain with verification enabled. No private keys, profiles or credentials are copied. Capture errors do not replace the original exception; the fixture rethrows that exception. There is no retry, trusted-error bypass or increased assertion deadline.

## Deterministic separate correction

Previously, an existing leaf with the correct server public key, hostname coverage and validity dates could pass identity loading even when another CA signed it. A deterministic fixture signs that server key with a different owned synthetic CA having the same issuer name. The old loader returned the broken chain, and a strict Node HTTPS client failed with the exact `CERT_SIGNATURE_FAILURE` class. [RED](evidence/cli-gates/tls-wrong-issuer-red.log.txt). [Retained public fixture and independent verification](evidence/cli-gates/wrong-issuer/verification.json) independently show a valid trusted CA self-signature and invalid leaf signature, with both OpenSSL tools reporting certificate-signature failure. These certificates are the deterministic fixture, not the missing original startup material; no private key is retained there.

The loader now checks the stored CA self-signature and key match, and verifies the stored leaf signature under that CA. A wrong-issuer leaf is reissued under the existing valid CA, keeping the exact CA bytes, server private key and server SPKI. Newly issued output is verified before being returned. Invalid CA identity stops setup without replacing trust material. A second test swaps in a mismatched CA private key and then corrupts the CA certificate signature; both fail closed and preserve the supplied CA material and original server key.

[GREEN](evidence/cli-gates/tls-green.log.txt) passes all8TLS identity/probe cases. The repaired-identity case performs an actual strict HTTPS request using the original CA, checks unchanged server pin/key/CA, and verifies the resulting certificate independently with OpenSSL. Existing renewal/rename tests still preserve the server pin. This is not automatic CA rotation or a relaxation of hostname/client trust checks. No algorithm, key-size, endpoint, wire or dependency pin changes occur.

## Validation and native consumers

| Check | Result and limit |
| --- | --- |
| TLS identity/probe suite | 8passed, including wrong issuer repair and mismatched/tampered CA preservation. |
| Existing TLS identity, Remote service, peer transport and device-hub proxy suites | 115passed,1existing skip for occupied legacy65535ports,0failed. [Log](evidence/cli-gates/shared-tls-tests.log.txt). |
| Root and CLI type-checks | Passed under bundled Node22.23.4. |
| Canonical CLI from `packages/cli`, own rebuilt bundle | 255passed,3platform skips,0failed. [Log](evidence/cli-gates/canonical-cli-after.log.txt). Includes the original default-startup and messaging cases. This one green run does not establish the original TLS flake's cause. |
| Android focused Remote client/coordinator/phase0 JVM tests | 66passed,0failures/errors/skips. [Summary](evidence/cli-gates/android-summary.json). |
| iOS Remote client/phase0 simulator tests | 229selected,224passed,5physical/signed-device skips,0failures. [Summary](evidence/cli-gates/ios-summary.json). No physical-device or signed trust acceptance. |

Swift's `AidenServerTrust` still checks the private CA trust policy and SPKI pin, including its existing certificate-renewal fixtures. Kotlin's `AidenRemoteClient` and `AidenServerTrust` retain their current private-CA/SPKI policy. No native client source or Remote revision changes. Exact original CA and server SPKI preservation means existing paired trust needs no new DTO or pin. Actual native connections to the repaired server remain a separate physical-device acceptance step; the host strict HTTPS fixture and native consumer suites are distinct evidence.

Commands ran from this host worktree using its own outputs. Native logs and results remain in `build/rune-cli-gates/mobile/`, and the combined CLI source/bundle was rebuilt only in this worktree. No app installation, main merge, release, retries or timeout increases were performed.

```sh
# From repository root, under bundled Node22.23.4
node --import tsx --test main/services/aiden-remote-tls-identity.test.ts main/services/aiden-remote-service.test.ts main/services/peer-transport.test.ts main/services/devices/device-hub-proxy.test.ts
# From packages/cli
npm test
# Native focused consumers, from repository root
JAVA_HOME='/Applications/Android Studio.app/Contents/jbr/Contents/Home' ANDROID_HOME=/Users/sambitbiswas/Library/Android/sdk AIDEN_ANALYTICS=0 DO_NOT_TRACK=1 ./android/gradlew -p android --offline --no-daemon --max-workers=2 :app:testDebugUnitTest --tests '*AidenRemoteClientTest' --tests '*AidenRemoteCoordinatorClientTest' --tests '*AidenRemotePhase0Test'
DEVELOPER_DIR=/Applications/Xcode-beta.app/Contents/Developer AIDEN_ANALYTICS=0 DO_NOT_TRACK=1 xcodebuild test -project ios/AidenOnTheGo.xcodeproj -scheme AidenOnTheGo -destination 'platform=iOS Simulator,id=2FBB28DB-0E20-495C-B964-5A678C417E89' -derivedDataPath build/rune-cli-gates/mobile/DerivedData -resultBundlePath build/rune-cli-gates/mobile/ios.xcresult -disableAutomaticPackageResolution -onlyUsePackageVersionsFromResolvedFile -collect-test-diagnostics never -parallel-testing-enabled NO -maximum-concurrent-test-simulator-destinations 1 -jobs 2 -only-testing:AidenOnTheGoTests/AidenRemoteClientTests -only-testing:AidenOnTheGoTests/AidenRemotePhase0Tests CODE_SIGNING_ALLOWED=NO
```

Fresh independent GPT-6.1 Sol high review is required before integration. It must keep the demonstrated stored-leaf repair separate from the original unexplained fresh-profile failure. Full Rune parity, accepted baseline advancement and real-account/device/release gates remain open.

## Recurrent failure and exact-handshake diagnostics

The corrected canonical run on the inventory correctness repair again failed default Remote startup with `CERT_SIGNATURE_FAILURE`:261total,256passed,2failed,3skipped ([log](evidence/cli-gates/canonical-cli-review-fix.log.txt)). The retention helper preserved the actual fixture's public certificates in [startup-e8dhWJ](evidence/cli-gates/startup-e8dhWJ/verification.json). Post-failure Node checks report valid CA and leaf signatures; independent OpenSSL and the still-running listener's new strict handshake also verify successfully, and that new presented chain matches the retained disk identities. These observations do not prove which CA and peer bytes the original failed handshake used. The wrong-issuer repair remains a separately demonstrated correction; neither original gate is accepted.

The startup fixture now additionally captures the exact CA buffer passed to the failing HTTPS request and its bounded public peer DER chain at Node's `secure` event, before authorization failure can destroy the socket. Only failed requests persist these public bytes. Strict verification and the original exception remain intact; there is no handshake retry or verification bypass. A deterministic wrong-CA HTTPS fixture independently proves zero admitted HTTP requests, exact CA/peer byte retention, and failed leaf verification under the supplied CA ([capture test](evidence/cli-gates/tls-capture-green.log.txt)). This closes an evidence gap; it does not establish the recurrent TLS failure's cause.

Fresh source-only review of the diagnostic/fixture candidates found no P0–P2 issue. Its P3 noted that a synchronous supplemental `s_client` probe blocks the self-test's in-process HTTPS listener. That probe now runs asynchronously with the same5-second/1MiB bounds; callers await capture and still rethrow the original request error. The self-test additionally requires a completed nonzero strict-probe result, rather than a timeout. Runtime validation of this small review correction is pending the resource hold; the earlier capture log proves the original Node CA/peer assertions, not the corrected supplemental probe.

## Resumed validation, 2026-11-06

After root lifted the resource hold, the corrected asynchronous strict wrong-CA capture/probe test passed in343ms, including its independent requirement for a completed nonzero supplemental probe rather than a timeout. Both owned-HOME Bot fixtures then passed. The lane rebuilt its own bundle and ran the canonical CLI suite once from `packages/cli`:263total,260passed,0failed,3macOS platform skips in166.9seconds ([log](evidence/cli-gates/canonical-cli-resumed.log.txt), [summary](evidence/cli-gates/resumed-validation.json)). The original default Remote startup case passed in4.597seconds; the capture/probe test passed in539ms in that full run. No production code changed after the reviewed source head, and no deadlines, retries, verification policy or test concurrency changed.

This completes runtime validation of the corrected diagnostic and fixture candidates, subject to final fresh independent review and root integration acceptance. It does not identify the cause of either retained fresh-profile TLS failure. If it recurs, the fixture now preserves the failed request's exact CA and peer bytes before cleanup. The separate deterministic stored-leaf repair and earlier native/TLS consumer results remain scoped as described above; no app installation, native contract change or release acceptance occurred.

## Final independent review

A fresh GPT-6.1 Sol high reviewer found no actionable findings in `19d92d581..2c6780cef`. It independently passed the corrected strict TLS capture/probe case, synthetic global-home skill revocation case, and all four inventory correctness cases, and confirmed the byte-identical messaging statement and retained canonical totals ([receipt](evidence/cli-gates/final-review.json)). It used the existing rebuilt bundle and did not repeat the full suite, messaging, mobile tests or app launch. Root owns bounded prototype integration. The intermittent fresh-profile TLS cause remains unknown; this review does not establish full parity or release acceptance.

## Parity recurrence and diagnostic extension, 2026-11-07

Root source `b80e3b27ae3b54aab81f769d4718edc2dabd7b85` failed the separate `Remote HTTPS serves private workspaces, persists turns once, replays SSE and revokes devices` parity case with `CERT_SIGNATURE_FAILURE` in 2625.430666 ms. Root reported canonical results of 293 passed, 1 failed and 3 unchanged PTY skips. Its original log is preserved without changes in host `build/rune-tls-recurrence/root-b80-canonical-original.log` with source identity and SHA-256 receipt. That case did not use the startup or question capture helper; cleanup removed the original profile, so its failed request stage and handshake material remain unavailable. The earlier green canonical run does not resolve this recurrence.

The test-only parity request helper now uses the existing question TLS observer. The observer clones the supplied CA before the request ends, captures the original socket's public peer DER chain with `prependOnceListener("secure")`, and on strict verification failure retains only public certificates and bounded request ordinal/method/route class, socket reuse/loopback endpoint, Node/OpenSSL versions, hashes and signature checks. CA and individual peer certificates are bounded to 64 KiB, the peer chain to 256 KiB and eight certificates. Unknown context fields are dropped. No credentials, headers, bodies, private keys or key logs are retained. The request keeps its original assertions, error rejection and 15000 ms timeout, with no retry or supplemental handshake. Production code is unchanged.

A registered behavioral case in `parity.test.mjs` passes under Node 22.23.4. It supplies the wrong owned CA, requires strict rejection before any HTTP admission, checks the original exception identity, exact cloned CA and original peer bytes, invalid leaf signature under that CA, context filtering and 0700/0600 retention permissions. The observer source candidate awaits fresh independent review and one authorized focused execution of the original parity case. A pass on that case will not establish a fix; no production correction or root-cause claim is justified yet.

Fresh independent GPT-6.1 Sol high source-only review cleared candidate `fb25c956bc77f0a1d8b7260c0ca26aecee0928c3` with no actionable findings. The reviewer ran no tests, builds or processes. The lane then ran the original instrumented parity case exactly once against byte-identical host/root CLI bundles under Node 22.23.4. It passed in 2357.865167 ms; no failed-handshake capture was produced. Runtime work stopped after that one pass. [Receipt](evidence/tls-recurrence/validation.json) and [log](evidence/tls-recurrence/focused-original-once.log.txt). The intermittent cause remains unknown and the original canonical gate remains held. This diagnostic extension is ready for integration, but is not a production fix or evidence that the intermittent failure is resolved.

The next authorized experiment is an opt-in [bounded fresh-profile baseline](host-tls-baseline.md), with at most 32 unique production CA profiles and 64 authenticated reads on one reused endpoint with the ordinary global HTTPS agent. It is distinct from any canonical retry or acceptance and includes no inference or warmup. Implementation is diagnostic-only; source and verification policy are unchanged.

The single bounded baseline completed at source `8fa715f72`: 32 fresh CAs, 64 successful reads, 32 actual TLS handshakes, 32 reused sockets and zero TLS session resumptions on one committed endpoint. Cleanup completed without timeout or errors. No original failure bytes were produced. [Receipt](evidence/tls-baseline/validation.json). Fresh source review found one diagnostic retention-error attribution P2, corrected without repeating the batch; the later failure path has static validation and fresh Sol/high source-only confirmation at `3a14b6548` with no remaining actionable findings. The original intermittent cause remains unknown, and no production fix or full backend parity is claimed.

## Selected prior-execution context round

The next diagnostic round for Rune Desktop's host transport uses six real pre-handshake parity cases plus the original Remote case in fresh workers. It preserves normal TLS behavior and excludes the deliberately wrong-CA self-test. Original public supplied/peer bytes now also have separately labelled owned disk snapshots on failure. The [source audit, exact bundle attribution and bounded runner](host-tls-context.md) retain the original unresolved status. No public CLI feature or production TLS change is included.

The one selected-context experiment completed30fresh workers/210existing case executions, including30originalRemote cases, with0failures in118.595seconds. All owned roots were removed and no timeout/cleanup error or failed-handshake capture occurred. [Receipt](evidence/tls-context/validation.json). This excludes neither omitted prefix cases nor full-suite concurrent timing; the earlier speech-status native worker is a documented remaining unproven lead. No production change, second experiment, public CLI feature or acceptance waiver followed.

## Proven listener ownership cause and repair

A deterministic real LAN/private-host interleaving reproduced CERT_SIGNATURE_FAILURE with the exact captured peer belonging to the other host, while both disk identities independently verified. A positive own-CA endpoint regression has genuine RED/GREEN coverage. The shared service now reserves actual loopback TLS ownership before adding its same-identity network companion, rolls back and renews both listeners, and avoids already-running legacy listeners. [Causal proof, repair and limits](host-tls-listener-ownership.md). The deleted historical b80 handshake remains an inference, not recovered evidence; cross-version unmodified closed-probe races remain qualified. No client verification workaround or public CLI feature was added.

Fresh GPT-6.1 Sol high review cleared the listener repair and managed private recovery at `c55bbc7539d8773c92f4f9c5de856c92b9aad2ab`. No actionable P0-P2 findings; source/evidence checks only, with no gate repeated. Root owns integrated canonical, mobile, native and packaged acceptance.

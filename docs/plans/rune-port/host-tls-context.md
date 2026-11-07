# TLS pre-handshake context investigation

This round investigates the unresolved original b80 `CERT_SIGNATURE_FAILURE` for Rune Desktop's host transport. It adds only internal diagnostic fixtures and evidence, with no public CLI feature or production TLS change. Base205eb981ce3069a21fd56bde4172d36d88562813 was fast-forwarded after preserving tracked and ignored project notes. Earlier32CA/64read and instrumentedcanonical295/0/3 results remain no-reproduction evidence, not a fix.

## Source-grounded hypothesis

The original Remote test follows successful credential encryption, actual two-turn daemon/Pi execution, an intentionally failed session/MCP cleanup case, and three portable/repository imports in the same process before its first client HTTPS handshake. The former TLS-only baseline omitted that execution context. The next experiment selects those six real existing cases and the original Remote case in their original order, with unchanged bodies, assertions and request options. This is a differentiated subset of the original prefix, not the complete35-case prefix. The negative wrong-CA diagnostic self-test and all unrelated/later cases are excluded so the Remote case again supplies the first client TLS handshake.

No preceding first-party `setFips`, `setEngine`, default TLS/cipher/CA-policy mutation was found in the audited paths. The successful insight-credential case uses AES-GCM. Prior session imports store assistant image attachments; direct Photon execution is later, and Pi's Photon load is lazy with resize work normally isolated in a worker. There is no source evidence justifying an artificial WASM warmup.

Node22.23.4's [TLS VerifyError implementation](https://github.com/nodejs/node/blob/v22.23.4/src/crypto/crypto_tls.cc#L1716) calls [verifyPeerCertificate](https://github.com/nodejs/node/blob/v22.23.4/deps/ncrypto/ncrypto.cc#L2287), which reads the connection's SSL verification result. It does not simply pop a generic leftover crypto error. [OpenSSL3.5.9 chain verification](https://github.com/openssl/openssl/blob/openssl-3.5.9/crypto/x509/x509_vfy.c#L1909) assigns the signature-failure classification after a certificate signature check fails. These source facts narrow an unstructured stale-error explanation; they do not identify the cause.

Production TLS generation uses fixed P-256 keys, awaited OpenSSL commands, a temporary leaf file renamed into place, CA/key checks and leaf signature verification before returning the in-memory chain. The original service serializes lifecycle actions; first enable loads the owned fresh identity, while renewal is a separate daily activity. Concurrent generic loader calls may deserve separate scrutiny, but no second writer to the original disposable profile is established. A separately demonstrated wrong-issuer stored-leaf repair remains distinct from this failure.

## Exact execution identity

The host rebuilt its matching205source bundle once. Its parity bundle is `7fd72dcd8a99b44138d3a09070deabe0863b3139d804969cafce92a45e0aea85`, identical to the failed b80 run. Root's current parity bundle is `15777cbcf7fa6199da778a38fe20091917102468680c3ee35c32cf8f201d872e`. Direct byte comparison proves the only difference is one omitted `init_uuid5()` call in the legacy-harness memory initializer. Both lockfiles, esbuild package and affected memory/UUID source blobs match. That initializer sets sequence/timestamp variables and has no TLS operation. The emitted CLI entry matches byte-for-byte. No repeated rebuild or forced artifact modification was used. Both bundle identities remain recorded; no unverified equivalence claim substitutes for them.

## Diagnostic instrumentation and bounds

The existing observer still clones the exact supplied CA and observes the original socket's bounded public peer DER chain on a prepended secure event before strict Node rejection. The original parity helper now supplies only its owned TLS directory so a failure additionally saves separately named disk-ca.pem and disk-leaf.pem before fixture cleanup. Files are bounded64KiB each and0700/0600; no keys, headers, credentials or bodies are copied. A disk capture failure is reported separately and never changes the original TLS rejection. The extended wrong-CA self-test independently checks exact supplied/peer/disk bytes, valid CA self-signature, invalid leaf signature, unchanged rejection, zero admitted HTTP and private permissions. It passed1/1 in71.271875ms and is excluded from experiment workers.

The opt-in `tls-prefix-experiment.py` runs at most30fresh Node22.23.4 workers sequentially under a300second diagnostic cap. Each worker has a60second bound plus one shared5second cleanup deadline. The original15000ms per-request timeout, global HTTPS agent, session settings, verification and default test concurrency stay unchanged. There is no fallback, retry, replacement sample, unique issuer name, alternate verifier or production patch. Each worker gets an allowlisted environment, isolated HOME/TMPDIR and analytics0; only the existing synthetic providers are used. The runner saves filtered names/results/codes and public captures, never raw child output. Live stdout/stderr buffers are capped1MiB each.

Fresh Sol6.1high source review found one P2 in the first runner: group cleanup depended on the leader staying alive and could exceed the combined grace. The corrected immutable sourceefe644d31 uses a persistent unreaped group anchor, preserving process-group authority until termination, and one5second deadline for grace/drain/reap. Harmless subprocess validation verifies a SIGTERM-resistant descendant is stopped both after ordinary parent exit and on timeout, in0.082s and4.505s. Fresh source-only correction review found no further actionable findings. The single executed experiment is recorded below.

Run only in a root-coordinated window:

```sh
python3 packages/cli/tests/fixtures/tls-prefix-experiment.py --node '/Users/sambitbiswas/Applications/Aiden Rune.app/Contents/Helpers/node'
```

Stop on first failed case, timeout, output/capture/cleanup error or outer budget. Preserve exact original public CA/peer and separate disk snapshots before cleanup and investigate any failure offline without another handshake. All-pass sampling only means no reproduction under this selected context and bound. Root retains integration, installed-app and canonical acceptance. Fresh immutable source/evidence review follows the single experiment.

## Single experiment result

At executed source `820677dacee10b05a5ac7e928b4b304588953fcc`, one experiment completed all30fresh workers in118.59480958298082seconds. Every worker ran exactly the seven selected names in order and exited zero:210case executions, including30originalRemote cases,0failures,0timeouts,0cleanup errors and all owned roots removed. No original failure/public certificate capture was produced. The runner/source/bundle hashes are unchanged from execution. [Validation](evidence/tls-context/validation.json), [filtered per-worker receipt](evidence/tls-context/experiment-receipt.json) and [progress log](evidence/tls-context/experiment-once.log.txt). No second experiment or full CLI rerun followed. Root released the host window afterward.

This result shows that the selected prior crypto/Pi/import context can complete together with the original handshake repeatedly. It does not establish causation or eliminate triggers in the omitted prefix, shared ambient state or concurrent full-suite timing. Current tool-parent Node/OpenSSL/CA/dynamic-library override variables were absent, with presence-only evidence retained; the original b80 environment has not been reconstructed. No production TLS source or policy changed.

A remaining source-grounded lead is the omitted earlier speech-status case. `packages/cli/src/speech.ts` uses `worker_threads.Worker`; speech status calls engine.status, which calls loadSherpa and requires the native addon, then the case terminates its worker. This is same-process native-library context, not a separate process. Static `otool` inspection shows sherpa/ONNX runtime dependencies plus system frameworks, libc++ and libSystem; no direct dynamic OpenSSL dependency or exported OpenSSL/EVP/SSL/CRYPTO/RAND symbol was observed in that inspected ONNX library. This does not prove absence of all indirect native interactions and is not a causal finding. The selected experiment did not include speech status. Any targeted native-worker contrast would be a separately bounded future experiment; none was run here.

Fresh immutable post-experiment source/evidence confirmation is pending. Root retains integration and acceptance authority; the original intermittent TLS failure remains unresolved.

## Native-worker contrast and causal follow-up

The separately authorized speech contrast at1e7c940d7 completed30fresh workers/240case executions in120.46043091698084seconds. Every worker confirmed native readiness and awaited termination;0failures/timeouts/cleanup errors/captures, all roots removed. [Separate receipt](evidence/tls-context/speech-contrast/experiment-receipt.json). The current runner includes that eighth case; the first experiment's exact seven-case source remains preserved in its recorded Git commit.

Read-only investigation then identified concurrent address-family ownership, a variable absent from serial worker samples. A single deterministic production LAN/private overlap reproduced the original error class and captured the foreign private leaf under the LAN request's own CA. [Listener ownership proof and repair](host-tls-listener-ownership.md) supersedes an unqualified unknown-cause claim for that demonstrated mechanism, while preserving the uncertainty about the missing historical b80 handshake. No further serial batch ran.

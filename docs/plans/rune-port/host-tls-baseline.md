# Bounded fresh-profile TLS baseline

This manual diagnostic is separate from the failing canonical gate. Root's instrumented full canonical at `9e220df3` reported 295 passed, 0 failed and 3 unchanged PTY skips in 115.935 seconds, but produced no failed-handshake capture. The original b80 failure remains unresolved. The newly registered wrong-CA self-test precedes the original Remote case in that instrumented full run; the standalone baseline omits that deliberate failed handshake.

Run from this checkout with the bundled Node 22.23.4:

```sh
'/Users/sambitbiswas/Applications/Aiden Rune.app/Contents/Helpers/node' packages/cli/tests/fixtures/tls-fresh-profile-baseline.mjs --run
```

The command starts one owned child with an isolated HOME and allowlisted environment, imports the matching existing parity bundle, and uses the original createDaemonChats/createCliScheduler/createCliRemote composition. No inference, provider endpoint, foreground Pi warmup, image/WASM warmup or issuer-name contrast is included. Existing non-loopback-only Remote generation uses PATH OpenSSL as the original parity case does. Bonjour is stubbed as in that case. Production sources and verification policy remain unchanged.

The fixed batch allows at most 32 new profile/CA identities and two authenticated workspace reads each, in sequence. One selected even loopback endpoint pair is checked on IPv4 and IPv6, then committed to every fresh Remote state before start. A committed port mismatch, setup error, API failure or TLS error stops the experiment without replacement sampling. The default global HTTPS agent, sessions and keepalive stay untouched across profile lifecycles. Each Remote and scheduler is settled before the next profile; ordinary listeners close their own sockets. Actual secure-event counts and socket/TLS-session reuse are measured rather than assuming each HTTP request causes a new handshake. All profile CA digests must be unique.

Each read keeps a 15000 ms request timeout and a 64 KiB response budget, requires status 200 and exactly the owned workspace ID, and attaches the reviewed original-handshake observer before ending the request. A separate 180000 ms supervisor deadline terminates only its still-owned unreaped process group, with a 5000 ms cleanup grace. Private profiles and keys are removed after child exit. No retry, replacement handshake, verifier bypass, existing timeout change or concurrency change occurs.

On a request failure, before cleanup the child preserves the observer's exact public supplied CA and original peer chain plus separately named public disk CA/leaf snapshots, under 0700 directories and 0600 files. Certificate/chain byte bounds match the observer. Offline strict Node/OpenSSL checks compare public files only. No credentials, headers, request/response bodies, private keys, key logs or raw child logs are retained. The receipt records source/runtime/tool identities, every attempted read, unique CA count, stop reason, counts and cleanup. A request failure remains nonzero; capture errors do not turn it into a pass.

This is an opt-in fixture, not a new registered CI test or shipped CLI command. Root owns canonical registration and acceptance. Static syntax and help/invalid-argument checks pass without launching a host. The single authorized baseline and source review are recorded below. Any all-pass result means only no reproduction within this fixed bound; it does not fix the intermittent bug or establish full backend parity.

## Single executed batch and source correction

The one authorized batch ran at source `8fa715f725a4f2fc2b2f82e01cf0fb4981d61bb5`, using 32 distinct CA/leaf identities and 64 successful authenticated reads on committed endpoint 60312. It observed 32 original TLS secure events, 32 reused sockets and zero TLS session resumptions. Every response had status 200 and the exact owned workspace ID. The supervisor exited zero without timeout, removed the owned profile root and reported no cleanup errors. Node was 22.23.4 with OpenSSL 3.5.9; PATH certificate generation used OpenSSL 4.1.0. No failure capture was produced. [Receipt](evidence/tls-baseline/validation.json), [original ledger](evidence/tls-baseline/baseline.json) and [supervisor](evidence/tls-baseline/supervisor.json).

Fresh independent GPT-6.1 Sol high source review found one P2 in the diagnostic failure path: evidence directory/JSON writes or final persistence could replace the original request error before classification. The correction records original request code/TLS attribution before retention, catches evidence failures separately, guards persistence and sends only filtered original failure attribution over child IPC. Corrected syntax and help/three invalid-argument checks pass. No second batch was run; the passing batch does not exercise this later failure-path correction, original-error retention or forced timeout. Fresh source-only correction confirmation is pending. No production code changed.

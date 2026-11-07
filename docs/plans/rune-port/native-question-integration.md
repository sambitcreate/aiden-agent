# Native question integration

The current source supports structured questions through the standalone Aiden daemon and native Rune client. It uses the original coordinator, tool and Remote routes, preserving raw answer identities, recommended starting choices, expiry, owner/grant checks, one-shot settlement and host-created recaps. The private local channel grants no authority beyond its actual device capabilities.

The native controller validates an original host/device/target/prompt binding, checks durable unresolved presence before admission, retains the immutable response before HTTP, and completes that exact guard only after a matching receipt. Unknown outcomes remain locked across Refresh and relaunch. No response is retried automatically. Saved recap snapshots replace prior cards without duplication and clear on navigation or host replacement. They never settle a pending question or rebuild an answer from a local draft.

Question keyboard handling and deferred focus require the conversation to be mounted and uncovered. Host settings, compact navigation and provider/model/workspace popovers block hidden shortcuts. Returning to the same prompt resets only ephemeral focus scheduling. A committed visibility change schedules one follow-up poll; stable views sleep. Existing search, sidebar and editor focus survives the conditional request. A resize queued before a frame still targets the last displayed tree; once the hidden navigation tree commits, the shortcuts are blocked.

Rune uses the reviewed focus patch at the unchanged upstream base `781e2b6d87cd5f32d6f4365956fad4baaf24ee50`. The tracked projection has 834 payload files and one provenance record, totaling 13,475,390 payload bytes. Actual unfiltered Cargo metadata preserves all 526 resolved nodes, features and edges; the separate host-filtered preparation graph has 339. The lockfile removes only Rune's Git source line. Required native checks verify this projection before compiling. Production notices identify the modified Rune source and include its patch, provenance, MIT and font evidence.

| Local gate | Result |
| --- | --- |
| Full native Rust suite | 150 passed, default test threading, one compile job |
| Platform policy | 4 passed |
| UI evidence harness | 13 passed |
| Build tooling | 32 passed: 23 materializer and 9 notice cases |
| Real HTTPS transport/controller | 6 scenarios passed |
| Actual daemon plus native Runtime | Passed in 2.551 seconds; original 60-second outer and 15-second native deadlines |
| Canonical CLI | 274 passed, zero failed, 3 macOS PTY skips |
| Android consumers | 75 passed |
| iOS consumers | 238 passed, 5 configuration skips |

Fresh GPT-6.1 Sol high reviews cleared each component and the integrated source. The root reviewer independently passed 15 focused Runtime/parser/mapping cases and verified the applied projection. It also cleared the final test-only idle-wake correction without changing product logic. Source aggregate `c2d22bccb9824f7d5f294341b854f7a9751ab4e5012a4016f234825e855349d1` binds the tested debug binary `361b4bdd243269f0712e1093f66a8f2e04cba72436e32180385f23ef38f6b095`. Final Git identity and packaged-artifact acceptance are recorded separately.

The composed gate launches an isolated actual Node/Pi daemon and synthetic provider, then drives the real native Runtime/controller through Send, question focus, digit selection and CmdEnter. It requires zero startup inference, exactly two completion requests, the exact raw `Safe (Recommended)` tool answer, saved `Question complete` text, the host and native `Safe` recaps, definite durable cleanup, EOF shutdown and private-device revocation. Two fixture failures are retained: scratch identity was incorrectly inferred from the hidden-chat `noWorkspace` flag, and the history oracle used provider `content` rather than Remote `text`. Both were corrected against primary source, independently reviewed, and rerun only after the code changed. No deadline, retry or outcome assertion was weakened.

The initial focus and hidden-view behavioral RED evidence is retained. The full sweep also caught the older idle fixture's assumption that initial mounting schedules no wake; its correction requires exactly one visibility wake and verifies the subsequent idle poll sleeps. See the [visibility record](native-question-visibility.md), [focus record](native-question-focus.md), [daemon record](host-daemon-questions.md), and [composed fixture receipt](evidence/native-question/validation-final.json).

Limits: recaps currently follow the saved assistant message and are adopted with saved history, rather than appearing at an exact live prose offset. This is bounded prototype acceptance, not 95 percent visual parity or complete backend-catalog parity. Physical VoiceOver/IME, live-account/provider/device acceptance, hosted CI and signed/notarized distribution remain open. The earlier intermittent fresh-profile TLS cause remains unproven; passing local runs do not erase its retained failures. Installed build 3 is unchanged until build 4 delivery is accepted.

## Build 4 acceptance

[Build 4](question-build4.md) is now installed and independently accepted from frozen source `9f33dd1d`. Exact packaged native/Node/host composition, HTTPS, offline host and 16-render gates pass. Native Start/Stop and final Host Choice were observed; no owned child remains after Stop. The prior build is backed up. The source-stage limits above remain explicit; this delivery does not establish full parity or live-account acceptance.

# Rune Desktop journey UI

The UI lane starts from build 5 baseline `205eb981c`. Normal Desktop mode now presents app startup/retry, the original Profile/Provider/Tour when supplied by root, then the persistent workspace/chat shell. Root owns automatic startup, workspace acknowledgment, selected workspace/latest chat persistence and packaging. Legacy fixture mode remains separate.

`ui_desktop.rs` owns the startup body, bottom-dock-compatible welcome body, native folder picker and searchable actual-ID workspace chooser. `show_desktop_conversations` opens the shell without workspace/model gates. Send retains those gates. Settings covers editor/actions; native folder results must still belong to the live ready local view. Drafts survive cancel and Settings. Unknown historical run state blocks Send/project changes, while deliberate New chat remains available in an acknowledged workspace and busy runs retain Stop.

Desktop's hidden `noWorkspace:true` lifecycle is not the visible scratch workspace. This round supports real Open folder and existing workspace selection, and omits scratch creation, Clone and hidden No workspace projection. Never claim these from names or paths. The actual Desktop reference keeps its composer in the footer even when the transcript is empty.

Nine inline Runtime cases and root's three independent real-shortcut cases pass within the affected 88-test UI suite. Offline fixtures/captures use actual production UI, synthetic acknowledged state, unique receipts and both 1200/680 sizes in light/dark. They do not establish persistence, live provider, IME, VoiceOver, motion or full parity acceptance. Root owns composed native plus Node acceptance. Further source/artifact review follows the capture checkpoint.

Independent review found legacy Open conversations still visible but ineffective under Desktop Settings. The existing Settings Runtime test reproduced this before the fix; Desktop now uses Back to Aiden alone, while legacy host mode retains its action. Corrected UI88/0 passes in10.33s. Initial5501 capture run52576154a0b8437e8fb16aaf5451ccce remains unchanged before final correction captures/review.

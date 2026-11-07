# Rune question recap papercuts

- Rune MessageRow currently has plain message text and no chronological timeline offset. Root approved read-only recap sidecars anchored after a message; exact intra-prose placement remains a later controller/timeline gate.
- Submitted labels and authoritative recap labels differ: the host builder already removes Recommended suffixes and clips/sanitizes recap text. Rendering must preserve the supplied snapshot, never reconstruct it from the local draft.
- Initial pure run7/10: long intrinsic card overflowed its80% group by3.6px, so the card now takes the bounded group width. The replay test must distinguish active accessibility nodes from cached exiting render elements and also check the settled image. Rune reports setSize on the parent list, not each item. Original failure log retained.
- The pinned renderer emits ICU4X missing CJK segmentation-model diagnostics for long Japanese text. Preserve the case and diagnostics; do not claim physical CJK/IME acceptance from ASCII geometry alone.

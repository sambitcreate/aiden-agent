# Native question visibility

- 2026-11-06: The window fallback admitted a Ready question after Host settings or compact navigation removed it. Runtime RED reproduced both hidden submissions and a consumed focus request while hidden.
- Rune's poll Tx has no layout/tree lookup and reports no focus owner. Visibility must follow the view's layout breakpoint; focus requests must wait for mounted conversation metadata and preserve actual Runtime ownership.
- Native `Runtime::find` can return a clipped control; reveal Host settings' Open conversations button before clicking. Generic `input` keys also occur in sidebar search; assert the composer container when testing its absence.
- Rune's modal picker restores option focus after blur. Test actual modal routing plus the real window fallback via a Runtime non-key transaction, rather than assuming the modal can remain unfocused.

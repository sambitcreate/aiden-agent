# UI response audit papercuts

- Desktop question responses and Remote HTTP bodies differ. Passing the desktop object verbatim would add identity/version fields outside the Remote request grammar. Keep an explicit controller adapter.
- Recommended option labels are also raw wire identities. Removing the display suffix must not change the submitted label.
- Settled daily-chat screenshots omit response/replay states. Preserve their narrow evidence claim rather than treating them as question/approval acceptance.

# Native question composition papercuts

- Existing embedded helpers live inside a registered test file. Importing it would register unrelated tests, so the standalone manual fixture adapts the same small setup directly.
- Native and embedded child diagnostics may contain the disposable private credential. Drain them privately and report only a fixed stage label on failure.

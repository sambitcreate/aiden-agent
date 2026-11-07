# Native question controller papercuts

- D019/D020 coordination decisions live outside the checkout. A bounded repository search missed them; root supplied the coordination file path before edits.
- The existing generic question event sets a host-only recovery error before the authoritative GET completes. The gated controller now replaces that fallback while its authorized read is pending, so the compiled fixture can await hydration.
- The existing fixture inspected only root recovery JSON. Question guards live in `responses/`; the fixture now checks both directories after definite acknowledgements.
- First focused Rust run compiled and passed 8/9. The owned TLS fixture's accepted socket inherited nonblocking mode on macOS, so its byte reader returned WouldBlock. Set the accepted socket to blocking before its bounded TLS read; no product transport or timeout changed.
- Default Node 26.12.1 removed `stripTypeScriptTypes` transform mode, so the existing verification loader failed before starting the fixture. Reused installed build 3's verified `Contents/Helpers/node` at 22.23.4 read-only; all six HTTPS scenarios passed.

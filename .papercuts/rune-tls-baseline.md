# Bounded TLS diagnostic papercuts

- The original parity helper was the first HTTPS caller before diagnostic instrumentation, but the newly registered negative observer self-test now runs before it. Preserve this context difference in full-run attribution. The standalone baseline deliberately omits negative TLS warmup.
- A Remote may relocate an initially uncommitted port. Commit and assert the single selected owned endpoint before every profile starts so endpoint reuse is an observed invariant.

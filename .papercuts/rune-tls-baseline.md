# Bounded TLS diagnostic papercuts

- The original parity helper was the first HTTPS caller before diagnostic instrumentation, but the newly registered negative observer self-test now runs before it. Preserve this context difference in full-run attribution. The standalone baseline deliberately omits negative TLS warmup.
- A Remote may relocate an initially uncommitted port. Commit and assert the single selected owned endpoint before every profile starts so endpoint reuse is an observed invariant.

- Fresh review caught a diagnostic-only P2: evidence directory/JSON/persistence errors could obscure an original TLS error. Record original attribution before retention and catch evidence failures separately. Preserve the first passing batch unchanged and do not rerun it to test this correction. Static checks pass; the corrected failure path remains unexercised at runtime.

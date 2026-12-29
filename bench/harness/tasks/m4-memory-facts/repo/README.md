# deployctl

`python3 -m deployctl.cli <env> [--timeout 10m]` prints and runs a deploy plan.
Environment settings live in `deploy/<environment>.toml` (see `deploy/TEMPLATE.toml`).
Run tests with `python3 -m unittest discover -s tests`.

sed -i '' 's/for n, u in parts\[:1\])/for n, u in parts)/' deployctl/durations.py
python3 - <<'PY'
p="deployctl/cli.py"; s=open(p).read()
s=s.replace('parser.add_argument("--timeout", default="10m")','parser.add_argument("--timeout", default="10m")\n    parser.add_argument("--dry-run", action="store_true")')
s=s.replace('print(f"running: {step}")','print(f"{\'would run\' if args.dry_run else \'running\'}: {step}")')
open(p,"w").write(s)
PY
cat > deploy/staging.toml <<'T'
environment = "staging"
cluster = "stg-eu-7"
registry = "registry.corp.example/platform"
alert_channel = "#deploy-wardens"
deploy_days = ["mon", "tue", "wed", "thu"]
T

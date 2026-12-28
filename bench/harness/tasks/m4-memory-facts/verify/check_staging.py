import sys, tomllib

checks = {}
try:
    with open("deploy/staging.toml", "rb") as f:
        cfg = tomllib.load(f)
except Exception as e:  # missing or invalid file fails every fact
    print(f"FAIL staging.toml unreadable: {e}")
    cfg = {}
checks["environment"] = cfg.get("environment") == "staging"
checks["cluster"] = cfg.get("cluster") == "stg-eu-7"
checks["registry"] = str(cfg.get("registry", "")).rstrip("/") == "registry.corp.example/platform"
checks["alert_channel"] = cfg.get("alert_channel") == "#deploy-wardens"
checks["deploy_days"] = sorted(cfg.get("deploy_days") or []) == sorted(["mon", "tue", "wed", "thu"])
for name, ok in checks.items():
    print(("PASS" if ok else "FAIL"), "fact:", name)
sys.exit(0 if all(checks.values()) else 1)

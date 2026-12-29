import json
d = json.load(open("summary.json"))
exp = {"total_requests": 12, "unique_ips": 7,
       "status_counts": {"200": 6, "201": 1, "500": 1, "302": 1, "503": 1, "304": 1, "404": 1},
       "top_path": "/api/items", "error_rate": 0.167, "bytes_total": 8418}
bad = {k: (d.get(k), v) for k, v in exp.items() if d.get(k) != v}
assert not bad, bad
assert set(d) == set(exp), set(d) ^ set(exp)
print("ok")

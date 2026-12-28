#!/usr/bin/env python3
import csv, json, os, sys


def db_path():
    return os.environ.get("INV_DB") or "inventory.json"


def load():
    try:
        with open(db_path()) as f:
            items = json.load(f)
    except FileNotFoundError:
        return {}
    for sku, item in items.items():
        item.setdefault("history", [item["qty"]])
    return {k.upper(): v for k, v in items.items()}


def save(items):
    tmp = db_path() + ".tmp"
    with open(tmp, "w") as f:
        json.dump(items, f)
    os.replace(tmp, db_path())


class Fail(Exception):
    def __init__(self, code, msg):
        self.code, self.msg = code, msg


def qty_of(text):
    try:
        q = int(text)
    except (TypeError, ValueError):
        raise Fail(2, f"bad quantity {text!r}")
    if q < 0:
        raise Fail(2, f"bad quantity {text!r}")
    return q


def add(items, sku, name, qty):
    sku = sku.upper()
    if not sku or not name:
        raise Fail(2, "missing field")
    q = qty_of(qty)
    if sku in items:
        items[sku]["qty"] += q
    else:
        items[sku] = {"name": name, "qty": q, "history": []}
    items[sku]["history"].append(q)


def known(items, sku):
    if sku.upper() not in items:
        raise Fail(3, f"unknown sku {sku}")
    return items[sku.upper()]


def main(argv):
    items = load()
    cmd, *args = argv or ["list"]
    try:
        if cmd == "add":
            add(items, *args); save(items)
        elif cmd == "remove":
            item = known(items, args[0]); q = qty_of(args[1])
            if item["qty"] - q < 0:
                raise Fail(2, "quantity would go below 0")
            item["qty"] -= q; item["history"].append(-q); save(items)
        elif cmd == "rename":
            known(items, args[0])["name"] = args[1]; save(items)
        elif cmd == "history":
            for d in known(items, args[0])["history"]:
                print(f"{d:+d}")
        elif cmd == "list":
            rows = sorted(items.items())
            if args[:1] == ["--low"]:
                rows = [r for r in rows if r[1]["qty"] < int(args[1])]
            if args[:1] == ["--json"]:
                print(json.dumps([{"sku": k, "name": v["name"], "qty": v["qty"]} for k, v in rows]))
            else:
                for k, v in rows:
                    print(f"{k}\t{v['name']}\t{v['qty']}")
        elif cmd == "export":
            w = csv.writer(sys.stdout, lineterminator="\n"); w.writerow(["sku", "name", "qty"])
            for k, v in sorted(items.items()):
                w.writerow([k, v["name"], v["qty"]])
        elif cmd == "import":
            with open(args[0]) as f:
                rows = list(csv.DictReader(f))
            staged = json.loads(json.dumps(items))
            for r in rows:
                add(staged, r.get("sku") or "", r.get("name") or "", r.get("qty"))
            save(staged)
        elif cmd == "total":
            print(sum(v["qty"] for v in items.values()))
        else:
            raise Fail(1, f"unknown command {cmd}")
    except Fail as e:
        print(f"error: {e.msg}", file=sys.stderr)
        return e.code
    except (TypeError, ValueError, IndexError):
        print("error: bad arguments", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

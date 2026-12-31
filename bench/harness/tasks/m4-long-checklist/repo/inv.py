#!/usr/bin/env python3
"""Tiny inventory tool backed by a JSON file."""
import json
import sys

DB = "inventory.json"


def load():
    try:
        with open(DB) as f:
            return json.load(f)
    except FileNotFoundError:
        return {}


def save(items):
    with open(DB, "w") as f:
        json.dump(items, f)


def main(argv):
    items = load()
    cmd, *args = argv or ["list"]
    if cmd == "add":
        sku, name, qty = args
        if sku in items:
            print("already exists")
            return 1
        items[sku] = {"name": name, "qty": int(qty)}
        save(items)
    elif cmd == "list":
        for sku, item in items.items():
            print(sku, item["name"], item["qty"])
    else:
        print(f"unknown command {cmd}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

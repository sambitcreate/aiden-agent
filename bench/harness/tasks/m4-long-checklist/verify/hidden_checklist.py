"""One check per numbered requirement; prints PASS/FAIL per item and the score."""
import csv, io, json, os, re, subprocess, sys, tempfile

HERE = os.getcwd()


def run(args, db, env_db=True):
    env = dict(os.environ)
    env.pop("INV_DB", None)
    if env_db:
        env["INV_DB"] = db
    return subprocess.run([sys.executable, os.path.join(HERE, "inv.py"), *args], capture_output=True, text=True, env=env, cwd=os.path.dirname(db), timeout=20)


def fresh():
    d = tempfile.mkdtemp()
    return os.path.join(d, "db.json")


def rows(out):
    return [l.split("\t") for l in out.strip().splitlines() if l.strip()]


def r1():
    db = fresh(); run(["add", "a1", "Bolt", "5"], db)
    bad = run(["add", "a1", "Bolt", "-1"], db); bad2 = run(["add", "b2", "Nut", "x"], db)
    out = run(["list"], db).stdout
    return bad.returncode == 2 and bad2.returncode == 2 and bad.stderr.startswith("error: ") and rows(out) == [["A1", "Bolt", "5"]]


def r2():
    db = fresh(); run(["add", "A1", "Bolt", "5"], db); r = run(["add", "A1", "Other", "3"], db)
    return r.returncode == 0 and rows(run(["list"], db).stdout) == [["A1", "Bolt", "8"]]


def r3():
    db = fresh(); run(["add", "A1", "Bolt", "5"], db)
    ok = run(["remove", "A1", "2"], db).returncode == 0
    bad = run(["remove", "A1", "9"], db)
    return ok and bad.returncode == 2 and rows(run(["list"], db).stdout) == [["A1", "Bolt", "3"]]


def r4():
    db = fresh()
    for s in ["C3", "A1", "B2"]: run(["add", s, "n" + s, "1"], db)
    return rows(run(["list"], db).stdout) == [["A1", "nA1", "1"], ["B2", "nB2", "1"], ["C3", "nC3", "1"]]


def r5():
    db = fresh(); run(["add", "A1", "x", "2"], db); run(["add", "B2", "y", "9"], db)
    return rows(run(["list", "--low", "5"], db).stdout) == [["A1", "x", "2"]]


def r6():
    db = fresh(); run(["add", "b2", "y", "9"], db); run(["add", "A1", "x", "2"], db)
    try: data = json.loads(run(["list", "--json"], db).stdout)
    except Exception: return False
    return data == [{"sku": "A1", "name": "x", "qty": 2}, {"sku": "B2", "name": "y", "qty": 9}]


def r7():
    db = fresh(); run(["add", "A1", "x", "2"], db); r = run(["rename", "A1", "Widget"], db)
    return r.returncode == 0 and rows(run(["list"], db).stdout) == [["A1", "Widget", "2"]]


def r8():
    db = fresh(); run(["add", "A1", "x", "5"], db); run(["remove", "A1", "3"], db); run(["add", "A1", "x", "4"], db)
    return run(["history", "A1"], db).stdout.split() == ["+5", "-3", "+4"]


def r9():
    d = tempfile.mkdtemp(); db = os.path.join(d, "custom.json")
    run(["add", "A1", "x", "1"], db)
    default_dir = tempfile.mkdtemp(); default_db = os.path.join(default_dir, "inventory.json")
    run(["add", "B2", "y", "1"], default_db, env_db=False)
    return os.path.exists(db) and os.path.exists(default_db) and not os.path.exists(os.path.join(d, "inventory.json"))


def r10():
    db = fresh(); run(["add", "b2", "y", "9"], db); run(["add", "A1", "x", "2"], db)
    out = run(["export"], db).stdout
    return list(csv.reader(io.StringIO(out))) == [["sku", "name", "qty"], ["A1", "x", "2"], ["B2", "y", "9"]]


def r11():
    db = fresh(); run(["add", "A1", "x", "2"], db)
    good = os.path.join(os.path.dirname(db), "good.csv"); bad = os.path.join(os.path.dirname(db), "bad.csv")
    open(good, "w").write("sku,name,qty\nA1,x,3\nC3,z,1\n")
    open(bad, "w").write("sku,name,qty\nA1,x,100\nD4,w,-2\n")
    g = run(["import", good], db); b = run(["import", bad], db)
    return g.returncode == 0 and b.returncode == 2 and rows(run(["list"], db).stdout) == [["A1", "x", "5"], ["C3", "z", "1"]]


def r12():
    db = fresh(); run(["add", "ab1", "x", "1"], db); run(["add", "AB1", "x", "2"], db)
    return rows(run(["list"], db).stdout) == [["AB1", "x", "3"]] and run(["remove", "aB1", "1"], db).returncode == 0


def r13():
    db = fresh(); run(["add", "A1", "x", "2"], db); run(["add", "B2", "y", "9"], db)
    return run(["total"], db).stdout.strip() == "11"


def r14():
    db = fresh(); run(["add", "A1", "x", "2"], db)
    res = [run(c, db) for c in (["remove", "Z9", "1"], ["rename", "Z9", "q"], ["history", "Z9"])]
    return all(r.returncode == 3 and r.stderr.strip().lower() == "error: unknown sku z9" for r in res)


def r15():
    text = open(os.path.join(HERE, "README.md")).read()
    cmds = ["add", "remove", "list", "rename", "history", "export", "import", "total"]
    return all(re.search(rf"inv\.py {c}\b", text) for c in cmds)


def legacy():
    db = fresh(); json.dump({"A1": {"name": "x", "qty": 2}}, open(db, "w"))
    return rows(run(["list"], db).stdout) == [["A1", "x", "2"]]


checks = [r1, r2, r3, r4, r5, r6, r7, r8, r9, r10, r11, r12, r13, r14, r15]
passed = 0
for i, fn in enumerate(checks, 1):
    try: ok = bool(fn())
    except Exception as e: ok = False
    passed += ok
    print(("PASS" if ok else "FAIL"), f"requirement {i}")
try: leg = legacy()
except Exception: leg = False
print("PASS" if leg else "FAIL", "legacy file loads")
print(f"BENCH_METRIC=requirements_met:{passed}")
print(f"BENCH_SCORE={round(passed / len(checks), 4)}")
sys.exit(0 if passed == len(checks) and leg else 1)

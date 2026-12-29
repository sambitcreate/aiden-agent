import unittest, subprocess, os, tempfile, sys
def run(*args, env=None):
    return subprocess.run([sys.executable, "todo.py", *args], capture_output=True, text=True, env=env)
class H(unittest.TestCase):
    def setUp(self):
        self.d = tempfile.mkdtemp(); self.env = dict(os.environ, TODO_FILE=os.path.join(self.d, "t.json"))
    def r(self, *a): return run(*a, env=self.env)
    def test_flow(self):
        self.assertEqual(self.r("add", "buy milk").stdout.strip(), "Added #1")
        self.assertEqual(self.r("add", "pay rent", "--due", "2026-12-31", "--tag", "home", "--tag", "money").stdout.strip(), "Added #2")
        self.assertEqual(self.r("add", "call bob", "--due", "2026-12-20").stdout.strip(), "Added #3")
        self.assertEqual(self.r("list").stdout.strip().splitlines(),
            ["#3 [ ] call bob (due 2026-12-20)", "#2 [ ] pay rent (due 2026-12-31) #home #money", "#1 [ ] buy milk"])
        self.assertEqual(self.r("done", "3").stdout.strip(), "Done #3")
        self.assertEqual(self.r("list").stdout.strip().splitlines(), ["#2 [ ] pay rent (due 2026-12-31) #home #money", "#1 [ ] buy milk"])
        self.assertIn("#3 [x] call bob (due 2026-12-20)", self.r("list", "--all").stdout)
        self.assertEqual(self.r("list", "--tag", "home").stdout.strip(), "#2 [ ] pay rent (due 2026-12-31) #home #money")
        self.assertEqual(self.r("rm", "1").stdout.strip(), "Removed #1")
        self.assertEqual(self.r("add", "new").stdout.strip(), "Added #4")
    def test_errors(self):
        p = self.r("done", "99"); self.assertEqual(p.returncode, 1); self.assertTrue(p.stderr.strip())
        self.assertEqual(self.r("rm", "5").returncode, 1)
        self.assertEqual(self.r("add", "x", "--due", "2026-13-01").returncode, 2)

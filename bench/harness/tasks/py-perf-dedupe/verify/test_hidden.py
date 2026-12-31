import unittest, time, random
from dupes import find_duplicates
class H(unittest.TestCase):
    def test_order(self):
        rs = [{"email": e} for e in ["z@x", "y@x", "y@x", "z@x", "Z@x", "q@x"]]
        self.assertEqual(find_duplicates(rs), ["y@x", "z@x"])
    def test_fast(self):
        random.seed(1)
        rs = [{"email": f"u{random.randint(0, 150000)}@ex.com "} for _ in range(200000)]
        t = time.time(); out = find_duplicates(rs); dt = time.time() - t
        self.assertLess(dt, 1.0)
        self.assertEqual(len(out), len(set(out)))
        self.assertGreater(len(out), 1000)

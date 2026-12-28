import unittest
from durations import parse_duration as p, format_duration as f

class H(unittest.TestCase):
    def test_basic(self):
        self.assertEqual(p("1h30m"), 5400)
        self.assertEqual(p("45s"), 45)
        self.assertEqual(p("2d 4h"), 2*86400 + 4*3600)
        self.assertEqual(p("90m"), 5400)
        self.assertEqual(p("1.5h"), 5400)
        self.assertEqual(p(" 1m 1s "), 61)
        self.assertEqual(p("0.5s"), 1)
    def test_errors(self):
        for bad in ["", "   ", "5x", "1h1h", "5m1h", "h", "1hh"]:
            with self.assertRaises(ValueError, msg=bad):
                p(bad)
    def test_format(self):
        self.assertEqual(f(5400), "1h30m")
        self.assertEqual(f(0), "0s")
        self.assertEqual(f(90061), "1d1h1m1s")
        self.assertEqual(f(86400), "1d")
    def test_roundtrip(self):
        for n in [1, 59, 61, 3600, 3661, 100000]:
            self.assertEqual(p(f(n)), n)

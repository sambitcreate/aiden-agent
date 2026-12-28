import unittest
from dupes import find_duplicates
class T(unittest.TestCase):
    def test_small(self):
        rs = [{"email": e} for e in ["a@x", "B@x", " a@x", "c@x", "b@x", "A@X", "c@x"]]
        self.assertEqual(find_duplicates(rs), ["a@x", "b@x", "c@x"])

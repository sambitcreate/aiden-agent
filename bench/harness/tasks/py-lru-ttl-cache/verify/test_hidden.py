import unittest
from cache import LRUCache

class Clock:
    def __init__(self): self.t = 0.0
    def __call__(self): return self.t

class H(unittest.TestCase):
    def test_lru(self):
        c = LRUCache(2)
        c.set("a", 1); c.set("b", 2)
        self.assertEqual(c.get("a"), 1)
        c.set("c", 3)
        self.assertNotIn("b", c)
        self.assertIn("a", c); self.assertIn("c", c)
        self.assertEqual(len(c), 2)
    def test_update_moves(self):
        c = LRUCache(2)
        c.set("a", 1); c.set("b", 2); c.set("a", 10); c.set("c", 3)
        self.assertEqual(c.get("a"), 10); self.assertIsNone(c.get("b"))
    def test_delete(self):
        c = LRUCache(1); c.set("x", 1)
        self.assertTrue(c.delete("x")); self.assertFalse(c.delete("x")); self.assertEqual(len(c), 0)
    def test_ttl(self):
        clk = Clock(); c = LRUCache(3, ttl=10, clock=clk)
        c.set("a", 1); clk.t = 5; c.set("b", 2)
        clk.t = 11
        self.assertEqual(c.get("a", "gone"), "gone")
        self.assertEqual(c.get("b"), 2)
        self.assertEqual(len(c), 1)
        self.assertNotIn("a", c)
        c.set("b", 3); clk.t = 20
        self.assertEqual(c.get("b"), 3)
    def test_big(self):
        c = LRUCache(1000)
        for i in range(100000): c.set(i, i)
        self.assertEqual(len(c), 1000); self.assertEqual(c.get(99999), 99999)

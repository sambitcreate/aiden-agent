import unittest
from engine import REGISTRY, RuleHandler04, RuleHandler13, RuleHandler22


class TestHidden(unittest.TestCase):
    def test_crlf_preserved(self):
        data = open("engine.py", "rb").read()
        self.assertIn(b"\r\n", data)
        stripped = data.replace(b"\r\n", b"")
        self.assertNotIn(b"\n", stripped, "engine.py must keep CRLF line endings everywhere")

    def test_handler04_zero_total_weight(self):
        res = RuleHandler04().evaluate([{"score": 30, "weight": -3}], threshold=30, weighted=True)
        self.assertEqual(res["count"], 1)
        self.assertEqual(res["average"], 0.0)

    def test_handler13_class_defaults_intact(self):
        RuleHandler13().evaluate([{"score": 99, "tags": ["x", "y", "x"]}])
        self.assertEqual(RuleHandler13.default_tags, ["core", "group_1"])

    def test_handler22_zero_weight_safe(self):
        res = RuleHandler22().evaluate([{"score": 50, "weight": 0}], weighted=True)
        self.assertEqual(res["count"], 1)
        self.assertEqual(res["average"], 0.0)

    def test_all_24_handlers_registered_and_consistent(self):
        self.assertEqual(len(REGISTRY), 24)
        sample = [{"score": 50, "weight": 2, "tags": ["t1", "t1"]}, {"score": 100, "weight": 3, "tags": ["t2"]}]
        for name, cls in REGISTRY.items():
            res = cls().evaluate(sample, threshold=50, weighted=True)
            self.assertEqual(res["handler"], name)
            self.assertEqual(res["count"], 2)
            self.assertEqual(res["average"], 80.0)
            self.assertEqual(len(res["tags"]), len(set(res["tags"])))

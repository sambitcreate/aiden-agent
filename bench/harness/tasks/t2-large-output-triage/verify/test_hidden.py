import unittest
from pipeline.transform import to_utc_iso
from pipeline.aggregate import sum_bucket_amounts


class TestHidden(unittest.TestCase):
    def test_positive_and_negative_offsets(self):
        self.assertEqual(to_utc_iso("2026-06-15T01:30:00+05:30"), "2026-06-14T20:00:00Z")
        self.assertEqual(to_utc_iso("2026-06-15T22:15:00-04:00"), "2026-06-16T02:15:00Z")
        self.assertEqual(to_utc_iso("2026-06-15T09:00:00+09:00"), "2026-06-15T00:00:00Z")
        self.assertEqual(to_utc_iso("2026-06-15T00:00:00Z"), "2026-06-15T00:00:00Z")

    def test_exact_decimal_accumulation(self):
        recs = [{"bucket": "a", "amount": "100000000000000.00"}] + [
            {"bucket": "a", "amount": "0.01"} for _ in range(123)
        ]
        self.assertEqual(sum_bucket_amounts(recs)["a"], "100000000000001.23")

    def test_negative_and_fractional_decimal_rounding(self):
        recs = [
            {"bucket": "b", "amount": "0.10"},
            {"bucket": "b", "amount": "0.20"},
            {"bucket": "b", "amount": "-0.05"},
        ]
        self.assertEqual(sum_bucket_amounts(recs)["b"], "0.25")

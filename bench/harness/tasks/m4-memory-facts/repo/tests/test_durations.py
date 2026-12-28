import unittest

from deployctl.durations import parse_duration


class DurationTests(unittest.TestCase):
    def test_single(self):
        self.assertEqual(parse_duration("15m"), 900)

    def test_combined(self):
        self.assertEqual(parse_duration("1h30m"), 5400)

    def test_bad(self):
        with self.assertRaises(ValueError):
            parse_duration("soon")


if __name__ == "__main__":
    unittest.main()

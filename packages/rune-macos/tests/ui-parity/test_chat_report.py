import unittest
from chat_report import delta


class GeometryReportTests(unittest.TestCase):
    def test_known_rectangles_report_signed_errors_without_normalization(self):
        reference = [100, 200, 400, 128]
        self.assertEqual(delta(reference, [40, 180, 520, 120]), [-60, -20, 120, -8])
        self.assertEqual(delta(reference, [101, 200, 400, 128]), [1, 0, 0, 0])

    def test_absent_measurements_are_unknown_not_zero(self):
        with self.assertRaisesRegex(ValueError, "Missing measurement"):
            delta([100, 200, 400, 128], None)


if __name__ == "__main__": unittest.main()

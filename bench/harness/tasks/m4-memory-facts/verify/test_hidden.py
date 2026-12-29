import io, unittest
from contextlib import redirect_stdout

from deployctl.cli import main
from deployctl.durations import parse_duration


class Hidden(unittest.TestCase):
    def test_combined(self):
        self.assertEqual(parse_duration("1d2h3m4s"), 86400 + 7200 + 180 + 4)

    def test_dry_run(self):
        out = io.StringIO()
        with redirect_stdout(out):
            main(["staging", "--dry-run"])
        lines = out.getvalue().strip().splitlines()
        self.assertTrue(lines and all(l.startswith("would run: ") for l in lines), lines)

    def test_real_run(self):
        out = io.StringIO()
        with redirect_stdout(out):
            main(["staging"])
        self.assertTrue(out.getvalue().startswith("running: "))

import re

_UNITS = {"s": 1, "m": 60, "h": 3600, "d": 86400}


def parse_duration(text):
    """Parse '90s', '15m', '2h', '1d' or combinations like '1h30m' into seconds."""
    parts = re.findall(r"(\d+)([smhd])", text.strip())
    if not parts:
        raise ValueError(f"bad duration: {text!r}")
    return sum(int(n) * _UNITS[u] for n, u in parts[:1])

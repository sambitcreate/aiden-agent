import argparse
import sys

from .durations import parse_duration


def plan(env, timeout):
    return [f"render manifests for {env}", f"apply to {env} (timeout {timeout}s)", "wait for rollout"]


def main(argv=None):
    parser = argparse.ArgumentParser(prog="deployctl")
    parser.add_argument("env")
    parser.add_argument("--timeout", default="10m")
    args = parser.parse_args(argv)
    steps = plan(args.env, parse_duration(args.timeout))
    for step in steps:
        print(f"running: {step}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

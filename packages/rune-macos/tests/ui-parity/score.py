"""Calculate a reviewer's anchored assessment. Never infer a pass from image similarity."""
import argparse
import json
import math
from pathlib import Path

RUBRIC = Path(__file__).with_name("rubric.json")


def measurement_anchor(kind, reference, actual, rubric):
    """Disjoint bands: within-bound first, then minor-bound, then major."""
    if not all(math.isfinite(x) for x in (reference, actual)) or reference <= 0 or actual < 0:
        raise ValueError("Measurements must be finite, reference > 0 and actual >= 0")
    limits = rubric["measurement_thresholds"][kind]
    within, minor = [max(absolute, reference * fraction)
                     for absolute, fraction in zip(limits["absolute"], limits["fraction"])]
    error = abs(actual - reference)
    return "within" if error <= within else "minor" if error <= minor else "major"


def score(assessment, rubric):
    expected = {f"{category}.{slot}": weight
                for category, value in rubric["categories"].items()
                for slot, weight in value["slots"].items()}
    observations = assessment["slots"]
    if set(observations) != set(expected):
        raise ValueError("Every rubric slot must be accounted for exactly once")
    points, unknown, categories = 0, [], {}
    for key, weight in expected.items():
        row = observations[key]
        if not row.get("evidence") or not row.get("reason"):
            raise ValueError(f"{key}: provide an artifact/region and a measured explanation")
        category = key.split(".")[0]
        if row["anchor"] == "unmeasured":
            earned = 0
            unknown.append(key)
        else:
            earned = weight * (1 - rubric["deduction_fraction"][row["anchor"]])
        points += earned
        categories[category] = categories.get(category, 0) + earned
    gates = assessment.get("hard_gates", {})
    gates_pass = all(gates.get(key) == "pass" for key in rubric["hard_gates"])
    # A provisional rubric or self-assessment cannot certify parity.
    confirmed = bool(assessment.get("independent_reviewer")) and rubric["status"] == "frozen"
    return {"score": points, "categories": categories, "unmeasured": unknown,
            "hard_gates_pass": gates_pass, "independently_confirmed": confirmed,
            "accepted": points >= rubric["passing"] and not unknown and gates_pass and confirmed}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("assessment", type=Path)
    args = parser.parse_args()
    print(json.dumps(score(json.loads(args.assessment.read_text()), json.loads(RUBRIC.read_text())), indent=2))

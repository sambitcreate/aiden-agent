import copy
import json
from pathlib import Path
import unittest

from score import measurement_anchor, score


class ScoringTests(unittest.TestCase):
    def setUp(self):
        self.rubric = json.loads(Path(__file__).with_name("rubric.json").read_text())
        self.rubric["status"] = "frozen"
        self.assessment = {
            "slots": {f"{cat}.{slot}": {"anchor": "within", "evidence": "fixture.png [0,0,1200,800]", "reason": "Measured inside declared tolerance"}
                      for cat, group in self.rubric["categories"].items() for slot in group["slots"]},
            "hard_gates": {key: "pass" for key in self.rubric["hard_gates"]},
            "independent_reviewer": "test-reviewer",
        }

    def test_known_losses_and_acceptance_boundary(self):
        # Independent arithmetic oracle: half of 10 layout points and one quarter
        # of 8 palette points are lost. No pixel averaging can hide the 93 score.
        self.assessment["slots"]["layout.regions"]["anchor"] = "major"
        self.assessment["slots"]["surfaces.palette"]["anchor"] = "minor"
        result = score(self.assessment, self.rubric)
        self.assertEqual(result["score"], 93)
        self.assertFalse(result["accepted"])
        self.assessment["slots"]["surfaces.palette"]["anchor"] = "within"
        self.assertTrue(score(self.assessment, self.rubric)["accepted"])

    def test_unmeasured_motion_cannot_pass_even_at_97(self):
        self.assessment["slots"]["state_motion.transitions"]["anchor"] = "unmeasured"
        result = score(self.assessment, self.rubric)
        self.assertEqual(result["score"], 97)
        self.assertEqual(result["unmeasured"], ["state_motion.transitions"])
        self.assertFalse(result["accepted"])

    def test_broken_question_response_blocks_an_otherwise_perfect_image(self):
        self.assessment["hard_gates"]["consent_completion"] = "blocked"
        self.assertFalse(score(self.assessment, self.rubric)["accepted"])

    def test_candidate_or_unreviewed_scores_are_not_acceptance(self):
        self.rubric["status"] = "candidate"
        self.assertFalse(score(self.assessment, self.rubric)["accepted"])
        self.rubric["status"] = "frozen"
        del self.assessment["independent_reviewer"]
        self.assertFalse(score(self.assessment, self.rubric)["accepted"])

    def test_missing_slot_or_evidence_is_rejected(self):
        incomplete = copy.deepcopy(self.assessment)
        del incomplete["slots"]["controls.glyphs"]
        with self.assertRaises(ValueError): score(incomplete, self.rubric)
        self.assessment["slots"]["controls.glyphs"]["evidence"] = ""
        with self.assertRaises(ValueError): score(self.assessment, self.rubric)

    def test_absolute_and_relative_tolerances_have_disjoint_boundaries(self):
        # Reviewer counterexamples must get the absolute tolerance before % bands.
        self.assertEqual(measurement_anchor("dimension", 28, 29, self.rubric), "within")
        self.assertEqual(measurement_anchor("dimension", 28, 30, self.rubric), "within")
        self.assertEqual(measurement_anchor("dimension", 28, 30.1, self.rubric), "minor")
        self.assertEqual(measurement_anchor("dimension", 28, 32, self.rubric), "minor")
        self.assertEqual(measurement_anchor("dimension", 28, 32.1, self.rubric), "major")
        self.assertEqual(measurement_anchor("dimension", 1000, 1005, self.rubric), "within")
        self.assertEqual(measurement_anchor("dimension", 1000, 1020, self.rubric), "minor")
        self.assertEqual(measurement_anchor("dimension", 1000, 1021, self.rubric), "major")
        self.assertEqual(measurement_anchor("motion_duration", 80, 92, self.rubric), "within")
        self.assertEqual(measurement_anchor("motion_duration", 80, 100, self.rubric), "minor")
        self.assertEqual(measurement_anchor("motion_duration", 80, 114, self.rubric), "major")


if __name__ == "__main__": unittest.main()

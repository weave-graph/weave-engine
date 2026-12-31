"""Small unit tests for B6's report validator; not generated B2 evidence."""
from copy import deepcopy
import json
from pathlib import Path
import tempfile
import unittest

from check_phase_b_exit import ANALYSES, OPERATORS, verify_counts


class CountGate(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / "counts"
        # Deliberately synthetic inputs to test the parser, not a harness run.
        valid = {"cases": 10000, "ok": 1, "sensitive": 1}
        self.reports = {
            "NONINTERFERENCE": {"cases_per_operator_target": 10000,
                                "operators": {name: dict(valid) for name in OPERATORS}},
            "NONINTERFERENCE_SCIENCE": {"cases_per_analysis_target": 10000,
                                        "analyses": {name: dict(valid) for name in ANALYSES}},
            "NONINTERFERENCE_WRITES": {"worlds": 2, "counts": {
                "cases": 10000, "ok": 1, "errors": 1, "declared": 2,
                "error_codes": {"E_CONFLICT": 1}}},
        }

    def write(self, reports):
        self.path.write_text("\n".join(k + " " + json.dumps(v) for k, v in reports.items()) + "\n")

    def test_complete_report_schema(self):
        self.write(self.reports)
        result = verify_counts(self.path)
        self.assertEqual(result["status"], "counts-validated")
        self.assertEqual(result["minimum_cases_per_operator"], 10000)
        self.assertEqual(result["minimum_cases_per_analysis"], 10000)

    def test_missing_duplicate_or_unknown_marker(self):
        for bad in (["NONINTERFERENCE_WRITES"], [], ["OTHER"]):
            reports = deepcopy(self.reports)
            if bad == ["NONINTERFERENCE_WRITES"]:
                reports.pop(bad[0])
            self.write(reports)
            if not bad:
                with self.path.open("a") as out:
                    out.write("NONINTERFERENCE {}\n")
            elif bad == ["OTHER"]:
                with self.path.open("a") as out:
                    out.write("OTHER {}\n")
            with self.assertRaises((AssertionError, KeyError)):
                verify_counts(self.path)

    def test_reject_short_empty_or_incomplete_coverage(self):
        for mutation in ("omit-operator", "omit-analysis", "small-target", "small-operator",
                         "no-sensitivity", "small-write-count"):
            reports = deepcopy(self.reports)
            engine = reports["NONINTERFERENCE"]
            science = reports["NONINTERFERENCE_SCIENCE"]
            if mutation == "omit-operator":
                del engine["operators"]["query"]
            elif mutation == "omit-analysis":
                del science["analyses"]["pagerank"]
            elif mutation == "small-target":
                science["cases_per_analysis_target"] = 500
            elif mutation == "small-operator":
                engine["operators"]["nearest"]["cases"] = 9999
            elif mutation == "no-sensitivity":
                science["analyses"]["degree"]["sensitive"] = 0
            else:
                reports["NONINTERFERENCE_WRITES"]["counts"]["cases"] = 9999
            self.write(reports)
            with self.subTest(mutation=mutation), self.assertRaises(AssertionError):
                verify_counts(self.path)


if __name__ == "__main__":
    unittest.main()

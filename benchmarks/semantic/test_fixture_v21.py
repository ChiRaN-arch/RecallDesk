"""Regression checks for the separately adjudicated V2.1 fixture."""

import copy
from pathlib import Path
import shutil
import tempfile
import unittest

import benchmark as bench
import fixture_v2 as v2
import fixture_v21 as v21


class FixtureV21Tests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.parent = {split: v2.load_split(split) for split in v2.SPLITS}
        cls.child = {split: v21.load_split(split) for split in v21.SPLITS}
        cls.adjudication, cls.independent = v21.load_sources()

    def test_source_fingerprints_and_all_adjudications_are_verified(self):
        changes = v21.verify_adjudication(
            self.parent, self.adjudication, self.independent
        )
        self.assertEqual(len(self.adjudication["adjudication"]["items"]), 87)
        self.assertEqual(len(changes), 11)
        self.assertEqual(
            self.adjudication["verification"]["independent_join_errors"], 0
        )

    def test_only_the_eleven_authorized_qrel_grades_changed(self):
        self.assertTrue(
            v21.verify_parent_delta(self.parent, self.child, self.adjudication)
        )
        changes = self.adjudication["adjudication"]["updates_vs_frozen"]
        self.assertEqual(len(changes), 11)
        for split in v2.SPLITS:
            before, _ = self.parent[split]
            after, _ = self.child[split]
            for section in v2.FILES:
                if section != "qrels":
                    self.assertEqual(before[section], after[section])

    def test_unauthorized_grade_change_is_rejected(self):
        edited = copy.deepcopy(self.child)
        rows, manifest = edited["development"]
        extra = rows["qrels"][0]
        extra["grade"] = 1 if extra["grade"] != 1 else 2
        with self.assertRaisesRegex(bench.BenchmarkError, "unauthorized qrel change"):
            v21.verify_parent_delta(self.parent, edited, self.adjudication)

    def test_coverage_reviewed_negatives_and_thresholds_are_preserved(self):
        summaries = v21.audit()
        self.assertEqual(
            (summaries["development"]["passages"], summaries["development"]["queries"]),
            (144, 60),
        )
        self.assertEqual(
            (summaries["acceptance"]["passages"], summaries["acceptance"]["queries"]),
            (156, 60),
        )
        self.assertEqual(
            sum(summaries[s]["reviewed_exclusions"] for s in v2.SPLITS), 120
        )
        self.assertEqual(
            sum(sum(summaries[s]["positive_grades"].values()) for s in v2.SPLITS),
            222,
        )
        self.assertEqual(
            sum(summaries[s]["passages_with_positive"] for s in v2.SPLITS), 177
        )
        child_protocol = bench.load(v21.ROOT / "protocol.json")
        parent_protocol = bench.load(v2.ROOT / "protocol.json")
        child_protocol["fixture_version"] = parent_protocol["fixture_version"]
        self.assertEqual(child_protocol, parent_protocol)

    def test_freeze_hashes_cover_v21_artifacts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "fixture"
            shutil.copytree(v21.ROOT, root)
            path = root / "acceptance" / "qrels.jsonl"
            original = path.read_bytes()
            path.write_bytes(original + b" ")
            with self.assertRaisesRegex(
                bench.BenchmarkError, "acceptance/qrels.jsonl checksum mismatch"
            ):
                v21.load_split("acceptance", root)

    def test_corrected_agreement_statistics(self):
        agreement = v21.compute_agreement(self.parent, self.independent)
        self.assertEqual(
            agreement["overall"],
            {
                "pairs": 18000,
                "exact_agreement_pairs": 17913,
                "exact_agreement_rate": 17913 / 18000,
                "quadratic_weighted_cohen_kappa": 0.9213369622492833,
            },
        )
        self.assertEqual(
            agreement["by_split"]["development"]["quadratic_weighted_cohen_kappa"],
            0.8968333572145006,
        )
        self.assertEqual(
            agreement["by_split"]["acceptance"]["quadratic_weighted_cohen_kappa"],
            0.9448052940791054,
        )
        self.assertEqual(len(agreement["by_query_type"]), 12)
        self.assertEqual(
            agreement["by_query_type"]["acceptance/ambiguous"][
                "quadratic_weighted_cohen_kappa"
            ],
            0.8760502949764615,
        )


if __name__ == "__main__":
    unittest.main()

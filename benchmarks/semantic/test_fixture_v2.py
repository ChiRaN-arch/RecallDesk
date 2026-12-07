"""Offline V2 fixture, split isolation and frozen-run contract checks."""

from collections import Counter
import copy
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

import benchmark as bench
import fixture_v2 as v2


class FixtureTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.splits = {s: v2.load_split(s) for s in v2.SPLITS}

    def test_coverage_and_diversity(self):
        evidence = v2.audit(self.splits)
        domains = Counter()
        types = set()
        for split, n_docs, n_qrels in (
            ("development", 144, 114),
            ("acceptance", 156, 108),
        ):
            s = evidence[split]
            self.assertEqual(
                (s["passages"], s["queries"], len(s["families"])), (n_docs, 60, 12)
            )
            self.assertEqual(sum(s["positive_grades"].values()), n_qrels)
            self.assertEqual(s["reviewed_exclusions"], 60)
            self.assertEqual(sum(s["positives_per_query"].values()), 60)
            self.assertEqual(len(s["queries_by_domain"]), 8)
            self.assertEqual(len(s["queries_by_type"]), 6)
            self.assertEqual(set(s["positive_grades"]), {1, 2, 3})
            domains.update(s["queries_by_domain"])
            types.update(s["queries_by_type"])
        self.assertEqual(set(domains.values()), {15})
        self.assertEqual(
            types,
            {
                "exact_identifier",
                "paraphrase",
                "hard_negative",
                "technical_document",
                "ambiguous",
                "version_distinction",
            },
        )
        for name, count in (("passage_diversity", 300), ("query_diversity", 120)):
            self.assertEqual(evidence[name]["distinct_masked"], count)
            self.assertEqual(evidence[name]["pairs_at_least_half"], 0)
        self.assertEqual(evidence["cross_split_identifier_mentions"], 0)
        self.assertEqual(evidence["query_diversity"]["whole_queries_in_passages"], 0)

    def test_masked_template_detector_catches_substituted_entities(self):
        rows = [
            ("development", {"text": "Ship crate AB-21 to Mara at noon."}),
            ("acceptance", {"text": "Ship crate XY-86 to Ines at noon."}),
        ]
        self.assertEqual(v2.similarity(rows, [])["cross_split_pairs_at_least_half"], 1)

    def test_family_leakage_with_different_ids_is_detected(self):
        splits = copy.deepcopy(self.splits)
        for record in splits["development"][0]["metadata"]:
            if record["family"] == "camp-permit":
                record["family"] = "sleeper-train"
        with self.assertRaisesRegex(bench.BenchmarkError, "family leakage"):
            v2.audit(splits)

    def test_labels_scope_and_contradictory_judgments(self):
        rows, manifest = self.splits["acceptance"]
        for section, field, value, message in (
            ("queries", "family", "secret", "fields"),
            ("corpus", "grade", 3, "fields"),
            (
                "qrels",
                "document_id",
                self.splits["development"][0]["corpus"][0]["id"],
                "unknown ID",
            ),
        ):
            with self.subTest(section=section):
                edited = copy.deepcopy(rows)
                edited[section][0][field] = value
                with self.assertRaisesRegex(bench.BenchmarkError, message):
                    v2.validate_split(edited, manifest)
        edited = copy.deepcopy(rows)
        pos = edited["qrels"][0]
        neg = next(
            r for r in edited["reviewed-negatives"] if r["query_id"] == pos["query_id"]
        )
        neg["document_id"] = pos["document_id"]
        with self.assertRaisesRegex(bench.BenchmarkError, "invalid reviewed exclusion"):
            v2.validate_split(edited, manifest)

    def test_freeze_covers_each_artifact_and_the_protocol(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "fixture"
            shutil.copytree(v2.ROOT, root)
            for path in (
                root / "manifest.json",
                root / "protocol.json",
                *(root / "development").glob("*.jsonl"),
            ):
                with self.subTest(path=path.name):
                    original = path.read_bytes()
                    path.write_bytes(original + b" ")
                    with self.assertRaisesRegex(
                        bench.BenchmarkError, "checksum mismatch"
                    ):
                        v2.load_split("development", root)
                    path.write_bytes(original)

    def test_ambiguous_keys_and_identifier_collision(self):
        docs, queries, qrels = v2.evaluator_inputs(self.splits["acceptance"][0])
        by_id = {d["id"]: d["text"] for d in docs}

        def answers(prompt):
            qid = next(q["id"] for q in queries if q["text"] == prompt)
            return [
                (by_id[r["document_id"]], r["grade"])
                for r in qrels
                if r["query_id"] == qid
            ]

        keys = [
            text
            for text, grade in answers("Who ended up with my old keys?")
            if grade == 3
        ]
        self.assertTrue(any("agent signed" in text for text in keys))
        self.assertTrue(
            any("neighbour" in text and "gas cabinet" in text for text in keys)
        )
        billed = answers("What did they withhold on DS-716?")
        self.assertEqual(len(billed), 1)
        self.assertIn("fridge shelf", billed[0][0])
        self.assertTrue(
            any(
                "cleaner's invoice" in text and "DS-716" in text
                for text in by_id.values()
            )
        )

    def test_exact_identifier_literal_and_boundaries(self):
        self.assertTrue(v2.has_identifier("Filed under AB-12.", "AB-12"))
        self.assertTrue(v2.has_identifier("Cultivar 'Yellow Thread'", "Yellow Thread"))
        for decoy in ("AB-120", "XAB-12", "AB-12-OLD", "AB-12.pdf", "BOX-AB-12"):
            with self.subTest(decoy=decoy):
                self.assertFalse(v2.has_identifier(decoy, "AB-12"))

    def test_held_out_quality_gates(self):
        gates = bench.load(v2.ROOT / "protocol.json")["acceptance"]
        self.assertEqual(gates["split"], "acceptance")
        self.assertTrue(gates["require_all"])
        self.assertEqual(
            gates["paraphrase"],
            {"dense_ndcg_at_10_min": 0.70, "dense_minus_lexical_ndcg_at_10_min": 0.10},
        )
        self.assertEqual(
            gates["exact_identifier"],
            {
                "lexical_minus_hybrid_ndcg_at_10_max": 0.02,
                "hybrid_recall_at_10_min": 0.95,
            },
        )

    def test_existing_run_evaluator_through_v2_cli(self):
        rows, manifest = self.splits["acceptance"]
        run = dict(
            schema_version=bench.RUN_SCHEMA,
            dataset_sha256=manifest["dataset_sha256"],
            system="fixture-control",
            rankings=[],
        )
        # Known, deliberately partial run. Missing acceptance queries must remain in the report.
        positive = rows["qrels"][0]
        run["rankings"].append(
            dict(
                query_id=positive["query_id"],
                results=[dict(document_id=positive["document_id"], score=1)],
            )
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path, output = root / "run.json", root / "report.json"
            path.write_bytes(bench.canonical(run))
            command = [
                sys.executable,
                "-B",
                str(bench.ROOT / "fixture_v2.py"),
                "evaluate",
                "--run",
                str(path),
                "--output",
                str(output),
                "--split",
            ]
            bad = subprocess.run(command + ["development"], capture_output=True)
            self.assertEqual(bad.returncode, 2)
            self.assertIn(b"fingerprint mismatch", bad.stderr)
            self.assertFalse(output.exists())
            subprocess.run(command + ["acceptance"], capture_output=True, check=True)
            report = bench.load(output)
            self.assertEqual(report["missing_queries"], 59)
            self.assertEqual(
                report, bench.evaluate(*v2.evaluator_inputs(rows), manifest, run)
            )
            self.assertEqual(
                report["by"]["acceptance_group"]["exact_identifier"]["query_count"], 12
            )
            self.assertEqual(
                subprocess.run(
                    command + ["acceptance"], capture_output=True
                ).returncode,
                2,
            )


if __name__ == "__main__":
    unittest.main()

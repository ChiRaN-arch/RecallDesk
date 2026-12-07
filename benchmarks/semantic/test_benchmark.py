"""Known-ranking correctness tests; no model or retrieval implementation."""

import copy
from collections import Counter
import json
import math
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import benchmark as bench


class EvaluationTests(unittest.TestCase):
    def setUp(self):
        self.docs = [{"id": doc} for doc in "abcd"]
        self.queries = [
            dict(
                id=q,
                domain="test",
                category="general",
                query_type="paraphrase",
                acceptance_group="paraphrase",
                language="en",
            )
            for q in ("q1", "q2")
        ]
        self.qrels = [
            {"query_id": "q1", "document_id": "b", "grade": 3},
            {"query_id": "q1", "document_id": "d", "grade": 1},
            {"query_id": "q2", "document_id": "a", "grade": 2},
        ]
        self.manifest = {"dataset_sha256": "known-fixture"}
        self.run = {
            "schema_version": bench.RUN_SCHEMA,
            "dataset_sha256": "known-fixture",
            "system": "known-ranking-control",
            "rankings": [],
        }

    def evaluate(self, run=None):
        return bench.evaluate(
            self.docs,
            self.queries,
            self.qrels,
            self.manifest,
            self.run if run is None else run,
        )

    def test_known_rankings_and_graded_ndcg(self):
        actual = bench.metrics(["x", "a", "b", "c"], {"a": 3, "b": 2, "c": 1})
        self.assertEqual(actual["recall_at_1"], 0)
        self.assertEqual(actual["recall_at_5"], 1)
        self.assertEqual(actual["recall_at_10"], 1)
        self.assertEqual(actual["mrr_at_10"], 0.5)
        expected = (7 / math.log2(3) + 3 / math.log2(4) + 1 / math.log2(5)) / (
            7 + 3 / math.log2(3) + 1 / math.log2(4)
        )
        self.assertAlmostEqual(actual["ndcg_at_10"], expected)
        perfect = bench.metrics(["a", "b", "c"], {"a": 3, "b": 2, "c": 1})
        self.assertEqual(perfect["recall_at_1"], 1 / 3)
        self.assertEqual(perfect["ndcg_at_10"], 1)
        self.assertLess(
            bench.metrics(["c", "b", "a"], {"a": 3, "b": 2, "c": 1})["ndcg_at_10"], 1
        )

    def test_cutoffs_missing_relevant_and_short_results(self):
        irrelevant = [f"x{i}" for i in range(10)]
        at_five = bench.metrics(irrelevant[:4] + ["a"], {"a": 3, "b": 1})
        at_six = bench.metrics(irrelevant[:5] + ["a"], {"a": 3, "b": 1})
        self.assertEqual(at_five["recall_at_5"], 0.5)
        self.assertEqual(at_five["mrr_at_10"], 0.2)
        self.assertEqual(at_six["recall_at_5"], 0)
        self.assertEqual(at_six["recall_at_10"], 0.5)
        at_ten = bench.metrics(irrelevant[:9] + ["a"], {"a": 3, "b": 1})
        self.assertEqual(at_ten["recall_at_5"], 0)
        self.assertEqual(at_ten["recall_at_10"], 0.5)
        self.assertEqual(at_ten["mrr_at_10"], 0.1)
        self.assertTrue(
            all(
                value == 0
                for value in bench.metrics(irrelevant + ["a"], {"a": 3}).values()
            )
        )
        self.assertEqual(bench.metrics(["a"], {"a": 3, "b": 2})["recall_at_10"], 0.5)

    def test_missing_queries_and_empty_results_are_zero_in_macro_mean(self):
        empty = self.evaluate()
        self.assertEqual(empty["missing_queries"], 2)
        self.assertTrue(
            all(value == 0 for value in empty["overall"]["metrics"].values())
        )
        self.run["rankings"] = [
            {"query_id": "q1", "results": [{"document_id": "b", "score": 1}]}
        ]
        partial = self.evaluate()
        self.assertEqual(partial["overall"]["metrics"]["mrr_at_10"], 0.5)
        self.assertEqual(partial["overall"]["metrics"]["recall_at_10"], 0.25)
        self.run["rankings"].append({"query_id": "q2", "results": []})
        explicit = self.evaluate()
        self.assertEqual(explicit["overall"], partial["overall"])
        self.assertEqual(explicit["missing_queries"], 0)

    def test_duplicate_documents_keep_best_score_and_ties_use_id(self):
        hits = [
            {"document_id": doc, "score": score}
            for doc, score in [("b", -5), ("c", 2), ("b", 2), ("a", 2), ("d", 0)]
        ]
        self.run["rankings"] = [{"query_id": "q1", "results": hits}]
        actual = self.evaluate()
        values = actual["per_query"][0]
        self.assertEqual(values["unique_results"], 4)
        self.assertEqual(values["duplicates_removed"], 1)
        self.assertEqual(values["metrics"]["recall_at_1"], 0)
        self.assertEqual(values["metrics"]["mrr_at_10"], 0.5)
        hits.reverse()
        self.assertEqual(self.evaluate(), actual)
        with self.assertRaises(bench.BenchmarkError):
            bench.metrics(["a", "a"], {"a": 3})

    def test_signed_zero_tie_and_all_equal_scores(self):
        self.run["rankings"] = [
            {
                "query_id": "q1",
                "results": [
                    {"document_id": "b", "score": -0.0},
                    {"document_id": "a", "score": 0.0},
                ],
            }
        ]
        self.assertEqual(self.evaluate()["per_query"][0]["metrics"]["mrr_at_10"], 0.5)

    def test_per_category_reporting_counts_all_declared_queries(self):
        self.queries[1].update(domain="other", category="university")
        self.run["rankings"] = [
            {"query_id": "q2", "results": [{"document_id": "a", "score": -10}]}
        ]
        report = self.evaluate()
        self.assertEqual(
            report["by"]["category"]["university"]["metrics"]["mrr_at_10"], 1
        )
        self.assertEqual(report["by"]["category"]["general"]["metrics"]["mrr_at_10"], 0)
        self.assertEqual(
            sum(group["query_count"] for group in report["by"]["domain"].values()), 2
        )

    def test_invalid_runs_fail_closed(self):
        bad_runs = [
            [],
            {},
            dict(self.run, unexpected=True),
            dict(self.run, rankings={}),
            dict(self.run, rankings=[{"query_id": "q1", "results": {}}]),
            dict(self.run, rankings=[{"query_id": "q1", "results": [None]}]),
        ]
        for score in (float("nan"), float("inf"), -float("inf"), True, "1", 10**1000):
            run = copy.deepcopy(self.run)
            run["rankings"] = [
                {"query_id": "q1", "results": [{"document_id": "a", "score": score}]}
            ]
            bad_runs.append(run)
        for field, value in (
            ("schema_version", "future"),
            ("dataset_sha256", "wrong"),
            ("system", ""),
        ):
            run = copy.deepcopy(self.run)
            run[field] = value
            bad_runs.append(run)
        for rows in (
            [{"query_id": "unknown", "results": []}],
            [{"query_id": "q1", "results": []}] * 2,
            [{"query_id": "q1", "results": [{"document_id": "unknown", "score": 0}]}],
        ):
            run = copy.deepcopy(self.run)
            run["rankings"] = rows
            bad_runs.append(run)
        for run in bad_runs:
            with self.subTest(run=repr(run)[:100]), self.assertRaises(
                bench.BenchmarkError
            ):
                self.evaluate(run)

    def test_invalid_judgments_and_fixture_ids_are_rejected(self):
        for grade in (0, 4, True, 1.5):
            with self.subTest(grade=grade), self.assertRaises(bench.BenchmarkError):
                bench.metrics([], {"a": grade})
        for edit in (
            lambda rows: rows.append(rows[0].copy()),
            lambda rows: rows[0].update(document_id="unknown"),
            lambda rows: rows[0].update(query_id="unknown"),
            lambda rows: rows.clear(),
        ):
            self.setUp()
            edit(self.qrels)
            with self.assertRaises(bench.BenchmarkError):
                self.evaluate()
        self.setUp()
        self.docs.append({"id": "a"})
        with self.assertRaises(bench.BenchmarkError):
            self.evaluate()


class DatasetTests(unittest.TestCase):
    def test_judgment_oracle_and_schema_contract(self):
        docs, queries, qrels, manifest, _ = bench.generate()
        rankings = []
        for query in queries:
            judgments = [row for row in qrels if row["query_id"] == query["id"]]
            rankings.append(
                {
                    "query_id": query["id"],
                    "results": [
                        {"document_id": row["document_id"], "score": row["grade"]}
                        for row in judgments
                    ],
                }
            )
        run = {
            "schema_version": bench.RUN_SCHEMA,
            "dataset_sha256": manifest["dataset_sha256"],
            "system": "judgment-oracle-correctness-control",
            "rankings": rankings,
        }
        report = bench.evaluate(docs, queries, qrels, manifest, run)
        for name in ("recall_at_5", "recall_at_10", "mrr_at_10", "ndcg_at_10"):
            self.assertEqual(report["overall"]["metrics"][name], 1)
        self.assertEqual(
            report["overall"]["metrics"]["recall_at_1"], (200 / 2 + 40 / 3) / 240
        )
        rankings.reverse()
        self.assertEqual(bench.evaluate(docs, queries, qrels, manifest, run), report)
        run_schema = bench.load(bench.ROOT / "run.schema.json")
        report_schema = bench.load(bench.ROOT / "report.schema.json")
        self.assertEqual(
            run_schema["properties"]["schema_version"]["const"], bench.RUN_SCHEMA
        )
        self.assertEqual(
            report_schema["properties"]["schema_version"]["const"], bench.REPORT_SCHEMA
        )
        self.assertEqual(set(run_schema["required"]), set(run))
        self.assertEqual(set(report_schema["required"]), set(report))
        self.assertEqual(
            set(report_schema["$defs"]["metrics"]["required"]), set(bench.METRICS)
        )

    def test_shape_separation_and_reproducibility(self):
        docs, queries, qrels, manifest, files = bench.generate()
        self.assertEqual(bench.generate(), (docs, queries, qrels, manifest, files))
        self.assertEqual((len(docs), len(queries), len(qrels)), (600, 240, 520))
        self.assertEqual(len({row["id"] for row in docs}), 600)
        self.assertEqual(len({row["text"] for row in docs}), 600)
        self.assertEqual(len({row["id"] for row in queries}), 240)
        self.assertEqual(set(Counter(row["domain"] for row in docs).values()), {100})
        self.assertEqual(
            set(Counter(row["query_type"] for row in queries).values()), {60}
        )
        self.assertEqual(
            set(Counter(row["acceptance_group"] for row in queries).values()), {80}
        )
        self.assertEqual(
            set(Counter(row["query_id"] for row in qrels).values()), {2, 3}
        )
        self.assertEqual({row["grade"] for row in qrels}, {1, 2, 3})
        self.assertTrue(
            all("grade" not in row and "role" not in row for row in docs + queries)
        )
        report = bench.evaluate(
            docs,
            queries,
            qrels,
            manifest,
            {
                "schema_version": bench.RUN_SCHEMA,
                "dataset_sha256": manifest["dataset_sha256"],
                "system": "empty-ranking-control",
                "rankings": [],
            },
        )
        self.assertEqual(report["missing_queries"], 240)
        self.assertEqual(report["overall"]["metrics"]["recall_at_10"], 0)
        self.assertEqual(json.loads(bench.canonical(report)), report)
        # This file freezes the v1 fixture identity; changes require a version bump.
        self.assertEqual(manifest, bench.load(bench.ROOT / "expected-manifest.json"))

    def test_canonical_utf8_and_normalization(self):
        self.assertEqual(bench.normalize("e\u0301\r\nx\ry"), "é\nx\ny")
        self.assertEqual(
            bench.canonical({"z": 0, "a": "é"}), b'{"a":"\xc3\xa9","z":0}\n'
        )

    def test_cli_exports_and_evaluates_and_refuses_overwrite(self):
        with tempfile.TemporaryDirectory(prefix="recalldesk-semantic-test-") as temp:
            root = Path(temp)
            dataset = root / "dataset"
            command = [sys.executable, "-B", str(bench.ROOT / "benchmark.py")]
            generated = subprocess.run(
                command + ["generate", "--output", str(dataset)],
                capture_output=True,
                check=True,
            )
            manifest = json.loads(generated.stdout)
            self.assertEqual(bench.load(dataset / "manifest.json"), manifest)
            for name, digest in manifest["files_sha256"].items():
                self.assertEqual(bench.checksum((dataset / name).read_bytes()), digest)
            run = root / "run.json"
            run.write_bytes(
                bench.canonical(
                    {
                        "schema_version": bench.RUN_SCHEMA,
                        "dataset_sha256": manifest["dataset_sha256"],
                        "system": "empty-ranking-control",
                        "rankings": [],
                    }
                )
            )
            report = root / "report.json"
            args = command + ["evaluate", "--run", str(run), "--output", str(report)]
            subprocess.run(args, check=True, capture_output=True)
            self.assertEqual(bench.load(report)["overall"]["query_count"], 240)
            self.assertEqual(subprocess.run(args, capture_output=True).returncode, 2)
            self.assertEqual(
                subprocess.run(
                    command + ["generate", "--output", str(dataset)],
                    capture_output=True,
                ).returncode,
                2,
            )
            duplicate = root / "duplicate.json"
            duplicate.write_text('{"x":1,"x":2}', encoding="utf-8")
            with self.assertRaises(bench.BenchmarkError):
                bench.load(duplicate)


if __name__ == "__main__":
    unittest.main()

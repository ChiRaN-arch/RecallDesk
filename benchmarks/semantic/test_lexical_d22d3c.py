"""Regression controls for supplemental D.1 comparison and protocol separation."""

import tempfile
from pathlib import Path
import unittest

import benchmark as bench
import lexical_d22d3c as supplemental


class LexicalD22D3CTests(unittest.TestCase):
    def test_frozen_protocol_requires_literal_and_not_d1_improved(self):
        protocol = bench.load(supplemental.ROOT / "v2.1/protocol.json")
        d1 = bench.load(supplemental.D1_DEVELOPMENT / "summary.json")
        self.assertEqual(protocol["systems"]["lexical"], "D.2 literal-AND FTS5/BM25")
        self.assertNotEqual(
            d1["configuration"]["improved"], protocol["systems"]["lexical"]
        )
        self.assertIn("terms OR", d1["configuration"]["improved"])

    def test_pre_evaluation_loader_returns_only_retrieval_fields(self):
        rows, entry, protocol, hashes = supplemental.load_retrieval_inputs()
        self.assertEqual(set(rows), {"corpus", "queries"})
        self.assertEqual((len(rows["corpus"]), len(rows["queries"])), (156, 60))
        self.assertEqual(hashes["qrels.jsonl"], entry["files_sha256"]["qrels.jsonl"])
        self.assertEqual(protocol["systems"]["lexical"], "D.2 literal-AND FTS5/BM25")
        manifest = bench.load(supplemental.ROOT / "v2.1/manifest.json")
        self.assertEqual(
            entry["dataset_sha256"],
            manifest["splits"]["acceptance"]["dataset_sha256"],
        )

    def test_labels_refuse_loading_before_supplemental_fingerprint(self):
        _, entry, _, _ = supplemental.load_retrieval_inputs()
        official_fingerprint = bench.load(
            supplemental.OFFICIAL / "ranking-fingerprint.json"
        )
        fingerprint = {
            "official_selected": official_fingerprint["selected"],
            "supplemental": {},
        }
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaisesRegex(
                bench.BenchmarkError, "before supplemental rankings"
            ):
                supplemental.load_labels_after_fingerprint(
                    Path(directory), entry, fingerprint
                )

    def test_gate_calculation_preserves_protocol_thresholds(self):
        protocol = bench.load(supplemental.ROOT / "v2.1/protocol.json")
        selected = {
            "by": {
                "query_type": {
                    "paraphrase": {"metrics": {"ndcg_at_10": 0.74}},
                    "exact_identifier": {
                        "metrics": {"recall_at_10": 1.0, "ndcg_at_10": 0.79}
                    },
                }
            }
        }
        lexical = {
            "by": {
                "query_type": {
                    "paraphrase": {"metrics": {"ndcg_at_10": 0.60}},
                    "exact_identifier": {"metrics": {"ndcg_at_10": 0.80}},
                }
            }
        }
        result = supplemental.d3b.gate_verdict(selected, lexical, protocol)
        self.assertTrue(result["all_gates_passed"])
        self.assertEqual(
            result["gates"]["paraphrase_dense_ndcg_at_10_min"]["threshold"],
            0.70,
        )


if __name__ == "__main__":
    unittest.main()

"""Targeted independent-reference controls. No model/session is created."""
from collections import Counter
import subprocess
import unittest

import numpy as np

import benchmark as bench
import minilm_parity as parity


class ParityTests(unittest.TestCase):
    def test_reference_child_refuses_uncontained_execution(self):
        if not parity.EXECUTABLE.exists():
            self.skipTest("build the debug-only reference example first")
        result = subprocess.run([str(parity.EXECUTABLE), "--reference-child", "recalldesk-reference-1-0"],
                                input=b"", capture_output=True, timeout=5)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"requires AppContainer", result.stderr)

    def test_frozen_sample_covers_domains_kinds_and_query_categories(self):
        plan = parity.make_plan()
        self.assertEqual(plan, bench.load(parity.PLAN))
        rows = plan["sample"]
        self.assertEqual(len(rows), 24)
        self.assertEqual(set(Counter(r["domain"] for r in rows).values()), {4})
        self.assertEqual(Counter(r["kind"] for r in rows), {"query": 12, "document": 12})
        self.assertEqual(Counter(r["query_type"] for r in rows if r["kind"] == "query"),
                         {"paraphrase": 3, "exact_identifier": 3, "hard_negative": 3, "technical_document": 3})

    def test_reference_pooling_noncollinear_tokens_and_hostile_padding(self):
        hidden = np.full((1, 128, 384), 1000, dtype=np.float32)
        hidden[0, :2] = 0
        hidden[0, 0, 0] = 2
        hidden[0, 1, 1] = 4
        mask = np.zeros((1, 128), dtype=np.float32)
        mask[0, :2] = 1
        result = parity.pool_reference(hidden, mask)
        self.assertAlmostEqual(float(result[0]), 1 / np.sqrt(5), places=7)
        self.assertAlmostEqual(float(result[1]), 2 / np.sqrt(5), places=7)
        self.assertTrue(np.all(result[2:] == 0))
        self.assertEqual(result.dtype, np.float32)

    def test_reference_rejects_invalid_states_and_masks(self):
        hidden = np.zeros((1, 128, 384), dtype=np.float32)
        mask = np.ones((1, 128), dtype=np.float32)
        with self.assertRaises(bench.BenchmarkError):
            parity.pool_reference(hidden, mask)
        hidden[0, 0, 0] = np.nan
        with self.assertRaises(bench.BenchmarkError):
            parity.pool_reference(hidden, mask)
        with self.assertRaises(bench.BenchmarkError):
            parity.pool_reference(np.ones((1, 128, 384)), mask * 2)

    def test_small_perturbation_passes_but_sign_error_fails(self):
        vector = np.zeros(384)
        vector[0] = 1
        changed = vector.copy()
        changed[1] = 1e-7
        self.assertTrue(parity.compare_vectors(vector, changed, parity.TOLERANCES)["passed"])
        self.assertFalse(parity.compare_vectors(vector, -vector, parity.TOLERANCES)["passed"])
        for invalid in (np.zeros(384), np.full(384, np.nan), np.ones(383)):
            with self.assertRaises(bench.BenchmarkError):
                parity.compare_vectors(vector, invalid, parity.TOLERANCES)

    def test_rank_inversions_and_ambiguity_are_reported(self):
        inversion = parity.rank_comparison({"a": 0.9, "b": 0.1}, {"a": 0.1, "b": 0.9}, parity.TOLERANCES)
        self.assertEqual(inversion["unambiguous_inversions"], 1)
        self.assertTrue(inversion["top1_changed"])
        self.assertFalse(inversion["passed"])
        close = parity.rank_comparison({"a": 0.5, "b": 0.5000001}, {"a": 0.5000001, "b": 0.5}, parity.TOLERANCES)
        self.assertEqual(close["inversion_count"], 1)
        self.assertEqual(close["unambiguous_inversions"], 0)
        self.assertTrue(close["passed"])


if __name__ == "__main__":
    unittest.main()

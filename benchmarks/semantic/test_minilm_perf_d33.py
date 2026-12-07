"""Focused tests for the contained MiniLM performance harness."""

import unittest

import minilm_perf_d33 as perf


class MiniLmPerformanceHarnessTests(unittest.TestCase):
    def test_synthetic_inputs_are_deterministic_and_bounded(self):
        for _, target_tokens in perf.PROFILES:
            text = perf.synthetic_text(target_tokens)
            self.assertEqual(text, perf.synthetic_text(target_tokens))
            self.assertEqual(len(text.split()), target_tokens - 2)
        with self.assertRaises(ValueError):
            perf.synthetic_text(129)

    def test_percentile_uses_nearest_rank_for_small_samples(self):
        values = list(range(1, 31))
        self.assertEqual(perf.percentile(values, 0.50), 15)
        self.assertEqual(perf.percentile(values, 0.95), 29)

    def test_chunk_cost_is_a_linear_fresh_worker_extrapolation(self):
        estimate = perf.estimate_chunk_cost(10_000, 250, 0.1)
        self.assertEqual(estimate["estimated_wall_seconds"], 2500)
        self.assertAlmostEqual(estimate["estimated_cpu_hours"], 10_000 / 36_000)
        self.assertIn("linear extrapolation", estimate["basis"])

    def test_cache_identity_binds_input_and_repeat_index(self):
        fingerprints = {"measurement_artifacts_sha256": {"worker_binary": "abc"}}
        first = perf.cache_identity(fingerprints, "short", 0, "the")
        same = perf.cache_identity(fingerprints, "short", 0, "the")
        next_repeat = perf.cache_identity(fingerprints, "short", 1, "the")
        changed_input = perf.cache_identity(fingerprints, "short", 0, "a")
        self.assertEqual(first, same)
        self.assertNotEqual(first, next_repeat)
        self.assertNotEqual(first, changed_input)


if __name__ == "__main__":
    unittest.main()

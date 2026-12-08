"""Tests for the frozen D.5 sampling and aggregation rules."""

import unittest

import minilm_reuse_acceptance_d5 as acceptance


class ReusableInferenceAcceptanceTests(unittest.TestCase):
    def test_nearest_rank_statistics_use_all_120_profile_samples(self):
        result = acceptance.latency_stats_ns(list(range(1, 121)))
        self.assertEqual(result["count"], 120)
        self.assertEqual(result["p50_ms"], 60.5 / 1e6)
        self.assertEqual(result["p95_ms_nearest_rank"], 114 / 1e6)
        self.assertEqual(result["maximum_ms"], 120 / 1e6)

    def test_sampling_requirement_is_per_profile_and_mode(self):
        runs = [
            {
                "warmups_per_mode": 9,
                "measured_per_profile_per_mode": {
                    mode: {8: 30, 64: 30, 128: 30}
                    for mode in acceptance.MODES
                },
            }
            for _ in range(4)
        ]
        totals = acceptance.verify_sampling(runs)
        self.assertEqual(totals["uninstrumented"], {8: 120, 64: 120, 128: 120})
        self.assertEqual(totals["instrumented"], {8: 120, 64: 120, 128: 120})

    def test_sampling_rejects_insufficient_runs_or_profile_counts(self):
        three_runs = [
            {
                "warmups_per_mode": 9,
                "measured_per_profile_per_mode": {
                    mode: {8: 30, 64: 30, 128: 30}
                    for mode in acceptance.MODES
                },
            }
            for _ in range(3)
        ]
        with self.assertRaises(acceptance.AcceptanceError):
            acceptance.verify_sampling(three_runs)
        with self.assertRaises(acceptance.AcceptanceError):
            acceptance.verify_sampling(three_runs[:2])

    def test_sampling_rejects_a_profile_missing_from_a_run(self):
        runs = [
            {
                "warmups_per_mode": 9,
                "measured_per_profile_per_mode": {
                    mode: {8: 30, 64: 30, 128: 30}
                    for mode in acceptance.MODES
                },
            }
            for _ in range(4)
        ]
        runs[-1]["measured_per_profile_per_mode"]["instrumented"][128] = 0
        with self.assertRaises(acceptance.AcceptanceError):
            acceptance.verify_sampling(runs)


if __name__ == "__main__":
    unittest.main()

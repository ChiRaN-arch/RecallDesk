"""Focused validation and attribution tests for D.4.A.2."""

import unittest

import minilm_phase_profile_d4a2 as profile


class PhaseProfileTests(unittest.TestCase):
    def record(self, request_id=3):
        groups = {
            "parent_ns": {phase: 100 for phase in profile.PARENT_PHASES},
            "adapter_ns": {phase: 20 for phase in profile.ADAPTER_PHASES},
            "worker_ns": {phase: 10 for phase in profile.WORKER_PHASES},
        }
        return {
            "request_id": request_id,
            "parent_ns": groups["parent_ns"],
            "adapter_ns": groups["adapter_ns"],
            "worker_ns": groups["worker_ns"],
        }

    def test_parse_requires_exact_phase_sets_and_association(self):
        row = self.record()
        line = "RDTIME1\t3\t" + ",".join(f"{key}:{value}" for key, value in row["parent_ns"].items())
        line += "\t" + ",".join(f"{key}:{value}" for key, value in row["adapter_ns"].items())
        line += "\t" + ",".join(f"{key}:{value}" for key, value in row["worker_ns"].items())
        parsed = profile.parse_timing_line(line)
        self.assertEqual(parsed["request_id"], 3)
        malformed = line.replace("\t3\t", "\t4\t", 1)
        self.assertEqual(profile.parse_timing_line(malformed)["request_id"], 4)
        with self.assertRaises(profile.bench.BenchmarkError):
            profile.parse_timing_line(line.replace("RDTIME1", "RDTIME0", 1))

    def test_rejects_missing_duplicate_unknown_oversized_and_zero_phase_records(self):
        with self.assertRaises(profile.bench.BenchmarkError):
            profile.parse_phase_group("11:1", profile.PARENT_PHASES, "parent")
        with self.assertRaises(profile.bench.BenchmarkError):
            profile.parse_phase_group("11:1,11:2", profile.PARENT_PHASES, "parent")
        with self.assertRaises(profile.bench.BenchmarkError):
            profile.parse_phase_group(",".join(f"{phase}:{1}" for phase in (*profile.PARENT_PHASES[:-1], 99)), profile.PARENT_PHASES, "parent")
        with self.assertRaises(profile.bench.BenchmarkError):
            profile.parse_phase_group(",".join(f"{phase}:{profile.MAX_PHASE_NS + 1}" for phase in profile.PARENT_PHASES), profile.PARENT_PHASES, "parent")
        with self.assertRaises(profile.bench.BenchmarkError):
            profile.parse_phase_group(",".join(f"{phase}:0" for phase in profile.PARENT_PHASES), profile.PARENT_PHASES, "parent")

    def test_validation_and_attribution_do_not_double_count_worker_spans(self):
        timing = self.record()
        end_to_end_ns = 10_000
        row = {"phase": "measured", "profile": "short", "end_to_end_ns": end_to_end_ns, "timing": timing}
        profile.validate_records([row], 1)
        summary = profile.aggregate([row], expected_measured=1)
        attribution = summary["attribution"][0]
        expected_attributable = sum(timing["adapter_ns"].values())
        expected_attributable += sum(value for phase, value in timing["parent_ns"].items() if phase != 16)
        expected_attributable += timing["parent_ns"][16]
        self.assertEqual(attribution["attributable_non_overlapping_ms"], expected_attributable / 1e6)
        self.assertEqual(attribution["worker_nested_within_ipc_ms"], sum(timing["worker_ns"].values()) / 1e6)
        self.assertEqual(attribution["unattributed_end_to_end_ms"], (end_to_end_ns - expected_attributable) / 1e6)

    def test_validation_rejects_bad_counts_or_invalid_ipc_containment(self):
        row = {"phase": "measured", "profile": "short", "end_to_end_ns": 10_000, "timing": self.record()}
        with self.assertRaises(profile.bench.BenchmarkError):
            profile.validate_records([row], 2)
        row["timing"]["parent_ns"][16] = 1
        with self.assertRaises(profile.bench.BenchmarkError):
            profile.validate_records([row], 1)

    def test_statistics_use_nearest_rank_p95_and_median(self):
        result = profile.stats([5, 1, 4, 2, 3])
        self.assertEqual(result["mean_ms"], 3)
        self.assertEqual(result["median_ms"], 3)
        self.assertEqual(result["p95_ms_nearest_rank"], 5)
        self.assertEqual(result["maximum_ms"], 5)


if __name__ == "__main__":
    unittest.main()

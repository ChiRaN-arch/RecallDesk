"""Focused tests for the reusable-session profiling runner."""

import unittest

import minilm_reuse_profile_d4b2c1b as profile


class ReusableSessionProfileTests(unittest.TestCase):
    def test_request_plan_has_three_warmups_and_even_measured_distribution(self):
        plan = profile.request_plan()
        self.assertEqual(len(plan), 18)
        warmups = [row for row in plan if row[0] == "warmup"]
        measured = [row for row in plan if row[0] == "measured"]
        self.assertEqual(len(warmups), 3)
        self.assertEqual(len(measured), 15)
        for _, tokens in profile.PROFILES:
            self.assertEqual(sum(profile.PROFILES[index][1] == tokens for _, index, _, _ in measured), 5)

    def test_phase_parser_rejects_missing_duplicate_unknown_and_zero_records(self):
        valid = ",".join(f"{phase}:10" for phase in profile.PARENT_PHASES)
        self.assertEqual(set(profile.parse_phase_group(valid, profile.PARENT_PHASES, "parent")), set(profile.PARENT_PHASES))
        invalid = (
            "22:1",
            "22:1,22:2,24:1,25:1",
            "22:1,23:1,24:1,99:1",
            "22:0,23:1,24:1,25:1",
        )
        for raw in invalid:
            with self.subTest(raw=raw), self.assertRaises(profile.bench.BenchmarkError):
                profile.parse_phase_group(raw, profile.PARENT_PHASES, "parent")

    def test_request_parser_requires_timing_only_for_instrumented_mode(self):
        plain = (
            "RDBENCH2\trequest\tuninstrumented\tmeasured\t0\t8\t0\t0\t1000\t4\t9\t"
            + "a" * 64
            + "\t-\t-"
        )
        row = profile.parse_record_line(plain)
        self.assertEqual(row["request_id"], 0)
        profiled = (
            "RDBENCH2\trequest\tinstrumented\tmeasured\t0\t8\t0\t7\t1000\t4\t9\t"
            + "b" * 64
            + "\t22:10,23:10,24:100,25:10"
            + "\t1:1,7:1,8:20,9:1,10:1,26:50,27:10,28:10,29:10,30:10"
        )
        self.assertEqual(profile.parse_record_line(profiled)["request_id"], 7)
        with self.assertRaises(profile.bench.BenchmarkError):
            profile.parse_record_line(profiled.replace("24:100", "24:0"))

    def test_latency_attribution_does_not_add_nested_worker_or_audit_spans(self):
        rows = []
        for mode in ("uninstrumented", "instrumented"):
            for phase, profile_index, run_index, variant in profile.request_plan():
                instrumented = mode == "instrumented"
                rows.append(
                    {
                        "mode": mode,
                        "phase": phase,
                        "run_index": run_index,
                        "target_tokens": profile.PROFILES[profile_index][1],
                        "variant": variant,
                        "request_id": len(rows) + 1 if instrumented else 0,
                        "end_to_end_ns": 10_000,
                        "worker_pid": 20 if mode == "uninstrumented" else 21,
                        "session_marker": 30 if mode == "uninstrumented" else 31,
                        "embedding_sha256": "c" * 64,
                        "parent_ns": {key: 100 for key in profile.PARENT_PHASES} if instrumented else {},
                        "worker_ns": {key: 10 for key in profile.WORKER_PHASES} if instrumented else {},
                    }
                )
        profile.validate_rows(rows)
        summary = profile.aggregate(rows)
        attribution = summary["non_overlapping_latency_attribution"][0]
        self.assertEqual(attribution["parent_spans_non_overlapping_ms"], 0.0004)
        self.assertEqual(attribution["worker_spans_nested_within_ipc_read_ms"], 0.0001)
        self.assertEqual(attribution["worker_non_overlapping_spans_ms"], 0.00006)
        self.assertEqual(attribution["module_audit_inclusive_ms"], 0.00001)
        self.assertEqual(attribution["module_audit_subphases_nested_ms"], 0.00004)
        self.assertEqual(attribution["unattributed_end_to_end_ms"], 0.0096)
        self.assertEqual(summary["module_audit_phase_stats"]["module_audit"]["count"], 15)
        instrumented = next(row for row in rows if row["mode"] == "instrumented")
        instrumented["worker_ns"][26] = 60  # Worker may begin during the parent pipe write.
        profile.validate_rows(rows)
        instrumented["worker_ns"][26] = 200
        with self.assertRaises(profile.bench.BenchmarkError):
            profile.validate_rows(rows)

    def test_nearest_rank_latency_statistics(self):
        self.assertEqual(profile.stats([5, 1, 4, 2, 3])["p95_ms_nearest_rank"], 5)


if __name__ == "__main__":
    unittest.main()

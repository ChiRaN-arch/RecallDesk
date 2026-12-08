"""Focused workload and statistic tests for the D.4.B.3 validator."""

import unittest

import minilm_reuse_validation_d4b3 as validation


class ReusableInferenceValidationTests(unittest.TestCase):
    def test_workload_is_evenly_distributed_and_recycles_at_32(self):
        plan = validation.request_plan()
        self.assertEqual(len(plan), 99)
        warmups = [row for row in plan if row[0] == "warmup"]
        measured = [row for row in plan if row[0] == "measured"]
        self.assertEqual(len(warmups), 9)
        self.assertEqual(len(measured), 90)
        for tokens in validation.PROFILES:
            self.assertEqual(sum(validation.PROFILES[row[1]] == tokens for row in warmups), 3)
            self.assertEqual(sum(validation.PROFILES[row[1]] == tokens for row in measured), 30)
        self.assertEqual(
            [len(plan[index : index + validation.SESSION_LIMIT]) for index in range(0, len(plan), 32)],
            [32, 32, 32, 3],
        )

    def test_nearest_rank_p95_and_sample_count(self):
        summary = validation.latency_stats(list(range(1, 31)))
        self.assertEqual(summary["count"], 30)
        self.assertEqual(summary["p95_ms_nearest_rank"], 29)
        self.assertEqual(summary["maximum_ms"], 30)

    def test_missing_session_records_fail_closed(self):
        with self.assertRaises(validation.bench.BenchmarkError):
            validation.parse_output("")

    def test_parser_accepts_only_the_full_recycled_session_shape(self):
        digest = "a" * 64
        parent = ",".join(f"{phase}:1" for phase in validation.prior.PARENT_PHASES)
        worker = ",".join(f"{phase}:1" for phase in validation.prior.WORKER_PHASES)
        records = []
        parity_records = []
        for mode_index, mode in enumerate(("uninstrumented", "instrumented")):
            request_id = 0
            for index, (phase, profile, run_index, variant) in enumerate(validation.request_plan()):
                session_index = index // validation.SESSION_LIMIT
                request_id += 1
                records.append(
                    "\t".join(
                        (
                            "RDBENCH3",
                            "request",
                            mode,
                            str(session_index),
                            phase,
                            str(run_index),
                            str(validation.PROFILES[profile]),
                            str(variant),
                            str(request_id if mode == "instrumented" else 0),
                            "100",
                            "0",
                            str(100 + mode_index * 10 + session_index),
                            str(200 + mode_index * 10 + session_index),
                            digest,
                            parent if mode == "instrumented" else "-",
                            worker if mode == "instrumented" else "-",
                        )
                    )
                )
            for session_index, count in enumerate((32, 32, 32, 3)):
                records.append(
                    "\t".join(
                        (
                            "RDBENCH3",
                            "session",
                            mode,
                            str(session_index),
                            str(count),
                            "200",
                            "20",
                            "30",
                            "31",
                            str(100 + mode_index * 10 + session_index),
                            str(200 + mode_index * 10 + session_index),
                            "true",
                            "true",
                            "true",
                            "1",
                            "1",
                        )
                    )
                )
            records.append(
                "\t".join(
                    (
                        "RDBENCH3",
                        "resources",
                        mode,
                        "1000",
                        "10",
                        "1000",
                        "1100",
                        "1200",
                        "1300",
                        "10.0",
                        "4",
                        "3",
                        "1400",
                        "0",
                        "QueuedInput:0,ActiveInput:0,ModelBytes:0,RuntimeMemory:0,WorkerMemory:0,TensorBytes:0,IpcStaging:0,RetainedResults:0",
                    )
                )
            )
        for tokens in validation.PROFILES:
            parity_records.append(
                f"RDBENCH2\tparity\t{tokens}\t0\t0.0\t{digest}\t{digest}"
            )
        records.extend(parity_records)
        records.append("RDBENCH3\tfinal-ledger\t0")
        parsed = validation.parse_output("\n".join(records))
        self.assertEqual(len(parsed[0]), 198)
        self.assertEqual(len(parsed[1]), 8)
        self.assertEqual(parsed[2]["uninstrumented"]["recycle_count"], 3)

        malformed = records.copy()
        malformed[99] = malformed[99].replace("\t32\t", "\t31\t", 1)
        with self.assertRaises(validation.bench.BenchmarkError):
            validation.parse_output("\n".join(malformed))


if __name__ == "__main__":
    unittest.main()

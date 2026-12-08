"""Full reusable-session inference validation for M6.B.3.D.4.B.3."""

import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys

import benchmark as bench
import minilm_perf_d33 as d3
import minilm_reuse_profile_d4b2c1b as prior


WORKSPACE = d3.WORKSPACE
RESULTS = Path(
    os.environ.get(
        "RECALLDESK_REUSE_VALIDATION_RESULTS",
        bench.ROOT / "results" / "minilm-reuse-validation-m6b3d4b3",
    )
)
WORKER = WORKSPACE / "target/debug/recalldesk-inference-worker.exe"
TEST_NAME = "acquired_minilm_reusable_session_profile_benchmark"
SCHEMA = "rd-minilm-reuse-validation-m6b3d4b3-v1"
FINGERPRINT_SCHEMA = "rd-minilm-reuse-validation-fingerprint-v1"
CHECKSUM_SCHEMA = "rd-minilm-reuse-validation-checksums-v1"
WARMUPS = 9
MEASURED = 90
PROFILES = (8, 64, 128)
SESSION_LIMIT = 32
WORKER_MEMORY_BUDGET = 256 * 1024 * 1024
MANAGED_TOTAL_BUDGET = 768 * 1024 * 1024


def require(condition, message):
    if not condition:
        raise bench.BenchmarkError(message)


def request_plan():
    plan = []
    for index in range(WARMUPS):
        profile_index = index % len(PROFILES)
        plan.append(("warmup", profile_index, 0, profile_index))
    for index in range(MEASURED):
        profile_index = index % len(PROFILES)
        run_index = index // len(PROFILES)
        plan.append(("measured", profile_index, run_index, run_index % 4))
    return plan


def latency_stats(samples):
    require(bool(samples), "latency statistics require at least one sample")
    values = sorted(float(value) for value in samples)
    return {
        "count": len(values),
        "p50_ms": statistics.median(values),
        "p95_ms_nearest_rank": values[math.ceil(0.95 * len(values)) - 1],
        "maximum_ms": values[-1],
        "minimum_ms": values[0],
        "mean_ms": math.fsum(values) / len(values),
        "p95_note": (
            "nearest-rank p95 is the observed maximum; tail estimate is uncertain"
            if math.ceil(0.95 * len(values)) == len(values)
            else "nearest-rank p95 from the observed sample"
        ),
    }


def build_test_binary():
    commands = (
        (
            [
                "cargo",
                "build",
                "--locked",
                "-p",
                "recalldesk-inference",
                "--features",
                "onnx-runtime test-hooks",
                "--bin",
                "recalldesk-inference-worker",
            ],
            "contained worker build",
        ),
        (
            [
                "cargo",
                "test",
                "--locked",
                "-p",
                "recalldesk-inference",
                "--features",
                "onnx-runtime test-hooks",
                "--test",
                "worker",
                "--no-run",
            ],
            "worker integration test build",
        ),
    )
    logs = []
    for command, label in commands:
        result = subprocess.run(
            command,
            cwd=WORKSPACE,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=900,
            check=False,
        )
        logs.append("$ " + " ".join(command) + "\n" + result.stdout + result.stderr)
        if result.returncode:
            raise bench.BenchmarkError(
                f"{label} failed (exit {result.returncode}):\n{result.stdout}\n{result.stderr}"
            )
    candidates = list(
        (WORKSPACE / "target/debug/build/recalldesk-inference").glob(
            "*/out/worker-*.exe"
        )
    )
    candidates.extend((WORKSPACE / "target/debug/deps").glob("worker-*.exe"))
    require(bool(candidates), "compiled worker integration test binary not found")
    return max(candidates, key=lambda path: path.stat().st_mtime_ns), "\n".join(logs)


def source_fingerprint(test_binary):
    pinned = prior.verify_artifacts()
    paths = {
        "runner": Path(__file__),
        "runner_tests": bench.ROOT / "test_minilm_reuse_validation_d4b3.py",
        "worker_test": WORKSPACE / "crates/recalldesk-inference/tests/worker.rs",
        "reusable_worker": WORKSPACE / "crates/recalldesk-inference/src/reusable_worker.rs",
        "native_loader": WORKSPACE / "crates/recalldesk-inference/src/native_loader.rs",
        "reusable_protocol": WORKSPACE / "crates/recalldesk-inference/src/reusable_protocol.rs",
        "phase_timing": WORKSPACE / "crates/recalldesk-inference/src/phase_timing.rs",
        "minilm": WORKSPACE / "crates/recalldesk-inference/src/minilm.rs",
        "cargo_lock": WORKSPACE / "Cargo.lock",
    }
    return {
        "schema_version": FINGERPRINT_SCHEMA,
        "pinned_artifacts": pinned,
        "executables": {
            "contained_worker_sha256": bench.checksum(WORKER.read_bytes()),
            "integration_test_sha256": bench.checksum(test_binary.read_bytes()),
            "integration_test_path": str(test_binary.relative_to(WORKSPACE)),
        },
        "source_sha256": {
            name: bench.checksum(path.read_bytes()) for name, path in paths.items()
        },
        "workload": {
            "warmups_per_mode": WARMUPS,
            "measured_requests_per_mode": MEASURED,
            "measured_per_profile_per_mode": MEASURED // len(PROFILES),
            "profiles_active_tokens": list(PROFILES),
            "worker_request_limit": SESSION_LIMIT,
            "expected_sessions_per_mode": math.ceil((WARMUPS + MEASURED) / SESSION_LIMIT),
            "sequence": (
                "nine cyclic warmups followed by ninety cyclic measured requests; "
                "one fresh session per 32 requests; final session has three requests"
            ),
            "modes": ["uninstrumented", "instrumented"],
            "text_policy": "synthetic token IDs only; fixed 128-position tensor; no retrieval or user data",
        },
    }


def parse_phase(raw, expected, label):
    return prior.parse_phase_group(raw, expected, label)


def parse_output(text):
    requests, sessions, resources, parity = [], [], {}, []
    final_ledger_zero = False
    for line in text.splitlines():
        if line.startswith("RDBENCH3\trequest\t"):
            fields = line.rstrip("\r\n").split("\t")
            require(len(fields) == 16, "malformed D.4.B.3 request record")
            (
                _,
                _,
                mode,
                session_index,
                phase,
                run_index,
                tokens,
                variant,
                request_id,
                elapsed_ns,
                cleanup_ns,
                pid,
                marker,
                embedding_sha256,
                parent_raw,
                worker_raw,
            ) = fields
            row = {
                "mode": mode,
                "session_index": int(session_index),
                "phase": phase,
                "run_index": int(run_index),
                "target_tokens": int(tokens),
                "variant": int(variant),
                "request_id": int(request_id),
                "end_to_end_ns": int(elapsed_ns),
                "cleanup_in_request_ns": int(cleanup_ns),
                "worker_pid": int(pid),
                "session_marker": int(marker),
                "embedding_sha256": embedding_sha256,
                "parent_ns": parse_phase(parent_raw, prior.PARENT_PHASES, "parent")
                if mode == "instrumented"
                else {},
                "worker_ns": parse_phase(worker_raw, prior.WORKER_PHASES, "worker")
                if mode == "instrumented"
                else {},
            }
            require(mode in {"uninstrumented", "instrumented"}, "invalid mode")
            require(phase in {"warmup", "measured"}, "invalid request phase")
            require(tokens.isdigit() and int(tokens) in PROFILES, "invalid profile token count")
            require(int(elapsed_ns) > 0 and int(cleanup_ns) >= 0, "invalid timing")
            require(int(cleanup_ns) <= int(elapsed_ns), "cleanup exceeds call time")
            require(len(embedding_sha256) == 64, "invalid embedding digest")
            require(int(pid) > 0 and int(marker) > 0, "invalid worker identity")
            require((mode == "instrumented") == (int(request_id) > 0), "invalid request ID")
            requests.append(row)
        elif line.startswith("RDBENCH3\tsession\t"):
            fields = line.rstrip("\r\n").split("\t")
            require(len(fields) == 16, "malformed session record")
            sessions.append(
                {
                    "mode": fields[2],
                    "session_index": int(fields[3]),
                    "request_count": int(fields[4]),
                    "launch_ns": int(fields[5]),
                    "staging_ns": int(fields[6]),
                    "cleanup_ns": int(fields[7]),
                    "cleanup_wall_ns": int(fields[8]),
                    "worker_pid": int(fields[9]),
                    "session_marker": int(fields[10]),
                    "worker_exit_confirmed": fields[11] == "true",
                    "stage_removed": fields[12] == "true",
                    "ledger_restored": fields[13] == "true",
                    "worker_cpu_user_100ns_sampled": int(fields[14]),
                    "worker_cpu_kernel_100ns_sampled": int(fields[15]),
                }
            )
        elif line.startswith("RDBENCH3\tresources\t"):
            fields = line.rstrip("\r\n").split("\t")
            require(len(fields) == 15, "malformed resource record")
            categories = {}
            for entry in fields[14].split(","):
                name, value = entry.split(":", 1)
                categories[name] = int(value)
            resources[fields[2]] = {
                "mode_elapsed_ns": int(fields[3]),
                "parent_process_cpu_100ns": int(fields[4]),
                "parent_peak_working_set_bytes": int(fields[5]),
                "parent_peak_private_bytes": int(fields[6]),
                "worker_peak_working_set_bytes": int(fields[7]),
                "worker_peak_private_bytes": int(fields[8]),
                "host_cpu_busy_percent": float(fields[9]),
                "session_count": int(fields[10]),
                "recycle_count": int(fields[11]),
                "ledger_high_water_total_bytes": int(fields[12]),
                "ledger_final_total_bytes": int(fields[13]),
                "ledger_high_water_categories_bytes": categories,
            }
        elif line == "RDBENCH3\tfinal-ledger\t0":
            final_ledger_zero = True
        elif line.startswith("RDBENCH2\tparity\t"):
            fields = line.rstrip("\r\n").split("\t")
            require(len(fields) == 7, "malformed fresh-worker parity record")
            parity.append(
                {
                    "target_tokens": int(fields[2]),
                    "variant": int(fields[3]),
                    "maximum_absolute_difference": float(fields[4]),
                    "fresh_embedding_sha256": fields[5],
                    "reusable_embedding_sha256": fields[6],
                }
            )

    require(len(requests) == 2 * (WARMUPS + MEASURED), "expected 198 request records")
    require(len(sessions) == 8, "expected eight reusable sessions")
    require(set(resources) == {"uninstrumented", "instrumented"}, "missing resource sample")
    require(final_ledger_zero, "final resource ledger was not restored to zero")
    require(len(parity) == len(PROFILES), "fresh-worker parity evidence missing")
    for mode in ("uninstrumented", "instrumented"):
        selected = [row for row in requests if row["mode"] == mode]
        plan = request_plan()
        expected = [
            (phase, PROFILES[profile_index], run_index, variant, index // SESSION_LIMIT)
            for index, (phase, profile_index, run_index, variant) in enumerate(plan)
        ]
        actual = [
            (
                row["phase"],
                row["target_tokens"],
                row["run_index"],
                row["variant"],
                row["session_index"],
            )
            for row in selected
        ]
        require(actual == expected, f"{mode} requests do not match the fixed plan")
        for token_count in PROFILES:
            require(
                sum(
                    row["phase"] == "measured" and row["target_tokens"] == token_count
                    for row in selected
                )
                == 30,
                f"{mode} profile {token_count} is not evenly distributed",
            )
        mode_sessions = sorted(
            (row for row in sessions if row["mode"] == mode),
            key=lambda row: row["session_index"],
        )
        require([row["request_count"] for row in mode_sessions] == [32, 32, 32, 3], "wrong recycle boundaries")
        require(
            all(
                row["worker_exit_confirmed"] and row["stage_removed"] and row["ledger_restored"]
                for row in mode_sessions
            ),
            f"{mode} session lifecycle cleanup was not confirmed",
        )
        require(
            len({row["worker_pid"] for row in mode_sessions}) == 4,
            f"{mode} session workers were not recycled",
        )
        require(resources[mode]["session_count"] == 4, "resource session count mismatch")
        require(resources[mode]["recycle_count"] == 3, "recycle count mismatch")

    plain = {
        (row["phase"], row["target_tokens"], row["run_index"], row["variant"]): row[
            "embedding_sha256"
        ]
        for row in requests
        if row["mode"] == "uninstrumented"
    }
    for row in requests:
        if row["mode"] == "instrumented":
            key = (row["phase"], row["target_tokens"], row["run_index"], row["variant"])
            require(plain[key] == row["embedding_sha256"], "matched session embeddings differ")
    for row in parity:
        require(row["target_tokens"] in PROFILES, "unexpected fresh parity profile")
        require(row["maximum_absolute_difference"] <= 1e-5, "fresh-worker embedding parity failed")
        require(
            row["fresh_embedding_sha256"] == row["reusable_embedding_sha256"],
            "fresh/reuse embedding digests differ",
        )
    return requests, sessions, resources, parity


def summarize(requests, sessions, resources, fingerprint_sha256, raw_sha256, host):
    latency = {}
    amortized = {}
    for mode in ("uninstrumented", "instrumented"):
        selected = [row for row in requests if row["mode"] == mode]
        warm_measured = [row for row in selected if row["phase"] == "measured"]
        warmup = [row for row in selected if row["phase"] == "warmup"]
        response_ns = lambda row: row["end_to_end_ns"] - row["cleanup_in_request_ns"]
        latency[mode] = {}
        for tokens in PROFILES:
            group = [row for row in warm_measured if row["target_tokens"] == tokens]
            samples = [response_ns(row) / 1e6 for row in group]
            latency[mode][str(tokens)] = {
                "target_tokens": tokens,
                "latency": latency_stats(samples),
                "measured_throughput_requests_per_second": (
                    len(group) * 1e9 / math.fsum(response_ns(row) for row in group)
                ),
                "call_latency_including_recycle_cleanup": latency_stats(
                    [row["end_to_end_ns"] / 1e6 for row in group]
                ),
            }
        mode_sessions = [row for row in sessions if row["mode"] == mode]
        request_work_ns = sum(response_ns(row) for row in selected)
        startup_ns = sum(row["launch_ns"] for row in mode_sessions)
        staging_ns = sum(row["staging_ns"] for row in mode_sessions)
        cleanup_ns = sum(row["cleanup_ns"] for row in mode_sessions)
        amortized_ns = request_work_ns + startup_ns + cleanup_ns
        amortized[mode] = {
            "warm_only_measured_latency": latency[mode],
            "warm_only_overall_throughput_requests_per_second": (
                MEASURED * 1e9 / math.fsum(response_ns(row) for row in warm_measured)
            ),
            "amortized_ms_per_measured_request_including_warmups_startup_recycling_and_cleanup": (
                amortized_ns / MEASURED / 1e6
            ),
            "amortized_throughput_requests_per_second": MEASURED * 1e9 / amortized_ns,
            "amortization_components_ms": {
                "request_work_including_9_warmups": request_work_ns / 1e6,
                "all_session_launch_to_ready": startup_ns / 1e6,
                "of_which_stage_copy": staging_ns / 1e6,
                "confirmed_cleanup": cleanup_ns / 1e6,
                "recycling_launches_excluding_initial_session": sum(
                    row["launch_ns"] for row in mode_sessions if row["session_index"] > 0
                )
                / 1e6,
            },
            "launch_to_ready_startup_ms": latency_stats(
                [row["launch_ns"] / 1e6 for row in mode_sessions]
            ),
            "stage_copy_ms": latency_stats(
                [row["staging_ns"] / 1e6 for row in mode_sessions]
            ),
            "cleanup_ms": latency_stats(
                [row["cleanup_ns"] / 1e6 for row in mode_sessions]
            ),
            "warmup_count": len(warmup),
            "measured_count": len(warm_measured),
        }
    return {
        "schema_version": SCHEMA,
        "fingerprint_sha256": fingerprint_sha256,
        "raw_measurements_sha256": raw_sha256,
        "host": host,
        "workload": {
            "warmups_per_mode": WARMUPS,
            "measured_requests_per_mode": MEASURED,
            "profile_distribution_per_mode": {str(token): 30 for token in PROFILES},
            "worker_request_limit": SESSION_LIMIT,
            "sessions_per_mode": 4,
            "recycles_per_mode": 3,
            "modes": ["uninstrumented", "instrumented"],
            "request_latency_boundary": (
                "End-to-end reusable infer call; automatic cleanup on request 32 is "
                "reported separately and excluded from warm-only latency."
            ),
            "amortized_latency_boundary": (
                "All warmup and measured request work plus every session launch and "
                "confirmed cleanup, divided by 90 measured requests."
            ),
        },
        "latency": latency,
        "amortized": amortized,
        "resource_samples": resources,
        "sessions": sessions,
        "cpu_and_memory_notes": [
            "Host CPU busy percentage is sampled with Windows GetSystemTimes around each serial mode.",
            "Parent and worker working set/private bytes are sampled at request boundaries; short peaks between samples may be missed.",
            "Worker CPU deltas are process-time samples and may omit the final request at the automatic 32-request exit.",
            "Ledger reservations are conservative accounting ceilings, not measured allocations or an RSS cap.",
        ],
    }


def run(output=RESULTS):
    require(sys.platform == "win32", "full reusable inference validation requires Windows")
    require(not output.exists(), f"refusing to overwrite benchmark results: {output}")
    stage_root = WORKSPACE / "target/debug"
    before_stages = {path.name for path in stage_root.glob("recalldesk-minilm-package-*")}
    require(not before_stages, "pre-existing MiniLM staging directory; stop")
    test_binary, build_log = build_test_binary()
    initial_fingerprint = source_fingerprint(test_binary)
    output.mkdir(parents=True)
    (output / "build.log").write_text(build_log, encoding="utf-8", newline="\n")
    fingerprint_bytes = bench.canonical(initial_fingerprint)
    (output / "fingerprint.json").write_bytes(fingerprint_bytes)
    fingerprint_sha256 = bench.checksum(fingerprint_bytes)
    env = os.environ.copy()
    env["RECALLDESK_D4B3_VALIDATION"] = "1"
    test_result = subprocess.run(
        [str(test_binary), TEST_NAME, "--ignored", "--nocapture", "--exact"],
        cwd=WORKSPACE,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=1200,
        check=False,
    )
    combined = test_result.stdout + test_result.stderr
    (output / "benchmark.log").write_text(combined, encoding="utf-8", newline="\n")
    if test_result.returncode:
        raise bench.BenchmarkError(
            f"validation integration test failed (exit {test_result.returncode}); see {output / 'benchmark.log'}:\n"
            + combined[-6000:]
        )
    require(
        {path.name for path in stage_root.glob("recalldesk-minilm-package-*")} == before_stages,
        "validation left a MiniLM staging directory",
    )
    final_fingerprint = source_fingerprint(test_binary)
    require(final_fingerprint == initial_fingerprint, "inputs or binaries changed during measurement")
    requests, sessions, resources, parity = parse_output(combined)
    raw_rows = []
    for row in requests:
        raw_rows.append({**row, "fingerprint_sha256": fingerprint_sha256})
    raw_rows.extend(
        {"record_type": "session", **row, "fingerprint_sha256": fingerprint_sha256}
        for row in sessions
    )
    raw_rows.extend(
        {"record_type": "host_resources", "mode": mode, **values, "fingerprint_sha256": fingerprint_sha256}
        for mode, values in resources.items()
    )
    raw_rows.extend(
        {"record_type": "fresh_worker_parity", **row, "fingerprint_sha256": fingerprint_sha256}
        for row in parity
    )
    raw_bytes = b"".join(bench.canonical(row) for row in raw_rows)
    (output / "raw_measurements.jsonl").write_bytes(raw_bytes)

    report = summarize(
        requests,
        sessions,
        resources,
        fingerprint_sha256,
        bench.checksum(raw_bytes),
        {
            "platform": platform.platform(),
            "python": platform.python_version(),
            "processor": platform.processor(),
            "logical_cpu_count": os.cpu_count(),
            "gpu_execution": False,
            "model_size_bytes": sum(
                artifact["size_bytes"]
                for artifact in initial_fingerprint["pinned_artifacts"]["model_artifacts"]
            ),
        },
    )
    package_size = report["host"]["model_size_bytes"]
    startup_max = max(
        row["launch_ns"] for row in sessions
    ) / 1e6
    warm_p95_max = max(
        report["latency"][mode][str(tokens)]["latency"]["p95_ms_nearest_rank"]
        for mode in ("uninstrumented", "instrumented")
        for tokens in PROFILES
    )
    worker_peak_private = max(
        values["worker_peak_private_bytes"] for values in resources.values()
    )
    ledger_peak = max(
        values["ledger_high_water_total_bytes"] for values in resources.values()
    )
    report["budgets"] = {
        "model_package_160_MiB": {
            "observed_bytes": package_size,
            "limit_bytes": 160 * 1024 * 1024,
            "verdict": "PASS" if package_size <= 160 * 1024 * 1024 else "FAIL",
        },
        "warm_query_p95_250_ms": {
            "observed_worst_profile_ms": warm_p95_max,
            "limit_ms": 250,
            "verdict": "PASS" if warm_p95_max <= 250 else "FAIL",
        },
        "cold_start_5_seconds": {
            "observed_max_launch_to_ready_ms": startup_max,
            "limit_ms": 5000,
            "verdict": "PASS_PROXY" if startup_max <= 5000 else "FAIL",
            "limitation": "Repeated launch-to-ready samples, not an OS-cold or isolated model-load p95.",
        },
        "worker_private_bytes_256_MiB": {
            "observed_sampled_max_bytes": worker_peak_private,
            "limit_bytes": WORKER_MEMORY_BUDGET,
            "verdict": "PASS_SAMPLED" if worker_peak_private <= WORKER_MEMORY_BUDGET else "FAIL",
            "limitation": "Private-byte samples are boundary observations; the worker Job Object limit is separately enforced.",
        },
        "managed_resource_reservation_768_MiB": {
            "observed_high_water_bytes": ledger_peak,
            "limit_bytes": MANAGED_TOTAL_BUDGET,
            "verdict": "PASS" if ledger_peak <= MANAGED_TOTAL_BUDGET else "FAIL",
            "interpretation": "Ledger reservation only; not process memory.",
        },
    }
    report["embedding_parity"] = {
        "matched_uninstrumented_and_instrumented_digests": True,
        "fresh_worker_checks": parity,
        "maximum_absolute_difference": max(
            row["maximum_absolute_difference"] for row in parity
        ),
        "tolerance": 1e-5,
    }
    report["containment_and_cleanup"] = {
        "confirmed_session_count": len(sessions),
        "recycle_count": sum(values["recycle_count"] for values in resources.values()),
        "worker_exit_confirmed_for_every_session": all(
            row["worker_exit_confirmed"] for row in sessions
        ),
        "staging_removed_for_every_session": all(row["stage_removed"] for row in sessions),
        "ledger_restored_after_every_session": all(
            row["ledger_restored"] for row in sessions
        ),
        "preexisting_staging_preserved": sorted(before_stages),
        "postrun_staging_matches_preexisting": True,
        "final_package_ledger_zero": True,
        "acl_revocation_before_stage_deletion": (
            "Reusable close returns confirmed only after worker shutdown, ACL revocation "
            "verification, AppContainer profile removal, and owned-stage deletion."
        ),
    }
    report["limitations"] = [
        "The benchmark uses synthetic fixed token IDs and is not a retrieval or private-document benchmark.",
        "Host CPU reflects all host activity during the serial measurement interval.",
        "Sampled parent/worker memory can miss short peaks; worker CPU samples may omit the final request at an automatic recycle.",
        "Amortized latency includes nine warmups, all session launches, and cleanup, divided by measured requests.",
        "No production behavior, persistence, lifecycle limit, trust check, or artifact was changed or enabled.",
    ]
    summary_bytes = bench.canonical(report)
    (output / "summary.json").write_bytes(summary_bytes)
    files = {
        path.name: bench.checksum(path.read_bytes())
        for path in sorted(output.iterdir())
        if path.is_file() and path.name != "checksums.json"
    }
    (output / "checksums.json").write_bytes(
        bench.canonical({"schema_version": CHECKSUM_SCHEMA, "files_sha256": files})
    )
    print(
        json.dumps(
            {
                "output": str(output),
                "summary_sha256": files["summary.json"],
                "fingerprint_sha256": fingerprint_sha256,
                "raw_measurements_sha256": bench.checksum(raw_bytes),
                "requests": len(requests),
                "sessions": len(sessions),
                "budgets": report["budgets"],
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    try:
        run()
    except (
        bench.BenchmarkError,
        OSError,
        ValueError,
        KeyError,
        TypeError,
        subprocess.SubprocessError,
    ) as error:
        raise SystemExit(f"full reusable inference validation error: {error}") from error

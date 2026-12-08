"""Matched reusable-session MiniLM profiling; synthetic inputs and no retrieval."""

import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess
import sys

import benchmark as bench
import minilm_perf_d33 as d3


WORKSPACE = d3.WORKSPACE
RESULTS = Path(os.environ.get(
    "RECALLDESK_REUSE_PROFILE_RESULTS",
    bench.ROOT / "results" / "minilm-reuse-profile-m6b3d4b2c1b",
))
MODEL = d3.MODEL
WORKER = WORKSPACE / "target/debug/recalldesk-inference-worker.exe"
MODEL_MANIFEST = WORKSPACE / "docs/minilm-manifest.json"
RUNTIME_MANIFEST = WORKSPACE / "docs/onnxruntime-1.31.0-win-x64-cpu.json"
TEST_NAME = "acquired_minilm_reusable_session_profile_benchmark"
OUT_SCHEMA = "rd-minilm-reuse-profile-m6b3d4b2c1b-v1"
FINGERPRINT_SCHEMA = "rd-minilm-reuse-profile-fingerprint-v1"
CHECKSUM_SCHEMA = "rd-minilm-reuse-profile-checksums-v1"
WARMUPS = 3
MEASURED = 15
PROFILES = (("short", 8), ("medium", 64), ("near_limit", 128))
PARENT_PHASES = (22, 23, 24, 25)
WORKER_PHASES = (1, 7, 8, 9, 10, 26, 27, 28, 29, 30)
PHASE_NAMES = {
    1: "worker_request_decode",
    7: "tensor_create",
    8: "session_run",
    9: "pool_normalize",
    10: "response_serialize",
    22: "parent_queue_delay",
    23: "parent_ipc_write",
    24: "parent_ipc_read",
    25: "parent_response_validation",
    26: "module_audit",
    27: "module_enumeration",
    28: "module_identity",
    29: "module_hash",
    30: "module_authenticode",
}
AUDIT_PHASES = (26, 27, 28, 29, 30)
MAX_PHASE_NS = 60_000_000_000


def require(condition, message):
    if not condition:
        raise bench.BenchmarkError(message)


def stats(values):
    require(bool(values), "statistics require at least one sample")
    ordered = sorted(float(value) for value in values)
    rank = max(1, math.ceil(0.95 * len(ordered)))
    return {
        "count": len(ordered),
        "mean_ms": math.fsum(ordered) / len(ordered),
        "median_ms": statistics.median(ordered),
        "p95_ms_nearest_rank": ordered[rank - 1],
        "minimum_ms": ordered[0],
        "maximum_ms": ordered[-1],
        "sample_limit": (
            "nearest-rank p95 is the observed maximum; tail estimate is highly uncertain"
            if rank == len(ordered)
            else "small sample; tail estimate is highly uncertain"
        ),
    }


def parse_phase_group(raw, expected, label):
    require(bool(raw), f"missing {label} phase group")
    result = {}
    for item in raw.split(","):
        parts = item.split(":")
        require(len(parts) == 2, f"malformed {label} phase record")
        try:
            phase, duration = (int(part) for part in parts)
        except ValueError as error:
            raise bench.BenchmarkError(f"non-integer {label} phase record") from error
        require(phase in expected, f"unknown {label} phase identifier")
        require(phase not in result, f"duplicate {label} phase identifier")
        require(0 < duration <= MAX_PHASE_NS, f"invalid {label} phase duration")
        result[phase] = duration
    require(set(result) == set(expected), f"incomplete {label} phase group")
    return result


def parse_record_line(line):
    fields = line.rstrip("\r\n").split("\t")
    require(len(fields) == 14 and fields[:2] == ["RDBENCH2", "request"], "malformed request row")
    mode, phase = fields[2:4]
    require(mode in {"uninstrumented", "instrumented"}, "invalid session mode")
    require(phase in {"warmup", "measured"}, "invalid request phase")
    try:
        run_index, token_count, variant, request_id, elapsed_ns, pid, marker = (
            int(value) for value in fields[4:11]
        )
    except ValueError as error:
        raise bench.BenchmarkError("request row contains non-integer fields") from error
    require(token_count in {8, 64, 128}, "unexpected token count")
    require(0 <= variant <= 3, "invalid synthetic input variant")
    require(elapsed_ns > 0 and pid > 0 and marker > 0, "invalid request timing or identity")
    require(re.fullmatch(r"[0-9a-f]{64}", fields[11]) is not None, "invalid embedding digest")
    if mode == "instrumented":
        require(request_id > 0, "profiled request has no request ID")
        parent_ns = parse_phase_group(fields[12], PARENT_PHASES, "parent")
        worker_ns = parse_phase_group(fields[13], WORKER_PHASES, "worker")
    else:
        require(request_id == 0 and fields[12:14] == ["-", "-"], "baseline emitted timing data")
        parent_ns = {}
        worker_ns = {}
    return {
        "mode": mode,
        "phase": phase,
        "run_index": run_index,
        "target_tokens": token_count,
        "variant": variant,
        "request_id": request_id,
        "end_to_end_ns": elapsed_ns,
        "worker_pid": pid,
        "session_marker": marker,
        "embedding_sha256": fields[11],
        "parent_ns": parent_ns,
        "worker_ns": worker_ns,
    }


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


def validate_rows(rows):
    require(len(rows) == 2 * (WARMUPS + MEASURED), "wrong total session request count")
    for mode in ("uninstrumented", "instrumented"):
        selected = [row for row in rows if row["mode"] == mode]
        require(len(selected) == WARMUPS + MEASURED, f"wrong {mode} request count")
        require(
            [(row["phase"], row["target_tokens"], row["run_index"], row["variant"]) for row in selected]
            == [
                (phase, PROFILES[profile][1], run_index, variant)
                for phase, profile, run_index, variant in request_plan()
            ],
            f"{mode} requests do not match the fixed workload plan",
        )
        pids = {row["worker_pid"] for row in selected}
        markers = {row["session_marker"] for row in selected}
        require(len(pids) == 1 and len(markers) == 1, f"{mode} session identity changed")
        measured = [row for row in selected if row["phase"] == "measured"]
        counts = {
            token_count: sum(row["target_tokens"] == token_count for row in measured)
            for _, token_count in PROFILES
        }
        require(set(counts.values()) == {5}, f"{mode} profiles are not evenly distributed")
    instrumented = [row for row in rows if row["mode"] == "instrumented"]
    request_ids = [row["request_id"] for row in instrumented]
    require(all(b > a for a, b in zip(request_ids, request_ids[1:])), "profile request IDs are not increasing")
    plain_by_key = {
        (row["phase"], row["target_tokens"], row["run_index"], row["variant"]): row
        for row in rows
        if row["mode"] == "uninstrumented"
    }
    for row in instrumented:
        key = (row["phase"], row["target_tokens"], row["run_index"], row["variant"])
        require(
            plain_by_key[key]["embedding_sha256"] == row["embedding_sha256"],
            "matched session embeddings differ",
        )
    for row in instrumented:
        require(
            sum(row["worker_ns"][phase] for phase in (1, 7, 8, 9, 10, 26))
            <= row["parent_ns"][23] + row["parent_ns"][24],
            "non-overlapping worker spans exceed parent IPC exchange wall time",
        )
        require(
            sum(row["parent_ns"].values()) <= row["end_to_end_ns"],
            "parent spans exceed end-to-end request boundary",
        )


def aggregate(rows):
    measured = [row for row in rows if row["phase"] == "measured"]
    by_mode_profile = {}
    for mode in ("uninstrumented", "instrumented"):
        for profile_name, token_count in PROFILES:
            selected = [
                row
                for row in measured
                if row["mode"] == mode and row["target_tokens"] == token_count
            ]
            by_mode_profile.setdefault(mode, {})[profile_name] = {
                "target_tokens": token_count,
                "latency": stats([row["end_to_end_ns"] / 1e6 for row in selected]),
                "measured_throughput_requests_per_second": (
                    len(selected) * 1e9 / math.fsum(row["end_to_end_ns"] for row in selected)
                ),
            }

    phase_stats = {}
    audit_stats = {}
    attribution = []
    for phase in (*PARENT_PHASES, *WORKER_PHASES):
        samples = [
            row["parent_ns"].get(phase, row["worker_ns"].get(phase))
            for row in measured
            if row["mode"] == "instrumented"
        ]
        phase_stats[PHASE_NAMES[phase]] = stats([value / 1e6 for value in samples])
        if phase in AUDIT_PHASES:
            audit_stats[PHASE_NAMES[phase]] = phase_stats[PHASE_NAMES[phase]]

    for row in measured:
        if row["mode"] != "instrumented":
            continue
        parent = row["parent_ns"]
        worker = row["worker_ns"]
        worker_inclusive_ns = sum(worker.values())
        worker_non_overlapping_ns = sum(worker[key] for key in (1, 7, 8, 9, 10, 26))
        ipc_read_ns = parent[24]
        parent_total_ns = sum(parent.values())
        attribution.append(
            {
                "profile": next(name for name, count in PROFILES if count == row["target_tokens"]),
                "run_index": row["run_index"],
                "request_id": row["request_id"],
                "end_to_end_ms": row["end_to_end_ns"] / 1e6,
                "parent_spans_non_overlapping_ms": parent_total_ns / 1e6,
                "parent_queue_ms": parent[22] / 1e6,
                "parent_ipc_write_ms": parent[23] / 1e6,
                "parent_ipc_read_ms": ipc_read_ns / 1e6,
                "parent_response_validation_ms": parent[25] / 1e6,
                "worker_spans_nested_within_ipc_read_ms": worker_inclusive_ns / 1e6,
                "worker_non_overlapping_spans_ms": worker_non_overlapping_ns / 1e6,
                "ipc_read_unattributed_ms": (ipc_read_ns - worker_non_overlapping_ns) / 1e6,
                "unattributed_end_to_end_ms": (row["end_to_end_ns"] - parent_total_ns) / 1e6,
                "module_audit_inclusive_ms": worker[26] / 1e6,
                "module_audit_subphases_nested_ms": sum(worker[key] for key in (27, 28, 29, 30)) / 1e6,
            }
        )
    overhead = {}
    for profile_name, token_count in PROFILES:
        plain = by_mode_profile["uninstrumented"][profile_name]["latency"]["median_ms"]
        profiled = by_mode_profile["instrumented"][profile_name]["latency"]["median_ms"]
        overhead[profile_name] = {
            "uninstrumented_median_ms": plain,
            "instrumented_median_ms": profiled,
            "delta_ms": profiled - plain,
            "delta_percent": ((profiled / plain) - 1) * 100 if plain else None,
            "paired_request_count": 5,
        }
    return {
        "latency_by_mode_and_profile": by_mode_profile,
        "instrumentation_overhead_matched_measured_medians": overhead,
        "instrumented_phase_stats": phase_stats,
        "module_audit_phase_stats": audit_stats,
        "non_overlapping_latency_attribution": attribution,
        "attribution_semantics": (
            "Parent queue/write/read/validation spans form the end-to-end partition. "
            "Worker spans and module-audit subphases are nested inside parent IPC read "
            "and are reported separately, never added to that partition."
        ),
    }


def _run_build(command, label):
    result = subprocess.run(
        command,
        cwd=WORKSPACE,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=600,
        check=False,
    )
    if result.returncode:
        raise bench.BenchmarkError(
            f"{label} failed (exit {result.returncode}):\n{result.stdout}\n{result.stderr}"
        )
    return result.stdout + result.stderr


def build_test_binary():
    _run_build(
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
    )
    output = _run_build(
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
    )
    candidates = list(
        (WORKSPACE / "target/debug/build/recalldesk-inference").glob(
            "*/out/worker-*.exe"
        )
    )
    candidates.extend((WORKSPACE / "target/debug/deps").glob("worker-*.exe"))
    require(bool(candidates), "compiled worker integration test binary not found")
    return max(candidates, key=lambda path: path.stat().st_mtime_ns), output


def verify_artifacts():
    require(sys.platform == "win32", "reusable-session benchmark requires Windows")
    model_manifest_bytes = MODEL_MANIFEST.read_bytes()
    runtime_manifest_bytes = RUNTIME_MANIFEST.read_bytes()
    model_manifest = bench.load(MODEL_MANIFEST)
    runtime_manifest = bench.load(RUNTIME_MANIFEST)
    model_artifacts = []
    for artifact in model_manifest["artifacts"]:
        data = (MODEL / artifact["path"]).read_bytes()
        require(
            len(data) == artifact["byte_len"] and bench.checksum(data) == artifact["sha256"],
            f"pinned MiniLM artifact mismatch: {artifact['path']}",
        )
        model_artifacts.append(
            {"path": artifact["path"], "size_bytes": len(data), "sha256": bench.checksum(data)}
        )
    runtime_artifacts = []
    for artifact in runtime_manifest["runtime"]["artifacts"]:
        data = (WORKSPACE / Path(artifact["local_path"])).read_bytes()
        require(
            len(data) == artifact["size_bytes"] and bench.checksum(data) == artifact["sha256"],
            f"pinned runtime artifact mismatch: {artifact['role']}",
        )
        runtime_artifacts.append(
            {"role": artifact["role"], "size_bytes": len(data), "sha256": bench.checksum(data)}
        )
    return {
        "model_revision": model_manifest["identity"]["immutable_revision"],
        "model_manifest_sha256": bench.checksum(model_manifest_bytes),
        "model_artifacts": model_artifacts,
        "runtime_version": runtime_manifest["runtime"]["version"],
        "runtime_manifest_sha256": bench.checksum(runtime_manifest_bytes),
        "runtime_artifacts": runtime_artifacts,
    }


def fingerprint(test_binary):
    pinned = verify_artifacts()
    source_paths = {
        "runner": Path(__file__),
        "runner_tests": bench.ROOT / "test_minilm_reuse_profile_d4b2c1b.py",
        "reusable_worker": WORKSPACE / "crates/recalldesk-inference/src/reusable_worker.rs",
        "phase_timing": WORKSPACE / "crates/recalldesk-inference/src/phase_timing.rs",
        "native_loader": WORKSPACE / "crates/recalldesk-inference/src/native_loader.rs",
        "minilm_tensor": WORKSPACE / "crates/recalldesk-inference/src/minilm_tensor.rs",
        "worker_integration_tests": WORKSPACE / "crates/recalldesk-inference/tests/worker.rs",
        "semantic_search_doc": WORKSPACE / "docs/SEMANTIC_SEARCH.md",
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
            name: bench.checksum(path.read_bytes()) for name, path in source_paths.items()
        },
        "workload": {
            "profiles": [{"name": name, "target_tokens": count} for name, count in PROFILES],
            "warmups_per_session": WARMUPS,
            "measured_requests_per_session": MEASURED,
            "measured_per_profile_per_session": 5,
            "session_modes": ["uninstrumented", "instrumented"],
            "sequence": "three profile-ordered warmups; fifteen cyclic profile-ordered requests; variants 0..3",
            "text_policy": "fixed synthetic token IDs, padded to 128; no user text or retrieval",
        },
    }


def parse_benchmark_output(text):
    rows = []
    sessions = {}
    parity = []
    for line in text.splitlines():
        if not line.startswith("RDBENCH2\t"):
            continue
        fields = line.rstrip("\r\n").split("\t")
        if len(fields) >= 2 and fields[1] == "request":
            rows.append(parse_record_line(line))
        elif len(fields) == 9 and fields[1] == "session":
            mode = fields[2]
            require(mode in {"uninstrumented", "instrumented"}, "unknown session summary")
            require(fields[6:] == ["true", "true", "true"], f"{mode} cleanup was not confirmed")
            sessions[mode] = {
                "cold_start_ms": int(fields[3]) / 1e6,
                "worker_pid": int(fields[4]),
                "session_marker": int(fields[5]),
                "worker_exit_confirmed": True,
                "staging_removed": True,
                "ledger_restored_to_baseline": True,
            }
        elif len(fields) == 7 and fields[1] == "parity":
            tokens, variant = int(fields[2]), int(fields[3])
            max_abs = float(fields[4])
            require(tokens in {8, 64, 128} and max_abs <= 1e-5, "fresh-worker embedding parity failed")
            require(
                re.fullmatch(r"[0-9a-f]{64}", fields[5]) is not None
                and re.fullmatch(r"[0-9a-f]{64}", fields[6]) is not None,
                "invalid fresh-parity embedding digest",
            )
            parity.append(
                {
                    "target_tokens": tokens,
                    "variant": variant,
                    "maximum_absolute_difference": max_abs,
                    "fresh_embedding_sha256": fields[5],
                    "reusable_embedding_sha256": fields[6],
                    "within_tolerance": True,
                }
            )
    require(len(rows) == 36, "benchmark output is missing request rows")
    require(set(sessions) == {"uninstrumented", "instrumented"}, "benchmark output is missing session lifecycle records")
    require(len(parity) == 3 and {row["target_tokens"] for row in parity} == {8, 64, 128}, "fresh parity evidence is incomplete")
    validate_rows(rows)
    return rows, sessions, parity


def host_facts():
    return {
        "platform": platform.platform(),
        "python": platform.python_version(),
        "processor": platform.processor(),
        "logical_cpu_count": os.cpu_count(),
        "gpu_execution": False,
    }


def run(output=RESULTS):
    require(not output.exists(), f"refusing to overwrite benchmark results: {output}")
    stage_root = WORKSPACE / "target/debug"
    before_stages = {path.name for path in stage_root.glob("recalldesk-minilm-package-*")}
    require(not before_stages, "pre-existing MiniLM staging directory; stop")
    test_binary, build_log = build_test_binary()
    initial_fingerprint = fingerprint(test_binary)
    output.mkdir(parents=True)
    (output / "build.log").write_text(build_log, encoding="utf-8", newline="\n")
    fingerprint_bytes = bench.canonical(initial_fingerprint)
    (output / "fingerprint.json").write_bytes(fingerprint_bytes)
    fingerprint_sha256 = bench.checksum(fingerprint_bytes)
    test_result = subprocess.run(
        [
            str(test_binary),
            TEST_NAME,
            "--ignored",
            "--nocapture",
            "--exact",
        ],
        cwd=WORKSPACE,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=900,
        check=False,
    )
    combined = test_result.stdout + test_result.stderr
    (output / "benchmark.log").write_text(combined, encoding="utf-8", newline="\n")
    if test_result.returncode:
        raise bench.BenchmarkError(
            f"benchmark integration test failed (exit {test_result.returncode}); see {output / 'benchmark.log'}:\n"
            + combined[-6000:]
        )
    require(
        {path.name for path in stage_root.glob("recalldesk-minilm-package-*")} == before_stages,
        "benchmark left a MiniLM staging directory",
    )
    final_fingerprint = fingerprint(test_binary)
    require(final_fingerprint == initial_fingerprint, "pinned inputs, source, or binaries changed during measurement")
    rows, sessions, parity = parse_benchmark_output(combined)
    for row in rows:
        row["fingerprint_sha256"] = fingerprint_sha256
    raw_bytes = b"".join(bench.canonical(row) for row in rows)
    (output / "raw_measurements.jsonl").write_bytes(raw_bytes)

    summary = {
        "schema_version": OUT_SCHEMA,
        "fingerprint_sha256": fingerprint_sha256,
        "raw_measurements_sha256": bench.checksum(raw_bytes),
        "configuration": {
            "warmups_per_session": WARMUPS,
            "measured_requests_per_session": MEASURED,
            "measured_request_count_per_profile_per_session": 5,
            "batch_size": 1,
            "execution": "one serial contained reusable worker/session per mode",
            "instrumentation": "same test-hook executable; ordinary launch versus launch_profiled",
            "timing_unit": "nanoseconds captured with monotonic clocks; reported statistics in milliseconds",
            "deadline_seconds": 60,
            "gpu_execution": False,
        },
        "host": host_facts(),
        "sessions": sessions,
        "warm_latency": aggregate(rows),
        "embedding_parity": {
            "matched_sessions_exact_digest_match": True,
            "fresh_worker_checks": parity,
            "maximum_absolute_difference": max(row["maximum_absolute_difference"] for row in parity),
            "tolerance": 1e-5,
        },
        "containment_and_cleanup": {
            "same_worker_pid_per_session": True,
            "worker_exit_confirmed_after_close": all(
                session["worker_exit_confirmed"] for session in sessions.values()
            ),
            "owned_staging_removed_after_close": all(
                session["staging_removed"] for session in sessions.values()
            ),
            "ledger_restored_after_each_session": all(
                session["ledger_restored_to_baseline"] for session in sessions.values()
            ),
            "final_package_ledger_zero": True,
            "preexisting_staging_preserved": sorted(before_stages),
            "postrun_staging_matches_preexisting": True,
            "appcontainer_job_object_acl_and_verified_artifact_checks": (
                "existing reusable-worker launch and supervised close path; no trust checks bypassed"
            ),
        },
        "workload": initial_fingerprint["workload"],
        "request_count": len(rows),
        "warmup_count_per_session": WARMUPS,
        "measured_count_per_session": MEASURED,
        "measured_count_total_across_matched_sessions": 2 * MEASURED,
        "limitations": [
            "Each token profile has five measured samples per mode; nearest-rank p95 is highly uncertain.",
            "One cold-start sample per mode; cold-start statistics are descriptive, not a percentile estimate.",
            "Synthetic fixed token-ID inputs are not representative of document text or retrieval.",
            "The 8/64/128 active-token inputs use a fixed 128-position padded tensor shape.",
            "Module audit is a worker-reported diagnostic span; audit subphases are nested within it and are not additive.",
            "Parent IPC-read wall time encloses worker execution; process clocks are not aligned and worker phases are not added to end-to-end latency.",
        ],
    }
    (output / "summary.json").write_bytes(bench.canonical(summary))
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
                "request_count": len(rows),
                "sessions": sessions,
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    try:
        run()
    except (bench.BenchmarkError, OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        raise SystemExit(f"reusable-session benchmark error: {error}") from error

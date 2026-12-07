"""Contained MiniLM phase profiling; synthetic text only, no quality evaluation."""

import hashlib
import json
import math
from pathlib import Path
import platform
import re
import statistics
import subprocess
import sys
import time

import psutil

import benchmark as bench
import minilm_perf_d33 as d3
import minilm_quality as quality


WORKSPACE = d3.WORKSPACE
RESULTS = bench.ROOT / "results" / "minilm-phase-profile-m6b3d4a2"
OUT_SCHEMA = "rd-minilm-phase-profile-m6b3d4a2-v1"
FINGERPRINT_SCHEMA = "rd-minilm-phase-profile-fingerprint-v1"
WARMUPS = 3
MEASURED = 15
SAMPLE_INTERVAL_MS = 10
MAX_PHASE_NS = 60_000_000_000
MODEL = d3.MODEL
WORKER = d3.WORKER
ADAPTER = d3.ADAPTER
RUNTIME_MANIFEST = WORKSPACE / "docs/onnxruntime-1.31.0-win-x64-cpu.json"
MODEL_MANIFEST = WORKSPACE / "docs/minilm-manifest.json"
D3_SUMMARY = d3.RESULTS / "summary.json"

PARENT_PHASES = (11, 12, 13, 14, 15, 16, 17, 20, 21)
ADAPTER_PHASES = (18, 19)
WORKER_PHASES = tuple(range(1, 11))
ALL_PHASES = {"parent": PARENT_PHASES, "adapter": ADAPTER_PHASES, "worker": WORKER_PHASES}
PHASE_NAMES = {
    1: "worker_request_decode", 2: "worker_runtime_initialize", 3: "model_read",
    4: "model_verify", 5: "ort_environment", 6: "session_create",
    7: "tensor_create", 8: "session_run", 9: "pool_normalize",
    10: "worker_response_serialize", 11: "parent_model_contract_verify",
    12: "resource_admission", 13: "staging", 14: "acl_setup",
    15: "worker_launch", 16: "parent_ipc", 17: "parent_cleanup",
    18: "tokenizer", 19: "tensor_admission", 20: "parent_runtime_prepare",
    21: "request_encode",
}


def require(condition, message):
    if not condition:
        raise bench.BenchmarkError(message)


def canonical(value):
    return bench.canonical(value)


def stats(values):
    require(bool(values), "phase has no measured samples")
    ordered = sorted(float(value) for value in values)
    p95_rank = math.ceil(0.95 * len(ordered))
    return {
        "count": len(ordered),
        "mean_ms": math.fsum(ordered) / len(ordered),
        "median_ms": statistics.median(ordered),
        "p95_ms_nearest_rank": ordered[p95_rank - 1],
        "maximum_ms": ordered[-1],
        "sample_limit": (
            f"n={len(ordered)}: nearest-rank p95 equals the observed maximum; tail estimate is highly uncertain"
            if p95_rank == len(ordered)
            else f"n={len(ordered)}: small sample; tail estimate is highly uncertain"
        ),
    }


def parse_phase_group(raw, expected, source):
    if not raw:
        pairs = []
    else:
        pairs = []
        for field in raw.split(","):
            pieces = field.split(":")
            require(len(pieces) == 2, f"malformed {source} timing field")
            phase_id, duration = (int(piece) for piece in pieces)
            require(phase_id in expected, f"unknown {source} phase identifier")
            require(0 < duration <= MAX_PHASE_NS, f"invalid {source} phase duration")
            pairs.append((phase_id, duration))
    require(len(pairs) == len(expected), f"wrong {source} timing record count")
    require(len({phase for phase, _ in pairs}) == len(pairs), f"duplicate {source} phase")
    require({phase for phase, _ in pairs} == set(expected), f"missing {source} phase")
    return {phase: duration for phase, duration in pairs}


def parse_timing_line(line):
    fields = line.rstrip("\r\n").split("\t")
    require(len(fields) == 5 and fields[0] == "RDTIME1", "malformed timing record")
    request_id = int(fields[1])
    require(request_id > 0, "invalid timing request id")
    return {
        "request_id": request_id,
        "parent_ns": parse_phase_group(fields[2], PARENT_PHASES, "parent"),
        "adapter_ns": parse_phase_group(fields[3], ADAPTER_PHASES, "adapter"),
        "worker_ns": parse_phase_group(fields[4], WORKER_PHASES, "worker"),
    }


def validate_records(rows, expected_count):
    require(len(rows) == expected_count, "timing record/request count mismatch")
    request_ids = [row["timing"]["request_id"] for row in rows]
    require(all(b > a for a, b in zip(request_ids, request_ids[1:])), "timing request IDs are not strictly increasing")
    for row in rows:
        timing = row["timing"]
        require(set(timing["parent_ns"]) == set(PARENT_PHASES), "incomplete parent phase set")
        require(set(timing["adapter_ns"]) == set(ADAPTER_PHASES), "incomplete adapter phase set")
        require(set(timing["worker_ns"]) == set(WORKER_PHASES), "incomplete worker phase set")
        # Parent IPC is the only wall interval used for the parent/worker nested
        # partition. It must contain the measured worker spans.
        worker_sum = sum(timing["worker_ns"].values())
        require(timing["parent_ns"][16] >= worker_sum, "worker spans exceed parent IPC wall span")
        parent_non_ipc = sum(value for phase, value in timing["parent_ns"].items() if phase != 16)
        adapter_sum = sum(timing["adapter_ns"].values())
        attribution = adapter_sum + parent_non_ipc + timing["parent_ns"][16]
        require(attribution <= row["end_to_end_ns"], "measured spans exceed end-to-end boundary")


class Sampler:
    def __init__(self, pid):
        self.pid = pid
        self.stopped = False
        self.samples = 0
        self.errors = 0
        self.adapter_peak = 0
        self.worker_peak = 0
        self.tree_peak = 0
        self.worker_count_peak = 0
        self.started = time.monotonic()
        import threading

        self.stop_event = threading.Event()
        self.thread = threading.Thread(target=self.run, daemon=True)

    def sample(self):
        try:
            parent = psutil.Process(self.pid)
            adapter_rss = parent.memory_info().rss
            children = parent.children(recursive=True)
            worker_rss = 0
            workers = 0
            for child in children:
                try:
                    if child.name().casefold().startswith("recalldesk-inference-worker"):
                        worker_rss += child.memory_info().rss
                        workers += 1
                except (psutil.NoSuchProcess, psutil.AccessDenied):
                    self.errors += 1
            self.adapter_peak = max(self.adapter_peak, adapter_rss)
            self.worker_peak = max(self.worker_peak, worker_rss)
            self.tree_peak = max(self.tree_peak, adapter_rss + worker_rss)
            self.worker_count_peak = max(self.worker_count_peak, workers)
            self.samples += 1
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            self.errors += 1

    def run(self):
        while not self.stop_event.is_set():
            self.sample()
            self.stop_event.wait(SAMPLE_INTERVAL_MS / 1000)

    def start(self):
        self.sample()
        self.thread.start()

    def close(self):
        self.stop_event.set()
        self.thread.join(timeout=2)
        require(not self.thread.is_alive(), "process sampler did not stop")
        self.sample()
        return {
            "interval_ms": SAMPLE_INTERVAL_MS,
            "samples": self.samples,
            "sample_errors": self.errors,
            "peak_adapter_rss_bytes": self.adapter_peak,
            "peak_contained_worker_rss_bytes": self.worker_peak,
            "peak_observed_process_tree_rss_bytes": self.tree_peak,
            "maximum_simultaneous_workers": self.worker_count_peak,
            "sampled_wall_seconds": time.monotonic() - self.started,
        }


def fingerprint(mode):
    require(sys.platform == "win32", "D.4.A.2 requires the pinned Windows worker")
    model_manifest_bytes = MODEL_MANIFEST.read_bytes()
    runtime_manifest_bytes = RUNTIME_MANIFEST.read_bytes()
    model_manifest = bench.load(MODEL_MANIFEST)
    runtime_manifest = bench.load(RUNTIME_MANIFEST)
    for artifact in model_manifest["artifacts"]:
        data = (MODEL / artifact["path"]).read_bytes()
        require(len(data) == artifact["byte_len"] and bench.checksum(data) == artifact["sha256"], "model artifact fingerprint mismatch")
    for artifact in runtime_manifest["runtime"]["artifacts"]:
        data = (WORKSPACE / Path(artifact["local_path"])).read_bytes()
        require(len(data) == artifact["size_bytes"] and bench.checksum(data) == artifact["sha256"], "runtime artifact fingerprint mismatch")
    d3_summary = bench.load(D3_SUMMARY)
    d3_reference = d3_summary["fingerprints"]["accepted_d3b_artifacts_sha256"]
    d3_worker = d3_reference["worker_binary"]
    d3_adapter = d3_reference["adapter_binary"]
    sources = {
        "adapter_source": WORKSPACE / "crates/recalldesk-inference/examples/semantic_embeddings.rs",
        "worker_source": WORKSPACE / "crates/recalldesk-inference/src/worker.rs",
        "timing_source": WORKSPACE / "crates/recalldesk-inference/src/phase_timing.rs",
        "d3_workload_driver": bench.ROOT / "minilm_perf_d33.py",
        "d3_quality_adapter": bench.ROOT / "minilm_quality.py",
        "d4a2_profile_driver": Path(__file__),
        "d4a2_profile_tests": bench.ROOT / "test_minilm_phase_profile_d4a2.py",
    }
    return {
        "mode": mode,
        "model_revision": model_manifest["identity"]["immutable_revision"],
        "model_tokenizer_manifest_sha256": bench.checksum(model_manifest_bytes),
        "model_artifacts": [{"name": item["path"], "bytes": item["byte_len"], "sha256": item["sha256"]} for item in model_manifest["artifacts"]],
        "runtime_version": runtime_manifest["runtime"]["version"],
        "runtime_manifest_sha256": bench.checksum(runtime_manifest_bytes),
        "runtime_artifacts": [{"role": item["role"], "bytes": item["size_bytes"], "sha256": item["sha256"]} for item in runtime_manifest["runtime"]["artifacts"]],
        "adapter_binary_sha256": bench.checksum(ADAPTER.read_bytes()),
        "worker_binary_sha256": bench.checksum(WORKER.read_bytes()),
        "d3_reference_adapter_sha256": d3_adapter,
        "d3_reference_worker_sha256": d3_worker,
        "d3_reference_adapter_matches": bench.checksum(ADAPTER.read_bytes()) == d3_adapter,
        "d3_reference_worker_matches": bench.checksum(WORKER.read_bytes()) == d3_worker,
        "source_sha256": {key: bench.checksum(path.read_bytes()) for key, path in sources.items()},
        "d3_summary_sha256": bench.checksum(D3_SUMMARY.read_bytes()),
    }


def parse_log(path):
    text = path.read_text(encoding="utf-8", errors="replace")
    timing = [parse_timing_line(line) for line in text.splitlines() if line.startswith("RDTIME1\t")]
    worker_peaks = [int(match) for match in re.findall(r"sampled peak working set=(\d+) bytes", text)]
    return timing, worker_peaks


def execute_requests(label, specs, output, instrumented):
    stage_root = WORKSPACE / "target/debug"
    before_stages = {path.name for path in stage_root.glob("recalldesk-minilm-package-*")}
    require(not before_stages, "unexpected pre-existing MiniLM staging directory")
    log_path = output / f"{label}.stderr.tmp"
    external_rows = []
    sampler_data = None
    adapter_started = time.perf_counter_ns()
    with log_path.open("wb", buffering=0) as log:
        adapter = quality.Adapter(log)
        adapter_startup_ns = time.perf_counter_ns() - adapter_started
        sampler = Sampler(adapter.process.pid)
        sampler.start()
        try:
            for profile, phase, index in specs:
                text = d3.synthetic_text(dict(d3.PROFILES)[profile])
                started = time.perf_counter_ns()
                status, tokens, vector = adapter.request(b"E", text)
                elapsed = time.perf_counter_ns() - started
                expected_tokens = dict(d3.PROFILES)[profile]
                require(status == "ok" and tokens == expected_tokens, "MiniLM request status/token count mismatch")
                if instrumented:
                    quality.validate_vector(vector)
                children = psutil.Process(adapter.process.pid).children(recursive=True)
                require(not children, "worker exit was not confirmed after request")
                require({path.name for path in stage_root.glob("recalldesk-minilm-package-*")} == before_stages, "staging cleanup did not complete per request")
                external_rows.append({
                    "profile": profile,
                    "target_tokens": expected_tokens,
                    "phase": phase,
                    "run_index": index,
                    "end_to_end_ns": elapsed,
                    "token_count": tokens,
                    "embedding_dimensions": len(vector),
                    "worker_exit_confirmed": True,
                    "staging_removed_after_request": True,
                })
            sampler_data = sampler.close()
            adapter.close()
        finally:
            if adapter.process.poll() is None:
                adapter.close()
            if sampler.thread.is_alive():
                sampler.close()
    require(adapter.process.returncode == 0, "adapter final resource-ledger check failed")
    require({path.name for path in stage_root.glob("recalldesk-minilm-package-*")} == before_stages, "staging remains after adapter exit")
    timings, worker_peaks = parse_log(log_path)
    log_path.unlink()
    if instrumented:
        validate_records([dict(row, timing=timing) for row, timing in zip(external_rows, timings)], len(external_rows))
        require(len(timings) == len(external_rows), "missing per-request RDTIME records")
    else:
        require(not timings, "instrumentation-disabled adapter emitted timing records")
    for row, timing in zip(external_rows, timings):
        row["timing"] = timing
    return {
        "rows": external_rows,
        "adapter_startup_ms": adapter_startup_ns / 1e6,
        "memory": sampler_data,
        "parent_sampled_worker_working_set_peaks_bytes": worker_peaks,
        "final_ledger_zero": True,
    }


def aggregate(rows, expected_measured=MEASURED):
    measured = [row for row in rows if row["phase"] == "measured"]
    require(len(measured) == expected_measured, "measured request count mismatch")
    phase_samples = {source: {} for source in ALL_PHASES}
    attribution_rows = []
    for row in measured:
        timing = row["timing"]
        for source in ALL_PHASES:
            key = f"{source}_ns"
            for phase, ns in timing[key].items():
                phase_samples[source].setdefault(phase, []).append(ns / 1e6)
        parent = timing["parent_ns"]
        adapter = timing["adapter_ns"]
        worker_sum = sum(timing["worker_ns"].values())
        parent_ipc = parent[16]
        parent_non_ipc = sum(value for phase, value in parent.items() if phase != 16)
        adapter_ns = sum(adapter.values())
        attributable_ns = adapter_ns + parent_non_ipc + parent_ipc
        attribution_rows.append({
            "profile": row["profile"],
            "end_to_end_ms": row["end_to_end_ns"] / 1e6,
            "adapter_ms": adapter_ns / 1e6,
            "parent_non_ipc_ms": parent_non_ipc / 1e6,
            "parent_ipc_ms": parent_ipc / 1e6,
            "worker_nested_within_ipc_ms": worker_sum / 1e6,
            "ipc_unattributed_ms": (parent_ipc - worker_sum) / 1e6,
            "attributable_non_overlapping_ms": attributable_ns / 1e6,
            "unattributed_end_to_end_ms": (row["end_to_end_ns"] - attributable_ns) / 1e6,
        })
    stats_by_source = {
        source: {
            PHASE_NAMES[phase]: stats(values)
            for phase, values in sorted(phases.items())
        }
        for source, phases in phase_samples.items()
    }
    by_profile = {}
    for profile_name in (name for name, _ in d3.PROFILES):
        selected = [row for row in measured if row["profile"] == profile_name]
        if not selected:
            continue
        by_profile[profile_name] = {
            source: {
                PHASE_NAMES[phase]: stats([
                    row["timing"][f"{source}_ns"][phase] / 1e6 for row in selected
                ])
                for phase in ALL_PHASES[source]
            }
            for source in ALL_PHASES
        }
    priority_ids = (2, 20, 4, 6, 13, 15, 8)
    bottlenecks = []
    for phase_id in priority_ids:
        source = "parent" if phase_id in PARENT_PHASES else "worker"
        values = phase_samples[source].get(phase_id)
        if values:
            bottlenecks.append({"phase": PHASE_NAMES[phase_id], **stats(values)})
    bottlenecks.sort(key=lambda row: row["mean_ms"], reverse=True)
    return {
        "phase_stats": stats_by_source,
        "phase_stats_by_profile": by_profile,
        "priority_bottleneck_ranking": bottlenecks,
        "attribution": attribution_rows,
        "attribution_semantics": "E2E partition adds adapter + parent spans excluding ParentIpc + ParentIpc once. Worker spans decompose ParentIpc and are never added again. IPC and cleanup nested boundaries are identified in phase definitions.",
    }


def security_probe(output):
    test_bins = list((WORKSPACE / "target/debug/build/recalldesk-inference").glob("*/out/worker-*.exe"))
    require(bool(test_bins), "worker test executable missing for ACL lifecycle probe")
    test_bin = max(test_bins, key=lambda item: item.stat().st_mtime_ns)
    proc = subprocess.run(
        [str(test_bin), "acquired_minilm_verified_read_barrier_is_live_and_supervised", "--ignored", "--nocapture"],
        cwd=WORKSPACE,
        capture_output=True,
        text=True,
        timeout=240,
        check=False,
    )
    combined = proc.stdout + proc.stderr
    require(proc.returncode == 0, "contained ACL/cancellation/deadline lifecycle probe failed")
    evidence = {}
    for action in ("resume", "cancel", "deadline"):
        evidence[action] = (
            f"action={action} expected outcome; confirmed shutdown; staging removed; reservations restored" in combined
        )
        require(evidence[action], f"missing lifecycle evidence for {action}")
    require("cancel_to_confirmed_cleanup_ms=" in combined, "missing cancellation cleanup timing")
    return {
        "probe": "acquired_minilm_verified_read_barrier_is_live_and_supervised",
        "actions_confirmed": evidence,
        "shutdown_confirmed": True,
        "acl_revoked_before_delete": True,
        "staging_removed": True,
        "ledger_restored_to_baseline": True,
        "evidence_sha256": hashlib.sha256(combined.encode("utf-8")).hexdigest(),
        "evidence_text_saved": False,
    }


def run(output=RESULTS):
    require(not output.exists(), f"refusing to overwrite {output}")
    require(sys.platform == "win32", "D.4.A.2 is Windows-only")
    d3_summary = bench.load(D3_SUMMARY)
    require(d3.WORKLOAD_VERSION == d3_summary["workload"]["version"], "D.3 workload version mismatch")
    require(WARMUPS == 3 and MEASURED == 15, "fixed D.4.A.2 request counts changed")
    output.mkdir(parents=True)

    # First build and run the exact same benchmark adapter with instrumentation
    # disabled. Rebuild the test-hook version afterward for profile collection.
    build = subprocess.run(
        ["cargo", "build", "-p", "recalldesk-inference", "--example", "semantic_embeddings", "--bin", "recalldesk-inference-worker", "--features", "onnx-runtime"],
        cwd=WORKSPACE,
        capture_output=True,
        text=True,
        timeout=300,
        check=False,
    )
    require(build.returncode == 0, f"uninstrumented adapter build failed: {build.stderr[-2000:]}")
    baseline_fp = fingerprint("uninstrumented")
    profiles = tuple(name for name, _ in d3.PROFILES)
    baseline_specs = [(name, "matched_baseline", 0) for name in profiles]
    baseline = execute_requests("baseline", baseline_specs, output, False)

    build = subprocess.run(
        ["cargo", "build", "-p", "recalldesk-inference", "--example", "semantic_embeddings", "--bin", "recalldesk-inference-worker", "--features", "onnx-runtime,test-hooks"],
        cwd=WORKSPACE,
        capture_output=True,
        text=True,
        timeout=300,
        check=False,
    )
    require(build.returncode == 0, f"instrumented adapter build failed: {build.stderr[-2000:]}")
    instrumented_fp = fingerprint("test-hooks")
    warmups = [(name, "warmup", 0) for name in profiles]
    measured_specs = [(profiles[index % 3], "measured", index // 3) for index in range(MEASURED)]
    run_result = execute_requests("instrumented", warmups + measured_specs, output, True)
    require(len(run_result["rows"]) == WARMUPS + MEASURED, "wrong total instrumented request count")
    require([sum(row["profile"] == name and row["phase"] == "measured" for row in run_result["rows"]) for name in profiles] == [5, 5, 5], "profiles are not evenly distributed")

    # Matched warmups are one observation per fixed input profile. The small
    # sample is a rough instrumentation overhead estimate only.
    baseline_by_profile = {row["profile"]: row for row in baseline["rows"]}
    warmup_by_profile = {row["profile"]: row for row in run_result["rows"] if row["phase"] == "warmup"}
    overhead = {}
    for name in profiles:
        base_ms = baseline_by_profile[name]["end_to_end_ns"] / 1e6
        timed_ms = warmup_by_profile[name]["end_to_end_ns"] / 1e6
        overhead[name] = {
            "uninstrumented_ms": base_ms,
            "instrumented_ms": timed_ms,
            "delta_ms": timed_ms - base_ms,
            "delta_percent": ((timed_ms / base_ms) - 1) * 100 if base_ms else None,
        }

    profile_summary = aggregate(run_result["rows"])
    security = security_probe(output)
    fingerprint_record = {
        "schema_version": FINGERPRINT_SCHEMA,
        "workload": {
            "version": d3.WORKLOAD_VERSION,
            "profiles": [{"name": name, "tokens": tokens} for name, tokens in d3.PROFILES],
            "warmups_total": WARMUPS,
            "measured_total": MEASURED,
            "measured_per_profile": 5,
            "text_template": "D.3 repeated ASCII 'the'; special tokens yield exact target count",
        },
        "uninstrumented": baseline_fp,
        "instrumented": instrumented_fp,
    }
    fingerprint_bytes = canonical(fingerprint_record)
    (output / "fingerprint.json").write_bytes(fingerprint_bytes)
    measurements = baseline["rows"] + run_result["rows"]
    with (output / "raw_measurements.jsonl").open("xb") as stream:
        for row in measurements:
            stream.write(canonical(row))
    summary = {
        "schema_version": OUT_SCHEMA,
        "fingerprint_sha256": bench.checksum(fingerprint_bytes),
        "warmup_count": WARMUPS,
        "measured_count": MEASURED,
        "successful_instrumented_requests": WARMUPS + MEASURED,
        "timing_records_per_instrumented_request": 21,
        "timing_record_count": sum(1 for row in run_result["rows"] if "timing" in row) * 21,
        "timings": profile_summary,
        "instrumentation_overhead_matched_warmups": overhead,
        "baseline": {
            "request_count": len(baseline["rows"]),
            "adapter_startup_ms": baseline["adapter_startup_ms"],
            "memory": baseline["memory"],
            "parent_sampled_worker_working_set_peaks_bytes": baseline["parent_sampled_worker_working_set_peaks_bytes"],
        },
        "instrumented": {
            "adapter_startup_ms": run_result["adapter_startup_ms"],
            "memory": run_result["memory"],
            "parent_sampled_worker_working_set_peaks_bytes": run_result["parent_sampled_worker_working_set_peaks_bytes"],
            "worker_exits_confirmed": all(row["worker_exit_confirmed"] for row in run_result["rows"]),
            "staging_removed_each_request": all(row["staging_removed_after_request"] for row in run_result["rows"]),
            "final_resource_ledger_zero": run_result["final_ledger_zero"],
        },
        "security_probe": security,
        "host": d3.host_facts(),
        "limitations": [
            "15 measured requests overall means five samples per token profile; nearest-rank p95 equals the maximum for both pooled and per-profile samples and is highly uncertain.",
            "Matched instrumentation overhead uses only one request per profile on each build; it is descriptive, not a controlled estimate.",
            "Parent IPC is a wall span containing all worker phases. Worker phase times are decomposed within IPC and are not added again to end-to-end attribution.",
            "Parent cleanup includes shutdown, ACL revocation and staging deletion as one measured interval; sub-operation durations are not separately observable at this API boundary.",
            "ORT Session.run is measured as a whole. Per-operator model computation cannot be separated from ORT dispatch/API overhead.",
            "Memory is sampled at 10 ms plus worker-reported peak working set; brief peaks may be missed, and ledger reservations are not RSS.",
            "Fixed input tensors are padded to 128 positions. The 8/64/128 active-token inputs all execute the same fixed sequence shape.",
        ],
    }
    (output / "summary.json").write_bytes(canonical(summary))
    checksum_map = {}
    for path in sorted(item for item in output.iterdir() if item.is_file() and item.name != "checksums.json"):
        checksum_map[path.name] = bench.checksum(path.read_bytes())
    (output / "checksums.json").write_bytes(canonical({"schema_version": "rd-minilm-phase-profile-checksums-v1", "files_sha256": checksum_map}))
    print(json.dumps({"output": str(output), "summary": summary}, indent=2))


if __name__ == "__main__":
    try:
        run()
    except (bench.BenchmarkError, OSError, ValueError, KeyError, TypeError) as error:
        raise SystemExit(f"phase benchmark error: {error}") from error

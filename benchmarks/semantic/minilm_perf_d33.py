"""Contained MiniLM performance benchmark; no retrieval or personal data."""

import json
import math
from pathlib import Path
import platform
import re
import subprocess
import sys
import threading
import time

import psutil

import benchmark as bench
import minilm_quality as quality


WORKSPACE = bench.ROOT.parents[1]
RESULTS = bench.ROOT / "results" / "minilm-perf-m6b3d3"
MODEL = WORKSPACE / "target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2"
WORKER = WORKSPACE / "target/debug/recalldesk-inference-worker.exe"
ADAPTER = WORKSPACE / "target/debug/examples/semantic_embeddings.exe"
D3B = bench.ROOT / "results" / "minilm-d22d3b-acceptance"
RUNS = 30
WARMUPS = 3
SAMPLE_INTERVAL_MS = 20
WORKLOAD_VERSION = "rd-minilm-contained-perf-workload-v1"
WORKLOAD_SEED = None
PROFILES = (("short", 8), ("medium", 64), ("near_limit", 128))
CHUNK_COUNTS = (1_000, 10_000, 100_000)
WORKER_MEMORY_BUDGET = 256 * 1024 * 1024
ENGLISH_PACKAGE_BUDGET = 160 * 1024 * 1024
COLD_START_BUDGET_MS = 5_000
WARM_QUERY_BUDGET_MS = 250
WORKER_TESTS = (
    "acquired_minilm_executes_contained_cpu_session",
    "acquired_minilm_verified_read_barrier_is_live_and_supervised",
)


def require(condition, message):
    if not condition:
        raise bench.BenchmarkError(message)


def synthetic_text(target_tokens):
    if target_tokens not in {count for _, count in PROFILES}:
        raise bench.BenchmarkError("unsupported synthetic token target")
    return ("the " * (target_tokens - 2)).rstrip()


def percentile(values, fraction):
    if not values or not 0 < fraction <= 1:
        raise bench.BenchmarkError(
            "percentile requires samples and a fraction in (0, 1]"
        )
    ordered = sorted(values)
    return ordered[max(0, math.ceil(fraction * len(ordered)) - 1)]


def estimate_chunk_cost(count, mean_latency_ms, mean_cpu_seconds):
    if count <= 0 or mean_latency_ms < 0 or mean_cpu_seconds < 0:
        raise bench.BenchmarkError("invalid cost estimate input")
    wall_seconds = count * mean_latency_ms / 1000
    cpu_hours = count * mean_cpu_seconds / 3600
    return {
        "chunks": count,
        "estimated_wall_seconds": wall_seconds,
        "estimated_wall_hours": wall_seconds / 3600,
        "estimated_cpu_hours": cpu_hours,
        "basis": "linear extrapolation from sequential fresh-worker measurements",
    }


def host_facts():
    frequency = psutil.cpu_freq()
    power = subprocess.run(
        ["powercfg.exe", "/getactivescheme"],
        capture_output=True,
        check=True,
        text=True,
    )
    return {
        "platform": platform.platform(),
        "python": platform.python_version(),
        "psutil": psutil.__version__,
        "processor": platform.processor(),
        "logical_cpu_count": psutil.cpu_count(),
        "cpu_frequency_mhz": None if frequency is None else frequency.current,
        "memory_total_bytes": psutil.virtual_memory().total,
        "active_power_scheme": power.stdout.strip(),
        "gpu_execution": False,
    }


def worker_test_binary():
    candidates = list(
        (WORKSPACE / "target/debug/build/recalldesk-inference").glob(
            "*/out/worker-*.exe"
        )
    )
    require(candidates, "compiled contained-worker integration test is missing")
    return max(candidates, key=lambda path: path.stat().st_mtime_ns)


def verify_fingerprints():
    require(
        sys.platform == "win32", "this benchmark requires the pinned Windows worker"
    )
    d3b = bench.load(D3B / "summary.json")
    expected = d3b["engine"]["artifacts_sha256"]
    model_manifest_path = WORKSPACE / "docs/minilm-manifest.json"
    runtime_manifest_path = WORKSPACE / "docs/onnxruntime-1.31.0-win-x64-cpu.json"
    model_manifest_bytes = model_manifest_path.read_bytes()
    runtime_manifest_bytes = runtime_manifest_path.read_bytes()
    model_manifest = bench.load(model_manifest_path)
    runtime_manifest = bench.load(runtime_manifest_path)
    actual = {
        "model_tokenizer_manifest": bench.checksum(model_manifest_bytes),
        "runtime_manifest": bench.checksum(runtime_manifest_bytes),
        "worker_binary": bench.checksum(WORKER.read_bytes()),
        "adapter_binary": bench.checksum(ADAPTER.read_bytes()),
    }
    require(
        all(
            actual[key] == expected[key]
            for key in (
                "model_tokenizer_manifest",
                "runtime_manifest",
                "adapter_binary",
            )
        ),
        "pinned D.3.B model/runtime/adapter fingerprint mismatch",
    )
    test_binary = worker_test_binary()
    test_binary_sha256 = bench.checksum(test_binary.read_bytes())
    require(bool(actual["worker_binary"]), "measurement worker fingerprint missing")
    require(bool(test_binary_sha256), "worker test binary fingerprint missing")
    require(
        bench.checksum((bench.ROOT / "minilm_quality.py").read_bytes())
        == d3b["rankings"]["implementation_sha256"]["minilm_quality"],
        "pinned adapter-driver source fingerprint mismatch",
    )
    for artifact in model_manifest["artifacts"]:
        path = MODEL / artifact["path"]
        data = path.read_bytes()
        require(
            len(data) == artifact["byte_len"]
            and bench.checksum(data) == artifact["sha256"],
            f"pinned model artifact mismatch: {artifact['path']}",
        )
    for artifact in runtime_manifest["runtime"]["artifacts"]:
        path = WORKSPACE / Path(artifact["local_path"])
        data = path.read_bytes()
        require(
            len(data) == artifact["size_bytes"]
            and bench.checksum(data) == artifact["sha256"],
            f"pinned runtime artifact mismatch: {artifact['role']}",
        )
    source_paths = {
        "quality_driver": bench.ROOT / "minilm_quality.py",
        "contained_adapter_source": WORKSPACE
        / "crates/recalldesk-inference/examples/semantic_embeddings.rs",
        "worker_source": WORKSPACE / "crates/recalldesk-inference/src/worker.rs",
        "worker_test_source": WORKSPACE / "crates/recalldesk-inference/tests/worker.rs",
        "performance_driver": Path(__file__),
    }
    sources = {
        key: bench.checksum(path.read_bytes()) for key, path in source_paths.items()
    }
    return {
        "accepted_d3b_artifacts_sha256": expected,
        "measurement_artifacts_sha256": actual,
        "worker_binary_matches_d3b": actual["worker_binary"]
        == expected["worker_binary"],
        "worker_binary_features": ["debug", "onnx-runtime", "test-hooks"],
        "worker_test_binary_sha256": test_binary_sha256,
        "source_sha256": sources,
        "model_revision": model_manifest["identity"]["immutable_revision"],
        "model_artifacts": [
            {
                "path": artifact["path"],
                "size_bytes": artifact["byte_len"],
                "sha256": artifact["sha256"],
            }
            for artifact in model_manifest["artifacts"]
        ],
        "runtime_version": runtime_manifest["runtime"]["version"],
        "runtime_artifacts": [
            {
                "role": artifact["role"],
                "size_bytes": artifact["size_bytes"],
                "sha256": artifact["sha256"],
            }
            for artifact in runtime_manifest["runtime"]["artifacts"]
        ],
        "d3b_summary_sha256": bench.checksum((D3B / "summary.json").read_bytes()),
    }


class ProcessSampler:
    """Sample process-tree RSS/CPU and owned staging-directory metadata."""

    def __init__(self, pid, stage_root):
        self.pid = pid
        self.stage_root = stage_root
        self.stop = threading.Event()
        self.lock = threading.Lock()
        self.peak_adapter_rss = 0
        self.peak_worker_rss = 0
        self.peak_child_rss = 0
        self.peak_total_rss = 0
        self.max_active_workers = 0
        self.samples = 0
        self.process_errors = 0
        self.stage_errors = 0
        self.cpu_by_process = {}
        self.stages = {}
        self.started_at = time.monotonic()
        self.thread = threading.Thread(target=self._run, daemon=True)

    def start(self):
        self.sample_once()
        self.thread.start()

    def _record_cpu(self, process):
        try:
            identity = (process.pid, process.create_time())
            times = process.cpu_times()
            used = times.user + times.system
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            self.process_errors += 1
            return
        with self.lock:
            previous = self.cpu_by_process.get(identity, 0)
            self.cpu_by_process[identity] = max(previous, used)

    def _sample_stages(self, now):
        present = set()
        for path in self.stage_root.glob("recalldesk-minilm-package-*"):
            if not path.is_dir():
                continue
            key = str(path)
            present.add(key)
            size = 0
            try:
                for item in path.rglob("*"):
                    if item.is_file():
                        size += item.stat().st_size
            except OSError:
                self.stage_errors += 1
            record = self.stages.setdefault(
                key,
                {
                    "first_seen": now,
                    "last_seen": now,
                    "removed_at": None,
                    "peak_bytes": 0,
                    "samples": 0,
                },
            )
            record["last_seen"] = now
            record["peak_bytes"] = max(record["peak_bytes"], size)
            record["samples"] += 1
        for key, record in self.stages.items():
            if key not in present and record["removed_at"] is None:
                record["removed_at"] = now

    def sample_once(self):
        now = time.monotonic()
        try:
            parent = psutil.Process(self.pid)
            adapter_rss = parent.memory_info().rss
            children = parent.children(recursive=True)
            child_rss = 0
            worker_rss = 0
            active_workers = 0
            self._record_cpu(parent)
            for child in children:
                try:
                    rss = child.memory_info().rss
                    name = child.name().casefold()
                except (psutil.NoSuchProcess, psutil.AccessDenied):
                    self.process_errors += 1
                    continue
                child_rss += rss
                self._record_cpu(child)
                if name.startswith("recalldesk-inference-worker"):
                    worker_rss += rss
                    active_workers += 1
            self.peak_adapter_rss = max(self.peak_adapter_rss, adapter_rss)
            self.peak_worker_rss = max(self.peak_worker_rss, worker_rss)
            self.peak_child_rss = max(self.peak_child_rss, child_rss)
            self.peak_total_rss = max(self.peak_total_rss, adapter_rss + child_rss)
            self.max_active_workers = max(self.max_active_workers, active_workers)
            self.samples += 1
        except (psutil.NoSuchProcess, psutil.AccessDenied):
            self.process_errors += 1
        self._sample_stages(now)

    def _run(self):
        while not self.stop.is_set():
            self.sample_once()
            self.stop.wait(SAMPLE_INTERVAL_MS / 1000)

    def cpu_seconds(self):
        with self.lock:
            return sum(self.cpu_by_process.values())

    def close(self):
        self.stop.set()
        self.thread.join(timeout=2)
        require(not self.thread.is_alive(), "process sampler did not stop")
        self.sample_once()
        wall_seconds = time.monotonic() - self.started_at
        cpu_seconds = self.cpu_seconds()
        stages = []
        for path, record in sorted(self.stages.items()):
            end = record["removed_at"] or record["last_seen"]
            stages.append(
                {
                    "path": path,
                    "peak_staged_bytes": record["peak_bytes"],
                    "observed_residency_ms": max(
                        0, (end - record["first_seen"]) * 1000
                    ),
                    "samples": record["samples"],
                    "removed": record["removed_at"] is not None,
                }
            )
        return {
            "interval_ms": SAMPLE_INTERVAL_MS,
            "samples": self.samples,
            "process_sample_errors": self.process_errors,
            "staging_stat_errors": self.stage_errors,
            "observed_peak_adapter_rss_bytes": self.peak_adapter_rss,
            "observed_peak_worker_rss_bytes": self.peak_worker_rss,
            "observed_peak_child_rss_bytes": self.peak_child_rss,
            "observed_peak_process_tree_rss_bytes": self.peak_total_rss,
            "maximum_active_contained_workers": self.max_active_workers,
            "sampled_wall_seconds": wall_seconds,
            "sampled_process_tree_cpu_seconds": cpu_seconds,
            "sampled_process_tree_cpu_percent": cpu_seconds / wall_seconds * 100,
            "staged_package_observations": stages,
        }


def cache_identity(fingerprints, profile, run_index, text):
    return {
        "schema_version": "rd-minilm-perf-cache-v1",
        "engine_fingerprints": fingerprints["measurement_artifacts_sha256"],
        "workload_version": WORKLOAD_VERSION,
        "profile": profile,
        "run_index": run_index,
        "input_sha256": bench.checksum(text.encode("utf-8")),
    }


def run_probe(test_name, log_path):
    command = [
        str(worker_test_binary()),
        test_name,
        "--ignored",
        "--nocapture",
    ]
    result = subprocess.run(
        command,
        cwd=WORKSPACE,
        capture_output=True,
        check=False,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=240,
    )
    output = result.stdout + result.stderr
    log_path.write_text(output, encoding="utf-8", newline="\n")
    require(result.returncode == 0, f"contained worker probe failed: {test_name}")
    return output


def run(output=RESULTS):
    fingerprints = verify_fingerprints()
    require(not output.exists(), f"refusing to overwrite existing results: {output}")
    stage_root = WORKSPACE / "target/debug"
    preexisting_stages = list(stage_root.glob("recalldesk-minilm-package-*"))
    require(not preexisting_stages, "pre-existing MiniLM staging directory; stop")
    output.mkdir(parents=True)
    cache_dir = output / "cache"
    cache_dir.mkdir()
    fingerprint_bytes = bench.canonical(
        {
            "schema_version": "rd-minilm-perf-m6b3d3-fingerprint-v1",
            "fingerprints": fingerprints,
            "workload": {
                "version": WORKLOAD_VERSION,
                "seed": WORKLOAD_SEED,
                "profiles": [
                    {"name": name, "target_tokens": count} for name, count in PROFILES
                ],
                "warmups_per_profile": WARMUPS,
                "timed_runs_per_profile": RUNS,
            },
        }
    )
    (output / "fingerprint.json").write_bytes(fingerprint_bytes)
    marker = {
        "schema_version": "rd-minilm-perf-m6b3d3-v1",
        "fingerprint_sha256": bench.checksum(fingerprint_bytes),
    }
    (output / "marker.json").write_bytes(bench.canonical(marker))
    stage_before = {str(path) for path in preexisting_stages}
    adapter_log = output / "adapter.log"
    records = []
    preflight = {}
    adapter_started = time.perf_counter()
    with adapter_log.open("wb", buffering=0) as log:
        adapter = quality.Adapter(log)
        adapter_initialization_ms = (time.perf_counter() - adapter_started) * 1000
        sampler = ProcessSampler(adapter.process.pid, stage_root)
        sampler.start()
        try:
            texts = {name: synthetic_text(count) for name, count in PROFILES}
            for name, count in PROFILES:
                status, tokens, _ = adapter.request(b"P", texts[name])
                require(
                    status == "preflight" and tokens == count,
                    f"tokenizer preflight mismatch for {name}: {status}/{tokens}",
                )
                preflight[name] = tokens
            timed_started = None
            first_request_ms = None
            for phase, repeat_count in (("warmup", WARMUPS), ("measured", RUNS)):
                if phase == "measured":
                    timed_started = time.perf_counter()
                for name, target_tokens in PROFILES:
                    for index in range(repeat_count):
                        before_cpu = sampler.cpu_seconds()
                        started = time.perf_counter()
                        status, tokens, values = adapter.request(b"E", texts[name])
                        elapsed_ms = (time.perf_counter() - started) * 1000
                        if first_request_ms is None:
                            first_request_ms = elapsed_ms
                        require(
                            status == "ok" and tokens == preflight[name],
                            f"inference/token count mismatch for {name}/{index}",
                        )
                        quality.validate_vector(values)
                        norm = math.sqrt(math.fsum(value * value for value in values))
                        children = psutil.Process(adapter.process.pid).children(
                            recursive=True
                        )
                        require(
                            not children, "contained worker exit/cleanup unconfirmed"
                        )
                        record = {
                            "phase": phase,
                            "profile": name,
                            "run_index": index,
                            "target_tokens": target_tokens,
                            "token_count": tokens,
                            "latency_ms": elapsed_ms,
                            "cpu_seconds_sampled": max(
                                0, sampler.cpu_seconds() - before_cpu
                            ),
                            "embedding_dimensions": len(values),
                            "embedding_norm": norm,
                            "worker_exit_confirmed": True,
                        }
                        if phase == "measured":
                            identity = cache_identity(
                                fingerprints, name, index, texts[name]
                            )
                            path = cache_dir / (
                                bench.checksum(bench.canonical(identity)) + ".json"
                            )
                            quality.write_cache(path, identity, tokens, values)
                            record["cache_identity_sha256"] = bench.checksum(
                                bench.canonical(identity)
                            )
                            record["cache_path"] = str(path.relative_to(output))
                        records.append(record)
            timed_wall_seconds = time.perf_counter() - timed_started
            memory = sampler.close()
            adapter.close()
        finally:
            if adapter.process.poll() is None:
                adapter.close()
            if sampler.thread.is_alive():
                sampler.close()
    require(adapter.process.returncode == 0, "benchmark adapter did not exit cleanly")
    require(
        {str(path) for path in stage_root.glob("recalldesk-minilm-package-*")}
        == stage_before,
        "staging cleanup did not restore the initial state",
    )
    worker_peaks = [
        int(value)
        for value in re.findall(
            r"MiniLM contained worker sampled peak working set=(\d+) bytes",
            adapter_log.read_text(encoding="utf-8", errors="replace"),
        )
    ]
    inference_records = [record for record in records]
    require(
        len(worker_peaks) == len(inference_records),
        f"worker peak sample count mismatch: {len(worker_peaks)}/{len(inference_records)}",
    )
    for record, peak in zip(inference_records, worker_peaks):
        record["worker_sampled_peak_working_set_bytes"] = peak
    require(memory["samples"] > 0, "no process-tree memory samples captured")
    require(
        len(memory["staged_package_observations"]) == len(inference_records)
        and all(stage["removed"] for stage in memory["staged_package_observations"]),
        "staging sampler missed a package or cleanup",
    )
    raw_path = output / "measurements.jsonl"
    raw_path.write_bytes(bench.jsonl(records))

    cache_started = time.perf_counter()
    cache_hits = 0
    for record in records:
        if record["phase"] != "measured":
            continue
        identity = cache_identity(
            fingerprints,
            record["profile"],
            record["run_index"],
            synthetic_text(record["target_tokens"]),
        )
        cached_path = output / record["cache_path"]
        cached = quality.read_cache(cached_path, identity)
        require(
            cached["token_count"] == record["token_count"],
            "cache-only token count mismatch",
        )
        cache_hits += 1
    cache_only_seconds = time.perf_counter() - cache_started

    summary_by_profile = {}
    for name, target_tokens in PROFILES:
        samples = [
            record
            for record in records
            if record["phase"] == "measured" and record["profile"] == name
        ]
        latencies = [record["latency_ms"] for record in samples]
        cpu_samples = [record["cpu_seconds_sampled"] for record in samples]
        mean_latency = math.fsum(latencies) / len(latencies)
        mean_cpu = math.fsum(cpu_samples) / len(cpu_samples)
        summary_by_profile[name] = {
            "target_tokens": target_tokens,
            "measured_runs": len(samples),
            "mean_latency_ms": mean_latency,
            "p50_latency_ms": percentile(latencies, 0.50),
            "p95_latency_ms": percentile(latencies, 0.95),
            "min_latency_ms": min(latencies),
            "max_latency_ms": max(latencies),
            "mean_sampled_cpu_seconds_per_request": mean_cpu,
            "mean_sampled_cpu_utilization_percent": mean_cpu
            / (mean_latency / 1000)
            * 100,
            "measured_throughput_requests_per_second": len(samples)
            / math.fsum(latencies)
            * 1000,
            "estimated_costs": [
                estimate_chunk_cost(count, mean_latency, mean_cpu)
                for count in CHUNK_COUNTS
            ],
        }
    measured = [record for record in records if record["phase"] == "measured"]
    total_measured_latency = math.fsum(record["latency_ms"] for record in measured)
    max_worker_rss = max(
        record["worker_sampled_peak_working_set_bytes"] for record in records
    )
    package_size = sum(
        artifact["size_bytes"] for artifact in fingerprints["model_artifacts"]
    )
    reservation_log = run_probe(WORKER_TESTS[0], output / "reservation-probe.log")
    reservation_line = next(
        (
            line
            for line in reservation_log.splitlines()
            if line.startswith("RDPERF1\treservation\t")
        ),
        None,
    )
    require(reservation_line is not None, "reservation high-water output missing")
    reservation_match = re.fullmatch(
        r"RDPERF1\treservation\thigh_water_total=(\d+)\tfinal_total=(\d+)\tcategories=(.+)",
        reservation_line,
    )
    require(reservation_match is not None, "reservation output is malformed")
    reservation_high_water = int(reservation_match.group(1))
    reservation_final_total = int(reservation_match.group(2))
    reservation_categories = {}
    for category in reservation_match.group(3).split(","):
        key, separator, value = category.partition("=")
        require(separator and key and value.isdigit(), "invalid reservation category")
        reservation_categories[key] = int(value)
    require(reservation_high_water > 0, "reservation high-water was not observed")
    require(reservation_final_total == 0, "resource ledger did not return to zero")
    cancellation_log = run_probe(WORKER_TESTS[1], output / "cancellation-probe.log")
    cancellation_result_match = re.search(
        r"RDPERF1\tcancel_to_result_ms=([0-9.]+)", cancellation_log
    )
    cancellation_cleanup_match = re.search(
        r"RDPERF1\tcancel_to_confirmed_cleanup_ms=([0-9.]+)", cancellation_log
    )
    require(
        cancellation_result_match is not None
        and cancellation_cleanup_match is not None,
        "cancellation/cleanup timing output missing",
    )
    final_fingerprints = verify_fingerprints()
    require(final_fingerprints == fingerprints, "pinned artifacts changed during run")
    summary = {
        "schema_version": "rd-minilm-perf-m6b3d3-v1",
        "result_fingerprint_sha256": bench.checksum(fingerprint_bytes),
        "configuration": {
            "execution": "sequential; one actual contained worker per inference",
            "batch_size": 1,
            "gpu": False,
            "cache_during_timing": False,
            "warmups_per_profile": WARMUPS,
            "timed_runs_per_profile": RUNS,
            "deadline_seconds": 60,
            "normalization": "parent-validated L2-normalized 384-float result",
            "truncation": "preflight token count must equal inference count; reject above 128",
        },
        "host": host_facts(),
        "fingerprints": fingerprints,
        "initialization": {
            "adapter_startup_to_ready_ms": adapter_initialization_ms,
            "first_fresh_worker_request_ms": first_request_ms,
            "first_request_is_cold_start_proxy": True,
            "cold_start_is_not_model_load_only": True,
        },
        "workload": {
            "version": WORKLOAD_VERSION,
            "seed": WORKLOAD_SEED,
            "text_generation": "ASCII 'the' repeated target_tokens-2 times; tokenizer adds two special tokens",
            "preflight_token_counts": preflight,
            "truncation_detected": False,
            "inference_count": len(records),
            "cache_hits_during_inference": 0,
            "cache_invalid_during_inference": 0,
            "measured_run_count": len(measured),
            "profiles": summary_by_profile,
        },
        "timing": {
            "measured_window_wall_seconds": timed_wall_seconds,
            "sum_measured_worker_request_ms": total_measured_latency,
            "measured_throughput_requests_per_second": len(measured)
            / timed_wall_seconds,
            "cache_only_resume": {
                "cache_hits": cache_hits,
                "cache_invalid": 0,
                "inference_count": 0,
                "seconds": cache_only_seconds,
            },
        },
        "memory_and_cpu": memory,
        "staging": {
            "observed_package_count": len(memory["staged_package_observations"]),
            "cleanup_confirmed": True,
            "measurement": "sampled directory residency and staged bytes, not pure copy duration",
            "maximum_staged_bytes": max(
                stage["peak_staged_bytes"]
                for stage in memory["staged_package_observations"]
            ),
        },
        "resource_ledger": {
            "probe": "existing acquired MiniLM integration test",
            "reservation_high_water_bytes": reservation_high_water,
            "reservation_category_high_water_bytes": reservation_categories,
            "final_total_bytes": reservation_final_total,
            "final_total_zero": reservation_final_total == 0,
            "per_request_state": "external adapter cannot observe worker-internal ledger",
            "note": "ledger values are reservations, not measured RAM",
        },
        "containment": {
            "worker_peak_samples": len(worker_peaks),
            "worker_sampled_peak_working_set_bytes": max_worker_rss,
            "job_object_worker_memory_limit_bytes": WORKER_MEMORY_BUDGET,
            "worker_exits_confirmed": all(
                record["worker_exit_confirmed"] for record in records
            ),
            "acl_and_staging_cleanup": "Rust integration probe verified ACL revocation before staging removal",
            "cancel_to_result_ms": float(cancellation_result_match.group(1)),
            "cancel_to_confirmed_cleanup_ms": float(
                cancellation_cleanup_match.group(1)
            ),
            "cancellation_probe_log": "cancellation-probe.log",
            "reservation_probe_log": "reservation-probe.log",
        },
        "budgets": {
            "english_package_160_mib": {
                "observed_bytes": package_size,
                "threshold_bytes": ENGLISH_PACKAGE_BUDGET,
                "verdict": "PASS" if package_size <= ENGLISH_PACKAGE_BUDGET else "FAIL",
            },
            "cold_model_load_5_seconds": {
                "observed_first_fresh_worker_request_ms": first_request_ms,
                "threshold_ms": COLD_START_BUDGET_MS,
                "verdict": (
                    "PASS_PROXY"
                    if first_request_ms <= COLD_START_BUDGET_MS
                    else "FAIL_PROXY"
                ),
                "limitation": "one first request after tokenizer preflight is a proxy, not a p95; model-load-only and OS-cold latency are not isolated",
            },
            "warm_embedding_250_ms": {
                "observed_fresh_worker_p95_ms": max(
                    result["p95_latency_ms"] for result in summary_by_profile.values()
                ),
                "threshold_ms": WARM_QUERY_BUDGET_MS,
                "verdict": "NOT_DIRECTLY_MEASURABLE",
                "limitation": "each request creates a fresh worker/session; no warm persistent session exists",
            },
            "fresh_worker_p95_comparison_250_ms": {
                "observed_max_profile_p95_ms": max(
                    result["p95_latency_ms"] for result in summary_by_profile.values()
                ),
                "threshold_ms": WARM_QUERY_BUDGET_MS,
                "verdict": (
                    "PASS"
                    if max(
                        result["p95_latency_ms"]
                        for result in summary_by_profile.values()
                    )
                    <= WARM_QUERY_BUDGET_MS
                    else "FAIL"
                ),
                "limitation": "conservative end-to-end comparison, not the documented warm-session metric",
            },
            "worker_256_mib_sampled_working_set": {
                "observed_peak_bytes": max_worker_rss,
                "threshold_bytes": WORKER_MEMORY_BUDGET,
                "verdict": "PASS" if max_worker_rss <= WORKER_MEMORY_BUDGET else "FAIL",
                "limitation": "sampled working set is not committed memory; Job Object cap remains enforced",
            },
            "one_active_worker": {
                "observed_max": memory["maximum_active_contained_workers"],
                "threshold": 1,
                "verdict": (
                    "PASS"
                    if memory["maximum_active_contained_workers"] <= 1
                    else "FAIL"
                ),
            },
        },
        "limitations": [
            "Synthetic repeated-word inputs do not represent real document chunks or user queries.",
            "Every request starts a new contained worker and ORT session; warm persistent-session latency is not measured.",
            "Initialization and end-to-end worker timings cannot isolate model-session construction from staging, launch, IPC, inference, and cleanup.",
            "RSS/CPU/staging measurements are sampled and may miss brief peaks; process sampling includes observer overhead.",
            "Chunk cost figures are linear extrapolations from 30 sequential batch-size-one measurements per profile; no batching or amortized startup is assumed.",
            "This performance run does not rerun or alter retrieval-quality evaluation, frozen fixtures, rankings, or thresholds.",
        ],
    }
    if not fingerprints["worker_binary_matches_d3b"]:
        summary["limitations"].append(
            "The D.3.B worker executable hash differs from the locally rebuilt debug/test-hooks worker used for this run; both exact hashes and the measurement source fingerprints are recorded, so these measurements are not attributed to the accepted D.3.B binary."
        )
    (output / "summary.json").write_bytes(bench.canonical(summary))
    files = {}
    for path in sorted(item for item in output.rglob("*") if item.is_file()):
        if path.name != "checksums.json":
            files[str(path.relative_to(output))] = bench.checksum(path.read_bytes())
    (output / "checksums.json").write_bytes(
        bench.canonical(
            {
                "schema_version": "rd-minilm-perf-m6b3d3-checksums-v1",
                "files_sha256": files,
            }
        )
    )
    print(json.dumps({"output": str(output), "summary": summary}, indent=2))


if __name__ == "__main__":
    run()

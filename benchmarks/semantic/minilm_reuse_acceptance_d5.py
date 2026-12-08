"""Fingerprint and aggregate compatible D.4.B.3 runs for D.5 acceptance."""

import argparse
import hashlib
import json
import math
from pathlib import Path
import statistics

import benchmark as bench


ROOT = Path(__file__).resolve().parent
REPO = ROOT.parents[1]
PROFILE_TOKENS = (8, 64, 128)
MODES = ("uninstrumented", "instrumented")
MIN_RUNS = 3
MIN_SAMPLES_PER_PROFILE = 100
WARMUPS_PER_RUN = 9
MEASURED_PER_RUN = 90
SESSION_LIMIT = 32
RUN_SCHEMA = "rd-minilm-reuse-validation-m6b3d4b3-v1"
FINGERPRINT_SCHEMA = "rd-minilm-reuse-validation-fingerprint-v1"
ACCEPTANCE_FINGERPRINT_SCHEMA = "rd-minilm-reuse-acceptance-d5-fingerprint-v1"
ACCEPTANCE_SCHEMA = "rd-minilm-reuse-acceptance-d5-v1"
CHECKSUM_SCHEMA = "rd-minilm-reuse-acceptance-d5-checksums-v1"

DEFAULT_RUNS = (
    ROOT / "results" / "minilm-reuse-validation-m6b3d4b3-final",
    ROOT / "results" / "minilm-reuse-validation-m6b3d5-run2",
    ROOT / "results" / "minilm-reuse-validation-m6b3d5-run3",
    ROOT / "results" / "minilm-reuse-validation-m6b3d5-run4",
)
DEFAULT_OUTPUT = ROOT / "results" / "minilm-reuse-acceptance-m6b3d5-final-verified"


class AcceptanceError(ValueError):
    """Evidence does not satisfy the frozen validation or sampling protocol."""


def require(condition, message):
    if not condition:
        raise AcceptanceError(message)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def json_file(path):
    try:
        return bench.load(path)
    except (OSError, ValueError) as error:
        raise AcceptanceError(f"cannot load {path}: {error}") from error


def relative_path(path):
    try:
        return str(Path(path).resolve().relative_to(REPO.resolve()))
    except ValueError:
        return str(Path(path).resolve())


def latency_stats_ns(samples):
    require(bool(samples), "latency statistics require samples")
    values = sorted(value / 1e6 for value in samples)
    p95_index = math.ceil(0.95 * len(values)) - 1
    return {
        "count": len(values),
        "p50_ms": statistics.median(values),
        "p95_ms_nearest_rank": values[p95_index],
        "maximum_ms": values[-1],
        "minimum_ms": values[0],
        "mean_ms": math.fsum(values) / len(values),
        "p95_note": (
            "nearest-rank p95 is the observed maximum; tail estimate is uncertain"
            if p95_index == len(values) - 1
            else "nearest-rank p95 from the observed sample"
        ),
    }


def response_ns(row):
    elapsed = row["end_to_end_ns"]
    recycle_cleanup = row["cleanup_in_request_ns"]
    require(0 <= recycle_cleanup <= elapsed, "invalid saved request timing")
    return elapsed - recycle_cleanup


def verify_sampling(run_counts, minimum_runs=MIN_RUNS, minimum_per_profile=MIN_SAMPLES_PER_PROFILE):
    require(len(run_counts) >= minimum_runs, f"at least {minimum_runs} runs are required")
    totals = {mode: {tokens: 0 for tokens in PROFILE_TOKENS} for mode in MODES}
    for run in run_counts:
        require(run["warmups_per_mode"] >= 3, "each run must have at least three warmups")
        for mode in MODES:
            profile_counts = run["measured_per_profile_per_mode"][mode]
            for tokens in PROFILE_TOKENS:
                count = profile_counts[tokens]
                require(count > 0, "every run must measure every profile")
                totals[mode][tokens] += count
    for mode in MODES:
        for tokens in PROFILE_TOKENS:
            require(
                totals[mode][tokens] >= minimum_per_profile,
                f"{mode} {tokens}-token profile has {totals[mode][tokens]} samples; "
                f"{minimum_per_profile} required",
            )
    return totals


def _validate_fingerprint(fingerprint):
    require(fingerprint["schema_version"] == FINGERPRINT_SCHEMA, "unexpected run fingerprint schema")
    workload = fingerprint["workload"]
    require(workload["warmups_per_mode"] >= 3, "run has fewer than three warmups")
    require(workload["measured_requests_per_mode"] == MEASURED_PER_RUN, "run measurement count changed")
    require(
        workload["measured_per_profile_per_mode"] == MEASURED_PER_RUN // len(PROFILE_TOKENS),
        "run profile distribution changed",
    )
    require(workload["profiles_active_tokens"] == list(PROFILE_TOKENS), "run profiles changed")
    require(workload["worker_request_limit"] == SESSION_LIMIT, "worker session limit changed")
    require(workload["expected_sessions_per_mode"] == 4, "run session count changed")
    require(workload["modes"] == list(MODES), "run modes changed")
    require(
        workload["sequence"]
        == "nine cyclic warmups followed by ninety cyclic measured requests; "
        "one fresh session per 32 requests; final session has three requests",
        "run request ordering or recycle sequence changed",
    )
    require(
        workload["text_policy"] == "synthetic token IDs only; fixed 128-position tensor; no retrieval or user data",
        "run input policy changed",
    )


def load_run_bundle(path):
    root = Path(path).resolve()
    require(root.is_dir(), f"run bundle does not exist: {root}")
    checksums_path = root / "checksums.json"
    checksum_manifest = json_file(checksums_path)
    require(checksum_manifest["schema_version"] == "rd-minilm-reuse-validation-checksums-v1", "unexpected run checksum schema")
    for name, expected in checksum_manifest["files_sha256"].items():
        file_path = root / name
        require(file_path.is_file(), f"missing checksummed run file: {file_path}")
        require(sha256(file_path.read_bytes()) == expected, f"checksum mismatch: {file_path}")

    fingerprint_path = root / "fingerprint.json"
    raw_path = root / "raw_measurements.jsonl"
    summary_path = root / "summary.json"
    fingerprint_bytes = fingerprint_path.read_bytes()
    raw_bytes = raw_path.read_bytes()
    fingerprint = json_file(fingerprint_path)
    summary = json_file(summary_path)
    fingerprint_sha256 = sha256(fingerprint_bytes)
    require(summary["schema_version"] == RUN_SCHEMA, "unexpected D.4.B.3 summary schema")
    require(summary["fingerprint_sha256"] == fingerprint_sha256, "summary/fingerprint mismatch")
    require(summary["raw_measurements_sha256"] == sha256(raw_bytes), "summary/raw measurement mismatch")
    _validate_fingerprint(fingerprint)

    rows = [json.loads(line) for line in raw_bytes.splitlines() if line]
    require(bool(rows), "run has no raw measurement rows")
    require(
        all(row.get("fingerprint_sha256") == fingerprint_sha256 for row in rows),
        "raw row is not bound to the run fingerprint",
    )
    requests = [row for row in rows if "phase" in row]
    sessions = [row for row in rows if row.get("record_type") == "session"]
    resources = [row for row in rows if row.get("record_type") == "host_resources"]
    parity = [row for row in rows if row.get("record_type") == "fresh_worker_parity"]
    require(len(requests) == 2 * (WARMUPS_PER_RUN + MEASURED_PER_RUN), "raw request count mismatch")
    require(len(sessions) == 8, "raw session count mismatch")
    require({row["mode"] for row in resources} == set(MODES), "resource samples are incomplete")
    require(len(parity) == len(PROFILE_TOKENS), "fresh-worker parity evidence is incomplete")

    per_profile = {mode: {tokens: 0 for tokens in PROFILE_TOKENS} for mode in MODES}
    for mode in MODES:
        selected = [row for row in requests if row["mode"] == mode]
        require(sum(row["phase"] == "warmup" for row in selected) == WARMUPS_PER_RUN, "run warmup count mismatch")
        measured = [row for row in selected if row["phase"] == "measured"]
        require(len(measured) == MEASURED_PER_RUN, "run measured request count mismatch")
        for row in measured:
            require(row["target_tokens"] in PROFILE_TOKENS, "unexpected measured token profile")
            per_profile[mode][row["target_tokens"]] += 1
        require(set(per_profile[mode].values()) == {MEASURED_PER_RUN // len(PROFILE_TOKENS)}, "run profile split is uneven")

        mode_sessions = sorted(
            (row for row in sessions if row["mode"] == mode),
            key=lambda row: row["session_index"],
        )
        require([row["request_count"] for row in mode_sessions] == [32, 32, 32, 3], "worker recycle boundary changed")
        require(
            all(
                row["worker_exit_confirmed"] and row["stage_removed"] and row["ledger_restored"]
                for row in mode_sessions
            ),
            "worker exit, staging cleanup, or ledger restoration was not confirmed",
        )
        require(len({row["worker_pid"] for row in mode_sessions}) == 4, "session worker was not recycled")
        resource = next(row for row in resources if row["mode"] == mode)
        require(resource["session_count"] == 4 and resource["recycle_count"] == 3, "resource lifecycle count mismatch")
        require(
            resource["ledger_final_total_bytes"] == summary["host"]["model_size_bytes"],
            "mode ledger did not return to its retained-package baseline",
        )

    require(
        all(
            row["fresh_embedding_sha256"] == row["reusable_embedding_sha256"]
            and row["maximum_absolute_difference"] <= 1e-5
            for row in parity
        ),
        "fresh-worker embedding parity failed",
    )
    cleanup = summary["containment_and_cleanup"]
    require(
        cleanup["worker_exit_confirmed_for_every_session"]
        and cleanup["staging_removed_for_every_session"]
        and cleanup["ledger_restored_after_every_session"]
        and cleanup["postrun_staging_matches_preexisting"]
        and cleanup["final_package_ledger_zero"],
        "summary containment/cleanup evidence failed",
    )
    require(
        summary["embedding_parity"]["matched_uninstrumented_and_instrumented_digests"]
        and summary["embedding_parity"]["maximum_absolute_difference"] <= 1e-5,
        "summary embedding parity failed",
    )
    return {
        "path": root,
        "run_id": root.name,
        "fingerprint": fingerprint,
        "fingerprint_sha256": fingerprint_sha256,
        "checksums_sha256": sha256(checksums_path.read_bytes()),
        "checksums": checksum_manifest["files_sha256"],
        "summary": summary,
        "requests": requests,
        "sessions": sessions,
        "resources": {row["mode"]: row for row in resources},
        "parity": parity,
        "measured_per_profile_per_mode": per_profile,
        "warmups_per_mode": WARMUPS_PER_RUN,
    }


def _mode_performance(requests, sessions, resources):
    measured = [row for row in requests if row["phase"] == "measured"]
    profile_results = {}
    for tokens in PROFILE_TOKENS:
        group = [row for row in measured if row["target_tokens"] == tokens]
        values = [response_ns(row) for row in group]
        profile_results[str(tokens)] = {
            "warm_latency": latency_stats_ns(values),
            "call_latency_including_recycle_cleanup": latency_stats_ns(
                [row["end_to_end_ns"] for row in group]
            ),
            "measured_throughput_requests_per_second": len(group) * 1e9 / math.fsum(values),
            "sample_count": len(group),
        }

    all_requests_ns = math.fsum(response_ns(row) for row in requests)
    measured_ns = math.fsum(response_ns(row) for row in measured)
    startup_ns = [row["launch_ns"] for row in sessions]
    staging_ns = [row["staging_ns"] for row in sessions]
    cleanup_ns = [row["cleanup_ns"] for row in sessions]
    amortized_ns = all_requests_ns + math.fsum(startup_ns) + math.fsum(cleanup_ns)
    return {
        "warm_profiles": profile_results,
        "warm_only_aggregate_throughput_requests_per_second": len(measured) * 1e9 / measured_ns,
        "amortized_ms_per_measured_request_including_warmups_startup_recycling_and_cleanup": (
            amortized_ns / len(measured) / 1e6
        ),
        "amortized_throughput_requests_per_second": len(measured) * 1e9 / amortized_ns,
        "amortization_components_ms": {
            "request_work_including_warmups": all_requests_ns / 1e6,
            "all_session_launch_to_ready": math.fsum(startup_ns) / 1e6,
            "stage_copy": math.fsum(staging_ns) / 1e6,
            "confirmed_cleanup": math.fsum(cleanup_ns) / 1e6,
        },
        "startup_ms": latency_stats_ns(startup_ns),
        "stage_copy_ms": latency_stats_ns(staging_ns),
        "confirmed_cleanup_ms": latency_stats_ns(cleanup_ns),
        "resource_samples": resources,
        "measured_count": len(measured),
    }


def _evidence_decisions(runs):
    semantic_dir = ROOT / "results" / "minilm-d22d3b-acceptance"
    lexical_dir = ROOT / "results" / "lexical-d22d3c-acceptance-supplemental"
    semantic_summary_path = semantic_dir / "summary.json"
    semantic_eval_path = semantic_dir / "evaluation.json"
    lexical_summary_path = lexical_dir / "summary.json"
    lexical_eval_path = lexical_dir / "improved_fts5_or_v1.evaluation.json"
    tokenizer_path = ROOT / "results" / "minilm-d2-audit-20261207.json"
    reference_path = ROOT / "results" / "minilm-d22a-20261207.json"
    evidence_paths = (
        semantic_summary_path,
        semantic_eval_path,
        lexical_summary_path,
        lexical_eval_path,
        tokenizer_path,
        reference_path,
    )
    evidence_hashes = {
        relative_path(path): sha256(path.read_bytes()) for path in evidence_paths
    }

    semantic = json_file(semantic_summary_path)
    semantic_eval = json_file(semantic_eval_path)
    lexical = json_file(lexical_summary_path)
    lexical_eval = json_file(lexical_eval_path)
    tokenizer = json_file(tokenizer_path)
    reference = json_file(reference_path)
    require(semantic["verdict"]["all_gates_passed"], "frozen V2.1 semantic gates are not all passing")
    require(lexical["official_gate_verdict"]["all_gates_passed"], "official frozen gates diverge in supplemental report")
    require(semantic["selection_sha256"] == lexical["official_selection_sha256"], "supplemental lexical run used a different frozen selection")
    require(semantic["rankings"]["selected"]["run_sha256"] == lexical["official_selected_run_sha256"], "supplemental lexical run used a different semantic ranking")
    require(semantic["dataset"]["dataset_sha256"] == lexical["dataset_sha256"], "retrieval evidence datasets differ")
    require(tokenizer["tokenizer"]["checked"] == 840 and not tokenizer["tokenizer"]["mismatches"], "frozen tokenizer parity evidence failed")
    require(reference["verdict"] == "PASS" and reference["actual_reference_inferences"] == 24, "independent reference embedding parity did not pass")

    exact_semantic = semantic_eval["by"]["acceptance_group"]["exact_identifier"]["metrics"]
    exact_lexical = lexical_eval["by"]["acceptance_group"]["exact_identifier"]["metrics"]
    paraphrase_semantic = semantic_eval["by"]["acceptance_group"]["paraphrase"]["metrics"]
    lexical_advantage = exact_lexical["ndcg_at_10"] - exact_semantic["ndcg_at_10"]
    reference_aggregate = reference["aggregate"]
    d4_run = next(
        (run for run in runs if "security_regression_execution" in run["summary"]),
        None,
    )
    require(d4_run is not None, "no run carries the D.4.B.3 security regression evidence")
    d4 = d4_run["summary"]
    regression = d4.get("security_regression_execution")
    require(regression is not None, "original run lacks its recorded security regression evidence")
    require(regression["production_v1"].startswith("unchanged"), "production v1 changed in the D.4 evidence")

    return {
        "frozen_v21_semantic_retrieval": {
            "verdict": "PASS",
            "selected_system": semantic["selected_system"],
            "all_official_gates_passed": semantic["verdict"]["all_gates_passed"],
            "overall_metrics": semantic["overall"]["metrics"],
            "paraphrase_ndcg_at_10": paraphrase_semantic["ndcg_at_10"],
            "exact_identifier_recall_at_10": exact_semantic["recall_at_10"],
            "exact_identifier_ndcg_at_10": exact_semantic["ndcg_at_10"],
            "official_lexical_comparator": "frozen D.2 literal-AND FTS5/BM25",
            "selection_sha256": semantic["selection_sha256"],
        },
        "supplemental_improved_lexical_comparator": {
            "verdict": "SUPPLEMENTAL_EXACT_IDENTIFIER_GATE_FAILS; official frozen V2.1 verdict unchanged",
            "configuration": lexical["d1_configuration"],
            "exact_identifier_lexical_ndcg_at_10": exact_lexical["ndcg_at_10"],
            "exact_identifier_semantic_ndcg_at_10": exact_semantic["ndcg_at_10"],
            "lexical_exact_identifier_ndcg_advantage": lexical_advantage,
            "maximum_permitted_advantage": 0.02,
            "exact_identifier_lexical_recall_at_10": exact_lexical["recall_at_10"],
            "exact_identifier_semantic_recall_at_10": exact_semantic["recall_at_10"],
            "supplemental_paraphrase_dense_ndcg_at_10": paraphrase_semantic["ndcg_at_10"],
            "tuning_performed": False,
            "official_selection_changed": False,
        },
        "tokenizer_reference_parity": {
            "verdict": "PASS_ON_FROZEN_INPUTS",
            "reference_library": tokenizer["tokenizer"]["library"],
            "reference_library_version": tokenizer["tokenizer"]["version"],
            "frozen_inputs_checked": tokenizer["tokenizer"]["checked"],
            "mismatch_count": len(tokenizer["tokenizer"]["mismatches"]),
            "outside_baseline_probe_count": tokenizer["outside_baseline_tokenizer_probes"]["checked"],
            "outside_baseline_mismatch_count": len(tokenizer["outside_baseline_tokenizer_probes"]["mismatches"]),
        },
        "independent_reference_embedding_parity": {
            "verdict": reference["verdict"],
            "reference_inferences": reference["actual_reference_inferences"],
            "mean_cosine": reference_aggregate["mean_cosine"],
            "minimum_cosine": reference_aggregate["min_cosine"],
            "maximum_absolute_error": reference_aggregate["max_absolute_error"],
            "mean_absolute_error": reference_aggregate["mean_absolute_error"],
            "ranking_order_changes": 0,
            "fp32_quantization_comparison": "NOT_MEASURED",
        },
        "d4b3_reusable_fresh_worker_parity": {
            "verdict": "PASS",
            "maximum_absolute_difference": d4["embedding_parity"]["maximum_absolute_difference"],
            "tolerance": d4["embedding_parity"]["tolerance"],
        },
        "model_package": {
            "verdict": "PASS" if d4["host"]["model_size_bytes"] <= 160 * 1024 * 1024 else "FAIL",
            "exact_bytes": d4["host"]["model_size_bytes"],
            "limit_bytes": 160 * 1024 * 1024,
        },
        "security_regression_source": {
            "verdict": "PASS_RECORDED_D4B3",
            "acquired_model_regressions_passed": regression["acquired_model_ignored_regressions_passed"],
            "full_unit_passed": regression["full_inference_crate_suite"]["unit_passed"],
            "full_worker_integration_passed": regression["full_inference_crate_suite"]["worker_integration_passed"],
            "production_v1": regression["production_v1"],
            "log_sha256": d4_run["checksums"].get("security-regressions.log"),
        },
        "source_evidence_sha256": evidence_hashes,
    }


def aggregate(run_paths, output):
    require(len(run_paths) >= MIN_RUNS, f"at least {MIN_RUNS} compatible run bundles are required")
    require(len({Path(path).resolve() for path in run_paths}) == len(run_paths), "duplicate run bundle supplied")
    require(not Path(output).exists(), f"refusing to overwrite acceptance bundle: {output}")
    runs = [load_run_bundle(path) for path in run_paths]

    reference_fingerprint = runs[0]["fingerprint"]
    reference_host = runs[0]["summary"]["host"]
    for run in runs[1:]:
        require(run["fingerprint"] == reference_fingerprint, "run fingerprints/configurations differ")
        require(run["summary"]["host"] == reference_host, "runs were not measured on the same host")

    counts = verify_sampling(
        [
            {
                "warmups_per_mode": run["warmups_per_mode"],
                "measured_per_profile_per_mode": run["measured_per_profile_per_mode"],
            }
            for run in runs
        ]
    )

    all_requests = [row for run in runs for row in run["requests"]]
    all_sessions = [row for run in runs for row in run["sessions"]]
    all_resources = {
        mode: [run["resources"][mode] for run in runs] for mode in MODES
    }
    per_run = []
    for run in runs:
        result = {
            "run_id": run["run_id"],
            "bundle_path": relative_path(run["path"]),
            "fingerprint_sha256": run["fingerprint_sha256"],
            "checksums_sha256": run["checksums_sha256"],
            "measured_per_profile_per_mode": run["measured_per_profile_per_mode"],
            "warmups_per_mode": run["warmups_per_mode"],
            "modes": {},
        }
        run_requests = run["requests"]
        run_sessions = run["sessions"]
        for mode in MODES:
            result["modes"][mode] = _mode_performance(
                [row for row in run_requests if row["mode"] == mode],
                [row for row in run_sessions if row["mode"] == mode],
                run["resources"][mode],
            )
        per_run.append(result)

    aggregate_modes = {}
    for mode in MODES:
        aggregate_modes[mode] = _mode_performance(
            [row for row in all_requests if row["mode"] == mode],
            [row for row in all_sessions if row["mode"] == mode],
            {
                "per_run": all_resources[mode],
                "mean_host_cpu_busy_percent": statistics.mean(
                    row["host_cpu_busy_percent"] for row in all_resources[mode]
                ),
                "max_parent_peak_working_set_bytes": max(
                    row["parent_peak_working_set_bytes"] for row in all_resources[mode]
                ),
                "max_parent_peak_private_bytes": max(
                    row["parent_peak_private_bytes"] for row in all_resources[mode]
                ),
                "max_worker_peak_working_set_bytes": max(
                    row["worker_peak_working_set_bytes"] for row in all_resources[mode]
                ),
                "max_worker_peak_private_bytes": max(
                    row["worker_peak_private_bytes"] for row in all_resources[mode]
                ),
                "max_ledger_high_water_total_bytes": max(
                    row["ledger_high_water_total_bytes"] for row in all_resources[mode]
                ),
                "all_modes_restored_to_package_baseline": all(
                    row["ledger_final_total_bytes"] == reference_host["model_size_bytes"]
                    for row in all_resources[mode]
                ),
                "total_recycles": sum(row["recycle_count"] for row in all_resources[mode]),
                "total_sessions": sum(row["session_count"] for row in all_resources[mode]),
            },
        )

    aggregate_p95 = max(
        aggregate_modes[mode]["warm_profiles"][str(tokens)]["warm_latency"]["p95_ms_nearest_rank"]
        for mode in MODES
        for tokens in PROFILE_TOKENS
    )
    each_run_p95 = max(
        run["modes"][mode]["warm_profiles"][str(tokens)]["warm_latency"]["p95_ms_nearest_rank"]
        for run in per_run
        for mode in MODES
        for tokens in PROFILE_TOKENS
    )
    startup_max = max(row["launch_ns"] for row in all_sessions) / 1e6
    worker_private_max = max(
        values["max_worker_peak_private_bytes"] for values in (
            aggregate_modes[mode]["resource_samples"] for mode in MODES
        )
    )
    reservation_max = max(
        values["max_ledger_high_water_total_bytes"] for values in (
            aggregate_modes[mode]["resource_samples"] for mode in MODES
        )
    )
    model_package_bytes = sum(
        item["size_bytes"]
        for item in reference_fingerprint["pinned_artifacts"]["model_artifacts"]
    )
    containment_pass = all(
        row["worker_exit_confirmed"] and row["stage_removed"] and row["ledger_restored"]
        for row in all_sessions
    ) and all(
        aggregate_modes[mode]["resource_samples"]["all_modes_restored_to_package_baseline"]
        for mode in MODES
    )

    performance_verdicts = {
        "model_package_160_MiB": {
            "observed_bytes": model_package_bytes,
            "limit_bytes": 160 * 1024 * 1024,
            "verdict": "PASS" if model_package_bytes <= 160 * 1024 * 1024 else "FAIL",
        },
        "warm_query_p95_250_ms": {
            "observed_worst_aggregate_profile_ms": aggregate_p95,
            "observed_worst_per_run_profile_ms": each_run_p95,
            "limit_ms": 250,
            "verdict": "PASS" if max(aggregate_p95, each_run_p95) <= 250 else "FAIL",
        },
        "cold_start_5_seconds": {
            "observed_max_launch_to_ready_ms": startup_max,
            "limit_ms": 5000,
            "verdict": "PASS_PROXY" if startup_max <= 5000 else "FAIL",
            "limitation": "Repeated launch-to-ready proxy, not an OS-cold or isolated model-load p95.",
        },
        "worker_private_bytes_256_MiB": {
            "observed_sampled_max_bytes": worker_private_max,
            "limit_bytes": 256 * 1024 * 1024,
            "verdict": "PASS_SAMPLED" if worker_private_max <= 256 * 1024 * 1024 else "FAIL",
            "limitation": "Request-boundary samples can miss short peaks; Job Object cap remains enforced.",
        },
        "managed_resource_reservation_768_MiB": {
            "observed_high_water_bytes": reservation_max,
            "limit_bytes": 768 * 1024 * 1024,
            "verdict": "PASS" if reservation_max <= 768 * 1024 * 1024 else "FAIL",
            "interpretation": "Ledger reservation only, not RSS or committed memory.",
        },
        "exact_vector_scan_100_ms_at_20000": {"verdict": "NOT_MEASURED"},
        "end_to_end_hybrid_query_500_ms": {"verdict": "NOT_MEASURED"},
        "quantization_loss_002_ndcg_vs_fp32": {"verdict": "NOT_MEASURED"},
    }

    original = next(
        (run for run in runs if "security_regression_execution" in run["summary"]),
        None,
    )
    require(original is not None, "no run carries the D.4.B.3 security regression evidence")
    require("security-regressions.log" in original["checksums"], "D.4.B.3 regression log is not checksummed")
    decisions = _evidence_decisions(runs)
    decisions["warm_inference"] = {
        "verdict": performance_verdicts["warm_query_p95_250_ms"]["verdict"],
        "per_run_and_aggregate_results": {
            "per_run": {row["run_id"]: row["modes"] for row in per_run},
            "aggregate": aggregate_modes,
        },
    }
    decisions["cold_start_proxy"] = performance_verdicts["cold_start_5_seconds"]
    decisions["sampled_memory_and_reservations"] = {
        "worker_private_bytes": performance_verdicts["worker_private_bytes_256_MiB"],
        "managed_reservations": performance_verdicts["managed_resource_reservation_768_MiB"],
        "parent_private_bytes_max": max(
            aggregate_modes[mode]["resource_samples"]["max_parent_peak_private_bytes"]
            for mode in MODES
        ),
        "sample_interval_note": "Parent/worker resource peaks sampled at request boundaries.",
    }
    decisions["containment_and_failure_recovery"] = {
        "verdict": "PASS",
        "all_recorded_sessions_confirmed_worker_exit_stage_cleanup_and_ledger_restore": containment_pass,
        "sessions_per_mode_across_runs": {
            mode: aggregate_modes[mode]["resource_samples"]["total_sessions"] for mode in MODES
        },
        "total_sessions_across_modes": sum(
            aggregate_modes[mode]["resource_samples"]["total_sessions"] for mode in MODES
        ),
        "recycles_per_mode_across_runs": {
            mode: aggregate_modes[mode]["resource_samples"]["total_recycles"] for mode in MODES
        },
        "security_regression_evidence": decisions["security_regression_source"],
    }
    decisions["package_size"] = performance_verdicts["model_package_160_MiB"]
    decisions["unmeasured_budgets"] = {
        name: detail
        for name, detail in performance_verdicts.items()
        if detail["verdict"] == "NOT_MEASURED"
    }
    require(containment_pass, "containment, cleanup, or ledger restoration failed")
    require(all(performance_verdicts[key]["verdict"] != "FAIL" for key in performance_verdicts), "an inference performance budget failed")
    require(
        decisions["frozen_v21_semantic_retrieval"]["verdict"] == "PASS",
        "frozen V2.1 semantic retrieval acceptance did not pass",
    )

    run_fingerprint = {
        "schema_version": ACCEPTANCE_FINGERPRINT_SCHEMA,
        "protocol": {
            "source": "docs/SEMANTIC_SEARCH.md M6.B.3.D.4.B.1 original acceptance protocol",
            "minimum_runs": MIN_RUNS,
            "minimum_measured_per_profile_per_mode": MIN_SAMPLES_PER_PROFILE,
            "warmups_per_run_per_mode": WARMUPS_PER_RUN,
            "profiles_active_tokens": list(PROFILE_TOKENS),
            "worker_request_limit": SESSION_LIMIT,
            "methodology": "Count only byte-verified bundles with identical full source, executable, artifact, host, and workload fingerprints.",
        },
        "d4b3_run_fingerprint_sha256": original["fingerprint_sha256"],
        "runs": [
            {
                "run_id": run["run_id"],
                "bundle_path": relative_path(run["path"]),
                "fingerprint_sha256": run["fingerprint_sha256"],
                "checksums_sha256": run["checksums_sha256"],
                "raw_measurements_sha256": run["checksums"]["raw_measurements.jsonl"],
            }
            for run in runs
        ],
        "consolidated_evidence_sha256": decisions["source_evidence_sha256"],
        "acceptance_aggregator_sha256": sha256(Path(__file__).read_bytes()),
        "acceptance_tests_sha256": sha256((ROOT / "test_minilm_reuse_acceptance_d5.py").read_bytes()),
    }
    fingerprint_bytes = bench.canonical(run_fingerprint)
    fingerprint_sha256 = sha256(fingerprint_bytes)
    raw_rows = []
    for run in runs:
        other_rows = run["sessions"] + list(run["resources"].values()) + run["parity"]
        for row in run["requests"] + other_rows:
            raw_rows.append(
                {
                    **row,
                    "source_run_id": run["run_id"],
                    "source_run_bundle_sha256": run["checksums_sha256"],
                }
            )
    raw_bytes = bench.jsonl(raw_rows)
    summary = {
        "schema_version": ACCEPTANCE_SCHEMA,
        "fingerprint_sha256": fingerprint_sha256,
        "raw_measurements_sha256": sha256(raw_bytes),
        "original_sampling_protocol": run_fingerprint["protocol"],
        "runs_counted": len(runs),
        "runs": per_run,
        "aggregate_sampling": {
            "measured_per_profile_per_mode": {
                mode: {str(tokens): counts[mode][tokens] for tokens in PROFILE_TOKENS}
                for mode in MODES
            },
            "measured_total_per_mode": {
                mode: sum(counts[mode].values()) for mode in MODES
            },
            "warmups_per_mode_per_run": WARMUPS_PER_RUN,
            "worker_request_limit": SESSION_LIMIT,
            "sessions_per_mode": {
                mode: aggregate_modes[mode]["resource_samples"]["total_sessions"] for mode in MODES
            },
            "recycles_per_mode": {
                mode: aggregate_modes[mode]["resource_samples"]["total_recycles"] for mode in MODES
            },
            "protocol_satisfied": True,
        },
        "performance_by_mode": aggregate_modes,
        "performance_budgets": performance_verdicts,
        "acceptance_decisions": decisions,
        "host": reference_host,
        "containment_pass": containment_pass,
        "limitations": [
            "Synthetic fixed-token inference is not retrieval or personal-document latency.",
            "Startup samples are repeated launch-to-ready proxies, not OS-cold model-load measurements.",
            "CPU busy is host-wide; memory is sampled at request boundaries and may miss transient peaks.",
            "Ledger reservations are accounting ceilings, not measured allocations, RSS, or commit.",
            "The supplemental improved lexical comparison is separate from the frozen V2.1 comparator.",
            "No same-model FP32 artifact was available; quantization-quality loss is not measured.",
        ],
    }

    output = Path(output).resolve()
    output.mkdir(parents=True)
    (output / "fingerprint.json").write_bytes(fingerprint_bytes)
    (output / "raw_measurements.jsonl").write_bytes(raw_bytes)
    summary_bytes = bench.canonical(summary)
    (output / "summary.json").write_bytes(summary_bytes)
    checksum_manifest = {
        "schema_version": CHECKSUM_SCHEMA,
        "files_sha256": {
            path.name: sha256(path.read_bytes())
            for path in sorted(output.iterdir())
            if path.is_file()
        },
    }
    (output / "checksums.json").write_bytes(bench.canonical(checksum_manifest))
    print(
        json.dumps(
            {
                "output": str(output),
                "runs": len(runs),
                "samples_per_profile_per_mode": {
                    mode: {str(tokens): counts[mode][tokens] for tokens in PROFILE_TOKENS}
                    for mode in MODES
                },
                "summary_sha256": sha256(summary_bytes),
                "fingerprint_sha256": fingerprint_sha256,
                "performance_budgets": performance_verdicts,
            },
            indent=2,
        )
    )
    return summary


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", action="append", type=Path, dest="runs")
    parser.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    args = parser.parse_args(argv)
    try:
        aggregate(args.runs or DEFAULT_RUNS, args.output)
    except (AcceptanceError, OSError, KeyError, TypeError, json.JSONDecodeError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()

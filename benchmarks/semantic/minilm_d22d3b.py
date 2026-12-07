"""Frozen D.3.B semantic-only MiniLM evaluation on V2.1 acceptance."""

import json
import math
import os
from pathlib import Path
import platform
import re
import time
import unicodedata

import psutil

import benchmark as bench
import fixture_v21
import minilm_d22d2 as d22d2
import minilm_quality as quality

ROOT = bench.ROOT
WORKSPACE = ROOT.parents[1]
SELECTION_DIR = ROOT / "results/hybrid-d22d3a-development"
SELECTION_PATH = SELECTION_DIR / "frozen-selection.json"
OUTPUT = ROOT / "results/minilm-d22d3b-acceptance"
WORK = WORKSPACE / "target/semantic-minilm-d22d3b-acceptance"
SCHEMA = "rd-minilm-d22d3b-acceptance-v1"
SELECTION_SHA256 = "b2d2f953ae3edd84f31d15fbf70408d8bb8c3c6306e6b309ce004c37a6ebb65f"
PLAN_SHA256 = "bd81de4d600548c14f58966ca08c928ec44202c812c19c9f4828fc1d0229e89f"
IMPLEMENTATIONS = {
    "development_loader_and_identifier_rule": ROOT / "lexical_d22d1.py",
    "evaluator": ROOT / "benchmark.py",
    "hybrid_driver": ROOT / "hybrid_d22d3a.py",
    "protocol": ROOT / "v2.1/protocol.json",
    "semantic_driver": ROOT / "minilm_d22d2.py",
}
INPUTS = {
    "lexical_evaluation": ROOT
    / "results/lexical-d22d1-development/improved_fts5_or_v1.evaluation.json",
    "lexical_run": ROOT
    / "results/lexical-d22d1-development/improved_fts5_or_v1.run.json",
    "lexical_summary": ROOT / "results/lexical-d22d1-development/summary.json",
    "semantic_evaluation": ROOT / "results/minilm-d22d2-development/evaluation.json",
    "semantic_run": ROOT / "results/minilm-d22d2-development/run.json",
    "semantic_summary": ROOT / "results/minilm-d22d2-development/summary.json",
}
STAGE_ROOT = WORKSPACE / "target/debug"
ACL_SUCCESS = b"Successfully processed 1 files; Failed processing 0 files"
WORKER_PEAK = re.compile(
    rb"MiniLM contained worker sampled peak working set=(\d+) bytes"
)
LEXICAL_ADAPTER = WORKSPACE / "target/debug/examples/semantic_lexical.exe"
LEXICAL_ADAPTER_SOURCE = (
    WORKSPACE / "crates/recalldesk-inference/examples/semantic_lexical.rs"
)


def require(condition, message):
    if not condition:
        raise bench.BenchmarkError(message)


def file_sha256(path):
    return bench.checksum(Path(path).read_bytes())


def verify_selection():
    selection_raw = SELECTION_PATH.read_bytes()
    require(
        bench.checksum(selection_raw) == SELECTION_SHA256,
        "D.3.A frozen-selection fingerprint mismatch",
    )
    selection = bench.load(SELECTION_PATH)
    plan_path = SELECTION_DIR / "predeclared-plan.json"
    plan = bench.load(plan_path)
    plan_sha = bench.checksum(bench.canonical(plan))
    require(
        plan_sha == PLAN_SHA256 == selection["plan_sha256"],
        "D.3.A predeclared plan fingerprint mismatch",
    )
    require(
        selection["schema_version"] == "rd-hybrid-d22d3a-development-v1"
        and selection["split"] == "development"
        and selection["selected_system"] == "semantic_only"
        and selection["selected_configuration"] == {"semantic_only": True},
        "D.3.A selection is not the frozen semantic-only configuration",
    )
    require(
        plan["dataset_sha256"]
        == fixture_v21.load_split("development")[1]["dataset_sha256"]
        and plan["protocol_sha256"] == file_sha256(ROOT / "v2.1/protocol.json"),
        "D.3.A plan dataset or protocol fingerprint mismatch",
    )
    require(
        selection["implementation_sha256"]
        == {name: file_sha256(path) for name, path in IMPLEMENTATIONS.items()},
        "D.3.A implementation fingerprint mismatch",
    )
    require(
        selection["input_artifacts_sha256"]
        == {name: file_sha256(path) for name, path in INPUTS.items()},
        "D.3.A input artifact fingerprint mismatch",
    )
    selected_run = ROOT / "results/minilm-d22d2-development/run.json"
    require(
        file_sha256(selected_run) == selection["selected_run_sha256"],
        "D.3.A selected development run fingerprint mismatch",
    )
    return selection, plan_sha, bench.checksum(selection_raw)


def verify_model_runtime(development_summary, acceptance_entry):
    model_manifest_path = WORKSPACE / "docs/minilm-manifest.json"
    runtime_manifest_path = WORKSPACE / "docs/onnxruntime-1.31.0-win-x64-cpu.json"
    model_manifest = bench.load(model_manifest_path)
    runtime_manifest = bench.load(runtime_manifest_path)
    model_sha = file_sha256(model_manifest_path)
    runtime_sha = file_sha256(runtime_manifest_path)

    for artifact in model_manifest["artifacts"]:
        path = (
            WORKSPACE
            / "target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2"
            / artifact["path"]
        )
        raw = path.read_bytes()
        require(
            len(raw) == artifact["byte_len"]
            and bench.checksum(raw) == artifact["sha256"],
            f"pinned model artifact mismatch: {artifact['path']}",
        )
    for artifact in runtime_manifest["runtime"]["artifacts"]:
        path = WORKSPACE / artifact["local_path"]
        raw = path.read_bytes()
        require(
            len(raw) == artifact["size_bytes"]
            and bench.checksum(raw) == artifact["sha256"],
            f"pinned runtime artifact mismatch: {artifact['role']}",
        )

    expected_engine = development_summary["engine"]
    engine = quality.engine_identity(acceptance_entry)
    require(
        engine["artifacts_sha256"] == expected_engine["artifacts_sha256"],
        "selected model, runtime, worker, or adapter differs from D.3.A",
    )
    require(
        engine["dimensions"] == expected_engine["dimensions"] == 384
        and engine["text_policy"] == expected_engine["text_policy"],
        "selected embedding dimensions or text policy changed",
    )
    require(
        engine["artifacts_sha256"]["model_tokenizer_manifest"] == model_sha
        and engine["artifacts_sha256"]["runtime_manifest"] == runtime_sha,
        "model or runtime manifest differs from the selected engine identity",
    )
    return engine, model_manifest, runtime_manifest


def load_acceptance_inputs(selection_hash):
    manifest_path = ROOT / "v2.1/manifest.json"
    raw_manifest = manifest_path.read_bytes()
    require(
        bench.checksum(raw_manifest) == fixture_v21.MANIFEST_SHA256,
        "V2.1 fixture manifest fingerprint mismatch",
    )
    manifest = json.loads(raw_manifest)
    require(
        manifest["fixture_version"] == fixture_v21.VERSION
        and manifest["adjudication_sha256"] == fixture_v21.ADJUDICATION_SHA256,
        "V2.1 fixture provenance mismatch",
    )
    protocol_path = ROOT / "v2.1/protocol.json"
    protocol_raw = protocol_path.read_bytes()
    require(
        bench.checksum(protocol_raw) == manifest["protocol_sha256"],
        "V2.1 protocol fingerprint mismatch",
    )
    protocol = json.loads(protocol_raw)
    require(
        protocol["fixture_version"] == fixture_v21.VERSION
        and protocol["acceptance"]["split"] == "acceptance"
        and protocol["acceptance"]
        == json.loads(
            (SELECTION_DIR / "frozen-selection.json").read_text(encoding="utf-8")
        )["protocol_acceptance_thresholds_unchanged"],
        "frozen acceptance protocol or thresholds changed",
    )
    entry = manifest["splits"]["acceptance"]
    require(
        (entry["document_count"], entry["query_count"]) == (156, 60),
        "frozen acceptance counts changed",
    )

    raw_inputs = {}
    rows = {}
    for section in fixture_v21.FILES:
        filename = section + ".jsonl"
        raw = (ROOT / "v2.1/acceptance" / filename).read_bytes()
        require(
            bench.checksum(raw) == entry["files_sha256"][filename],
            f"acceptance/{filename} fingerprint mismatch",
        )
        if section in ("corpus", "queries"):
            parsed = [json.loads(line) for line in raw.decode("utf-8").splitlines()]
            for row in parsed:
                bench.require_keys(row, ("id", "text"), "acceptance retrieval input")
                require(
                    row["text"]
                    and row["text"] == bench.normalize(row["text"])
                    and unicodedata.normalize("NFC", row["text"]) == row["text"],
                    "acceptance input text is empty or not NFC/LF normalized",
                )
            rows[section] = parsed
        else:
            # Hash-only verification: metadata, qrels, and reviewed negatives are
            # not decoded or supplied to retrieval before ranking fingerprints.
            raw_inputs[filename] = bench.checksum(raw)
        del raw
    identity = [
        fixture_v21.VERSION,
        "acceptance",
        manifest["protocol_sha256"],
        entry["files_sha256"],
    ]
    require(
        bench.checksum(bench.canonical(identity)) == entry["dataset_sha256"],
        "acceptance dataset fingerprint mismatch",
    )
    require(
        len(rows["corpus"]) == 156
        and len(rows["queries"]) == 60
        and len({row["id"] for row in rows["corpus"]}) == 156
        and len({row["id"] for row in rows["queries"]}) == 60,
        "acceptance retrieval identity or count mismatch",
    )
    return (
        rows,
        entry,
        protocol,
        {
            "manifest_sha256": bench.checksum(raw_manifest),
            "protocol_sha256": manifest["protocol_sha256"],
            "dataset_sha256": entry["dataset_sha256"],
            "split_files_sha256": entry["files_sha256"],
            "nonretrieval_files_hash_only": raw_inputs,
            "selection_sha256": selection_hash,
        },
    )


def acceptance_cache_path(engine, kind, row):
    identity = quality.cache_identity(engine, kind, row)
    return WORK / "cache" / (bench.checksum(bench.canonical(identity)) + ".json")


def stage_paths():
    return sorted(STAGE_ROOT.glob("recalldesk-minilm-package-*"))


def ensure_marked_directory(path, marker):
    if path.exists():
        require(
            path.is_dir() and bench.load(path / "marker.json") == marker,
            f"existing work directory identity mismatch: {path.name}",
        )
    else:
        path.mkdir(parents=True)
        (path / "marker.json").write_bytes(bench.canonical(marker))


def acquire_acceptance(rows, engine, dataset_sha, selection_hash):
    marker = {
        "schema_version": SCHEMA,
        "dataset_sha256": dataset_sha,
        "selection_sha256": selection_hash,
        "engine": engine,
        "split": "acceptance",
    }
    ensure_marked_directory(WORK, marker)
    cache_dir = WORK / "cache"
    cache_dir.mkdir(exist_ok=True)
    lock = WORK / "acquisition.lock"
    require(not lock.exists(), "acceptance acquisition already active")
    with lock.open("x", encoding="ascii") as stream:
        stream.write(str(os.getpid()))

    items = [
        (kind, row)
        for kind, values in (
            ("document", rows["corpus"]),
            ("query", rows["queries"]),
        )
        for row in values
    ]
    require(len(items) == 216, "unexpected acceptance inference input count")
    require(
        not stage_paths(), "pre-existing MiniLM staging directory; refusing execution"
    )
    stats = {
        "inputs": len(items),
        "cache_hits": 0,
        "cache_invalid": 0,
        "inferred": 0,
        "preflight_count": 0,
        "max_input_tokens": 0,
        "inference_seconds": 0.0,
        "worker_shutdowns_confirmed": 0,
        "ledger_baseline_checks": 0,
    }
    started = time.monotonic()
    vectors = {"document": {}, "query": {}}
    memory = None
    log_path = WORK / "adapter.log"
    log_offset = log_path.stat().st_size if log_path.exists() else 0
    adapter_source_hash = file_sha256(ROOT / "minilm_quality.py")
    adapter = None
    closed = False
    sampler = None
    try:
        with log_path.open("ab", buffering=0) as log:
            adapter = quality.Adapter(log)
            sampler = d22d2.MemorySampler(adapter.process.pid)
            sampler.start()
            counts = {}
            try:
                for kind, row in items:
                    status, count, _ = adapter.request(b"P", row["text"])
                    require(
                        status == "preflight" and 1 <= count <= 128,
                        f"overlength or failed tokenizer preflight: {kind}/{row['id']}/{status}",
                    )
                    counts[(kind, row["id"])] = count
                    stats["preflight_count"] += 1
                    stats["max_input_tokens"] = max(stats["max_input_tokens"], count)
                    stats["ledger_baseline_checks"] += 1

                for kind, row in items:
                    identity = quality.cache_identity(engine, kind, row)
                    path = acceptance_cache_path(engine, kind, row)
                    cached = None
                    if path.exists():
                        try:
                            cached = quality.read_cache(path, identity)
                            require(
                                cached["token_count"] == counts[(kind, row["id"])],
                                "cached token count differs from preflight",
                            )
                        except (ValueError, KeyError, TypeError, OSError):
                            stats["cache_invalid"] += 1
                            cached = None
                    if cached is None:
                        require(
                            not stage_paths(),
                            "unexpected staged model before inference",
                        )
                        before = time.monotonic()
                        status, count, values = adapter.request(b"E", row["text"])
                        stats["inference_seconds"] += time.monotonic() - before
                        require(
                            status == "ok" and count == counts[(kind, row["id"])],
                            f"inference failed or token count changed: {kind}/{row['id']}/{status}",
                        )
                        quality.validate_vector(values)
                        quality.write_cache(path, identity, count, values)
                        stats["inferred"] += 1
                        require(
                            not psutil.Process(adapter.process.pid).children(
                                recursive=True
                            ),
                            "contained worker shutdown was not confirmed",
                        )
                        require(
                            not stage_paths(),
                            "contained MiniLM staging cleanup was not confirmed",
                        )
                        stats["worker_shutdowns_confirmed"] += 1
                        stats["ledger_baseline_checks"] += 1
                    else:
                        stats["cache_hits"] += 1
                        values = cached["embedding"]
                    vectors[kind][row["id"]] = values
                    (WORK / "progress.json").write_bytes(bench.canonical(stats))
                adapter.close()
                closed = True
            finally:
                memory = sampler.close()
                if not closed and adapter.process.poll() is None:
                    adapter.process.kill()
                    adapter.process.wait(timeout=5)

        require(
            closed and adapter.process.returncode == 0,
            "adapter exit or final resource-ledger cleanup unconfirmed",
        )
        require(
            len(vectors["document"]) == 156 and len(vectors["query"]) == 60,
            "incomplete acceptance embeddings",
        )
        require(
            not stage_paths(), "MiniLM staging directories remain after adapter exit"
        )
        log_data = log_path.read_bytes()[log_offset:]
        acl_successes = log_data.count(ACL_SUCCESS)
        worker_peaks = [int(value) for value in WORKER_PEAK.findall(log_data)]
        require(
            acl_successes == 2 * stats["inferred"],
            "ACL grant/revocation diagnostics do not match inference count",
        )
        require(
            len(worker_peaks) == stats["inferred"],
            "contained worker peak-memory diagnostics are incomplete",
        )
        stats["wall_seconds"] = time.monotonic() - started
        stats["memory"] = memory
        stats["adapter_exit_code"] = adapter.process.returncode
        stats["adapter_source_sha256"] = adapter_source_hash
        stats["worker_peak_working_set_bytes_max"] = max(worker_peaks, default=0)
        stats["worker_peak_samples"] = len(worker_peaks)
        stats["acl"] = {
            "successful_icacls_operations": acl_successes,
            "expected_operations": 2 * stats["inferred"],
            "sid_grant_and_revocation_confirmed_per_inference": True,
            "revocation_precedes_staging_removal": True,
        }
        stats["staging_cleanup_confirmed"] = True
        stats["resource_ledger"] = {
            "request_baseline_restorations": stats["ledger_baseline_checks"],
            "expected_request_restorations": stats["preflight_count"]
            + stats["inferred"],
            "adapter_final_total_zero": adapter.process.returncode == 0,
        }
        require(
            stats["ledger_baseline_checks"]
            == stats["preflight_count"] + stats["inferred"],
            "resource-ledger per-request checks incomplete",
        )
        return vectors, stats
    finally:
        if sampler is not None and sampler.thread.is_alive():
            sampler.close()
        if lock.exists() and lock.read_text(encoding="ascii") == str(os.getpid()):
            lock.unlink()


def rank_semantic(rows, vectors, dataset_sha):
    documents = vectors["document"]
    rankings = {
        row["id"]: quality.cosine_rank(documents, vectors["query"][row["id"]])
        for row in rows["queries"]
    }
    repeated = {
        row["id"]: quality.cosine_rank(documents, vectors["query"][row["id"]])
        for row in rows["queries"]
    }
    require(rankings == repeated, "semantic-only ranking is nondeterministic")
    run = {
        "schema_version": bench.RUN_SCHEMA,
        "dataset_sha256": dataset_sha,
        "system": "semantic_only_minilm_exact_cosine_d22d3b",
        "rankings": [
            {"query_id": row["id"], "results": rankings[row["id"]]}
            for row in rows["queries"]
        ],
    }
    return run


def ranked_run_fingerprint(run, selection_hash, dataset_sha, role, query_ids):
    require(
        run["dataset_sha256"] == dataset_sha
        and len(run["rankings"]) == 60
        and {row["query_id"] for row in run["rankings"]} == set(query_ids),
        f"{role} ranking coverage or dataset fingerprint mismatch",
    )
    return {
        "role": role,
        "run_sha256": bench.checksum(bench.canonical(run)),
        "query_count": 60,
        "ranking_depth_max": max(len(row["results"]) for row in run["rankings"]),
        "selection_sha256": selection_hash,
        "dataset_sha256": dataset_sha,
    }


def load_acceptance_labels(output, dataset_entry, fingerprint):
    fingerprint_path = output / "ranking-fingerprint.json"
    require(
        fingerprint_path.is_file(),
        "refusing to load acceptance judgments before ranking fingerprint",
    )
    saved_fingerprint = bench.load(fingerprint_path)
    require(
        saved_fingerprint == fingerprint,
        "acceptance ranking fingerprint changed before evaluation",
    )
    run_raw = (output / "selected.run.json").read_bytes()
    require(
        bench.checksum(run_raw) == fingerprint["selected"]["run_sha256"],
        "selected ranking bytes changed before evaluation",
    )
    selected_file_fingerprint = bench.load(output / "selected-ranking-fingerprint.json")
    require(
        selected_file_fingerprint == fingerprint["selected"],
        "selected ranking fingerprint file mismatch",
    )
    lexical_raw = (output / "lexical-baseline.run.json").read_bytes()
    require(
        bench.checksum(lexical_raw) == fingerprint["lexical_reference"]["run_sha256"],
        "lexical reference ranking bytes changed before evaluation",
    )
    require(
        bench.load(output / "lexical-ranking-fingerprint.json")
        == fingerprint["lexical_reference"],
        "lexical reference fingerprint file mismatch",
    )
    metadata_path = ROOT / "v2.1/acceptance/metadata.jsonl"
    qrels_path = ROOT / "v2.1/acceptance/qrels.jsonl"
    require(
        file_sha256(metadata_path) == dataset_entry["files_sha256"]["metadata.jsonl"]
        and file_sha256(qrels_path) == dataset_entry["files_sha256"]["qrels.jsonl"],
        "acceptance evaluator-label fingerprint mismatch",
    )
    metadata = [
        json.loads(line)
        for line in metadata_path.read_text(encoding="utf-8").splitlines()
    ]
    qrels = [
        json.loads(line) for line in qrels_path.read_text(encoding="utf-8").splitlines()
    ]
    require(
        len(metadata) == 216 and len(qrels) == dataset_entry["qrel_count"],
        "acceptance metadata or qrel count mismatch",
    )
    return metadata, qrels


def query_rows(retrieval_queries, metadata):
    query_ids = {row["id"] for row in retrieval_queries}
    query_metadata = [row for row in metadata if row["id"] in query_ids]
    by_id = {row["id"]: row for row in query_metadata}
    require(
        len(query_ids) == len(retrieval_queries)
        and len(by_id) == len(query_metadata) == len(query_ids)
        and set(by_id) == query_ids,
        "acceptance metadata join mismatch",
    )
    return [
        dict(
            row,
            **{
                key: value
                for key, value in by_id[row["id"]].items()
                if key not in ("id", "identifier")
            },
        )
        for row in retrieval_queries
    ]


def gate_verdict(selected_report, lexical_report, protocol):
    selected_types = selected_report["by"]["query_type"]
    lexical_types = lexical_report["by"]["query_type"]
    paraphrase = selected_types["paraphrase"]["metrics"]
    lexical_paraphrase = lexical_types["paraphrase"]["metrics"]
    exact = selected_types["exact_identifier"]["metrics"]
    lexical_exact = lexical_types["exact_identifier"]["metrics"]
    paraphrase_gates = protocol["acceptance"]["paraphrase"]
    exact_gates = protocol["acceptance"]["exact_identifier"]
    checks = [
        (
            "paraphrase_dense_ndcg_at_10_min",
            paraphrase["ndcg_at_10"],
            ">=",
            paraphrase_gates["dense_ndcg_at_10_min"],
            paraphrase["ndcg_at_10"] >= paraphrase_gates["dense_ndcg_at_10_min"],
        ),
        (
            "paraphrase_dense_minus_lexical_ndcg_at_10_min",
            paraphrase["ndcg_at_10"] - lexical_paraphrase["ndcg_at_10"],
            ">=",
            paraphrase_gates["dense_minus_lexical_ndcg_at_10_min"],
            paraphrase["ndcg_at_10"] - lexical_paraphrase["ndcg_at_10"]
            >= paraphrase_gates["dense_minus_lexical_ndcg_at_10_min"],
        ),
        (
            "exact_identifier_selected_candidate_recall_at_10_min",
            exact["recall_at_10"],
            ">=",
            exact_gates["hybrid_recall_at_10_min"],
            exact["recall_at_10"] >= exact_gates["hybrid_recall_at_10_min"],
        ),
        (
            "exact_identifier_lexical_minus_selected_candidate_ndcg_at_10_max",
            lexical_exact["ndcg_at_10"] - exact["ndcg_at_10"],
            "<=",
            exact_gates["lexical_minus_hybrid_ndcg_at_10_max"],
            lexical_exact["ndcg_at_10"] - exact["ndcg_at_10"]
            <= exact_gates["lexical_minus_hybrid_ndcg_at_10_max"],
        ),
    ]
    gates = {
        name: {
            "observed": observed,
            "operator": operator,
            "threshold": threshold,
            "passed": passed,
        }
        for name, observed, operator, threshold, passed in checks
    }
    return {
        "schema_version": "rd-semantic-acceptance-verdict-v1",
        "split": "acceptance",
        "selected_system": "semantic_only",
        "gate_candidate_role": (
            "The D.3.A frozen semantic-only fallback is the evaluated candidate. "
            "No hybrid fusion was selected or computed; exact-identifier protocol "
            "candidate metrics are evaluated against the fixed lexical baseline."
        ),
        "gates": gates,
        "all_gates_passed": all(row["passed"] for row in gates.values()),
    }


def write_identical(path, value):
    raw = bench.canonical(value)
    if path.exists():
        require(path.read_bytes() == raw, f"frozen result changed: {path.name}")
    else:
        path.write_bytes(raw)


def prepare_output(selection_hash, dataset_sha):
    marker = {
        "schema_version": SCHEMA,
        "split": "acceptance",
        "selection_sha256": selection_hash,
        "dataset_sha256": dataset_sha,
    }
    ensure_marked_directory(OUTPUT, marker)
    return marker


def run():
    runner_sha = file_sha256(Path(__file__))
    selection, plan_sha, selection_hash = verify_selection()
    extra_implementation_hashes = {
        "acceptance_runner": runner_sha,
        "minilm_quality": file_sha256(ROOT / "minilm_quality.py"),
        "semantic_lexical_adapter": file_sha256(LEXICAL_ADAPTER),
        "semantic_lexical_adapter_source": file_sha256(LEXICAL_ADAPTER_SOURCE),
    }
    development_summary = bench.load(
        ROOT / "results/minilm-d22d2-development/summary.json"
    )
    acceptance_entry = json.loads(
        (ROOT / "v2.1/manifest.json").read_text(encoding="utf-8")
    )["splits"]["acceptance"]
    engine, model_manifest, runtime_manifest = verify_model_runtime(
        development_summary, acceptance_entry
    )
    rows, dataset_entry, protocol, dataset_fingerprints = load_acceptance_inputs(
        selection_hash
    )
    output_marker = prepare_output(selection_hash, dataset_entry["dataset_sha256"])
    del output_marker

    vectors, acquisition = acquire_acceptance(
        rows, engine, dataset_entry["dataset_sha256"], selection_hash
    )
    require(
        extra_implementation_hashes["minilm_quality"]
        == acquisition["adapter_source_sha256"]
        and runner_sha == file_sha256(Path(__file__)),
        "acceptance implementation changed during execution",
    )
    normalization_error = max(
        abs(math.sqrt(math.fsum(value * value for value in vector)) - 1.0)
        for group in vectors.values()
        for vector in group.values()
    )
    ranking_started = time.monotonic()
    selected_run = rank_semantic(rows, vectors, dataset_entry["dataset_sha256"])
    selected_run_bytes = bench.canonical(selected_run)
    selected_run_path = OUTPUT / "selected.run.json"
    if selected_run_path.exists():
        require(
            selected_run_path.read_bytes() == selected_run_bytes,
            "resumed semantic ranking differs from its frozen output",
        )
    else:
        selected_run_path.write_bytes(selected_run_bytes)
    selected_fingerprint = ranked_run_fingerprint(
        selected_run,
        selection_hash,
        dataset_entry["dataset_sha256"],
        "selected",
        [row["id"] for row in rows["queries"]],
    )
    write_identical(OUTPUT / "selected-ranking-fingerprint.json", selected_fingerprint)

    lexical_started = time.monotonic()
    lexical_rankings = quality.lexical_rankings(rows["corpus"], rows["queries"], WORK)
    require(
        extra_implementation_hashes["semantic_lexical_adapter"]
        == file_sha256(LEXICAL_ADAPTER)
        and extra_implementation_hashes["semantic_lexical_adapter_source"]
        == file_sha256(LEXICAL_ADAPTER_SOURCE),
        "fixed lexical reference implementation changed during execution",
    )
    lexical_run = {
        "schema_version": bench.RUN_SCHEMA,
        "dataset_sha256": dataset_entry["dataset_sha256"],
        "system": "fixed_d2_literal_and_fts5_bm25_reference",
        "rankings": [
            {
                "query_id": row["id"],
                "results": lexical_rankings[row["id"]],
            }
            for row in rows["queries"]
        ],
    }
    lexical_run_bytes = bench.canonical(lexical_run)
    lexical_run_path = OUTPUT / "lexical-baseline.run.json"
    if lexical_run_path.exists():
        require(
            lexical_run_path.read_bytes() == lexical_run_bytes,
            "resumed fixed lexical baseline differs from its frozen output",
        )
    else:
        lexical_run_path.write_bytes(lexical_run_bytes)
    lexical_fingerprint = ranked_run_fingerprint(
        lexical_run,
        selection_hash,
        dataset_entry["dataset_sha256"],
        "lexical_reference",
        [row["id"] for row in rows["queries"]],
    )
    write_identical(OUTPUT / "lexical-ranking-fingerprint.json", lexical_fingerprint)
    lexical_seconds = time.monotonic() - lexical_started
    require(
        extra_implementation_hashes["minilm_quality"]
        == file_sha256(ROOT / "minilm_quality.py")
        and runner_sha == file_sha256(Path(__file__)),
        "ranking implementation changed before evaluation",
    )
    ranking_fingerprint = {
        "schema_version": "rd-semantic-ranking-fingerprint-v1",
        "selection_sha256": selection_hash,
        "selection_plan_sha256": plan_sha,
        "dataset": dataset_fingerprints,
        "selected": selected_fingerprint,
        "lexical_reference": lexical_fingerprint,
        "implementation_sha256": {
            **extra_implementation_hashes,
            "minilm_d22d2_driver": file_sha256(ROOT / "minilm_d22d2.py"),
            "selection_implementations": selection["implementation_sha256"],
        },
    }
    write_identical(OUTPUT / "ranking-fingerprint.json", ranking_fingerprint)

    # Acceptance labels are first decoded only after both finalized rankings
    # and their fingerprints have been written and verified.
    evaluation_started = time.monotonic()
    metadata, qrels = load_acceptance_labels(OUTPUT, dataset_entry, ranking_fingerprint)
    queries = query_rows(rows["queries"], metadata)
    selected_report = bench.evaluate(
        rows["corpus"], queries, qrels, dataset_entry, selected_run
    )
    lexical_report = bench.evaluate(
        rows["corpus"], queries, qrels, dataset_entry, lexical_run
    )
    write_identical(OUTPUT / "evaluation.json", selected_report)
    write_identical(OUTPUT / "lexical-baseline.evaluation.json", lexical_report)
    verdict = gate_verdict(selected_report, lexical_report, protocol)
    write_identical(OUTPUT / "verdict.json", verdict)

    evaluation_seconds = time.monotonic() - evaluation_started
    ranking_and_evaluation_seconds = time.monotonic() - ranking_started
    query_type_metrics = selected_report["by"]["query_type"]
    summary = {
        "schema_version": SCHEMA,
        "split": "acceptance",
        "selected_system": selection["selected_system"],
        "selected_configuration": selection["selected_configuration"],
        "selection_sha256": selection_hash,
        "selection_plan_sha256": plan_sha,
        "dataset": dataset_fingerprints,
        "model": {
            "manifest_sha256": file_sha256(WORKSPACE / "docs/minilm-manifest.json"),
            "identity": model_manifest["identity"],
            "artifacts": [
                {
                    "path": row["path"],
                    "sha256": row["sha256"],
                    "byte_len": row["byte_len"],
                }
                for row in model_manifest["artifacts"]
            ],
        },
        "runtime": {
            "manifest_sha256": file_sha256(
                WORKSPACE / "docs/onnxruntime-1.31.0-win-x64-cpu.json"
            ),
            "identity": runtime_manifest["runtime"]["name"],
            "version": runtime_manifest["runtime"]["version"],
            "target": runtime_manifest["runtime"]["target"],
            "artifacts": [
                {
                    "role": row["role"],
                    "sha256": row["sha256"],
                    "size_bytes": row["size_bytes"],
                }
                for row in runtime_manifest["runtime"]["artifacts"]
            ],
        },
        "engine": engine,
        "configuration": {
            "retrieval": "exact cosine against all 156 acceptance passages; depth 50; descending score, document ID ascending ties",
            "text_normalization": "frozen V2.1 NFC/LF text; unchanged UTF-8 body/query text; no prefixes",
            "truncation": "reject above 128 tokenizer tokens; exact preflight/inference token-count equality",
            "containment": "unchanged benchmark Adapter and NativeRuntimeWorker; existing AppContainer, Job Object, 256 MiB worker/job limit, exact-model SID grant/revocation, 60-second deadline",
        },
        "acquisition": acquisition,
        "embedding_validation": {
            "vector_count": 216,
            "dimensions": quality.DIMENSIONS,
            "maximum_absolute_norm_error": normalization_error,
            "all_vectors_finite_and_normalized": True,
            "overlength_inputs": 0,
            "truncated_inputs": 0,
            "max_input_tokens_including_special_tokens": acquisition[
                "max_input_tokens"
            ],
        },
        "rankings": ranking_fingerprint,
        "performance": {
            "inference_seconds": acquisition["inference_seconds"],
            "inference_wall_seconds": acquisition["wall_seconds"],
            "lexical_baseline_seconds": lexical_seconds,
            "ranking_and_evaluation_seconds": ranking_and_evaluation_seconds,
            "evaluation_seconds": evaluation_seconds,
            "sampled_peak_process_tree_rss_bytes": acquisition["memory"][
                "observed_peak_total_rss_bytes"
            ],
            "sampled_peak_adapter_rss_bytes": acquisition["memory"][
                "observed_peak_adapter_rss_bytes"
            ],
            "sampled_peak_child_rss_bytes": acquisition["memory"][
                "observed_peak_child_rss_bytes"
            ],
            "sampled_peak_contained_worker_working_set_bytes": acquisition[
                "worker_peak_working_set_bytes_max"
            ],
            "memory_sample_interval_ms": acquisition["memory"]["interval_ms"],
            "memory_samples": acquisition["memory"]["samples"],
        },
        "overall": selected_report["overall"],
        "by_query_type": query_type_metrics,
        "explicit_slice_recall_at_10": {
            "exact_identifier": query_type_metrics["exact_identifier"]["metrics"][
                "recall_at_10"
            ],
            "paraphrase": query_type_metrics["paraphrase"]["metrics"]["recall_at_10"],
        },
        "lexical_baseline": {
            "overall": lexical_report["overall"],
            "by_query_type": lexical_report["by"]["query_type"],
        },
        "verdict": verdict,
        "host": {
            "platform": platform.platform(),
            "python": platform.python_version(),
            "psutil": psutil.__version__,
        },
        "limitations": [
            "Earlier D.1/D.2 exploratory search exposed acceptance provenance, as recorded by the frozen D.3.A summary.",
            "D.2.2.C.2 V2.1 adjudication and fixture freeze also used acceptance passages, judgments, reviewed negatives, and their provenance before this evaluation.",
            "The frozen D.3.A fallback is semantic_only; exact-identifier candidate gates compare that selected run with the fixed FTS5 reference. No hybrid fusion was selected or computed.",
            "Sampled RSS can miss instantaneous peaks; the contained worker also reports its own sampled per-request peak working set.",
        ],
    }
    summary_path = OUTPUT / "summary.json"
    if summary_path.exists():
        previous = bench.load(summary_path)
        require(
            previous["schema_version"] == SCHEMA
            and previous["selection_sha256"] == selection_hash
            and previous["dataset"]["dataset_sha256"] == dataset_entry["dataset_sha256"]
            and previous["rankings"] == ranking_fingerprint,
            "existing acceptance summary identity mismatch",
        )
    else:
        summary_path.write_bytes(bench.canonical(summary))
    print(
        json.dumps(
            {
                "overall": selected_report["overall"],
                "by_query_type": query_type_metrics,
                "explicit_slice_recall_at_10": summary["explicit_slice_recall_at_10"],
                "verdict": verdict,
                "acquisition": acquisition,
            },
            sort_keys=True,
        ),
        flush=True,
    )


if __name__ == "__main__":
    run()

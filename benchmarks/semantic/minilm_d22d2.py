"""Contained MiniLM cosine evaluation on frozen V2.1 development inputs only."""

import json
import math
import os
from pathlib import Path
import platform
import threading
import time

import psutil  # Already installed for measurement; no package acquisition.

import benchmark as bench
from lexical_d22d1 import load_development
import minilm_quality as quality


ROOT = bench.ROOT
WORK = quality.WORKSPACE / "target/semantic-minilm-d22d2-development"
OUTPUT = ROOT / "results/minilm-d22d2-development"
LEXICAL = ROOT / "results/lexical-d22d1-development"
MODEL = (
    quality.WORKSPACE
    / "target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2"
)
SCHEMA = "rd-minilm-d22d2-development-v1"


def require(condition, message):
    if not condition:
        raise bench.BenchmarkError(message)


def verify_model():
    manifest_path = quality.WORKSPACE / "docs/minilm-manifest.json"
    manifest = bench.load(manifest_path)
    for artifact in manifest["artifacts"]:
        path = MODEL / artifact["path"]
        raw = path.read_bytes()
        require(
            len(raw) == artifact["byte_len"]
            and bench.checksum(raw) == artifact["sha256"],
            f"pinned artifact mismatch: {artifact['path']}",
        )
    return bench.checksum(manifest_path.read_bytes())


def verify_lexical(dataset_sha):
    summary_path = LEXICAL / "summary.json"
    run_path = LEXICAL / "improved_fts5_or_v1.run.json"
    summary, run = bench.load(summary_path), bench.load(run_path)
    require(
        summary["split"] == "development" and summary["dataset_sha256"] == dataset_sha,
        "D.1 summary fingerprint mismatch",
    )
    require(
        run["dataset_sha256"] == dataset_sha and run["system"] == "improved_fts5_or_v1",
        "D.1 run fingerprint mismatch",
    )
    return (
        summary,
        run,
        {
            "summary_sha256": bench.checksum(summary_path.read_bytes()),
            "run_sha256": bench.checksum(run_path.read_bytes()),
        },
    )


def cache_path(identity):
    return WORK / "cache" / (bench.checksum(bench.canonical(identity)) + ".json")


class MemorySampler:
    """Observed process-tree RSS; sampled peak can understate an instantaneous peak."""

    def __init__(self, pid):
        self.pid = pid
        self.stop = threading.Event()
        self.peak_total = 0
        self.peak_adapter = 0
        self.peak_worker = 0
        self.samples = 0
        self.thread = threading.Thread(target=self.run, daemon=True)

    def run(self):
        while not self.stop.is_set():
            try:
                parent = psutil.Process(self.pid)
                adapter = parent.memory_info().rss
                children = parent.children(recursive=True)
                worker = sum(
                    child.memory_info().rss for child in children if child.is_running()
                )
                self.peak_adapter = max(self.peak_adapter, adapter)
                self.peak_worker = max(self.peak_worker, worker)
                self.peak_total = max(self.peak_total, adapter + worker)
                self.samples += 1
            except (psutil.NoSuchProcess, psutil.AccessDenied):
                pass
            self.stop.wait(0.02)

    def start(self):
        self.thread.start()

    def close(self):
        self.stop.set()
        self.thread.join(timeout=2)
        require(
            not self.thread.is_alive() and self.samples > 0,
            "memory sampler did not finish",
        )
        return {
            "interval_ms": 20,
            "samples": self.samples,
            "observed_peak_total_rss_bytes": self.peak_total,
            "observed_peak_adapter_rss_bytes": self.peak_adapter,
            "observed_peak_child_rss_bytes": self.peak_worker,
        }


def acquire(rows, engine, dataset_sha):
    marker = {"schema_version": SCHEMA, "dataset_sha256": dataset_sha, "engine": engine}
    if WORK.exists():
        require(
            bench.load(WORK / "marker.json") == marker,
            "existing work directory identity mismatch",
        )
    else:
        WORK.mkdir(parents=True)
        (WORK / "marker.json").write_bytes(bench.canonical(marker))
    (WORK / "cache").mkdir(exist_ok=True)
    require(not (WORK / "acquisition.lock").exists(), "acquisition already active")
    (WORK / "acquisition.lock").write_text(str(os.getpid()), encoding="ascii")
    items = [
        (kind, row)
        for kind, records in (("document", rows["corpus"]), ("query", rows["queries"]))
        for row in records
    ]
    require(len(items) == 204, "unexpected development input count")
    stats = {
        "inputs": len(items),
        "cache_hits": 0,
        "cache_invalid": 0,
        "inferred": 0,
        "preflight_count": 0,
        "max_input_tokens": 0,
        "inference_seconds": 0.0,
        "worker_exits_confirmed": 0,
    }
    started = time.monotonic()
    vectors = {"document": {}, "query": {}}
    try:
        with (WORK / "adapter.log").open("ab", buffering=0) as log:
            adapter = quality.Adapter(log)
            sampler = MemorySampler(adapter.process.pid)
            sampler.start()
            closed = False
            try:
                counts = {}
                for kind, row in items:
                    status, count, _ = adapter.request(b"P", row["text"])
                    require(
                        status == "preflight" and 1 <= count <= 128,
                        f"overlength or failed preflight: {kind}/{row['id']}/{status}",
                    )
                    counts[(kind, row["id"])] = count
                    stats["preflight_count"] += 1
                    stats["max_input_tokens"] = max(stats["max_input_tokens"], count)
                for kind, row in items:
                    identity = quality.cache_identity(engine, kind, row)
                    path = cache_path(identity)
                    cached = None
                    if path.exists():
                        try:
                            cached = quality.read_cache(path, identity)
                            require(
                                cached["token_count"] == counts[(kind, row["id"])],
                                "cache token count differs from preflight",
                            )
                        except (ValueError, KeyError, TypeError, OSError):
                            stats["cache_invalid"] += 1
                            cached = None
                    if cached is None:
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
                            "contained worker cleanup unconfirmed",
                        )
                        stats["worker_exits_confirmed"] += 1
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
                "adapter cleanup unconfirmed",
            )
        stats["wall_seconds"] = time.monotonic() - started
        stats["memory"] = memory
        stats["adapter_exit_code"] = adapter.process.returncode
        stats["resource_cleanup_confirmed"] = True
        require(
            len(vectors["document"]) == 144 and len(vectors["query"]) == 60,
            "incomplete development embeddings",
        )
        return vectors, stats
    finally:
        (WORK / "acquisition.lock").unlink()


def run():
    # This loader hashes only the frozen development split before any inference.
    rows, manifest = load_development()
    require(
        len(rows["corpus"]) == 144 and len(rows["queries"]) == 60,
        "V2.1 development count mismatch",
    )
    model_sha = verify_model()
    lexical, lexical_run, lexical_hashes = verify_lexical(manifest["dataset_sha256"])
    engine = quality.engine_identity(manifest)
    prior = (
        bench.load(OUTPUT / "summary.json")
        if (OUTPUT / "summary.json").exists()
        else None
    )
    if prior is not None:
        require(
            prior["schema_version"] == SCHEMA
            and prior["dataset_sha256"] == manifest["dataset_sha256"]
            and prior["engine"] == engine,
            "existing result identity mismatch",
        )
    vectors, acquisition = acquire(rows, engine, manifest["dataset_sha256"])
    initial_acquisition = (
        prior["acquisition"]
        if prior is not None and acquisition["inferred"] == 0
        else acquisition
    )
    norm_error = max(
        abs(math.sqrt(math.fsum(value * value for value in vector)) - 1.0)
        for group in vectors.values()
        for vector in group.values()
    )
    metadata = {row["id"]: row for row in rows["metadata"]}
    queries = [
        dict(
            row,
            **{
                key: value
                for key, value in metadata[row["id"]].items()
                if key not in ("id", "identifier")
            },
        )
        for row in rows["queries"]
    ]
    rankings = {
        row["id"]: quality.cosine_rank(vectors["document"], vectors["query"][row["id"]])
        for row in queries
    }
    require(
        rankings
        == {
            row["id"]: quality.cosine_rank(
                vectors["document"], vectors["query"][row["id"]]
            )
            for row in queries
        },
        "cosine ranking nondeterministic",
    )
    scored_run = {
        "schema_version": bench.RUN_SCHEMA,
        "dataset_sha256": manifest["dataset_sha256"],
        "system": "minilm_exact_cosine_d22d2",
        "rankings": [
            {"query_id": row["id"], "results": rankings[row["id"]]} for row in queries
        ],
    }
    report = bench.evaluate(
        rows["corpus"], queries, rows["qrels"], manifest, scored_run
    )
    lexical_report = bench.evaluate(
        rows["corpus"], queries, rows["qrels"], manifest, lexical_run
    )
    require(
        lexical_report["overall"]
        == lexical["systems"]["improved_fts5_or_v1"]["overall"],
        "D.1 lexical metrics differ from saved report",
    )
    worst = sorted(
        report["per_query"],
        key=lambda row: (row["metrics"]["ndcg_at_10"], row["query_id"]),
    )[:5]
    query_texts = {row["id"]: row["text"] for row in queries}
    positives = {}
    for row in rows["qrels"]:
        positives.setdefault(row["query_id"], []).append(row["document_id"])
    summary = {
        "schema_version": SCHEMA,
        "split": "development",
        "dataset_sha256": manifest["dataset_sha256"],
        "manifest_sha256": bench.checksum((ROOT / "v2.1/manifest.json").read_bytes()),
        "protocol_sha256": manifest["spec_sha256"]["protocol.json"],
        "model_manifest_sha256": model_sha,
        "engine": engine,
        "lexical_artifacts_sha256": lexical_hashes,
        "configuration": {
            "text": engine["text_policy"],
            "retrieval": "exact cosine over all 144 development passages; depth 50; descending score, document ID ascending ties",
            "containment": "unchanged debug adapter and NativeRuntimeWorker; AppContainer, Job Object, 256 MiB worker/job limit, exact-model SID grants and cleanup, 60-second inference deadline",
        },
        "acquisition": initial_acquisition,
        "resume_validation": acquisition if prior is not None else None,
        "embedding_validation": {
            "finite_normalized_vectors": 204,
            "dimensions": quality.DIMENSIONS,
            "maximum_absolute_norm_error": norm_error,
            "overlength_or_truncated_inputs": 0,
        },
        "ranking_deterministic": True,
        "zero_result_queries": sum(not values for values in rankings.values()),
        "overall": report["overall"],
        "by": {
            key: report["by"][key]
            for key in ("domain", "query_type", "acceptance_group")
        },
        "lexical_comparison": {
            "overall": lexical_report["overall"],
            "by_query_type": lexical_report["by"]["query_type"],
            "zero_result_queries": sum(
                not row["results"] for row in lexical_run["rankings"]
            ),
        },
        "failure_cases": [
            {
                "query_id": row["query_id"],
                "query_text": query_texts[row["query_id"]],
                "query_type": row["query_type"],
                "ndcg_at_10": row["metrics"]["ndcg_at_10"],
                "recall_at_10": row["metrics"]["recall_at_10"],
                "top_document_ids": [
                    hit["document_id"] for hit in rankings[row["query_id"]][:3]
                ],
                "positive_ranks": sorted(
                    [
                        next(
                            (
                                rank
                                for rank, hit in enumerate(rankings[row["query_id"]], 1)
                                if hit["document_id"] == doc_id
                            ),
                            None,
                        )
                        for doc_id in positives[row["query_id"]]
                    ],
                    key=lambda value: (value is None, value),
                ),
            }
            for row in worst
        ],
        "host": {
            "platform": platform.platform(),
            "python": platform.python_version(),
            "psutil": psutil.__version__,
        },
        "limitations": [
            "The runner loads only V2.1 development; no acceptance rankings or judgments enter retrieval or evaluation.",
            "Observed memory is sampled process-tree RSS and may understate instantaneous peak.",
            "Quantized AVX2 MiniLM on this host does not establish CPU portability or production readiness.",
        ],
    }
    OUTPUT.mkdir(parents=True, exist_ok=True)
    (OUTPUT / "run.json").write_bytes(bench.canonical(scored_run))
    (OUTPUT / "evaluation.json").write_bytes(bench.canonical(report))
    (OUTPUT / "summary.json").write_bytes(bench.canonical(summary))
    print(
        json.dumps(
            {
                "overall": report["overall"],
                "lexical": lexical_report["overall"],
                "acquisition": acquisition,
                "zero_result_queries": summary["zero_result_queries"],
            },
            sort_keys=True,
        ),
        flush=True,
    )


if __name__ == "__main__":
    run()

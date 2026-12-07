"""Benchmark-only actual MiniLM acquisition, cache and retrieval comparison."""

import argparse
import json
import math
import os
from pathlib import Path
import platform
import queue
import struct
import subprocess
import threading
import time

import benchmark as bench

WORKSPACE = bench.ROOT.parents[1]
CACHE_SCHEMA = "rd-minilm-benchmark-cache-v1"
DIMENSIONS = 384
RRF_K = 60
RETRIEVAL_DEPTH = 50


def input_text(row):
    # Fixed before the run: passage body or query text, no title/category/qrels.
    return row["text"]


def engine_identity(manifest):
    paths = {
        "model_tokenizer_manifest": WORKSPACE / "docs/minilm-manifest.json",
        "runtime_manifest": WORKSPACE / "docs/onnxruntime-1.31.0-win-x64-cpu.json",
        "worker_binary": WORKSPACE / "target/debug/recalldesk-inference-worker.exe",
        "adapter_binary": WORKSPACE / "target/debug/examples/semantic_embeddings.exe",
    }
    return {
        "schema_version": CACHE_SCHEMA,
        "artifacts_sha256": {
            key: bench.checksum(path.read_bytes()) for key, path in paths.items()
        },
        "corpus_sha256": manifest["files_sha256"]["corpus.jsonl"],
        "queries_sha256": manifest["files_sha256"]["queries.jsonl"],
        "text_policy": "body-only; unchanged UTF-8; reject overlength; no prefixes",
        "dimensions": DIMENSIONS,
    }


def cache_identity(engine, kind, row):
    return dict(
        engine=engine,
        kind=kind,
        input_id=row["id"],
        input_sha256=bench.checksum(input_text(row).encode("utf-8")),
    )


def validate_vector(values):
    if not isinstance(values, list) or len(values) != DIMENSIONS:
        raise bench.BenchmarkError("cached embedding dimensions")
    if any(
        type(value) not in (int, float) or abs(value) > 1.01 or not math.isfinite(value)
        for value in values
    ):
        raise bench.BenchmarkError("cached embedding finite values")
    norm = math.sqrt(math.fsum(value * value for value in values))
    if not math.isfinite(norm) or abs(norm - 1) > 0.01:
        raise bench.BenchmarkError("cached embedding normalization")
    return values


def read_cache(path, identity):
    row = bench.load(path)
    bench.require_keys(row, ("identity", "token_count", "embedding"), "cache entry")
    if row["identity"] != identity:
        raise bench.BenchmarkError("cache identity mismatch")
    if type(row["token_count"]) is not int or not 1 <= row["token_count"] <= 128:
        raise bench.BenchmarkError("cached token count")
    validate_vector(row["embedding"])
    return row


def write_cache(path, identity, tokens, values):
    validate_vector(values)
    if type(tokens) is not int or not 1 <= tokens <= 128:
        raise bench.BenchmarkError("cached token count")
    row = {"identity": identity, "token_count": tokens, "embedding": values}
    temporary = path.with_suffix(".tmp")
    with temporary.open("wb") as stream:
        stream.write(bench.canonical(row))
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(temporary, path)


class Adapter:
    def __init__(self, log):
        self.messages = queue.Queue(maxsize=32)
        self.log = log
        self.process = subprocess.Popen(
            [str(WORKSPACE / "target/debug/examples/semantic_embeddings.exe")],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=log,
        )
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()
        if self.receive()[0] != "ready":
            raise bench.BenchmarkError("MiniLM adapter startup")

    def _read(self):
        for raw in self.process.stdout:
            if raw.startswith(b"RDBENCH1\t"):
                self.messages.put(raw.decode("utf-8").strip().split("\t", 3)[1:])
            else:
                self.log.write(raw)
        self.messages.put(None)

    def receive(self):
        try:
            message = self.messages.get(timeout=75)
        except queue.Empty as error:
            raise bench.BenchmarkError("bounded adapter response timeout") from error
        if message is None:
            raise bench.BenchmarkError(f"adapter exited: {self.process.poll()}")
        status, tokens, values = message
        return status, int(tokens), json.loads(values)

    def request(self, mode, text):
        raw = text.encode("utf-8")
        self.process.stdin.write(mode + struct.pack("<I", len(raw)) + raw)
        self.process.stdin.flush()
        return self.receive()

    def close(self):
        self.process.stdin.close()
        try:
            code = self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=5)
            raise bench.BenchmarkError("adapter failed to exit cleanly") from None
        self.reader.join(timeout=5)
        self.process.stdout.close()
        if code != 0 or self.reader.is_alive():
            raise bench.BenchmarkError(f"adapter cleanup failed: {code}")


def acquire(output):
    started = time.monotonic()
    docs, queries, _, manifest, _ = bench.generate()
    engine = engine_identity(manifest)
    if output.exists():
        if bench.load(output / "benchmark-marker.json") != {
            "schema_version": CACHE_SCHEMA
        }:
            raise bench.BenchmarkError("unowned benchmark directory")
    else:
        output.mkdir(parents=True)
        (output / "benchmark-marker.json").write_bytes(
            bench.canonical({"schema_version": CACHE_SCHEMA})
        )
    lock = output / "acquisition.lock"
    with lock.open("x"):
        pass
    try:
        cache = output / "cache"
        cache.mkdir(exist_ok=True)
        stats = {
            "schema_version": "rd-minilm-acquisition-v1",
            "engine": engine,
            "dataset": manifest,
            "host": {
                "platform": platform.platform(),
                "python": platform.python_version(),
            },
            "preflight": [],
            "failures": [],
            "cache_hits": 0,
            "cache_invalid": 0,
            "inferred": 0,
            "completed": 0,
            "elapsed_seconds": 0,
        }
        with (output / "adapter.log").open("ab", buffering=0) as log:
            adapter = Adapter(log)
            try:
                items = [
                    (kind, row)
                    for kind, rows in (("document", docs), ("query", queries))
                    for row in rows
                ]
                # Every input is checked before any costly worker sessions start.
                for kind, row in items:
                    status, tokens, _ = adapter.request(b"P", input_text(row))
                    stats["preflight"].append(
                        {
                            "kind": kind,
                            "input_id": row["id"],
                            "status": status,
                            "token_count": tokens,
                        }
                    )
                (output / "preflight.json").write_bytes(
                    bench.canonical(stats["preflight"])
                )
                print(
                    f"preflight={len(items)} overlength={sum(x['status']=='overlength' for x in stats['preflight'])}",
                    flush=True,
                )
                for (kind, row), preflight in zip(items, stats["preflight"]):
                    if preflight["status"] != "preflight":
                        stats["failures"].append(preflight)
                        continue
                    identity = cache_identity(engine, kind, row)
                    path = cache / (bench.checksum(bench.canonical(identity)) + ".json")
                    cached = None
                    if path.exists():
                        try:
                            cached = read_cache(path, identity)
                        except (ValueError, KeyError, TypeError, OSError):
                            stats["cache_invalid"] += 1
                    if cached is not None:
                        stats["cache_hits"] += 1
                    else:
                        status, tokens, values = adapter.request(b"E", input_text(row))
                        if status != "ok":
                            stats["failures"].append(
                                {"kind": kind, "input_id": row["id"], "status": status}
                            )
                            continue
                        write_cache(path, identity, tokens, values)
                        stats["inferred"] += 1
                    stats["completed"] += 1
                    stats["elapsed_seconds"] = time.monotonic() - started
                    (output / "acquisition.json").write_bytes(bench.canonical(stats))
                    if stats["completed"] % 10 == 0:
                        print(
                            f"completed={stats['completed']}/{len(items)} inferred={stats['inferred']} hits={stats['cache_hits']} elapsed={stats['elapsed_seconds']:.1f}s",
                            flush=True,
                        )
            finally:
                adapter.close()
        stats["elapsed_seconds"] = time.monotonic() - started
        (output / "acquisition.json").write_bytes(bench.canonical(stats))
        print(
            json.dumps(
                {
                    key: stats[key]
                    for key in (
                        "completed",
                        "cache_hits",
                        "cache_invalid",
                        "inferred",
                        "elapsed_seconds",
                        "failures",
                    )
                }
            ),
            flush=True,
        )
    finally:
        lock.unlink()


def ordered_hits(scores, depth=RETRIEVAL_DEPTH):
    return [
        {"document_id": doc, "score": score}
        for doc, score in sorted(scores.items(), key=lambda pair: (-pair[1], pair[0]))[
            :depth
        ]
    ]


def cosine_rank(documents, query):
    validate_vector(query)
    qnorm = math.sqrt(math.fsum(x * x for x in query))
    scores = {}
    for doc_id, vector in documents.items():
        validate_vector(vector)
        norm = math.sqrt(math.fsum(x * x for x in vector))
        scores[doc_id] = math.fsum(a * b for a, b in zip(query, vector)) / (
            qnorm * norm
        )
    return ordered_hits(scores)


def rrf_rank(lexical, dense):
    scores = {}
    for ranking in (lexical, dense):
        ids = [hit["document_id"] for hit in ranking]
        if len(ids) != len(set(ids)):
            raise bench.BenchmarkError("RRF input must have unique documents")
        for rank, hit in enumerate(ranking[:RETRIEVAL_DEPTH], 1):
            doc_id = hit["document_id"]
            scores[doc_id] = scores.get(doc_id, 0.0) + 1.0 / (RRF_K + rank)
    return ordered_hits(scores)


def frame(text):
    data = text.encode("utf-8")
    return struct.pack("<I", len(data)) + data


def lexical_rankings(docs, queries, output):
    # Actual existing FullTextEngine and database-owned enabled-root filtering.
    # Only invented metadata fixtures are written; the database stays in memory.
    with (output / "lexical.log").open("wb") as log:
        process = subprocess.Popen(
            [str(WORKSPACE / "target/debug/examples/semantic_lexical.exe")],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=log,
        )
        try:
            process.stdin.write(struct.pack("<I", len(docs)))
            for doc in docs:
                process.stdin.write(frame(doc["id"]) + frame(input_text(doc)))
            process.stdin.flush()
            if process.stdout.readline().strip() != b"RDBM25\tready":
                raise bench.BenchmarkError(
                    "existing FTS5 baseline startup failed; see lexical.log"
                )
            rankings = {}
            for query in queries:
                process.stdin.write(b"Q" + frame(input_text(query)))
                process.stdin.flush()
                raw = process.stdout.readline()
                if not raw.startswith(b"RDBM25\t"):
                    raise bench.BenchmarkError(
                        "existing FTS5 query failed; see lexical.log"
                    )
                rows = json.loads(raw.split(b"\t", 1)[1])
                rankings[query["id"]] = ordered_hits(dict(rows))
            process.stdin.close()
            if process.wait(timeout=10) != 0:
                raise bench.BenchmarkError("existing FTS5 adapter exit failure")
            return rankings
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
            process.stdout.close()
            if not process.stdin.closed:
                process.stdin.close()


def rank_and_evaluate(output):
    started = time.monotonic()
    if (output / "acquisition.lock").exists():
        raise bench.BenchmarkError(
            "acquisition still active; wait for confirmed adapter exit"
        )
    if bench.load(output / "benchmark-marker.json") != {"schema_version": CACHE_SCHEMA}:
        raise bench.BenchmarkError("unowned benchmark directory")
    docs, queries, qrels, manifest, _ = bench.generate()
    acquisition = bench.load(output / "acquisition.json")
    engine = engine_identity(manifest)
    if acquisition["engine"] != engine:
        raise bench.BenchmarkError(
            "current worker/model/tokenizer identity differs from acquisition"
        )
    vectors, missing, invalid = {"document": {}, "query": {}}, [], []
    for kind, rows in (("document", docs), ("query", queries)):
        for row in rows:
            identity = cache_identity(engine, kind, row)
            path = (
                output / "cache" / (bench.checksum(bench.canonical(identity)) + ".json")
            )
            if not path.exists():
                missing.append({"kind": kind, "input_id": row["id"]})
                continue
            try:
                cached = read_cache(path, identity)
                vectors[kind][row["id"]] = cached["embedding"]
            except (ValueError, KeyError, TypeError, OSError):
                invalid.append({"kind": kind, "input_id": row["id"]})
    if missing or invalid:
        (output / "incomplete.json").write_bytes(
            bench.canonical({"missing": missing, "invalid": invalid})
        )
        # Never silently reduce the common candidate universe or query set.
        raise bench.BenchmarkError(
            "incomplete embeddings; cannot compare identical 600-document universes; see incomplete.json"
        )
    lexical = lexical_rankings(docs, queries, output)
    dense = {
        query["id"]: cosine_rank(vectors["document"], vectors["query"][query["id"]])
        for query in queries
    }
    hybrid = {
        query["id"]: rrf_rank(lexical[query["id"]], dense[query["id"]])
        for query in queries
    }
    systems = {
        "existing_fts5_bm25": lexical,
        "minilm_exact_cosine": dense,
        "rrf_k60_equal_weights": hybrid,
    }
    reports, failures = {}, {}
    query_map, doc_map = {row["id"]: row for row in queries}, {
        row["id"]: row for row in docs
    }
    for name, rankings in systems.items():
        # Retrieval has finished; only evaluation/failure inspection sees qrels.
        run = {
            "schema_version": bench.RUN_SCHEMA,
            "dataset_sha256": manifest["dataset_sha256"],
            "system": name,
            "rankings": [
                {"query_id": query["id"], "results": rankings[query["id"]]}
                for query in queries
            ],
        }
        report = bench.evaluate(docs, queries, qrels, manifest, run)
        (output / f"{name}.run.json").write_bytes(bench.canonical(run))
        (output / f"{name}.evaluation.json").write_bytes(bench.canonical(report))
        reports[name] = {
            "overall": report["overall"],
            "by": report["by"],
            "missing_queries": report["missing_queries"],
            "zero_result_queries": sum(not ranking for ranking in rankings.values()),
        }
        worst = sorted(
            [row for row in report["per_query"] if row["metrics"]["ndcg_at_10"] < 1.0],
            key=lambda row: (row["metrics"]["ndcg_at_10"], row["query_id"]),
        )[:3]
        failures[name] = [
            {
                "query_id": row["query_id"],
                "query": query_map[row["query_id"]]["text"],
                "metrics": row["metrics"],
                "top_hits": [
                    {
                        "id": hit["document_id"],
                        "text": doc_map[hit["document_id"]]["text"],
                    }
                    for hit in rankings[row["query_id"]][:3]
                ],
                "relevant": [
                    {
                        "id": rel["document_id"],
                        "grade": rel["grade"],
                        "text": doc_map[rel["document_id"]]["text"],
                    }
                    for rel in qrels
                    if rel["query_id"] == row["query_id"]
                ],
            }
            for row in worst
        ]
    # Freeze the acquisition evidence before any subsequent cache-resume check.
    initial = output / "initial-acquisition.json"
    if not initial.exists():
        initial.write_bytes(bench.canonical(acquisition))
    summary = {
        "schema_version": "rd-minilm-quality-v1",
        "dataset": manifest,
        "engine": engine,
        "acquisition": acquisition,
        "ranking_policy": {
            "candidate_documents": len(docs),
            "depth_per_branch": RETRIEVAL_DEPTH,
            "rrf_k": RRF_K,
            "rrf_weights": [1, 1],
            "lexical": "existing FullTextEngine literal whitespace parts AND; unicode61; BM25",
            "ties": "document ID ascending; branch scores descending",
            "text": engine["text_policy"],
            "qrels_used_for_ranking": False,
        },
        "overlength_documents": sum(
            row["kind"] == "document" and row["status"] == "overlength"
            for row in acquisition["preflight"]
        ),
        "overlength_queries": sum(
            row["kind"] == "query" and row["status"] == "overlength"
            for row in acquisition["preflight"]
        ),
        "failed_embeddings": sum(
            row["status"] != "overlength" for row in acquisition["failures"]
        ),
        "missing_document_embeddings": 0,
        "missing_query_embeddings": 0,
        "cache_validation": {
            "validated_vectors": sum(len(rows) for rows in vectors.values()),
            "dimensions": DIMENSIONS,
            "maximum_absolute_norm_error": max(
                abs(math.sqrt(math.fsum(value * value for value in vector)) - 1.0)
                for rows in vectors.values()
                for vector in rows.values()
            ),
            "maximum_input_tokens": max(
                row["token_count"] for row in acquisition["preflight"]
            ),
        },
        "reports": reports,
        "representative_failures": failures,
        "ranking_evaluation_seconds": time.monotonic() - started,
    }
    (output / "summary.json").write_bytes(bench.canonical(summary))
    print(
        json.dumps(
            {name: row["overall"] for name, row in reports.items()}, sort_keys=True
        ),
        flush=True,
    )
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["acquire", "evaluate"])
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.command == "acquire":
        acquire(args.output)
    else:
        rank_and_evaluate(args.output)


if __name__ == "__main__":
    main()

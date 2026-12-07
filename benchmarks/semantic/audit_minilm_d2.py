"""Read-only D.2 audit; cached vectors, independent metrics and SQLite controls.

Reference tokenization requires the already installed `tokenizers` package.
Only --replay runs inference (12 contained requests); never acquires models.
"""

import argparse
from collections import Counter, defaultdict
import math
from pathlib import Path
import re
import sqlite3
import subprocess

import benchmark as bench
import minilm_quality as quality

BASELINE = bench.ROOT / "results/minilm-d2-20261207.json"
MODEL = quality.WORKSPACE / "target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2"
SYSTEMS = ("existing_fts5_bm25", "minilm_exact_cosine", "rrf_k60_equal_weights")


def require(condition, label):
    if not condition:
        raise bench.BenchmarkError(label)


def reference_metrics(ids, grades):
    # Separate implementation: cumulative binary hits, rank discounts and gains.
    hits = [int(doc in grades) for doc in ids[:10]]
    gains = [2 ** grades.get(doc, 0) - 1 for doc in ids[:10]]
    discounts = [math.log(2) / math.log(i + 2) for i in range(10)]
    ideal = sorted((2**grade - 1 for grade in grades.values()), reverse=True)[:10]
    return {
        **{f"recall_at_{k}": sum(hits[:k]) / len(grades) for k in (1, 5, 10)},
        "mrr_at_10": 1 / (hits.index(1) + 1) if 1 in hits else 0.0,
        "ndcg_at_10": sum(g * d for g, d in zip(gains, discounts))
        / sum(g * d for g, d in zip(ideal, discounts)),
    }


def literal_match(text):
    return " AND ".join(
        '"' + part.replace('"', '""') + '"'
        for part in text.split() if any(ch.isalnum() for ch in part)
    )


def neutral(text):
    text = re.sub(r"Velnora-[0-9a-f]{8}", "ENTITY", text)
    return re.sub(r"RD-[0-9A-F]{12}", "TAG", text)


def reference_tokenization(items):
    from tokenizers import Tokenizer
    import tokenizers

    tokenizer = Tokenizer.from_file(str(MODEL / "tokenizer.json"))
    tokenizer.no_truncation()
    tokenizer.enable_padding(length=128)
    executable = quality.WORKSPACE / "target/debug/examples/semantic_tokenizer_audit.exe"
    # Batch a bounded synthetic input set, with communicate timeout and no ORT.
    process = subprocess.run(
        [str(executable)], input=b"".join(quality.frame(row["text"]) for row in items),
        capture_output=True, timeout=60, check=True,
    )
    import json
    actual = [json.loads(line) for line in process.stdout.splitlines()]
    require(len(actual) == len(items), "tokenizer diagnostic response count")
    mismatches = []
    for row, rust in zip(items, actual):
        ref = tokenizer.encode(row["text"])
        expected = dict(input_ids=ref.ids, attention_mask=ref.attention_mask,
                        token_type_ids=ref.type_ids)
        if rust != expected:
            mismatches.append({"id": row["id"], "text": row["text"],
                               "rust": rust, "reference": expected})
    return {"library": "tokenizers", "version": tokenizers.__version__,
            "checked": len(items), "mismatches": mismatches}


def audit(source, output, replay=False, replay_evidence=None):
    # Refuse adoption/overwrite, and never call acquire or write into source.
    output.mkdir(parents=True, exist_ok=False)
    baseline = bench.load(BASELINE)
    docs, queries, qrels, manifest, _ = bench.generate()
    require(manifest == baseline["dataset"] == bench.load(bench.ROOT / "expected-manifest.json"),
            "frozen dataset identity")
    require(not (source / "acquisition.lock").exists(), "acquisition active")
    require(quality.engine_identity(manifest) == baseline["engine"], "baseline engine identity")
    frozen_paths = [BASELINE, *(source / n for n in baseline["run_artifacts_sha256"])]
    before = {str(p): bench.checksum(p.read_bytes()) for p in frozen_paths}
    require(all(before[str(source / n)] == h for n, h in baseline["run_artifacts_sha256"].items()),
            "saved run hashes")
    cache_hashes = {p.name: bench.checksum(p.read_bytes()) for p in sorted((source / "cache").glob("*.json"))}
    fingerprint = bench.checksum(bench.canonical(cache_hashes))
    require(fingerprint == baseline["execution"]["cache_records_fingerprint_sha256"], "cache fingerprint")
    vectors = {"document": {}, "query": {}}
    tokens = {}
    for kind, rows in (("document", docs), ("query", queries)):
        for row in rows:
            identity = quality.cache_identity(baseline["engine"], kind, row)
            path = source / "cache" / (bench.checksum(bench.canonical(identity)) + ".json")
            cached = quality.read_cache(path, identity)
            vectors[kind][row["id"]] = cached["embedding"]
            tokens[row["id"]] = cached["token_count"]
    require(len(cache_hashes) == len(tokens) == 840, "exact cache membership")
    grades = defaultdict(dict)
    for row in qrels:
        grades[row["query_id"]][row["document_id"]] = row["grade"]
    spec = bench.load(bench.ROOT / "spec.json")
    judgments = bench.load(bench.ROOT / "judgments.json")["relevance"]
    prefix = spec["generator_version"] + ":" + spec["seed"] + ":"
    roles, query_scenarios = {}, {}
    for topic in spec["topics"]:
        for variant in range(spec["entities_per_topic"]):
            key = f"{topic['domain']}:{topic['name']}:{variant}"
            for role in spec["roles"]:
                doc = "d-" + bench.checksum((prefix + key + ":" + role).encode())[:20]
                roles[doc] = (key, role)
            for query_type in judgments:
                qid = "q-" + bench.checksum((prefix + key + ":" + query_type).encode())[:20]
                query_scenarios[qid] = key
    require(set(roles) == {d["id"] for d in docs}, "document role mapping")
    require(set(query_scenarios) == {q["id"] for q in queries}, "query mapping")
    for query in queries:
        expected = judgments[query["query_type"]]
        if query["query_type"] == "technical_document":
            expected = expected[query["acceptance_group"]]
        actual = {}
        for doc, grade in grades[query["id"]].items():
            scenario, role = roles[doc]
            require(scenario == query_scenarios[query["id"]], "cross-scenario qrel")
            actual[role] = grade
        require(actual == expected, "judgment-to-document role mapping")
    runs = {name: bench.load(source / (name + ".run.json")) for name in SYSTEMS}
    rankings = {name: {q["query_id"]: q["results"] for q in run["rankings"]}
                for name, run in runs.items()}
    reports = {}
    for name, run in runs.items():
        evaluated = bench.evaluate(docs, queries, qrels, manifest, run)
        require(evaluated == bench.load(source / (name + ".evaluation.json")), "evaluation replay")
        independent = []
        for row in evaluated["per_query"]:
            ids = [h["document_id"] for h in rankings[name][row["query_id"]]]
            values = reference_metrics(ids, grades[row["query_id"]])
            require(all(abs(values[k] - row["metrics"][k]) < 1e-14 for k in bench.METRICS),
                    "independent per-query metrics")
            independent.append(values)
        metrics = {k: sum(row[k] for row in independent) / len(queries) for k in bench.METRICS}
        require(all(abs(metrics[k] - baseline["reports"][name]["overall"]["metrics"][k]) < 1e-14
                    for k in bench.METRICS), "independent aggregate metrics")
        reports[name] = evaluated["overall"]

    # All cache-based exact-cosine rankings, independently scored without calling cosine_rank.
    max_score_delta = 0.0
    for query in queries:
        q = vectors["query"][query["id"]]
        def cosine(v):
            return sum(a * b for a, b in zip(q, v)) / math.sqrt(sum(a*a for a in q) * sum(b*b for b in v))
        scores = {doc: cosine(v) for doc, v in vectors["document"].items()}
        ordered = sorted(scores, key=lambda doc: (-scores[doc], doc))[:50]
        saved = rankings[SYSTEMS[1]][query["id"]]
        require(ordered == [hit["document_id"] for hit in saved], "independent cosine order")
        max_score_delta = max(max_score_delta, *(abs(scores[h["document_id"]] - h["score"]) for h in saved))

    changed, grade_changed, changed_examples = 0, 0, []
    for query in queries:
        qid = query["id"]
        lexical, dense, hybrid = (rankings[name][qid] for name in SYSTEMS)
        # Independent RRF by document membership/rank rather than score accumulation.
        positions = [{h["document_id"]: i + 1 for i, h in enumerate(branch[:50])}
                     for branch in (lexical, dense)]
        fusion = {doc: sum(1 / (60 + p[doc]) for p in positions if doc in p)
                  for doc in set().union(*positions)}
        expected = sorted(fusion, key=lambda doc: (-fusion[doc], doc))[:50]
        require(expected == [h["document_id"] for h in hybrid], "independent RRF order")
        require(all(abs(fusion[h["document_id"]] - h["score"]) < 1e-15 for h in hybrid), "RRF score")
        d, h = ([x["document_id"] for x in branch[:10]] for branch in (dense, hybrid))
        if d != h:
            changed += 1
            gd, gh = ([grades[qid].get(doc, 0) for doc in branch] for branch in (d, h))
            grade_changed += gd != gh
            if len(changed_examples) < 3:
                changed_examples.append(dict(query_id=qid, dense=d, hybrid=h, dense_grades=gd, hybrid_grades=gh))

    # sqlite3 is diagnostic-only and in-memory; native controls check its membership semantics.
    connection = sqlite3.connect(":memory:")
    connection.execute("PRAGMA temp_store=MEMORY")
    connection.execute("CREATE VIRTUAL TABLE passages USING fts5(id UNINDEXED, text, tokenize='unicode61')")
    connection.executemany("INSERT INTO passages VALUES (?,?)", [(d["id"], d["text"]) for d in docs])
    def matches(text):
        expression = literal_match(text)
        if not expression:
            return set()
        return {row[0] for row in connection.execute("SELECT id FROM passages WHERE passages MATCH ?", (expression,))}
    empty = Counter()
    absent = Counter()
    no_common = 0
    for query in queries:
        ids = matches(query["text"])
        require(ids == {h["document_id"] for h in rankings[SYSTEMS[0]][query["id"]]}, "SQLite lexical membership")
        if not ids:
            empty[query["query_type"]] += 1
            missing = [part for part in query["text"].split() if any(ch.isalnum() for ch in part) and not matches(part)]
            absent.update(missing)
            no_common += not missing
    first = docs[0]
    entity = first["title"].split()[0]
    tag = re.search(r"RD-[0-9A-F]{12}", next(d["text"] for d in docs if entity in d["text"] and "handbook, record" in d["text"]))[0]
    control_texts = [entity, tag, tag + "-OLD", "clamp_zero", "clamp zero", "clampzero",
                     "i32", "Option<u32>", 'root:arbitrary OR hidden:true']
    controls = [{"id": f"control-{i}", "text": text} for i, text in enumerate(control_texts)]
    native = quality.lexical_rankings(docs, controls, output)
    for query in controls:
        require(matches(query["text"]) == {h["document_id"] for h in native[query["id"]]}, "native lexical control")
    connection.close()

    tokenization = reference_tokenization(docs + queries)
    require(not tokenization["mismatches"], "baseline reference tokenizer parity")
    preflight = bench.load(source / "preflight.json")
    require({r["input_id"]: r["token_count"] for r in preflight} == tokens, "preflight cache token counts")
    # Separate out-of-corpus probes never change cached inputs or acceptance queries.
    probes = [{"id": str(i), "text": text} for i, text in enumerate(
        ["Café — résumé", "[MASK]", "«hello»", "a\u200bb", "中文", "fn clamp_zero(x: i32) -> i32 { x.max(0) }"])]
    edges = reference_tokenization(probes)

    # Choose one primary passage and one paraphrase query per domain, independent of results.
    sample = []
    for domain in sorted({d["domain"] for d in docs}):
        sample.append(next(d for d in docs if d["domain"] == domain and "handbook, record" in d["text"]))
        sample.append(next(q for q in queries if q["domain"] == domain and q["query_type"] == "paraphrase"))
    replay_rows = []
    replay_evidence_hash = None
    require(not (replay and replay_evidence), "choose replay or existing replay evidence")
    if replay_evidence:
        previous = bench.load(replay_evidence)
        require(previous["baseline_sha256"] == before[str(BASELINE)]
                and previous["cache_fingerprint_sha256"] == fingerprint,
                "replay evidence identity")
        replay_rows = previous["contained_replay"]
        require([r["id"] for r in replay_rows] == [r["id"] for r in sample], "replay sample identity")
        require(all(r["token_count"] == tokens[r["id"]]
                    and 0 <= r["max_absolute_error"] < 1e-6 for r in replay_rows), "replay evidence parity")
        replay_evidence_hash = bench.checksum(replay_evidence.read_bytes())
    if replay:
        with (output / "contained-replay.log").open("wb") as log:
            adapter = quality.Adapter(log)
            try:
                for row in sample:
                    status, count, values = adapter.request(b"E", row["text"])
                    require(status == "ok" and count == tokens[row["id"]], "contained sample inference")
                    quality.validate_vector(values)
                    kind = "document" if row["id"].startswith("d-") else "query"
                    cached = vectors[kind][row["id"]]
                    delta = max(abs(a-b) for a, b in zip(values, cached))
                    require(delta < 1e-6, "sample cache replay parity")
                    replay_rows.append(dict(id=row["id"], domain=row["domain"], token_count=count,
                                            max_absolute_error=delta))
            finally:
                adapter.close()

    neutral_docs = Counter(neutral(d["text"]) for d in docs)
    dm = {d["id"]: d for d in docs}
    top_roles = defaultdict(Counter)
    for query in queries:
        top = rankings[SYSTEMS[1]][query["id"]][0]["document_id"]
        top_roles[query["query_type"]][roles[top][1]] += 1
    result = {
        "schema_version": "rd-minilm-d2-audit-v1", "baseline_sha256": before[str(BASELINE)],
        "dataset_sha256": manifest["dataset_sha256"], "cache_fingerprint_sha256": fingerprint,
        "cache_records_validated": len(tokens), "baseline_preserved": True,
        "metrics": reports, "metric_comparisons": 240 * 3 * 5,
        "cosine": {"queries": 240, "candidate_documents": 600, "max_score_delta": max_score_delta},
        "dense_top1_roles_by_query_type": {key: dict(value) for key, value in top_roles.items()},
        "rrf": {"top10_order_changed": changed, "top10_grade_sequence_changed": grade_changed,
                "examples": changed_examples},
        "lexical": {"sqlite_version": sqlite3.sqlite_version, "empty_by_query_type": dict(empty),
                    "globally_absent_parts": dict(absent.most_common()),
                    "empty_with_all_parts_individually_present": no_common,
                    "native_controls": [{"text": q["text"], "count": len(native[q["id"]])} for q in controls]},
        "corpus": {"exact_unique_bodies": len({d["text"] for d in docs}),
                   "entity_tag_neutral_unique_bodies": len(neutral_docs),
                   "neutral_group_size_counts": dict(Counter(neutral_docs.values())),
                   "query_type_neutral_counts": {t: len({neutral(q["text"]) for q in queries if q["query_type"] == t})
                                                  for t in sorted({q["query_type"] for q in queries})}},
        "qrels": {"count": len(qrels), "grade_counts": dict(Counter(r["grade"] for r in qrels)),
                  "relevant_per_query": dict(Counter(len(v) for v in grades.values())),
                  "cross_entity_judgments": sum(dm[r["document_id"]]["title"].split()[0] not in
                                                next(q["text"] for q in queries if q["id"] == r["query_id"])
                                                for r in qrels)},
        "tokenizer": tokenization, "outside_baseline_tokenizer_probes": edges,
        "contained_replay": replay_rows,
        "reused_replay_evidence_sha256": replay_evidence_hash,
        "reference_embedding_scope": "Reference-tokenizer tensor parity on all 840; same-backend contained cache replay on 12 if requested. No independent runtime/full embedding or FP32 parity claim.",
    }
    require(all(bench.checksum(p.read_bytes()) == before[str(p)] for p in frozen_paths), "baseline mutation")
    require(cache_hashes == {p.name: bench.checksum(p.read_bytes()) for p in sorted((source / "cache").glob("*.json"))}, "cache mutation")
    (output / "audit.json").write_bytes(bench.canonical(result))
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--replay", action="store_true")
    parser.add_argument("--replay-evidence", type=Path)
    args = parser.parse_args()
    result = audit(args.source, args.output, args.replay, args.replay_evidence)
    print({"validated": result["cache_records_validated"], "rrf": result["rrf"]["top10_order_changed"],
           "sample_parity_records": len(result["contained_replay"]),
           "new_inferences": len(result["contained_replay"]) if args.replay else 0})

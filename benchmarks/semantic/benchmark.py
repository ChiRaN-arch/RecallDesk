"""Offline synthetic dataset/evaluator. Python standard library only."""

import argparse
import hashlib
import json
import math
from pathlib import Path
import unicodedata

ROOT = Path(__file__).resolve().parent
RUN_SCHEMA = "rd-semantic-run-v1"
REPORT_SCHEMA = "rd-semantic-evaluation-v1"
GROUPS = ("paraphrase", "exact_identifier", "hard_negative")
METRICS = ("recall_at_1", "recall_at_5", "recall_at_10", "mrr_at_10", "ndcg_at_10")


class BenchmarkError(ValueError):
    """Malformed fixture, judgments, or retrieval run; never silently skipped."""


def require_keys(value, keys, label):
    if not isinstance(value, dict) or set(value) != set(keys):
        raise BenchmarkError(f"{label} has missing or unknown fields")


def canonical(value):
    return (
        json.dumps(
            value,
            ensure_ascii=False,
            sort_keys=True,
            separators=(",", ":"),
            allow_nan=False,
        )
        + "\n"
    ).encode("utf-8")


def jsonl(rows):
    return b"".join(canonical(row) for row in rows)


def checksum(data):
    return hashlib.sha256(data).hexdigest()


def normalize(text):
    return unicodedata.normalize("NFC", text.replace("\r\n", "\n").replace("\r", "\n"))


def load(path):
    # Reject ambiguous duplicate object keys (including duplicate qrel IDs).
    def unique(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise BenchmarkError(f"duplicate JSON key: {key}")
            result[key] = value
        return result

    with Path(path).open(encoding="utf-8") as stream:
        return json.load(stream, object_pairs_hook=unique)


def generate():
    """Expand frozen corpus/query templates and separate hand-assigned judgments."""
    spec = load(ROOT / "spec.json")
    templates = load(ROOT / "queries.json")
    judgments = load(ROOT / "judgments.json")
    prefix = f"{spec['generator_version']}:{spec['seed']}:"

    def identity(kind, value):
        return kind + "-" + checksum((prefix + value).encode("utf-8"))[:20]

    documents, queries, qrels = [], [], []
    scenario = 0
    for topic in spec["topics"]:
        for variant in range(spec["entities_per_topic"]):
            key = f"{topic['domain']}:{topic['name']}:{variant}"
            fields = dict(
                topic,
                entity="Velnora-" + identity("e", key)[2:10],
                tag="RD-" + identity("r", key)[2:14].upper(),
            )
            ids = {}
            for role, template in spec["roles"].items():
                doc_id = identity("d", key + ":" + role)
                ids[role] = doc_id
                documents.append(
                    {
                        "id": doc_id,
                        "title": f"{fields['entity']} {topic['name']}",
                        "text": normalize(template.format(**fields)),
                        "language": "en",
                        "domain": topic["domain"],
                        "category": spec["domains"][topic["domain"]],
                    }
                )
            for query_type, template in templates.items():
                group = (
                    GROUPS[scenario % 3]
                    if query_type == "technical_document"
                    else query_type
                )
                grades = judgments["relevance"][query_type]
                if query_type == "technical_document":
                    template, grades = template[group], grades[group]
                query_id = identity("q", key + ":" + query_type)
                queries.append(
                    {
                        "id": query_id,
                        "text": normalize(template.format(**fields)),
                        "language": "en",
                        "domain": topic["domain"],
                        "category": spec["domains"][topic["domain"]],
                        "query_type": query_type,
                        "acceptance_group": group,
                    }
                )
                for role, grade in grades.items():
                    qrels.append(
                        {"query_id": query_id, "document_id": ids[role], "grade": grade}
                    )
            scenario += 1
    documents.sort(key=lambda row: row["id"])
    queries.sort(key=lambda row: row["id"])
    qrels.sort(key=lambda row: (row["query_id"], row["document_id"]))
    files = {
        "corpus.jsonl": jsonl(documents),
        "queries.jsonl": jsonl(queries),
        "qrels.jsonl": jsonl(qrels),
    }
    hashes = {name: checksum(data) for name, data in files.items()}
    manifest = {
        "schema_version": "rd-semantic-dataset-v1",
        "generator_version": spec["generator_version"],
        "seed": spec["seed"],
        "normalization": spec["normalization"],
        "document_count": len(documents),
        "query_count": len(queries),
        "qrel_count": len(qrels),
        "files_sha256": hashes,
        "dataset_sha256": checksum(canonical(hashes)),
        "spec_sha256": {
            name: checksum(canonical(load(ROOT / name)))
            for name in ("spec.json", "queries.json", "judgments.json")
        },
    }
    return documents, queries, qrels, manifest, files


def metrics(ranking, grades):
    """Unique document IDs in rank order; unreturned relevant documents count as misses."""
    if not grades or any(
        type(grade) is not int or not 1 <= grade <= 3 for grade in grades.values()
    ):
        raise BenchmarkError("each query needs positive integer judgments in [1,3]")
    if len(ranking) != len(set(ranking)):
        raise BenchmarkError("metrics requires unique document IDs")
    values = {}
    for k in (1, 5, 10):
        values[f"recall_at_{k}"] = sum(doc in grades for doc in ranking[:k]) / len(
            grades
        )
    values["mrr_at_10"] = next(
        (1 / rank for rank, doc in enumerate(ranking[:10], 1) if doc in grades), 0.0
    )
    dcg = sum(
        (2 ** grades.get(doc, 0) - 1) / math.log2(rank + 1)
        for rank, doc in enumerate(ranking[:10], 1)
    )
    ideal = sum(
        (2**grade - 1) / math.log2(rank + 1)
        for rank, grade in enumerate(sorted(grades.values(), reverse=True)[:10], 1)
    )
    values["ndcg_at_10"] = dcg / ideal
    return values


def evaluate(documents, queries, qrels, manifest, run):
    """Evaluate supplied scores only. Never invokes a retriever or embedding model."""
    require_keys(run, ("schema_version", "dataset_sha256", "system", "rankings"), "run")
    if not isinstance(run["rankings"], list):
        raise BenchmarkError("rankings must be an array")
    doc_ids = {row["id"] for row in documents}
    query_map = {row["id"]: row for row in queries}
    if len(doc_ids) != len(documents) or len(query_map) != len(queries) or not queries:
        raise BenchmarkError("empty query set or duplicate fixture IDs")
    grades = {query_id: {} for query_id in query_map}
    for row in qrels:
        query_id, doc_id, grade = row["query_id"], row["document_id"], row["grade"]
        if query_id not in query_map or doc_id not in doc_ids:
            raise BenchmarkError("qrel references unknown ID")
        if doc_id in grades[query_id] or type(grade) is not int or not 1 <= grade <= 3:
            raise BenchmarkError("duplicate or invalid qrel")
        grades[query_id][doc_id] = grade
    if any(not value for value in grades.values()):
        raise BenchmarkError("query has no positive judgments")
    if (
        run["schema_version"] != RUN_SCHEMA
        or run["dataset_sha256"] != manifest["dataset_sha256"]
    ):
        raise BenchmarkError("run schema or dataset fingerprint mismatch")
    if not isinstance(run["system"], str) or not run["system"].strip():
        raise BenchmarkError("run needs a system label")
    rankings, duplicates = {}, {}
    for row in run["rankings"]:
        require_keys(row, ("query_id", "results"), "query ranking")
        if not isinstance(row["results"], list):
            raise BenchmarkError("results must be an array")
        query_id = row["query_id"]
        if query_id not in query_map or query_id in rankings:
            raise BenchmarkError("unknown or duplicate run query")
        scores, duplicate_count = {}, 0
        for hit in row["results"]:
            require_keys(hit, ("document_id", "score"), "result")
            doc_id, score = hit["document_id"], hit["score"]
            if doc_id not in doc_ids or type(score) not in (int, float):
                raise BenchmarkError("unknown document or invalid score")
            try:
                finite = math.isfinite(score)
            except OverflowError:
                finite = False
            if not finite:
                raise BenchmarkError("nonfinite score")
            if doc_id in scores:
                duplicate_count += 1
                scores[doc_id] = max(score, scores[doc_id])
            else:
                scores[doc_id] = score
        rankings[query_id] = sorted(scores, key=lambda doc: (-scores[doc], doc))
        duplicates[query_id] = duplicate_count
    per_query = []
    for query_id, query in sorted(query_map.items()):
        ranking = rankings.get(query_id, [])
        per_query.append(
            dict(
                query_id=query_id,
                metrics=metrics(ranking, grades[query_id]),
                unique_results=len(ranking),
                relevant_documents=len(grades[query_id]),
                duplicates_removed=duplicates.get(query_id, 0),
                missing_query=query_id not in rankings,
                **{
                    key: query[key]
                    for key in (
                        "domain",
                        "category",
                        "query_type",
                        "acceptance_group",
                        "language",
                    )
                },
            )
        )

    def aggregate(rows):
        return {
            "query_count": len(rows),
            "metrics": {
                key: math.fsum(row["metrics"][key] for row in rows) / len(rows)
                for key in METRICS
            },
        }

    by = {}
    for dimension in (
        "domain",
        "category",
        "query_type",
        "acceptance_group",
        "language",
    ):
        by[dimension] = {
            value: aggregate([row for row in per_query if row[dimension] == value])
            for value in sorted({row[dimension] for row in per_query})
        }
    return {
        "schema_version": REPORT_SCHEMA,
        "dataset": manifest,
        "system": run["system"],
        "score_order": "descending; ties by document_id ascending; duplicates keep maximum score",
        "averaging": "macro over every declared query; missing queries score zero",
        "overall": aggregate(per_query),
        "by": by,
        "per_query": per_query,
        "duplicates_removed": sum(duplicates.values()),
        "missing_queries": sum(row["missing_query"] for row in per_query),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("generate").add_argument("--output", type=Path, required=True)
    evaluator = commands.add_parser("evaluate")
    evaluator.add_argument("--run", type=Path, required=True)
    evaluator.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        documents, queries, qrels, manifest, files = generate()
        if args.command == "generate":
            # Refuse an existing destination; never adopt or clean arbitrary data.
            args.output.mkdir(parents=True, exist_ok=False)
            for name, data in files.items():
                (args.output / name).write_bytes(data)
            (args.output / "manifest.json").write_bytes(canonical(manifest))
            print(json.dumps(manifest, sort_keys=True))
        else:
            report = evaluate(documents, queries, qrels, manifest, load(args.run))
            with args.output.open("xb") as stream:
                stream.write(canonical(report))
            print(json.dumps(report["overall"], sort_keys=True))
    except (BenchmarkError, KeyError, TypeError, ValueError, OSError) as error:
        parser.exit(2, f"benchmark error: {error}\n")


if __name__ == "__main__":
    main()

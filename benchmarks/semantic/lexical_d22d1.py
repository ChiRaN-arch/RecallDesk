"""Benchmark-only V2.1 development lexical comparison; no production adapter changes."""

import argparse
import json
import re
import sqlite3
import unicodedata
from pathlib import Path

import benchmark as bench
import fixture_v21


ROOT = Path(__file__).resolve().parent
STOP = frozenset(
    "a an and are as at be by can did do does for from had has have how i if in into is it its my of on or our the their them there these they this to was were what when where which while who why will with would you your".split()
)
WORD = re.compile(r"[^\W_]+", re.UNICODE)
IDENTIFIER = re.compile(
    r"(?<![\w])(?:[A-Za-z][A-Za-z0-9]{0,7}-\d+[A-Za-z0-9-]*|[A-Za-z]+[0-9][A-Za-z0-9]*|[A-Za-z0-9]+(?:_[A-Za-z0-9]+)+|[A-Za-z0-9_-]+\.[A-Za-z0-9]{2,8})(?![\w])"
)


def tokens(text):
    """Approximate unicode61 word boundaries without putting input in FTS syntax."""
    return [
        match.group().casefold()
        for match in WORD.finditer(unicodedata.normalize("NFKC", text))
    ]


def identifiers(text):
    return tuple(match.group().casefold() for match in IDENTIFIER.finditer(text))


def quoted(term):
    return '"' + term.replace('"', '""') + '"'


def load_development():
    """Verify frozen identities without opening acceptance or provenance data."""
    fixture = ROOT / "v2.1"
    raw_manifest = (fixture / "manifest.json").read_bytes()
    if bench.checksum(raw_manifest) != fixture_v21.MANIFEST_SHA256:
        raise bench.BenchmarkError("V2.1 manifest fingerprint mismatch")
    manifest = json.loads(raw_manifest)
    if manifest["fixture_version"] != fixture_v21.VERSION:
        raise bench.BenchmarkError("V2.1 fixture version mismatch")
    if (
        bench.checksum((fixture / "protocol.json").read_bytes())
        != manifest["protocol_sha256"]
    ):
        raise bench.BenchmarkError("V2.1 protocol fingerprint mismatch")
    entry = manifest["splits"]["development"]
    rows = {}
    for name in ("corpus", "queries", "qrels", "metadata", "reviewed-negatives"):
        filename = name + ".jsonl"
        raw = (fixture / "development" / filename).read_bytes()
        if bench.checksum(raw) != entry["files_sha256"][filename]:
            raise bench.BenchmarkError(f"development/{filename} fingerprint mismatch")
        rows[name] = [json.loads(line) for line in raw.decode("utf-8").splitlines()]
    identity = [
        fixture_v21.VERSION,
        "development",
        manifest["protocol_sha256"],
        entry["files_sha256"],
    ]
    if bench.checksum(bench.canonical(identity)) != entry["dataset_sha256"]:
        raise bench.BenchmarkError("development dataset fingerprint mismatch")
    return rows, entry


class Retriever:
    def __init__(self, documents):
        self.db = sqlite3.connect(":memory:")
        self.db.execute(
            "CREATE VIRTUAL TABLE passages USING fts5(id UNINDEXED, text, tokenize='unicode61')"
        )
        self.documents = {row["id"]: row["text"] for row in documents}
        self.lower = {key: value.casefold() for key, value in self.documents.items()}
        self.db.executemany(
            "INSERT INTO passages(id,text) VALUES (?,?)", self.documents.items()
        )

    def _search(self, expression):
        if not expression:
            return []
        return self.db.execute(
            "SELECT id, -bm25(passages) AS score FROM passages WHERE passages MATCH ?",
            (expression,),
        ).fetchall()

    def baseline(self, text):
        # Frozen D.2 literal whitespace-part AND semantics, independently replayed
        # on the V2.1 split. FTS5 quotes prevent operators becoming syntax.
        parts = [part for part in text.split() if any(c.isalnum() for c in part)]
        expression = " ".join(quoted(part) for part in parts)
        return sorted(self._search(expression), key=lambda hit: (-hit[1], hit[0]))[:50]

    def improved(self, text):
        if (
            not isinstance(text, str)
            or len(text) > 4096
            or any(0xD800 <= ord(c) <= 0xDFFF for c in text)
        ):
            raise ValueError("invalid benchmark query text")
        all_terms = tokens(text)
        terms = list(dict.fromkeys(term for term in all_terms if term not in STOP))
        if not terms:
            return []
        keys = identifiers(text)
        # Each selected term is a quoted literal. OR is generated, never accepted
        # as query syntax from input. Identifier checking uses the original text.
        expression = " OR ".join(quoted(term) for term in terms[:32])
        rows = self._search(expression)
        if keys:
            rows = [
                row
                for row in rows
                if all(
                    re.search(
                        r"(?<![\w.-])" + re.escape(key) + r"(?![\w-]|\.[A-Za-z0-9])",
                        self.lower[row[0]],
                    )
                    for key in keys
                )
            ]
        selected = set(terms[:32])
        phrase = tuple(all_terms)
        scored = []
        for doc_id, bm25 in rows:
            doc_terms = tokens(self.documents[doc_id])
            present = selected.intersection(doc_terms)
            coverage = len(present) / len(selected)
            # Phrase evidence is modest and only for an uninterrupted input
            # phrase; an arbitrary subset of terms cannot earn the boost.
            exact_phrase = len(phrase) >= 2 and any(
                tuple(doc_terms[index : index + len(phrase)]) == phrase
                for index in range(len(doc_terms) - len(phrase) + 1)
            )
            score = bm25 + 2.0 * coverage + (0.5 if exact_phrase else 0.0)
            scored.append((doc_id, score))
        return sorted(scored, key=lambda hit: (-hit[1], hit[0]))[:50]


def run(output):
    # Verify frozen development identities before constructing either retriever.
    rows, manifest = load_development()
    documents = rows["corpus"]
    metadata = {row["id"]: row for row in rows["metadata"]}
    queries = [
        dict(
            query,
            **{
                key: value
                for key, value in metadata[query["id"]].items()
                if key not in ("id", "identifier")
            },
        )
        for query in rows["queries"]
    ]
    retriever = Retriever(documents)
    query_texts = {row["id"]: row["text"] for row in queries}
    positive_ids = {}
    for row in rows["qrels"]:
        positive_ids.setdefault(row["query_id"], []).append(row["document_id"])
    results = {}
    for system, method in (
        ("literal_and_bm25", retriever.baseline),
        ("improved_fts5_or_v1", retriever.improved),
    ):
        rankings = [
            {
                "query_id": query["id"],
                "results": [
                    {"document_id": doc_id, "score": score}
                    for doc_id, score in method(query["text"])
                ],
            }
            for query in queries
        ]
        evidence = {
            "schema_version": bench.RUN_SCHEMA,
            "dataset_sha256": manifest["dataset_sha256"],
            "system": system,
            "rankings": rankings,
        }
        report = bench.evaluate(documents, queries, rows["qrels"], manifest, evidence)
        worst = sorted(
            report["per_query"],
            key=lambda row: (row["metrics"]["ndcg_at_10"], row["query_id"]),
        )[:5]
        ranking_ids = {
            row["query_id"]: [hit["document_id"] for hit in row["results"]]
            for row in rankings
        }
        failure_counts = {
            query_type: {
                "zero_ndcg_at_10": sum(
                    row["query_type"] == query_type
                    and row["metrics"]["ndcg_at_10"] == 0
                    for row in report["per_query"]
                ),
                "no_positive_in_top_10": sum(
                    row["query_type"] == query_type
                    and row["metrics"]["recall_at_10"] == 0
                    for row in report["per_query"]
                ),
            }
            for query_type in report["by"]["query_type"]
        }
        results[system] = {
            "overall": report["overall"],
            "by": {
                key: report["by"][key]
                for key in ("domain", "query_type", "acceptance_group")
            },
            "empty_results": sum(not row["results"] for row in rankings),
            "failure_counts_by_query_type": failure_counts,
            "lowest_ndcg_queries": [
                {
                    "query_id": row["query_id"],
                    "query_text": query_texts[row["query_id"]],
                    "query_type": row["query_type"],
                    "ndcg_at_10": row["metrics"]["ndcg_at_10"],
                    "positive_ranks": sorted(
                        [
                            (
                                ranking_ids[row["query_id"]].index(doc_id) + 1
                                if doc_id in ranking_ids[row["query_id"]]
                                else None
                            )
                            for doc_id in positive_ids[row["query_id"]]
                        ],
                        key=lambda value: (value is None, value),
                    ),
                    "top_document_ids": ranking_ids[row["query_id"]][:3],
                }
                for row in worst
            ],
        }
        (output / f"{system}.run.json").write_bytes(bench.canonical(evidence))
        (output / f"{system}.evaluation.json").write_bytes(bench.canonical(report))
    summary = {
        "fixture_version": fixture_v21.VERSION,
        "split": "development",
        "manifest_sha256": fixture_v21.MANIFEST_SHA256,
        "dataset_sha256": manifest["dataset_sha256"],
        "protocol_sha256": manifest["spec_sha256"]["protocol.json"],
        "configuration": {
            "baseline": "D.2 literal whitespace-part AND, unicode61, BM25, depth 50",
            "improved": "NFKC unicode alphanumeric tokens; fixed English stopwords; first 32 unique meaningful terms OR; exact query identifiers required as casefolded literal substrings; BM25 + 2*term coverage + 0.5 uninterrupted phrase; depth 50; score descending, ID ascending",
        },
        "limitations": [
            "In-memory SQLite replay of D.2 FTS5 behavior, not the native FullTextEngine adapter or production path.",
            "The OR branch has no semantic expansion or stemming and may rank topical negatives above answers.",
            "Exact identifier gating requires literal mention and cannot recover relevant passages that omit it.",
            "Final driver reads development files only and does not load the acceptance split or provenance.",
        ],
        "systems": results,
    }
    (output / "summary.json").write_bytes(bench.canonical(summary))
    print(json.dumps(results, sort_keys=True))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    run(args.output)

"""Verify the frozen V2 fixture or score an existing run with the D.1 evaluator."""

import argparse
from collections import Counter
from itertools import combinations
import json
from pathlib import Path
import re
from statistics import median

import benchmark as bench

ROOT = bench.ROOT / "v2"
VERSION = "rd-english-retrieval-v2.0.0"
SPLITS = ("development", "acceptance")
FILES = ("corpus", "queries", "qrels", "metadata", "reviewed-negatives")
MANIFEST_SHA256 = "fc180cacb3065bc5bd8d0e165f7c60aed2eadee46480bb06398efbc26a7756bf"
TOKEN = re.compile(r"\w+(?:[._-]\w+)*")


def check(condition, message):
    if not condition:
        raise bench.BenchmarkError(message)


def load_split(split, root=ROOT):
    check(split in SPLITS, "unknown split")
    raw = (root / "manifest.json").read_bytes()
    check(bench.checksum(raw) == MANIFEST_SHA256, "V2 manifest checksum mismatch")
    frozen = json.loads(raw)
    protocol_hash = bench.checksum((root / "protocol.json").read_bytes())
    check(protocol_hash == frozen["protocol_sha256"], "protocol checksum mismatch")
    manifest = frozen["splits"][split]
    rows = {}
    for name in FILES:
        filename = name + ".jsonl"
        raw = (root / split / filename).read_bytes()
        check(
            bench.checksum(raw) == manifest["files_sha256"][filename],
            f"{split}/{filename} checksum mismatch",
        )
        rows[name] = [json.loads(line) for line in raw.decode("utf-8").splitlines()]
    identity = [VERSION, split, protocol_hash, manifest["files_sha256"]]
    check(
        bench.checksum(bench.canonical(identity)) == manifest["dataset_sha256"],
        "invalid split fingerprint",
    )
    return rows, manifest


def evaluator_inputs(rows):
    metadata = {row["id"]: row for row in rows["metadata"]}
    return (
        rows["corpus"],
        [q | metadata[q["id"]] for q in rows["queries"]],
        rows["qrels"],
    )


def tokens(text):
    return TOKEN.findall(text)


def has_identifier(text, identifier):
    # A period can terminate a sentence or continue a filename.
    pattern = r"(?<!\w)(?<!\w[.-])" + re.escape(identifier) + r"(?!\w|[.-]\w)"
    return bool(identifier) and re.search(pattern, text) is not None


def normalized(text, identifiers):
    # Mask declared multiword identifiers first, then numbers, names and symbols.
    for identifier in identifiers:
        text = text.replace(identifier, "ID")
    return tuple(
        "#" if (not word.isalpha() or not word.islower()) else word
        for word in tokens(text)
    )


def similarity(rows, identifiers):
    shapes = [normalized(row["text"], identifiers) for _, row in rows]
    grams = [
        set(zip(words, words[1:], words[2:])) if len(words) >= 3 else {words}
        for words in shapes
    ]
    maximum = 0
    near = cross = 0
    for left, right in combinations(range(len(grams)), 2):
        overlap = len(grams[left] & grams[right])
        if not overlap:
            continue
        score = overlap / (len(grams[left]) + len(grams[right]) - overlap)
        maximum = max(maximum, score)
        if score >= 0.5:
            near += 1
            cross += rows[left][0] != rows[right][0]
    return {
        "distinct_masked": len(set(shapes)),
        "max_masked_trigram_jaccard": round(maximum, 4),
        "pairs_at_least_half": near,
        "cross_split_pairs_at_least_half": cross,
    }


def validate_split(rows, manifest):
    raw = rows["corpus"] + rows["queries"]
    for row in raw:
        bench.require_keys(row, ("id", "text"), "retrieval input")
        check(
            row["text"].strip() and row["text"] == bench.normalize(row["text"]),
            "empty or non-normalized text",
        )
    ids = {row["id"] for row in raw}
    meta = {row["id"]: row for row in rows["metadata"]}
    check(
        len(ids) == len(raw)
        and ids == set(meta)
        and len(meta) == len(rows["metadata"]),
        "invalid identity or metadata join",
    )
    docs, queries, qrels = evaluator_inputs(rows)
    for query in queries:
        if query["query_type"] == "exact_identifier":
            check(
                has_identifier(query["text"], query["identifier"]),
                "identifier missing from query",
            )
    doc_families = {(meta[d["id"]]["domain"], meta[d["id"]]["family"]) for d in docs}
    check(
        doc_families == {(q["domain"], q["family"]) for q in queries},
        "inconsistent document/query topic families",
    )
    # Reuse the evaluator's grade, ID, positive-coverage and duplicate checks.
    bench.evaluate(
        docs,
        queries,
        qrels,
        manifest,
        dict(
            schema_version=bench.RUN_SCHEMA,
            dataset_sha256=manifest["dataset_sha256"],
            system="fixture-validation-empty-control",
            rankings=[],
        ),
    )
    bodies = {row["id"]: row["text"] for row in docs}
    positives = {(r["query_id"], r["document_id"]) for r in qrels}
    for qid, did in positives:
        query = meta[qid]
        if query["query_type"] == "exact_identifier":
            check(
                has_identifier(bodies[did], query["identifier"]),
                "identifier missing from positive",
            )
    negatives = rows["reviewed-negatives"]
    check(
        Counter(r["query_id"] for r in negatives) == Counter(q["id"] for q in queries),
        "expected a reviewed exclusion per query",
    )
    for r in negatives:
        pair = (r["query_id"], r["document_id"])
        check(
            pair not in positives and pair[1] in bodies and r["reason"].strip(),
            "invalid reviewed exclusion",
        )
    check(
        [len(docs), len(queries), len(qrels)]
        == [
            manifest["document_count"],
            manifest["query_count"],
            manifest["qrel_count"],
        ],
        "manifest counts disagree",
    )
    return {
        "passages": len(docs),
        "queries": len(queries),
        "families": sorted({r["family"] for r in meta.values()}),
        "queries_by_domain": dict(Counter(q["domain"] for q in queries)),
        "queries_by_type": dict(Counter(q["query_type"] for q in queries)),
        "positive_grades": dict(Counter(r["grade"] for r in qrels)),
        "positives_per_query": dict(
            Counter(Counter(r["query_id"] for r in qrels).values())
        ),
        "passages_with_positive": len({did for _, did in positives}),
        "reviewed_exclusions": len(negatives),
    }


def audit(splits):
    summary = {}
    seen_ids, seen_families = set(), set()
    docs, queries, identifiers = [], [], []
    split_identifiers = {}
    for split, (rows, manifest) in splits.items():
        summary[split] = validate_split(rows, manifest)
        ids = {r["id"] for r in rows["metadata"]}
        families = set(summary[split]["families"])
        check(
            not (ids & seen_ids or families & seen_families),
            "split identity/family leakage",
        )
        seen_ids.update(ids)
        seen_families.update(families)
        docs.extend((split, r) for r in rows["corpus"])
        queries.extend((split, r) for r in rows["queries"])
        split_identifiers[split] = {
            r["identifier"] for r in rows["metadata"] if "identifier" in r
        }
        identifiers.extend(split_identifiers[split])
    summary["cross_split_identifier_mentions"] = sum(
        needle.casefold() in row["text"].casefold()
        for split, needles in split_identifiers.items()
        for needle in needles
        for other, row in docs + queries
        if other != split
    )
    for name, rows in (("passage_diversity", docs), ("query_diversity", queries)):
        summary[name] = similarity(rows, identifiers)
    words = [tokens(q["text"].lower()) for _, q in queries]
    passages = [" " + " ".join(tokens(d["text"].lower())) + " " for _, d in docs]
    lengths = sorted(map(len, words))
    summary["query_diversity"].update(
        distinct_two_word_openings=len({tuple(w[:2]) for w in words}),
        length_tokens_min_median_max=[lengths[0], median(lengths), lengths[-1]],
        question_marks=sum(q["text"].endswith("?") for _, q in queries),
        whole_queries_in_passages=sum(
            any(" " + " ".join(w) + " " in p for p in passages) for w in words
        ),
    )
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("audit")
    score = commands.add_parser("evaluate")
    score.add_argument("--split", choices=SPLITS, required=True)
    score.add_argument("--run", type=Path, required=True)
    score.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.command == "audit":
            print(json.dumps(audit({s: load_split(s) for s in SPLITS}), indent=2))
        else:
            rows, manifest = load_split(args.split)
            report = bench.evaluate(
                *evaluator_inputs(rows), manifest, bench.load(args.run)
            )
            with args.output.open("xb") as stream:
                stream.write(bench.canonical(report))
    except (ValueError, KeyError, TypeError, OSError) as error:
        parser.exit(2, f"V2 benchmark error: {error}\n")


if __name__ == "__main__":
    main()

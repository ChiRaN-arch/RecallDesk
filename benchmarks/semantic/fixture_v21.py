"""Freeze and verify the separately adjudicated semantic retrieval fixture V2.1."""

import argparse
import json
import os
from pathlib import Path
import tempfile

import benchmark as bench
import fixture_v2 as v2

ROOT = bench.ROOT / "v2.1"
PARENT = bench.ROOT / "v2"
REVIEW = bench.ROOT / "reviews" / "v2"
VERSION = "rd-english-retrieval-v2.1.0"
ADJUDICATION_SHA256 = "61c77301fbda8f3fc5a9770bfd0ab3a8b10f09948097b31deaf57c64829bad06"
MANIFEST_SHA256 = "be674e71fcd91d8263c34615b07bc7fb7d82b6184e8f02bba55e0dad08f1af3a"
SPLITS = v2.SPLITS
FILES = v2.FILES
SOURCE_ARTIFACTS = (
    "independent-v2-judgments.jsonl",
    "independent-v2-methodology.json",
    "independent-v2-comparison-results.json",
    "independent-v2-transcription-corrections.jsonl",
)


def check(condition, message):
    if not condition:
        raise bench.BenchmarkError(message)


def read_jsonl(path):
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def load_adjudication():
    raw = (REVIEW / "independent-v2-adjudication.json").read_bytes()
    check(
        bench.checksum(raw) == ADJUDICATION_SHA256,
        "adjudication checksum mismatch",
    )
    return bench.load(REVIEW / "independent-v2-adjudication.json")


def load_sources():
    adjudication = load_adjudication()
    fingerprints = adjudication["source_artifacts"]
    check(set(fingerprints) == set(SOURCE_ARTIFACTS), "unexpected source artifact list")
    for name in SOURCE_ARTIFACTS:
        check(
            bench.checksum((REVIEW / name).read_bytes()) == fingerprints[name],
            f"source artifact checksum mismatch: {name}",
        )
    independent = {}
    for row in read_jsonl(REVIEW / "independent-v2-judgments.jsonl"):
        if row.get("record_type") == "review_metadata":
            continue
        key = (row["split"], row["query_id"], row["document_id"])
        check(key not in independent, "duplicate independent judgment")
        independent[key] = row["grade"]
    check(len(independent) == 187, "expected 187 independent positive judgments")
    positive_counts = {
        split: sum(key[0] == split for key in independent) for split in SPLITS
    }
    check(
        positive_counts == adjudication["verification"]["positive_records_by_split"],
        "independent positive counts do not match adjudication evidence",
    )
    return adjudication, independent


def qrel_map(rows):
    result = {}
    for row in rows["qrels"]:
        key = (row["query_id"], row["document_id"])
        check(key not in result, "duplicate parent qrel")
        result[key] = row["grade"]
    return result


def expected_delta(adjudication):
    rows = adjudication["adjudication"]["updates_vs_frozen"]
    check(len(rows) == 11, "expected 11 declared V2.1 grade changes")
    return {(row["split"], row["query_id"], row["document_id"]): row for row in rows}


def verify_adjudication(splits, adjudication, independent):
    reviewed = {}
    disagreement_pairs = set()
    for split in SPLITS:
        rows, _ = splits[split]
        parent_labels = qrel_map(rows)
        query_rows = {row["id"]: row for row in rows["queries"]}
        doc_rows = {row["id"]: row for row in rows["corpus"]}
        metadata = {row["id"]: row for row in rows["metadata"]}
        negative_rows = {
            (row["query_id"], row["document_id"]): row["reason"]
            for row in rows["reviewed-negatives"]
        }
        for qid in query_rows:
            for did in doc_rows:
                key = (split, qid, did)
                if independent.get(key, 0) != parent_labels.get((qid, did), 0):
                    disagreement_pairs.add(key)
        reviewed[split] = (
            parent_labels,
            query_rows,
            doc_rows,
            metadata,
            negative_rows,
        )

    items = adjudication["adjudication"]["items"]
    check(len(items) == 87, "expected 87 adjudication records")
    item_pairs = [(row["split"], row["query_id"], row["document_id"]) for row in items]
    check(len(set(item_pairs)) == 87, "duplicate adjudication record")
    check(
        set(item_pairs) == disagreement_pairs,
        "adjudication records do not cover the complete disagreement set",
    )

    for item in items:
        split = item["split"]
        parent_labels, queries, docs, metadata, negatives = reviewed[split]
        key = (split, item["query_id"], item["document_id"])
        qrel_key = (item["query_id"], item["document_id"])
        check(
            item["independent_grade"] == independent.get(key, 0)
            and item["frozen_grade"] == parent_labels.get(qrel_key, 0),
            "adjudication grade does not match source judgments",
        )
        check(
            item["query_text"] == queries[item["query_id"]]["text"]
            and item["passage_text"] == docs[item["document_id"]]["text"]
            and item["query_type"] == metadata[item["query_id"]]["query_type"],
            "adjudication text or query type does not match V2 source",
        )
        check(
            item.get("reviewed_exclusion_reason") == negatives.get(qrel_key),
            "adjudication reviewed-negative reason does not match V2",
        )
        grade = item["adjudicated_grade"]
        check(type(grade) is int and 0 <= grade <= 3, "invalid adjudicated grade")

    agreement = compute_agreement(splits, independent)
    stored = adjudication["recomputed_comparison"]
    split_stats_match = all(
        all(
            agreement["by_split"][split][key] == stored["by_split"][split][key]
            for key in (
                "pairs",
                "exact_agreement_pairs",
                "exact_agreement_rate",
                "quadratic_weighted_cohen_kappa",
                "disagreement_pairs",
            )
        )
        for split in SPLITS
    )
    stored_groups = adjudication["recomputed_comparison"]["by_query_type"]
    group_stats_match = set(agreement["by_query_type"]) == set(stored_groups) and all(
        all(
            agreement["by_query_type"][group][key] == stored_groups[group][key]
            for key in (
                "pairs",
                "exact_agreement_pairs",
                "exact_agreement_rate",
                "quadratic_weighted_cohen_kappa",
                "disagreement_pairs",
            )
        )
        for group in agreement["by_query_type"]
    )
    check(
        agreement["overall"] == stored["overall"]
        and split_stats_match
        and group_stats_match,
        "corrected agreement statistics do not match recomputation",
    )

    declared = adjudication["adjudication"]
    changes = {
        key: row
        for key, row in (
            (
                (item["split"], item["query_id"], item["document_id"]),
                item,
            )
            for item in items
            if item["adjudicated_grade"] != item["frozen_grade"]
        )
    }
    check(
        len(changes) == declared["updates_vs_frozen_count"] == 11,
        "adjudication must authorize exactly 11 grade changes",
    )
    check(
        set(changes) == set(expected_delta(adjudication)),
        "declared label delta mismatch",
    )
    for key, item in changes.items():
        declared_change = expected_delta(adjudication)[key]
        check(
            declared_change["frozen_grade"] == item["frozen_grade"]
            and declared_change["adjudicated_grade"] == item["adjudicated_grade"],
            "declared label grades do not match adjudication",
        )
    return changes


def compute_agreement(splits, independent):
    def statistics(pairs):
        size = len(pairs)
        rows = [0] * 4
        columns = [0] * 4
        observed_disagreement = 0
        exact = 0
        for first, second in pairs:
            rows[first] += 1
            columns[second] += 1
            exact += first == second
            observed_disagreement += (first - second) ** 2
        expected_disagreement = (
            sum(
                rows[first] * columns[second] * (first - second) ** 2
                for first in range(4)
                for second in range(4)
            )
            / size
        )
        return {
            "pairs": size,
            "exact_agreement_pairs": exact,
            "exact_agreement_rate": exact / size,
            "quadratic_weighted_cohen_kappa": (
                1 - observed_disagreement / expected_disagreement
            ),
        }

    results = {}
    all_pairs = []
    pairs_by_type = {}
    for split in SPLITS:
        rows, _ = splits[split]
        qids = [row["id"] for row in rows["queries"]]
        query_types = {
            row["id"]: row["query_type"]
            for row in rows["metadata"]
            if "query_type" in row
        }
        dids = [row["id"] for row in rows["corpus"]]
        frozen = qrel_map(rows)
        pairs = []
        for qid in qids:
            query_pairs = [
                (independent.get((split, qid, did), 0), frozen.get((qid, did), 0))
                for did in dids
            ]
            pairs.extend(query_pairs)
            pairs_by_type.setdefault(f"{split}/{query_types[qid]}", []).extend(
                query_pairs
            )
        results[split] = statistics(pairs)
        results[split]["disagreement_pairs"] = sum(
            first != second for first, second in pairs
        )
        all_pairs.extend(pairs)
    overall = statistics(all_pairs)
    by_query_type = {
        group: statistics(pairs) for group, pairs in sorted(pairs_by_type.items())
    }
    for group, pairs in pairs_by_type.items():
        by_query_type[group]["disagreement_pairs"] = sum(
            first != second for first, second in pairs
        )
    return {"overall": overall, "by_split": results, "by_query_type": by_query_type}


def build_payload():
    splits = {split: v2.load_split(split) for split in SPLITS}
    adjudication, independent = load_sources()
    changes = verify_adjudication(splits, adjudication, independent)
    agreement = compute_agreement(splits, independent)
    parent_manifest_raw = (PARENT / "manifest.json").read_bytes()
    parent_manifest = bench.load(PARENT / "manifest.json")
    protocol = bench.load(PARENT / "protocol.json")
    check(protocol["fixture_version"] == v2.VERSION, "parent protocol version mismatch")
    protocol["fixture_version"] = VERSION
    protocol_bytes = bench.canonical(protocol)
    protocol_sha256 = bench.checksum(protocol_bytes)

    provenance = {
        "schema_version": "rd-semantic-adjudication-provenance-v1",
        "fixture_version": VERSION,
        "parent_fixture_version": v2.VERSION,
        "parent_manifest_sha256": bench.checksum(parent_manifest_raw),
        "parent_dataset_sha256_by_split": {
            split: manifest["dataset_sha256"] for split, (_, manifest) in splits.items()
        },
        "parent_protocol_sha256": parent_manifest["protocol_sha256"],
        "adjudication_sha256": ADJUDICATION_SHA256,
        "source_artifacts_sha256": adjudication["source_artifacts"],
        "adjudicated_pairs": len(adjudication["adjudication"]["items"]),
        "authorized_grade_changes": [
            {
                "split": split,
                "query_id": item["query_id"],
                "document_id": item["document_id"],
                "from_grade": item["frozen_grade"],
                "to_grade": item["adjudicated_grade"],
                "classification": item["classification"],
                "evidence": item["adjudication_evidence"],
            }
            for (split, _, _), item in sorted(changes.items())
        ],
        "agreement": {
            "comparison": "Independent first-pass judgments versus V2.0 frozen labels, before adjudication; every within-split query-passage pair included.",
            **agreement,
            "stored_comparison_kappa_mismatch": {
                "stored_overall": adjudication["verification"][
                    "stored_comparison_overall_kappa"
                ],
                "corrected_overall": agreement["overall"][
                    "quadratic_weighted_cohen_kappa"
                ],
                "stored_group_mismatch_count": adjudication["verification"][
                    "stored_comparison_kappa_mismatch_count"
                ],
            },
            "positive_pair_comparison": adjudication["recomputed_comparison"][
                "positive_pairs"
            ],
        },
        "adjudicated_positive_count_by_split": adjudication["adjudication"][
            "proposed_positive_count_by_split"
        ],
        "adjudicated_grade_distribution_by_split": adjudication["adjudication"][
            "proposed_grade_distribution_by_split"
        ],
    }
    provenance_bytes = bench.canonical(provenance)
    file_bytes = {}
    split_entries = {}
    for split, (parent_rows, parent_manifest_entry) in splits.items():
        for name in FILES:
            filename = name + ".jsonl"
            source_bytes = (PARENT / split / filename).read_bytes()
            if name == "qrels":
                rows = [dict(row) for row in parent_rows["qrels"]]
                row_map = {(row["query_id"], row["document_id"]): row for row in rows}
                for (change_split, qid, did), item in changes.items():
                    if change_split != split:
                        continue
                    key = (qid, did)
                    grade = item["adjudicated_grade"]
                    if grade == 0:
                        del row_map[key]
                    elif key in row_map:
                        row_map[key]["grade"] = grade
                    else:
                        row_map[key] = {
                            "query_id": qid,
                            "document_id": did,
                            "grade": grade,
                        }
                rows = sorted(
                    row_map.values(),
                    key=lambda row: (row["query_id"], row["document_id"]),
                )
                source_bytes = bench.jsonl(rows)
            file_bytes[(split, filename)] = source_bytes

        hashes = {
            filename: bench.checksum(data)
            for (file_split, filename), data in file_bytes.items()
            if file_split == split
        }
        entry = {
            "schema_version": parent_manifest_entry["schema_version"],
            "generator_version": VERSION,
            "seed": parent_manifest_entry["seed"],
            "normalization": parent_manifest_entry["normalization"],
            "split": split,
            "document_count": parent_manifest_entry["document_count"],
            "query_count": parent_manifest_entry["query_count"],
            "qrel_count": len(
                [row for row in read_payload_jsonl(file_bytes[(split, "qrels.jsonl")])]
            ),
            "files_sha256": hashes,
            "dataset_sha256": bench.checksum(
                bench.canonical([VERSION, split, protocol_sha256, hashes])
            ),
            "spec_sha256": {"protocol.json": protocol_sha256},
        }
        split_entries[split] = entry

    manifest = {
        "fixture_version": VERSION,
        "parent_fixture_version": v2.VERSION,
        "parent_manifest_sha256": bench.checksum(parent_manifest_raw),
        "protocol_sha256": protocol_sha256,
        "adjudication_sha256": ADJUDICATION_SHA256,
        "provenance_sha256": bench.checksum(provenance_bytes),
        "splits": split_entries,
    }
    return (
        manifest,
        bench.canonical(manifest),
        protocol_bytes,
        provenance_bytes,
        file_bytes,
    )


def read_payload_jsonl(data):
    return [json.loads(line) for line in data.decode("utf-8").splitlines()]


def load_split(split, root=ROOT):
    check(split in SPLITS, "unknown split")
    raw_manifest = (root / "manifest.json").read_bytes()
    check(
        bench.checksum(raw_manifest) == MANIFEST_SHA256,
        "V2.1 manifest checksum mismatch",
    )
    manifest = json.loads(raw_manifest)
    check(manifest["fixture_version"] == VERSION, "V2.1 version mismatch")
    check(
        bench.checksum((root / "protocol.json").read_bytes())
        == manifest["protocol_sha256"],
        "V2.1 protocol checksum mismatch",
    )
    provenance_raw = (root / "provenance.json").read_bytes()
    check(
        bench.checksum(provenance_raw) == manifest["provenance_sha256"],
        "V2.1 provenance checksum mismatch",
    )
    provenance = json.loads(provenance_raw)
    check(
        provenance["adjudication_sha256"] == ADJUDICATION_SHA256
        and manifest["adjudication_sha256"] == ADJUDICATION_SHA256,
        "V2.1 adjudication provenance mismatch",
    )
    entry = manifest["splits"][split]
    rows = {}
    for name in FILES:
        filename = name + ".jsonl"
        raw = (root / split / filename).read_bytes()
        check(
            bench.checksum(raw) == entry["files_sha256"][filename],
            f"V2.1 {split}/{filename} checksum mismatch",
        )
        rows[name] = read_payload_jsonl(raw)
    identity = [VERSION, split, manifest["protocol_sha256"], entry["files_sha256"]]
    check(
        bench.checksum(bench.canonical(identity)) == entry["dataset_sha256"],
        "invalid V2.1 split fingerprint",
    )
    return rows, entry


def verify_parent_delta(splits, v21_splits, adjudication):
    changes = expected_delta(adjudication)
    check(len(changes) == 11, "expected 11 declared V2.1 grade changes")
    for split in SPLITS:
        parent_rows, _ = splits[split]
        child_rows, child_manifest = v21_splits[split]
        for section in FILES:
            if section != "qrels":
                check(
                    parent_rows[section] == child_rows[section],
                    f"V2.1 changed parent {section} rows",
                )
        parent_labels = qrel_map(parent_rows)
        child_labels = qrel_map(child_rows)
        expected_labels = dict(parent_labels)
        for (change_split, qid, did), row in changes.items():
            if change_split != split:
                continue
            key = (qid, did)
            if row["adjudicated_grade"] == 0:
                expected_labels.pop(key, None)
            else:
                expected_labels[key] = row["adjudicated_grade"]
        check(
            child_labels == expected_labels, "V2.1 contains an unauthorized qrel change"
        )
        check(
            child_manifest["document_count"] == len(child_rows["corpus"])
            and child_manifest["query_count"] == len(child_rows["queries"])
            and child_manifest["qrel_count"] == len(child_rows["qrels"]),
            "V2.1 split counts disagree",
        )
        summary = v2.validate_split(child_rows, child_manifest)
        check(
            summary["reviewed_exclusions"] == len(child_rows["queries"]),
            "V2.1 reviewed-negative coverage mismatch",
        )
    return True


def evaluator_inputs(rows):
    return v2.evaluator_inputs(rows)


def audit():
    parent = {split: v2.load_split(split) for split in SPLITS}
    adjudication, independent = load_sources()
    verify_adjudication(parent, adjudication, independent)
    child = {split: load_split(split) for split in SPLITS}
    verify_parent_delta(parent, child, adjudication)
    return {split: v2.validate_split(*child[split]) for split in SPLITS}


def freeze():
    check(not ROOT.exists(), "refusing to overwrite an existing V2.1 fixture")
    manifest, manifest_bytes, protocol_bytes, provenance_bytes, file_bytes = (
        build_payload()
    )
    with tempfile.TemporaryDirectory(prefix=".v21-freeze-", dir=ROOT.parent) as tmp:
        stage = Path(tmp) / "v2.1"
        stage.mkdir()
        (stage / "protocol.json").write_bytes(protocol_bytes)
        (stage / "provenance.json").write_bytes(provenance_bytes)
        (stage / "manifest.json").write_bytes(manifest_bytes)
        for (split, filename), data in file_bytes.items():
            directory = stage / split
            directory.mkdir(exist_ok=True)
            (directory / filename).write_bytes(data)
        os.rename(stage, ROOT)
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("freeze")
    commands.add_parser("audit")
    score = commands.add_parser("evaluate")
    score.add_argument("--split", choices=SPLITS, required=True)
    score.add_argument("--run", type=Path, required=True)
    score.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.command == "freeze":
            print(json.dumps(freeze(), indent=2))
        elif args.command == "audit":
            print(json.dumps(audit(), indent=2))
        else:
            rows, manifest = load_split(args.split)
            report = bench.evaluate(
                *evaluator_inputs(rows), manifest, bench.load(args.run)
            )
            with args.output.open("xb") as stream:
                stream.write(bench.canonical(report))
    except (ValueError, KeyError, TypeError, OSError) as error:
        parser.exit(2, f"V2.1 benchmark error: {error}\n")


if __name__ == "__main__":
    main()

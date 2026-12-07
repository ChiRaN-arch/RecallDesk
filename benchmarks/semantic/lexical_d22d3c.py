"""Supplemental D.1 improved-FTS comparison on frozen V2.1 acceptance."""

import argparse
import json
from pathlib import Path
import tempfile

import benchmark as bench
import fixture_v21
import lexical_d22d1
import minilm_d22d3b as d3b
import minilm_quality as quality

ROOT = Path(__file__).resolve().parent
OFFICIAL = ROOT / "results/minilm-d22d3b-acceptance"
D1_DEVELOPMENT = ROOT / "results/lexical-d22d1-development"
V1_AUDIT = ROOT / "results/minilm-d2-audit-20261207.json"
D1_SYSTEM = "improved_fts5_or_v1"
D1_CONFIGURATION = (
    "NFKC unicode alphanumeric tokens; fixed English stopwords; first 32 unique "
    "meaningful terms OR; exact query identifiers required as casefolded literal "
    "substrings; BM25 + 2*term coverage + 0.5 uninterrupted phrase; depth 50; "
    "score descending, ID ascending"
)
RESULT_SCHEMA = "rd-d22d3c-supplemental-comparison-v1"


def require(condition, message):
    if not condition:
        raise bench.BenchmarkError(message)


def file_sha256(path):
    return bench.checksum(Path(path).read_bytes())


def write_identical(path, value):
    raw = bench.canonical(value)
    if path.exists():
        require(
            path.read_bytes() == raw,
            f"existing supplemental result differs: {path.name}",
        )
    else:
        path.write_bytes(raw)


def load_retrieval_inputs():
    manifest_path = ROOT / "v2.1/manifest.json"
    manifest_raw = manifest_path.read_bytes()
    require(
        bench.checksum(manifest_raw) == fixture_v21.MANIFEST_SHA256,
        "V2.1 manifest fingerprint mismatch",
    )
    manifest = json.loads(manifest_raw)
    require(manifest["fixture_version"] == fixture_v21.VERSION, "V2.1 version mismatch")
    protocol_path = ROOT / "v2.1/protocol.json"
    protocol_raw = protocol_path.read_bytes()
    require(
        bench.checksum(protocol_raw) == manifest["protocol_sha256"],
        "V2.1 protocol fingerprint mismatch",
    )
    protocol = json.loads(protocol_raw)
    require(
        protocol["systems"]["lexical"] == "D.2 literal-AND FTS5/BM25",
        "frozen protocol lexical comparator changed",
    )
    entry = manifest["splits"]["acceptance"]
    require(
        (entry["document_count"], entry["query_count"]) == (156, 60),
        "frozen acceptance dimensions changed",
    )
    identity = [
        fixture_v21.VERSION,
        "acceptance",
        manifest["protocol_sha256"],
        entry["files_sha256"],
    ]
    require(
        bench.checksum(bench.canonical(identity)) == entry["dataset_sha256"],
        "V2.1 acceptance dataset fingerprint mismatch",
    )
    raw_inputs, rows = {}, {}
    for section in fixture_v21.FILES:
        filename = section + ".jsonl"
        raw = (ROOT / "v2.1/acceptance" / filename).read_bytes()
        require(
            bench.checksum(raw) == entry["files_sha256"][filename],
            f"V2.1 acceptance {filename} fingerprint mismatch",
        )
        raw_inputs[filename] = bench.checksum(raw)
        if section in ("corpus", "queries"):
            parsed = [json.loads(line) for line in raw.decode("utf-8").splitlines()]
            for row in parsed:
                bench.require_keys(row, ("id", "text"), "acceptance retrieval input")
                require(
                    row["text"] and row["text"] == bench.normalize(row["text"]),
                    "acceptance retrieval text normalization mismatch",
                )
            rows[section] = parsed
    require(
        (len(rows["corpus"]), len(rows["queries"])) == (156, 60),
        "acceptance retrieval input count mismatch",
    )
    require(
        len({row["id"] for row in rows["corpus"]}) == 156
        and len({row["id"] for row in rows["queries"]}) == 60,
        "duplicate acceptance retrieval IDs",
    )
    return rows, entry, protocol, raw_inputs


def load_official_rankings(entry):
    fingerprint_path = OFFICIAL / "ranking-fingerprint.json"
    fingerprint = bench.load(fingerprint_path)
    run_path = OFFICIAL / "selected.run.json"
    raw = run_path.read_bytes()
    run = bench.load(run_path)
    require(
        bench.checksum(raw) == fingerprint["selected"]["run_sha256"]
        and run["dataset_sha256"] == entry["dataset_sha256"]
        and len(run["rankings"]) == 60,
        "frozen D.3.B semantic ranking fingerprint mismatch",
    )
    require(
        fingerprint["dataset"]["selection_sha256"] == d3b.SELECTION_SHA256,
        "D.3.B selection fingerprint mismatch",
    )
    return run, fingerprint


def load_labels_after_fingerprint(output, entry, fingerprint):
    fingerprint_path = output / "ranking-fingerprint.json"
    require(
        fingerprint_path.is_file(),
        "refusing to open acceptance labels before supplemental rankings are fingerprinted",
    )
    require(
        bench.load(fingerprint_path) == fingerprint,
        "supplemental ranking fingerprint changed before evaluation",
    )
    run_raw = (output / f"{D1_SYSTEM}.run.json").read_bytes()
    require(
        bench.checksum(run_raw) == fingerprint["supplemental"]["run_sha256"],
        "supplemental ranking bytes changed before evaluation",
    )
    official_raw = (OFFICIAL / "selected.run.json").read_bytes()
    require(
        bench.checksum(official_raw) == fingerprint["official_selected"]["run_sha256"],
        "official MiniLM ranking bytes changed before supplemental evaluation",
    )

    labels = {}
    for name in ("metadata.jsonl", "qrels.jsonl"):
        raw = (ROOT / "v2.1/acceptance" / name).read_bytes()
        require(
            bench.checksum(raw) == entry["files_sha256"][name],
            f"acceptance evaluator input fingerprint mismatch: {name}",
        )
        labels[name] = [json.loads(line) for line in raw.decode("utf-8").splitlines()]
    require(
        len(labels["metadata.jsonl"]) == 216
        and len(labels["qrels.jsonl"]) == entry["qrel_count"],
        "acceptance evaluator input count mismatch",
    )
    return labels["metadata.jsonl"], labels["qrels.jsonl"]


def evaluator_queries(retrieval_queries, metadata):
    query_ids = {row["id"] for row in retrieval_queries}
    query_metadata = [row for row in metadata if row["id"] in query_ids]
    by_id = {row["id"]: row for row in query_metadata}
    require(
        len(by_id) == len(query_metadata) == len(query_ids) and set(by_id) == query_ids,
        "acceptance query metadata join mismatch",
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


def improved_run(rows, dataset_sha256):
    development = bench.load(D1_DEVELOPMENT / "summary.json")
    require(
        development["systems"][D1_SYSTEM]
        and development["configuration"]["improved"] == D1_CONFIGURATION,
        "D.1 improved lexical configuration identity mismatch",
    )
    retriever = lexical_d22d1.Retriever(rows["corpus"])
    rankings = [
        {
            "query_id": row["id"],
            "results": [
                {"document_id": doc_id, "score": score}
                for doc_id, score in retriever.improved(row["text"])
            ],
        }
        for row in rows["queries"]
    ]
    return {
        "schema_version": bench.RUN_SCHEMA,
        "dataset_sha256": dataset_sha256,
        "system": D1_SYSTEM,
        "rankings": rankings,
    }


def run_fingerprint(run, entry, official_fingerprint):
    return {
        "role": "supplemental_d1_improved_fts5_or_v1",
        "run_sha256": bench.checksum(bench.canonical(run)),
        "query_count": 60,
        "ranking_depth_max": max(len(row["results"]) for row in run["rankings"]),
        "dataset_sha256": entry["dataset_sha256"],
        "selection_sha256": official_fingerprint["selection_sha256"],
        "official_selected_run_sha256": official_fingerprint["selected"]["run_sha256"],
        "d1_implementation_sha256": file_sha256(ROOT / "lexical_d22d1.py"),
        "evaluator_sha256": file_sha256(ROOT / "benchmark.py"),
    }


def historical_v1_compatibility(output):
    documents, queries, qrels, manifest, _ = bench.generate()
    with tempfile.TemporaryDirectory(prefix="recalldesk-v1-lexical-") as directory:
        rankings = quality.lexical_rankings(documents, queries, Path(directory))
    run = {
        "schema_version": bench.RUN_SCHEMA,
        "dataset_sha256": manifest["dataset_sha256"],
        "system": "existing_fulltext_literal_and_bm25_historical_v1",
        "rankings": [
            {"query_id": row["id"], "results": rankings[row["id"]]} for row in queries
        ],
    }
    report = bench.evaluate(documents, queries, qrels, manifest, run)
    by_type = {}
    for query in queries:
        by_type.setdefault(query["query_type"], 0)
        by_type[query["query_type"]] += not rankings[query["id"]]
    audit = bench.load(V1_AUDIT)
    expected_metrics = audit["metrics"]["existing_fts5_bm25"]
    expected_empty = audit["lexical"]["empty_by_query_type"]
    observed_empty = {key: by_type.get(key, 0) for key in expected_empty}
    require(
        report["overall"] == expected_metrics and observed_empty == expected_empty,
        "benchmark-only Rust adapter changed historical V1 lexical behavior",
    )
    relevant_hits = sum(
        hit["document_id"]
        in {row["document_id"] for row in qrels if row["query_id"] == query["id"]}
        for query in queries
        for hit in rankings[query["id"]]
    )
    require(relevant_hits == 0, "historical V1 lexical relevant-hit count changed")
    write_identical(output / "historical-v1-lexical.run.json", run)
    write_identical(output / "historical-v1-lexical.evaluation.json", report)
    verification = {
        "schema_version": "rd-d22d3c-historical-v1-compatibility-v1",
        "dataset_sha256": manifest["dataset_sha256"],
        "historical_audit_sha256": file_sha256(V1_AUDIT),
        "adapter_source_sha256": file_sha256(
            quality.WORKSPACE
            / "crates/recalldesk-inference/examples/semantic_lexical.rs"
        ),
        "adapter_binary_sha256": file_sha256(
            quality.WORKSPACE / "target/debug/examples/semantic_lexical.exe"
        ),
        "run_sha256": bench.checksum(bench.canonical(run)),
        "overall": report["overall"],
        "empty_queries_by_type": {key: by_type.get(key, 0) for key in sorted(by_type)},
        "empty_queries_total": sum(by_type.values()),
        "relevant_hits": relevant_hits,
        "compatibility_passed": True,
    }
    write_identical(output / "historical-v1-adapter-compatibility.json", verification)
    return verification


def execute(output):
    rows, entry, protocol, input_fingerprints = load_retrieval_inputs()
    official_run, official_fingerprint = load_official_rankings(entry)
    official_marker = bench.load(OFFICIAL / "marker.json")
    require(
        official_marker["dataset_sha256"] == entry["dataset_sha256"]
        and official_marker["selection_sha256"] == d3b.SELECTION_SHA256,
        "D.3.B result marker mismatch",
    )
    require(
        protocol["systems"]["lexical"] == "D.2 literal-AND FTS5/BM25",
        "official comparator is not the frozen D.2 baseline",
    )
    output.mkdir(parents=True, exist_ok=True)
    marker = {
        "schema_version": RESULT_SCHEMA,
        "split": "acceptance",
        "dataset_sha256": entry["dataset_sha256"],
        "selection_sha256": official_fingerprint["selection_sha256"],
        "comparison_role": "supplemental_only",
    }
    marker_path = output / "marker.json"
    if marker_path.exists():
        require(
            bench.load(marker_path) == marker, "supplemental output marker mismatch"
        )
    else:
        marker_path.write_bytes(bench.canonical(marker))

    run = improved_run(rows, entry["dataset_sha256"])
    run_path = output / f"{D1_SYSTEM}.run.json"
    write_identical(run_path, run)
    supplemental_fingerprint = run_fingerprint(run, entry, official_fingerprint)
    fingerprint = {
        "schema_version": "rd-d22d3c-ranking-fingerprint-v1",
        "dataset": {
            "dataset_sha256": entry["dataset_sha256"],
            "manifest_sha256": fixture_v21.MANIFEST_SHA256,
            "protocol_sha256": file_sha256(ROOT / "v2.1/protocol.json"),
            "files_sha256": input_fingerprints,
        },
        "selection_sha256": official_fingerprint["selection_sha256"],
        "official_selected": official_fingerprint["selected"],
        "supplemental": supplemental_fingerprint,
    }
    write_identical(output / "ranking-fingerprint.json", fingerprint)

    metadata, qrels = load_labels_after_fingerprint(output, entry, fingerprint)
    queries = evaluator_queries(rows["queries"], metadata)
    supplemental_report = bench.evaluate(rows["corpus"], queries, qrels, entry, run)
    write_identical(output / f"{D1_SYSTEM}.evaluation.json", supplemental_report)
    official_report = bench.load(OFFICIAL / "evaluation.json")
    official_lexical_report = bench.load(OFFICIAL / "lexical-baseline.evaluation.json")
    official_verdict = bench.load(OFFICIAL / "verdict.json")
    recomputed_official = d3b.gate_verdict(
        official_report, official_lexical_report, protocol
    )
    require(
        recomputed_official == official_verdict,
        "official D.3.B gate verdict changed during supplemental evaluation",
    )
    supplemental_verdict = d3b.gate_verdict(
        official_report, supplemental_report, protocol
    )
    comparison = {
        "schema_version": RESULT_SCHEMA,
        "split": "acceptance",
        "candidate": "frozen D.3.A semantic_only; exact D.3.B ranking reused unchanged",
        "official_protocol": {
            "required_comparator": protocol["systems"]["lexical"],
            "used_comparator": "D.2 literal whitespace-part AND FTS5/BM25 via existing FullTextEngine",
            "lexical_query_count": 60,
            "lexical_empty_result_count": sum(
                row["unique_results"] == 0
                for row in official_lexical_report["per_query"]
            ),
            "lexical_overall": official_lexical_report["overall"],
            "verdict": official_verdict,
        },
        "supplemental_only": {
            "comparator": D1_SYSTEM,
            "configuration": D1_CONFIGURATION,
            "implementation_sha256": supplemental_fingerprint[
                "d1_implementation_sha256"
            ],
            "evaluation": supplemental_report,
            "gates_recomputed_without_threshold_changes": supplemental_verdict,
        },
        "official_semantic_run_sha256": official_fingerprint["selected"]["run_sha256"],
        "supplemental_ranking_fingerprint_sha256": file_sha256(
            output / "ranking-fingerprint.json"
        ),
        "official_verdict_file_sha256": file_sha256(OFFICIAL / "verdict.json"),
        "zero_official_lexical_ndcg_explanation": (
            "The native D.2 comparator quotes each whitespace-delimited query part "
            "and ANDs all parts. On this natural-language acceptance set it returns "
            "no passage for any of the 60 queries, so macro NDCG@10 is zero for "
            "paraphrase and exact_identifier. The D.1 OR configuration is a separate "
            "supplement and does not replace the protocol comparator."
        ),
        "limitations": [
            "D.1 improved FTS is a separately reported supplemental comparison, not the frozen protocol lexical system.",
            "D.1 uses its unchanged in-memory SQLite FTS5 implementation; the official comparator uses the existing native FullTextEngine.",
            "The frozen D.3.A selection is semantic_only; no hybrid ranking was selected or computed.",
        ],
    }
    write_identical(output / "comparison.json", comparison)
    v1_compatibility = historical_v1_compatibility(output)
    summary = {
        "schema_version": RESULT_SCHEMA,
        "dataset_sha256": entry["dataset_sha256"],
        "official_selection_sha256": official_fingerprint["selection_sha256"],
        "official_selected_run_sha256": official_fingerprint["selected"]["run_sha256"],
        "supplemental_ranking_fingerprint_sha256": file_sha256(
            output / "ranking-fingerprint.json"
        ),
        "supplemental_run_sha256": supplemental_fingerprint["run_sha256"],
        "official_gate_verdict": official_verdict,
        "supplemental_gate_verdict": supplemental_verdict,
        "historical_v1_adapter_compatibility": v1_compatibility,
        "d1_configuration": D1_CONFIGURATION,
    }
    write_identical(output / "summary.json", summary)
    print(
        json.dumps(
            {
                "official": official_verdict,
                "supplemental": supplemental_verdict,
                "supplemental_metrics": supplemental_report["overall"],
                "supplemental_by_query_type": supplemental_report["by"]["query_type"],
                "historical_v1_adapter": v1_compatibility,
            },
            sort_keys=True,
        )
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    execute(args.output)


if __name__ == "__main__":
    main()

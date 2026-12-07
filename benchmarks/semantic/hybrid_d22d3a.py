"""Development-only rank fusion over frozen D.1 and D.2 benchmark runs."""

import json
import math
from pathlib import Path

import benchmark as bench
from lexical_d22d1 import identifiers, load_development


ROOT = bench.ROOT
OUTPUT = ROOT / "results/hybrid-d22d3a-development"
LEXICAL = ROOT / "results/lexical-d22d1-development"
SEMANTIC = ROOT / "results/minilm-d22d2-development"
SCHEMA = "rd-hybrid-d22d3a-development-v1"
K = 60
DEPTH = 50
# Fixed before examining hybrid scores. The first item is protocol-standard RRF.
GRID = ((1, 1), (1, 2), (1, 3), (2, 1))
GUARDS = (False, True)
MEANINGFUL_NDCG_GAIN = 0.01
MAX_OVERALL_REGRESSION = 0.01
MAX_PARAPHRASE_NDCG_REGRESSION = 0.01


def require(condition, message):
    if not condition:
        raise bench.BenchmarkError(message)


def write_frozen(path, value):
    raw = bench.canonical(value)
    if path.exists():
        require(path.read_bytes() == raw, f"frozen artifact changed: {path.name}")
    else:
        path.write_bytes(raw)


def source_hashes():
    paths = {
        "hybrid_driver": ROOT / "hybrid_d22d3a.py",
        "development_loader_and_identifier_rule": ROOT / "lexical_d22d1.py",
        "semantic_driver": ROOT / "minilm_d22d2.py",
        "evaluator": ROOT / "benchmark.py",
        "protocol": ROOT / "v2.1/protocol.json",
    }
    return {name: bench.checksum(path.read_bytes()) for name, path in paths.items()}


def input_hashes():
    paths = {
        "lexical_summary": LEXICAL / "summary.json",
        "lexical_run": LEXICAL / "improved_fts5_or_v1.run.json",
        "lexical_evaluation": LEXICAL / "improved_fts5_or_v1.evaluation.json",
        "semantic_summary": SEMANTIC / "summary.json",
        "semantic_run": SEMANTIC / "run.json",
        "semantic_evaluation": SEMANTIC / "evaluation.json",
    }
    return {name: bench.checksum(path.read_bytes()) for name, path in paths.items()}


def normalize_run(run, query_ids, document_ids, dataset_sha):
    """Evaluator-compatible deduplication and deterministic branch ordering."""
    require(
        run["schema_version"] == bench.RUN_SCHEMA
        and run["dataset_sha256"] == dataset_sha,
        "input run fingerprint mismatch",
    )
    result = {}
    duplicate_count = 0
    for row in run["rankings"]:
        query_id = row["query_id"]
        require(
            query_id in query_ids and query_id not in result,
            "unknown or repeated query",
        )
        scores = {}
        for hit in row["results"]:
            doc_id, score = hit["document_id"], hit["score"]
            require(
                doc_id in document_ids
                and type(score) in (float, int)
                and math.isfinite(score),
                "invalid candidate or score",
            )
            if doc_id in scores:
                duplicate_count += 1
                scores[doc_id] = max(scores[doc_id], score)
            else:
                scores[doc_id] = score
        result[query_id] = sorted(scores.items(), key=lambda item: (-item[1], item[0]))[
            :DEPTH
        ]
    return {
        query_id: result.get(query_id, []) for query_id in sorted(query_ids)
    }, duplicate_count


def fuse(lexical, semantic, lexical_weight, semantic_weight):
    """RRF over the union; a missing branch contributes zero."""
    scores = {}
    for ranking, weight in ((lexical, lexical_weight), (semantic, semantic_weight)):
        for rank, (doc_id, _) in enumerate(ranking[:DEPTH], 1):
            scores[doc_id] = scores.get(doc_id, 0.0) + weight / (K + rank)
    return sorted(scores.items(), key=lambda item: (-item[1], item[0]))[:DEPTH]


def guarded_fuse(query_text, lexical, semantic, lexical_weight, semantic_weight, guard):
    if guard and identifiers(query_text) and lexical:
        # Conservative text-only protection: D.1's exact identifier branch is
        # already literal-gated. Empty lexical falls back to normal fusion.
        return lexical[:DEPTH]
    return fuse(lexical, semantic, lexical_weight, semantic_weight)


def make_run(name, rankings, queries, dataset_sha):
    return {
        "schema_version": bench.RUN_SCHEMA,
        "dataset_sha256": dataset_sha,
        "system": name,
        "rankings": [
            {
                "query_id": query["id"],
                "results": [
                    {"document_id": doc_id, "score": score}
                    for doc_id, score in rankings[query["id"]]
                ],
            }
            for query in queries
        ],
    }


def evaluate_run(run, rows, queries, manifest):
    return bench.evaluate(rows["corpus"], queries, rows["qrels"], manifest, run)


def report_brief(report, run, semantic_report):
    previous = {row["query_id"]: row for row in semantic_report["per_query"]}
    regressions = sorted(
        (
            {
                "query_id": row["query_id"],
                "query_type": row["query_type"],
                "ndcg_at_10_delta": row["metrics"]["ndcg_at_10"]
                - previous[row["query_id"]]["metrics"]["ndcg_at_10"],
                "recall_at_10_delta": row["metrics"]["recall_at_10"]
                - previous[row["query_id"]]["metrics"]["recall_at_10"],
            }
            for row in report["per_query"]
            if row["metrics"]["ndcg_at_10"]
            < previous[row["query_id"]]["metrics"]["ndcg_at_10"]
        ),
        key=lambda row: (row["ndcg_at_10_delta"], row["query_id"]),
    )
    return {
        "overall": report["overall"],
        "by": {
            dimension: report["by"][dimension]
            for dimension in ("domain", "query_type", "acceptance_group")
        },
        "empty_result_queries": sum(not row["results"] for row in run["rankings"]),
        "regression_count_vs_semantic": len(regressions),
        "worst_regressions_vs_semantic": regressions[:5],
        "exact_identifier": report["by"]["query_type"]["exact_identifier"],
        "paraphrase": report["by"]["query_type"]["paraphrase"],
    }


def eligible(brief, semantic, lexical, protocol):
    metrics = brief["overall"]["metrics"]
    dense = semantic["overall"]["metrics"]
    exact = brief["exact_identifier"]["metrics"]
    lexical_exact = lexical["by"]["query_type"]["exact_identifier"]["metrics"]
    dense_para = semantic["by"]["query_type"]["paraphrase"]["metrics"]
    return (
        metrics["ndcg_at_10"] >= dense["ndcg_at_10"] + MEANINGFUL_NDCG_GAIN
        and all(
            metrics[key] >= dense[key] - MAX_OVERALL_REGRESSION for key in bench.METRICS
        )
        and exact["recall_at_10"]
        >= protocol["acceptance"]["exact_identifier"]["hybrid_recall_at_10_min"]
        and lexical_exact["ndcg_at_10"] - exact["ndcg_at_10"]
        <= protocol["acceptance"]["exact_identifier"][
            "lexical_minus_hybrid_ndcg_at_10_max"
        ]
        and brief["paraphrase"]["metrics"]["ndcg_at_10"]
        >= dense_para["ndcg_at_10"] - MAX_PARAPHRASE_NDCG_REGRESSION
    )


def run():
    rows, manifest = load_development()  # Hashes only development split files.
    dataset = manifest["dataset_sha256"]
    protocol = bench.load(ROOT / "v2.1/protocol.json")
    lexical_summary = bench.load(LEXICAL / "summary.json")
    semantic_summary = bench.load(SEMANTIC / "summary.json")
    hashes = input_hashes()
    sources = source_hashes()
    for summary in (lexical_summary, semantic_summary):
        require(
            summary["split"] == "development"
            and summary["dataset_sha256"] == dataset
            and summary["manifest_sha256"]
            == bench.checksum((ROOT / "v2.1/manifest.json").read_bytes())
            and summary["protocol_sha256"] == sources["protocol"],
            "upstream fingerprint mismatch",
        )
    require(
        semantic_summary["lexical_artifacts_sha256"]["summary_sha256"]
        == hashes["lexical_summary"]
        and semantic_summary["lexical_artifacts_sha256"]["run_sha256"]
        == hashes["lexical_run"],
        "D.2/D.1 linkage mismatch",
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
    query_ids = {row["id"] for row in queries}
    document_ids = {row["id"] for row in rows["corpus"]}
    lexical_run = bench.load(LEXICAL / "improved_fts5_or_v1.run.json")
    semantic_run = bench.load(SEMANTIC / "run.json")
    lexical_rankings, lexical_duplicates = normalize_run(
        lexical_run, query_ids, document_ids, dataset
    )
    semantic_rankings, semantic_duplicates = normalize_run(
        semantic_run, query_ids, document_ids, dataset
    )
    lexical_report = evaluate_run(lexical_run, rows, queries, manifest)
    semantic_report = evaluate_run(semantic_run, rows, queries, manifest)
    require(
        lexical_report == bench.load(LEXICAL / "improved_fts5_or_v1.evaluation.json")
        and lexical_report["overall"]
        == lexical_summary["systems"]["improved_fts5_or_v1"]["overall"],
        "D.1 evaluation mismatch",
    )
    require(
        semantic_report == bench.load(SEMANTIC / "evaluation.json")
        and semantic_report["overall"] == semantic_summary["overall"],
        "D.2 evaluation mismatch",
    )
    plan = {
        "schema_version": SCHEMA,
        "dataset_sha256": dataset,
        "protocol_sha256": sources["protocol"],
        "input_artifacts_sha256": hashes,
        "implementation_sha256": sources,
        "candidate_scope": "Top 50 from each saved development-only branch; union, no new retrieval or embeddings",
        "grid": [
            {
                "lexical_weight": left,
                "semantic_weight": right,
                "identifier_guard": guard,
            }
            for left, right in GRID
            for guard in GUARDS
        ],
        "standard_rrf": {
            "k": K,
            "lexical_weight": 1,
            "semantic_weight": 1,
            "depth": DEPTH,
        },
        "identifier_rule": "If query text contains a D.1-recognized identifier and lexical results exist, use the lexical ranking; otherwise use weighted RRF. No metadata or judgments enter ranking.",
        "selection": {
            "meaningful_overall_ndcg_gain": MEANINGFUL_NDCG_GAIN,
            "max_overall_metric_regression": MAX_OVERALL_REGRESSION,
            "max_paraphrase_ndcg_regression": MAX_PARAPHRASE_NDCG_REGRESSION,
            "exact_identifier_thresholds": protocol["acceptance"]["exact_identifier"],
            "fallback": "semantic-only",
            "tie_break": "grid declaration order",
        },
        "evaluation": "benchmark.evaluate; all 60 declared development queries; macro metrics; graded nDCG; missing responses zero",
    }
    OUTPUT.mkdir(parents=True, exist_ok=True)
    write_frozen(OUTPUT / "predeclared-plan.json", plan)
    systems = {}
    for name, source_run, source_report in (
        ("lexical_only", lexical_run, lexical_report),
        ("semantic_only", semantic_run, semantic_report),
    ):
        systems[name] = report_brief(source_report, source_run, semantic_report)
    candidates = []
    for left, right in GRID:
        for guard in GUARDS:
            name = f"rrf_{left}_{right}" + ("_identifier_guard" if guard else "")
            rankings = {
                query["id"]: guarded_fuse(
                    query["text"],
                    lexical_rankings[query["id"]],
                    semantic_rankings[query["id"]],
                    left,
                    right,
                    guard,
                )
                for query in queries
            }
            hybrid_run = make_run(name, rankings, queries, dataset)
            hybrid_report = evaluate_run(hybrid_run, rows, queries, manifest)
            brief = report_brief(hybrid_report, hybrid_run, semantic_report)
            brief["eligible_for_selection"] = eligible(
                brief, systems["semantic_only"], systems["lexical_only"], protocol
            )
            systems[name] = brief
            candidates.append(name)
            (OUTPUT / f"{name}.run.json").write_bytes(bench.canonical(hybrid_run))
            (OUTPUT / f"{name}.evaluation.json").write_bytes(
                bench.canonical(hybrid_report)
            )
    eligible_names = [
        name for name in candidates if systems[name]["eligible_for_selection"]
    ]
    selected = (
        max(
            eligible_names,
            key=lambda name: systems[name]["overall"]["metrics"]["ndcg_at_10"],
        )
        if eligible_names
        else "semantic_only"
    )
    freeze = {
        "schema_version": SCHEMA,
        "split": "development",
        "plan_sha256": bench.checksum(bench.canonical(plan)),
        "selected_system": selected,
        "selected_configuration": next(
            (
                item
                for item in plan["grid"]
                if selected
                == f"rrf_{item['lexical_weight']}_{item['semantic_weight']}"
                + ("_identifier_guard" if item["identifier_guard"] else "")
            ),
            {"semantic_only": True},
        ),
        "selected_run_sha256": (
            hashes["semantic_run"]
            if selected == "semantic_only"
            else bench.checksum((OUTPUT / f"{selected}.run.json").read_bytes())
        ),
        "protocol_acceptance_thresholds_unchanged": protocol["acceptance"],
        "evaluation_procedure": plan["evaluation"],
        "implementation_sha256": sources,
        "input_artifacts_sha256": hashes,
    }
    write_frozen(OUTPUT / "frozen-selection.json", freeze)
    summary = {
        "schema_version": SCHEMA,
        "split": "development",
        "dataset_sha256": dataset,
        "plan_sha256": freeze["plan_sha256"],
        "selected_system": selected,
        "input_duplicates_removed": {
            "lexical": lexical_duplicates,
            "semantic": semantic_duplicates,
        },
        "identifier_guard_query_count": sum(
            bool(identifiers(row["text"])) for row in queries
        ),
        "systems": systems,
        "limitations": [
            "An earlier D.1/D.2 exploratory search exposed acceptance provenance; this driver reads only explicit development artifacts and protocol/manifest files.",
            "This is development-only selection; frozen acceptance thresholds were not evaluated.",
            "Identifier guard relies on D.1 lexical recall and falls back to fusion only when its lexical branch is empty.",
        ],
    }
    (OUTPUT / "summary.json").write_bytes(bench.canonical(summary))
    print(
        json.dumps(
            {
                "selected": selected,
                "overall": {
                    name: value["overall"]["metrics"] for name, value in systems.items()
                },
            },
            sort_keys=True,
        )
    )


if __name__ == "__main__":
    run()

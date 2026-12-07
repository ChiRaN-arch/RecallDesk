"""D.2.2.A: frozen 24-input independent, contained MiniLM reference comparison.

Uses installed tokenizers/NumPy, and a debug-only native reference executable.
Never imports Python ORT, calls acquire, or changes baseline/cache files.
"""
import argparse
from collections import Counter
import importlib.metadata
import io
import json
import math
from pathlib import Path
import platform
import struct
import subprocess

import benchmark as bench
import minilm_quality as quality

ROOT = bench.ROOT
WORKSPACE = quality.WORKSPACE
BASELINE = ROOT / "results/minilm-d2-20261207.json"
MODEL = WORKSPACE / "target/model-acquisition/sentence-transformers--all-MiniLM-L6-v2"
EXECUTABLE = WORKSPACE / "target/debug/examples/semantic_reference.exe"
WORKER = WORKSPACE / "target/debug/examples/semantic_reference_worker.exe"
PLAN = ROOT / "minilm-d22a-plan.json"
TOLERANCES = dict(min_cosine=0.999999, max_absolute_error=1e-5,
                  mean_absolute_error=1e-6, max_cosine_score_error=1e-5,
                  ambiguous_ranking_gap=2e-5)
QUERY_PAIRS = (("paraphrase", "exact_identifier"), ("hard_negative", "technical_document"),
               ("paraphrase", "hard_negative"), ("exact_identifier", "technical_document"),
               ("paraphrase", "technical_document"), ("exact_identifier", "hard_negative"))
ROLE_PAIRS = (("primary", "question_only"), ("explanation", "identifier_decoy"),
              ("example", "scope"), ("primary", "reversal"),
              ("example", "overlap"), ("explanation", "historical"))


def require(value, label):
    if not value:
        raise bench.BenchmarkError(label)


def make_plan():
    docs, queries, _, manifest, _ = bench.generate()
    spec = bench.load(ROOT / "spec.json")
    rows = {r["id"]: r for r in docs + queries}
    prefix = f"{spec['generator_version']}:{spec['seed']}:"
    sample = []
    for domain, query_types, roles in zip(sorted(spec["domains"]), QUERY_PAIRS, ROLE_PAIRS):
        topic = sorted((t for t in spec["topics"] if t["domain"] == domain), key=lambda t: t["name"])[0]
        scenario = f"{domain}:{topic['name']}:0"
        for kind, labels in (("document", roles), ("query", query_types)):
            for label in labels:
                input_id = kind[0] + "-" + bench.checksum((prefix + scenario + ":" + label).encode())[:20]
                row = rows[input_id]
                sample.append(dict(kind=kind, id=input_id, domain=domain, category=row["category"],
                                   query_type=row.get("query_type"), role=label if kind == "document" else None,
                                   text=row["text"], input_sha256=bench.checksum(row["text"].encode())))
    require(len(sample) == len({r["id"] for r in sample}) == 24, "sample size/identity")
    return {
        "schema_version": "rd-minilm-d22a-plan-v1", "dataset_sha256": manifest["dataset_sha256"],
        "baseline_report_sha256": bench.checksum(BASELINE.read_bytes()),
        "selection": "Sorted domains; first topic alphabetically, variant 0; declared role/category pairs; no scores or qrels used",
        "sample": sample, "tolerances": TOLERANCES,
        "reference": {"tokenizer": "pinned tokenizer.json; no truncation; fixed right padding 128; special tokens included",
                      "inference": "independent ort session in semantic_reference; pinned ORT 1.31.0 CPU; batch 1; sequential; one thread; graph optimization disabled; memory pattern disabled",
                      "pooling": "NumPy float32 attention-mask mean including active special tokens; float32 L2; clamp 1e-9 mean denominator and 1e-12 norm",
                      "containment": "shared unmodified AppContainer/Job/supervisor/native loader; exact-model SID grant/revoke; 256 MiB; fixed reference executable; bounded IPC; 60s/sample"},
        "ranking": "12 sample queries vs 12 sample docs (both sides replaced), plus 12 reference queries vs same 600 cached docs; descending exact cosine, ID ascending ties; all changes reported, gaps <=2e-5 marked ambiguous; no qrels",
        "fp32": "Only use locally available revision-verified pinned FP32 ONNX. Never download or substitute another revision/runtime/limit.",
    }


def pool_reference(hidden, mask):
    import numpy as np
    hidden = np.asarray(hidden, dtype=np.float32)
    mask = np.asarray(mask, dtype=np.float32)
    require(hidden.shape == (1, 128, 384) and mask.shape == (1, 128), "reference pooling shape")
    require(np.isfinite(hidden).all() and np.isfinite(mask).all(), "reference pooling finite")
    require(np.isin(mask, [0, 1]).all() and mask.sum() > 0, "reference pooling mask")
    expanded = mask[:, :, None]
    mean = (hidden * expanded).sum(axis=1) / np.maximum(expanded.sum(axis=1), np.float32(1e-9))
    norm = np.linalg.norm(mean, ord=2, axis=1, keepdims=True)
    require(np.isfinite(norm).all() and (norm > 0).all(), "reference pooling nonzero")
    return (mean / np.maximum(norm, np.float32(1e-12)))[0]


def compare_vectors(cached, reference, tolerances):
    import numpy as np
    left, right = np.asarray(cached, dtype=np.float64), np.asarray(reference, dtype=np.float64)
    require(left.shape == right.shape == (384,), "parity vector dimensions")
    require(np.isfinite(left).all() and np.isfinite(right).all(), "parity vector finite")
    require(np.linalg.norm(left) > 0 and np.linalg.norm(right) > 0, "parity vector nonzero")
    cosine = float(np.dot(left, right) / (np.linalg.norm(left) * np.linalg.norm(right)))
    error = np.abs(left - right)
    result = dict(cosine=cosine, max_absolute_error=float(error.max()), mean_absolute_error=float(error.mean()))
    result["passed"] = (cosine >= tolerances["min_cosine"]
                        and result["max_absolute_error"] <= tolerances["max_absolute_error"]
                        and result["mean_absolute_error"] <= tolerances["mean_absolute_error"])
    return result


def scores(query, documents):
    import numpy as np
    query = np.asarray(query, dtype=np.float64)
    matrix = np.asarray(list(documents.values()), dtype=np.float64)
    values = matrix @ query / (np.linalg.norm(matrix, axis=1) * np.linalg.norm(query))
    return dict(zip(documents, values.tolist()))


def rank_comparison(before, after, tolerance):
    ids = sorted(before, key=lambda d: (-before[d], d))
    changed = sorted(after, key=lambda d: (-after[d], d))
    positions = {doc: i for i, doc in enumerate(changed)}
    inversions = []
    for i, first in enumerate(ids):
        for second in ids[i+1:]:
            if positions[first] > positions[second]:
                gap = abs(before[first] - before[second])
                inversions.append(dict(first=first, second=second, baseline_gap=gap,
                                       ambiguous=gap <= tolerance["ambiguous_ranking_gap"]))
    delta = max(abs(before[doc] - after[doc]) for doc in ids)
    return dict(baseline_order=ids, reference_order=changed,
                top1_changed=ids[:1] != changed[:1], top10_order_changed=ids[:10] != changed[:10],
                top10_membership_changed=set(ids[:10]) != set(changed[:10]),
                top50_order_changed=ids[:50] != changed[:50],
                max_score_error=delta, inversion_count=len(inversions),
                unambiguous_inversions=sum(not r["ambiguous"] for r in inversions), inversions=inversions,
                passed=delta <= tolerance["max_cosine_score_error"] and not any(not r["ambiguous"] for r in inversions))


def snapshot(source):
    paths = [p for p in source.rglob("*") if p.is_file()]
    paths += [BASELINE, ROOT / "expected-manifest.json", ROOT / "benchmark.py", ROOT / "spec.json",
              ROOT / "queries.json", ROOT / "judgments.json", WORKSPACE / "Cargo.lock",
              WORKSPACE / "target/debug/recalldesk-inference-worker.exe",
              WORKSPACE / "target/debug/examples/semantic_embeddings.exe"]
    paths += [p for p in MODEL.rglob("*") if p.is_file()]
    return {str(p.relative_to(WORKSPACE)): bench.checksum(p.read_bytes()) for p in paths}


def local_fp32_inventory():
    # Explicit acquisition locations only; never crawl user documents or download.
    import os
    roots = [WORKSPACE / "target/model-acquisition", Path.home() / ".cache/huggingface/hub"]
    for variable in ("HF_HUB_CACHE", "HUGGINGFACE_HUB_CACHE", "TRANSFORMERS_CACHE"):
        if os.environ.get(variable):
            roots.append(Path(os.environ[variable]))
    if os.environ.get("HF_HOME"):
        roots.append(Path(os.environ["HF_HOME"]) / "hub")
    found, inspected = [], []
    for root in dict.fromkeys(roots):
        inspected.append(str(root))
        if not root.exists():
            continue
        # Search only MiniLM repository acquisition directories, not unrelated models.
        model_roots = [d for d in root.iterdir() if d.is_dir() and "all-minilm-l6-v2" in d.name.lower()]
        for directory in model_roots:
            for path in directory.rglob("*.onnx"):
                found.append(dict(path=str(path), size=path.stat().st_size, sha256=bench.checksum(path.read_bytes())))
    return dict(inspected_roots=inspected, onnx_candidates=found)


def run(source, output, plan_path):
    import numpy as np
    from tokenizers import Tokenizer

    plan = bench.load(plan_path)
    require(plan == make_plan(), "frozen sample/tolerance plan differs")
    output.mkdir(parents=True, exist_ok=False)
    plan_bytes = plan_path.read_bytes()
    (output / "predeclared-plan.json").write_bytes(plan_bytes)
    before = snapshot(source)
    (output / "preservation-before.json").write_bytes(bench.canonical(before))
    baseline = bench.load(BASELINE)
    docs, _, _, manifest, _ = bench.generate()
    require(manifest == baseline["dataset"] == bench.load(ROOT / "expected-manifest.json"), "dataset identity")
    require(not (source / "acquisition.lock").exists(), "baseline acquisition active")
    require(quality.engine_identity(manifest) == baseline["engine"], "original engine identity")
    cache_hashes = {p.name: bench.checksum(p.read_bytes()) for p in sorted((source / "cache").glob("*.json"))}
    require(len(cache_hashes) == 840 and bench.checksum(bench.canonical(cache_hashes)) == baseline["execution"]["cache_records_fingerprint_sha256"], "baseline cache fingerprint")
    require(all(bench.checksum((source / name).read_bytes()) == digest for name, digest in baseline["run_artifacts_sha256"].items()), "baseline run identity")
    pinned = bench.load(WORKSPACE / "docs/minilm-manifest.json")
    for artifact in pinned["artifacts"]:
        data = (MODEL / artifact["path"]).read_bytes()
        require(len(data) == artifact["byte_len"] and bench.checksum(data) == artifact["sha256"], "pinned model/tokenizer artifact")
    pool_config = bench.load(MODEL / "1_Pooling/config.json")
    require(pool_config["pooling_mode_mean_tokens"] and not pool_config["pooling_mode_cls_token"]
            and not pool_config["pooling_mode_max_tokens"], "pinned reference mean-pooling config")
    fp32 = local_fp32_inventory()
    other_models = [p for p in fp32["onnx_candidates"] if p["sha256"] != pinned["artifacts"][0]["sha256"]]
    require(not other_models, "local additional MiniLM ONNX requires revision/FP32 verification before separate execution")

    def cache(kind, row):
        identity = quality.cache_identity(baseline["engine"], kind, row)
        return quality.read_cache(source / "cache" / (bench.checksum(bench.canonical(identity)) + ".json"), identity)

    tokenizer = Tokenizer.from_file(str(MODEL / "tokenizer.json"))
    tokenizer.no_truncation()
    tokenizer.enable_padding(length=128)
    masks, inputs, cached = {}, [], {}
    for row in plan["sample"]:
        encoded = tokenizer.encode(row["text"])
        require(len(encoded.ids) == 128 and sum(encoded.attention_mask) <= 128, "reference token bound")
        entry = cache(row["kind"], row)
        require(sum(encoded.attention_mask) == entry["token_count"], "sample reference/cache token count")
        arrays = np.asarray([encoded.ids, encoded.attention_mask, encoded.type_ids], dtype="<i8")
        inputs.append(struct.pack("<I", arrays.nbytes) + arrays.tobytes())
        masks[row["id"]] = np.asarray([encoded.attention_mask], dtype=np.float32)
        cached[row["id"]] = entry["embedding"]
    raw_input = b"".join(inputs)
    (output / "reference-inputs.bin").write_bytes(raw_input)
    # Cargo hard-links its example output. The contained worker gets an owned,
    # exclusive single-link copy; keep the stricter executable trust policy.
    executable_bytes = EXECUTABLE.read_bytes()
    with WORKER.open("xb") as stream:
        stream.write(executable_bytes)
    worker_sha256 = bench.checksum(WORKER.read_bytes())
    require(worker_sha256 == bench.checksum(executable_bytes), "reference worker copy identity")
    with (output / "reference.log").open("wb") as log:
        process = subprocess.Popen([str(EXECUTABLE)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log)
        try:
            raw_output, _ = process.communicate(raw_input, timeout=24 * 65)
            require(process.returncode == 0, "contained reference process failed; inspect reference.log; no fallback")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
    (output / "reference-hidden-states.bin").write_bytes(raw_output)
    containment_log = (output / "reference.log").read_text()
    require(containment_log.count("reference sample ") == 24
            and "same-directory positive control passed; model access denied:5" in containment_log,
            "reference containment/cleanup evidence")
    require(bench.checksum(WORKER.read_bytes()) == worker_sha256, "reference worker preservation")
    WORKER.unlink()  # Only our exclusive byte-identical copy, after confirmed worker cleanup.
    stream = io.BytesIO(raw_output)
    reference, measurements = {}, []
    for row in plan["sample"]:
        header = stream.read(4)
        require(len(header) == 4, "reference output frame missing")
        size = struct.unpack("<I", header)[0]
        require(size == 128 * 384 * 4, "reference output shape/byte bound")
        hidden_bytes = stream.read(size)
        require(len(hidden_bytes) == size, "reference hidden state truncated")
        hidden = np.frombuffer(hidden_bytes, dtype="<f4").reshape((1, 128, 384))
        vector = pool_reference(hidden, masks[row["id"]])
        reference[row["id"]] = vector.tolist()
        measurements.append(dict(id=row["id"], kind=row["kind"], domain=row["domain"], query_type=row["query_type"],
                                 token_count=int(masks[row["id"]].sum()), hidden_state_sha256=bench.checksum(hidden_bytes),
                                 **compare_vectors(cached[row["id"]], vector, plan["tolerances"])))
    require(stream.read() == b"", "unexpected reference output frame")
    (output / "reference-embeddings.json").write_bytes(bench.canonical(reference))
    sample_docs = {r["id"]: cached[r["id"]] for r in plan["sample"] if r["kind"] == "document"}
    reference_docs = {doc: reference[doc] for doc in sample_docs}
    full_docs = {doc["id"]: cache("document", doc)["embedding"] for doc in docs}
    rankings = {"sample_both_sides_12_documents": [], "reference_queries_600_cached_documents": []}
    for row in plan["sample"]:
        if row["kind"] != "query":
            continue
        for name, old_docs, new_docs in (("sample_both_sides_12_documents", sample_docs, reference_docs),
                                        ("reference_queries_600_cached_documents", full_docs, full_docs)):
            rankings[name].append(dict(query_id=row["id"], **rank_comparison(
                scores(cached[row["id"]], old_docs), scores(reference[row["id"]], new_docs), plan["tolerances"])))
    ranked_summary = {name: {key: sum(r[key] for r in rows) for key in (
        "top1_changed", "top10_order_changed", "top10_membership_changed", "top50_order_changed", "inversion_count", "unambiguous_inversions")}
        for name, rows in rankings.items()}
    for name, rows in rankings.items():
        ranked_summary[name]["query_count"] = len(rows)
        ranked_summary[name]["max_score_error"] = max(r["max_score_error"] for r in rows)
    tools = [Path(__file__), ROOT / "minilm-d22a-plan.json",
             WORKSPACE / "crates/recalldesk-inference/examples/semantic_reference/main.rs",
             WORKSPACE / "crates/recalldesk-inference/examples/semantic_reference/runner.rs",
             WORKSPACE / "crates/recalldesk-inference/examples/semantic_reference/trust.rs",
             WORKSPACE / "crates/recalldesk-inference/src/native_loader.rs",
             WORKSPACE / "crates/recalldesk-worker/src/supervisor.rs",
             WORKSPACE / "crates/recalldesk-worker/src/windows/appcontainer.rs",
             WORKSPACE / "crates/recalldesk-worker/src/windows/job.rs", EXECUTABLE]
    versions = {name: importlib.metadata.version(name) for name in ("numpy", "tokenizers")}
    versions.update(python=platform.python_version(), ort_wrapper="2.0.0-rc.15", native_ort="1.31.0", ort_api=31,
                    rustc=subprocess.check_output(["rustc", "--version"], text=True).strip())
    after = snapshot(source)
    require(before == after and plan_path.read_bytes() == plan_bytes, "baseline/plan preservation")
    (output / "preservation-after.json").write_bytes(bench.canonical(after))
    (output / "rankings.json").write_bytes(bench.canonical(rankings))
    aggregate = dict(min_cosine=min(r["cosine"] for r in measurements),
                     mean_cosine=math.fsum(r["cosine"] for r in measurements) / 24,
                     max_absolute_error=max(r["max_absolute_error"] for r in measurements),
                     mean_absolute_error=math.fsum(r["mean_absolute_error"] for r in measurements) / 24,
                     passed_inputs=sum(r["passed"] for r in measurements))
    result = dict(schema_version="rd-minilm-d22a-parity-v1", plan_sha256=bench.checksum(plan_bytes),
                  baseline_report_sha256=plan["baseline_report_sha256"], dataset=manifest,
                  cache_fingerprint_sha256=baseline["execution"]["cache_records_fingerprint_sha256"],
                  model=pinned["identity"], artifacts=pinned["artifacts"],
                  source_and_executable_sha256={str(p.relative_to(WORKSPACE)): bench.checksum(p.read_bytes()) for p in tools},
                  reference_worker_sha256=worker_sha256,
                  runtime=baseline["runtime"], versions=versions, reference_configuration=plan["reference"],
                  tolerances=plan["tolerances"], sample=plan["sample"], measurements=measurements, aggregate=aggregate,
                  ranking_summary=ranked_summary, fp32_inventory=fp32, fp32_comparison="not performed: no additional MiniLM ONNX artifact in inspected local acquisition/cache locations",
                  baseline_preserved=True, preserved_file_count=len(before), preservation_snapshot_sha256=bench.checksum(bench.canonical(before)),
                  actual_reference_inferences=24, actual_production_inferences=0,
                  containment_evidence=dict(model_denial_with_positive_control=True,
                                            confirmed_sample_cleanups=24, memory_limit_bytes=256*1024*1024,
                                            log_sha256=bench.checksum((output / "reference.log").read_bytes())),
                  verdict="PASS" if all(r["passed"] for r in measurements) and all(r["passed"] for rows in rankings.values() for r in rows) else "FAIL",
                  limitations=["Independent session/tokenizer/pooling path, shared pinned ORT kernel implementation and security loader; does not independently validate the ONNX export.",
                               "24 synthetic inputs only; known out-of-baseline tokenizer defects not repaired or retested as parity inputs.",
                               "Full-universe rankings replace only queries; both-side reference ranking has 12 document candidates, not 600.",
                               "No FP32 quantization-loss, warm latency, broader quality or production acceptance claim; existing M12 ORT installation blocker remains."])
    (output / "summary.json").write_bytes(bench.canonical(result))
    print(json.dumps(dict(verdict=result["verdict"], aggregate=aggregate, ranking_summary=ranked_summary), sort_keys=True))
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("freeze", "run"))
    parser.add_argument("--plan", type=Path, default=PLAN)
    parser.add_argument("--source", type=Path, default=WORKSPACE / "target/semantic-minilm-d2-20261207")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.command == "freeze":
        with args.plan.open("xb") as stream:
            stream.write(bench.canonical(make_plan()))
        print("Frozen plan SHA256:", bench.checksum(args.plan.read_bytes()))
    else:
        require(args.output is not None, "--output required for run")
        run(args.source, args.output, args.plan)

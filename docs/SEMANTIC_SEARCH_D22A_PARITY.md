# D.2.2.A — independent MiniLM embedding parity

Measured 2026-12-07. **PASS on all 24 predeclared inputs.** No baseline
embedding, pooling, normalization or ranking defect was confirmed. The
original D.2 dataset, reports and 840-entry cache remain unchanged.

This closes the small-sample independent embedding-path gap from
[D.2.1](SEMANTIC_SEARCH_D2_AUDIT.md). It does not establish FP32 quantization
loss, broader retrieval quality or production readiness.

## Frozen sample and numerical criteria

The [predeclared plan](../benchmarks/semantic/minilm-d22a-plan.json) was written
before any baseline/reference comparison. SHA-256:
`2f70297e876d3900a231fc350edcc106c19f1a63c0acc90a5b39a614f10f8448`.
Neither selection nor tolerances changed after execution.

The sample contains **12 documents and 12 queries** from existing baseline
inputs: two documents and two queries in each of six domains. Every query
category has three queries: paraphrase, exact identifier, hard negative and
technical document. Document roles cover primary, explanation, example,
question-only, identifier decoy, scope, reversal, overlap and historical.
Inputs range from 21 to 47 active tokens including special tokens.

Selection sorts domains, chooses the first topic alphabetically and entity
variant zero, then applies the declared role/category pairs. It uses no
relevance judgments, scores or model outputs. Exact IDs, text hashes and text
are recorded in the plan and measured report.

| Criterion | Predeclared requirement | Measured aggregate |
| --- | ---: | ---: |
| Cosine agreement | Each input >= 0.999999 | Minimum **0.9999999999999916** |
| Maximum absolute component error | Each input <= 1e-5 | **4.583286286607979e-8** |
| Mean absolute component error | Each input <= 1e-6 | **3.4957475629708534e-9** across all 9,216 components |
| Cosine ranking-score error | Each comparison <= 1e-5 | Maximum **2.3295149587099218e-8** |

Mean cosine agreement was **0.9999999999999947**. All 24 inputs pass every
embedding criterion. Per-input measurements are in the
[measured report](../benchmarks/semantic/results/minilm-d22a-20261207.json).
The small component differences are consistent with float32 reference
pooling versus the Rust float64 accumulation and cached decimal serialization;
they do not demonstrate a correctness defect.

## Independent reference implementation

The benchmark-only `semantic_reference` example has a separate direct ONNX
session implementation. It does **not** call `NativeRuntimeWorker::infer_minilm`,
`minilm_tensor::execute`, the RecallDesk tokenizer or its pooling function.
Each contained worker returns raw `[1,128,384]` hidden states. The Python
driver supplies Hugging Face reference tokenization and independently
computes NumPy mask-aware mean pooling and L2 normalization.

| Component | Measured configuration/version |
| --- | --- |
| Model revision | `sentence-transformers/all-MiniLM-L6-v2@1110a243fdf4706b3f48f1d95db1a4f5529b4d41` |
| Quantized artifact | `onnx/model_quint8_avx2.onnx`, 23,046,789 bytes |
| Model SHA-256 | `b941bf19f1f1283680f449fa6a7336bb5600bdcd5f84d10ddc5cd72218a0fd21` |
| Reference tokenizer | Hugging Face `tokenizers` **0.22.2**, pinned `tokenizer.json` |
| Tokenization policy | Special tokens enabled; no truncation; explicit right padding to 128; token types zero; int64 tensors |
| Reference pooling | NumPy **2.1.3**, float32 mask-expanded sum divided by active-token count, including active special tokens |
| Normalization | Float32 L2; mean denominator clamp 1e-9, norm clamp 1e-12; empty/zero/nonfinite states rejected |
| Native runtime | Pinned ONNX Runtime **1.31.0**, API **31**, CPU EP |
| Rust API bindings | `ort` and `ort-sys` **2.0.0-rc.15**, verified against the unchanged Cargo.lock |
| Session | Batch one, sequence 128, one intra-op thread, sequential execution, graph optimization disabled, memory patterns disabled |
| Python / compiler | Python **3.13.5**; `rustc 1.100.1 (20ddd0171 2026-11-25)` |
| Reference executable SHA-256 | `ca5e021306cefc7db7870edb47c3cb13fa0b2c71a4482425ed4e3c05e802eece` |

All ten pinned model/package artifacts were size/hash verified before
reference execution, including tokenizer assets, pooling configuration and
license files. The child independently rehashes the staged quantized model.
Native runtime size/hash, API/version, Authenticode and module-origin checks
use the unchanged verified loader; the parent holds its artifact locks through
execution. Core runtime SHA-256:
`0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c`.
All artifact hashes and reference/shared source hashes are in the report.

The Python `onnxruntime` package is **not imported or used**. The numerical
kernel library is intentionally the same pinned DLL as D.2. Independence is
at the tokenizer, session invocation, hidden-state transport and pooling/
normalization implementation level, not an independently implemented ONNX
kernel or an independent validation of the model export.

## Ranking comparisons

Ranking uses exact cosine in float64, descending scores and document-ID ties,
without relevance judgments. The plan required reporting all differences
and marking baseline score gaps <= **2e-5** as potentially ambiguous.

| Comparison | Queries / candidate documents | Top-1, top-10 order/membership, top-50 changes | Pairwise inversions | Maximum score error |
| --- | --- | --- | ---: | ---: |
| Both queries and documents independently embedded | 12 / 12 | **0** | **0** | 2.3295149587099218e-8 |
| Reference queries against unchanged full cached document universe | 12 / 600 | **0** | **0** | 1.9360050451666666e-8 |

Entire ranked orders agree in both comparisons; no ambiguous or unambiguous
inversions occur. The 600-document comparison replaces only query embeddings;
it is not a full independently embedded corpus. The 12-document comparison
replaces both sides but is a small candidate universe. These are numerical
parity checks, not new acceptance-query quality measurements or ranking tuning.

## Containment, preservation and tests

The isolated example compiles the existing AppContainer launcher, Job Object,
supervisor and native loader directly from their unchanged source files.
No production trust policy or command surface was extended. Its local trust
adapter authorizes only the fixed reference worker, holds its file locked,
checks identity/hash before launch, rejects reparse points and multiple links,
and verifies byte identity with the compiled reference example. Cargo
hard-links example outputs; the driver therefore creates an exclusive owned
single-link worker copy and removes it after confirmed cleanup.

Every inference retains an AppContainer with no capabilities, a one-process
Job Object, no breakaway, **256 MiB** process/job limits, controlled environment,
exact-model SID read grant/revocation, bounded IPC and a 60-second deadline.
The child itself checks AppContainer membership and the Job Object policy
before executing. Direct uncontained child invocation fails closed.

A separate contained denial probe successfully reads an explicitly granted
same-directory synthetic control while the ungranted model fails with
Windows access-denied error **5**. All **24** inference workers had confirmed
cleanup, ACL revocation and exact owned-stage removal. The worker copy and
all successful-run stages were removed. The parent never loads ORT.

There were **24 reference inferences**, **zero production/cache-replay
inferences**, and no 840-inference rerun. A preliminary executable-trust
rejection occurred before any inference; it did not relax policy or alter
the plan. Only owned synthetic fixtures were cleaned.

Before/after snapshots match on **875 files**, covering the original D.2
directory/cache, baseline source fixtures and report, original inference
binaries, pinned model package and Cargo.lock. The original cache fingerprint
remains `adca8455b2000e2ccd2b1cf66d8f73e2000381528710514e2161d08c013f9000`.
The six D.2 scored-run/evaluation hashes also match their original report.
No original D.2 metric or artifact was replaced.

Targeted verification passed **six Python tests**, **one reference Rust test**,
strict affected Clippy, rustfmt and diff checks. Controls cover the frozen
sample/category balance, non-collinear pooling with hostile padding, invalid
states, numerical defect detection, rank inversions/ambiguity, bounded frames,
invalid tensor inputs and refusal of uncontained execution. No broader
desktop/workspace test claim is made.

## FP32 availability and acquisition requirements

The explicit local inventory inspected `target/model-acquisition` and the
standard Hugging Face hub cache (plus configured cache locations if present).
Only the pinned quantized ONNX artifact was found in MiniLM repository
directories. **No FP32 comparison ran and no model was downloaded.** This is
an inventory of those acquisition/cache locations, not a search of all user
storage.

A later separately approved acquisition must obtain the FP32 ONNX artifact
from the **same immutable revision**, normally `onnx/model.onnx`, and first
establish its exact byte size and SHA-256 from trusted repository/LFS metadata.
The existing quantized manifest does not authorize those FP32 bytes; do not
reuse its quantized digest or guess an FP32 digest. Verify license/attribution,
graph operations, inputs/outputs, external-data inventory, runtime compatibility
and resource admission. Add a separately identified developer reference package,
retain the existing AppContainer/exact-file grants/256 MiB limits, and fail
closed if FP32 cannot fit. Do not increase limits or execute it outside
containment. Use the same frozen sample and independent reference pipeline to
measure quantized-versus-FP32 embedding and ranking changes separately from
implementation parity. Preserve both original baselines.

## Verdict and reproduction

**PASS: sampled quantized embedding implementation parity.** No new baseline-
affecting implementation defect was confirmed; original D.2 vectors remain
valid. The three previously demonstrated out-of-baseline tokenizer defects
remain open and unrepaired. Quantization loss is unmeasured. Template/qrel
limitations, quality gates and the M12 protected ORT installation blocker
remain as documented in D.2/D.2.1; production remains inactive.

```powershell
cargo build --locked -p recalldesk-inference --features "onnx-runtime test-hooks" --example semantic_reference
python -B -m unittest discover -s benchmarks/semantic -p test_minilm_parity.py -v
python -B benchmarks/semantic/minilm_parity.py run --output target/semantic-minilm-d22a-new
cargo test --locked -p recalldesk-inference --features "onnx-runtime test-hooks" --example semantic_reference reference_tests
```

Use a fresh output directory and retain the checked-in plan. The optional
`freeze` command refuses to overwrite an existing plan and is not required
for reproduction. No installation/download command is part of execution.
NumPy/tokenizers are existing developer-only tools (BSD/Apache license metadata
reviewed); no application dependencies, manifests or lockfiles were added or
changed by this milestone. Any redistribution must retain their notices and
bundled dependency notices; no binaries or packages are added to the repo.

Detailed input frames, unpooled hidden states, reference vectors, full rankings,
logs and preservation snapshots remain in ignored
`target/semantic-minilm-d22a-20261207-02/`. The checked-in report records per-input
hidden-state hashes and the containment-log/snapshot fingerprints.

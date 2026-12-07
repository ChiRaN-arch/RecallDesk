# M6.B.3.D.2.1 — targeted benchmark and retrieval correctness audit

2026-12-07. Scope: frozen D.2 English fixture, measured report and 840 cached
vectors. No fixture/qrel edits, ranking tuning, production source changes,
acquisition, containment changes or commits.

Original metrics reproduce; no baseline-affecting retrieval, mapping, metric
or embedding defect was confirmed. The cache remains valid. **Independent
reference embedding parity remains open**: tokenizer parity and contained
same-backend replay do not substitute for it.

| Severity / classification | Evidence | Disposition |
| --- | --- | --- |
| High / benchmark limitation | All 600 bodies are distinct, but entity/tag neutralization leaves 271: 270 pairs and one stationery passage repeated across 60 entities. All 60 exact-identifier queries reduce to one template. Judgments are template-level assignments. | Preserve v1/D.2; do not generalize these scores to personal-document quality. |
| Medium / confirmed implementation defects outside baseline | The manual tokenizer disagrees with pinned `tokenizer.json` on `[MASK]`, `«hello»` and `a` + U+200B + `b` (three of six separate probes). All **840 baseline inputs match reference IDs, masks and type IDs exactly**. | Cache/metrics unaffected. Source fixes are deferred under the explicit production-change exclusion; address before broader text/language claims. |
| Medium / missing evidence | Quantized model executes on this AVX2 host; 12 contained replays reproduce cached components exactly. No independent end-to-end embedding or same-model FP32 comparison. | Quantization loss and independent embedding parity remain unknown. |
| Medium / baseline limitation | Literal-AND FTS5 has 180 empty queries, all with individually unmatchable parts, and 60 nonrelevant unanswered-ticket matches. | Keep existing semantics and zero scores; no OR/stopword/stemming tuning. |
| Informational / confirmed correct | Independent document/qrel mapping, metrics, cosine orders and RRF agree with saved evidence. | No ranking/evaluator fix warranted. |
| Informational / observed model limitation | All 60 paraphrase and all 60 hard-negative queries rank question-only passages first. Identifier queries often retrieve examples/obsolete records outside the judged scenario. | This pinned run does not reliably prioritize approved answers, entity scope, negation or arbitrary IDs on these templates. Broader model conclusions remain unsupported. |

## Identity, relevance and metrics

Corpus/query/qrel/spec digests match `expected-manifest.json` and D.2. Dataset:
`89dbc39e305c06310777939113cc89f0702fdc211031721060833712069eaf6f`.
All six saved scored-run/evaluation hashes match D.2. Cache fingerprint:
`adca8455b2000e2ccd2b1cf66d8f73e2000381528710514e2161d08c013f9000`.
Current original adapter/worker/model/runtime identities match D.2.

All 840 cache entries pass kind, ID, exact UTF-8 digest, engine identity,
dimension, finite-value and norm validation. Preflight/cache counts agree.
All 600 document IDs and 240 query IDs map back to the declared topic, entity
variant and role/type. All **520** judgments have the declared role/grade and
same scenario: no crossed document assignments. There are 200 queries with
two relevant passages and 40 with three.

Independent calculations agree on **3,600 per-query metric values** and every
aggregate. Recall counts positive judged passages, not query hit rate: even
perfect rankings have macro Recall@1 = 0.472222. MRR uses the first positive
grade; nDCG uses `2^grade - 1`, logarithmic discounts and an ideal graded top
ten. All 240 query entries remain; empty results score zero. Existing tests
also cover missing queries, duplicate IDs, ties and cutoffs.

Qrels are frozen template-level assignments, not exhaustive independent human
judgments. Entity variants repeat facts and rely on opaque invented IDs for
scope. Annex passages repeat correct facts but explicitly exclude the target
entity. Rejected/obsolete passages are negatives by construction. Unanswered
tickets repeat the entire paraphrase verbatim. The sum example contains a
working widen-before-addition routine, yet examples are unjudged for ordinary
paraphrase/hard-negative queries and grade 1 for technical-document queries.
These are v1 assumptions, not demonstrated mapping bugs. Unlisted documents
score zero; that convention does not establish their real-world uselessness.
Judgments were not rewritten after observing retrieval.

## Tokenizer, pooling, normalization and quantized execution

The new diagnostic example reads the verified pinned package and creates no
ORT session. Installed Hugging Face `tokenizers` **0.22.2** loads the pinned
`tokenizer.json`, disables truncation and explicitly pads to 128. All IDs,
mask positions and type IDs match Rust for **840/840** inputs. The three edge
probe mismatches are separate inputs and do not invalidate baseline vectors.

Code review and four targeted tensor tests support int64 `[1,128]` inputs,
float32 `[1,128,384]` hidden states, padding-excluding mean pooling including
active special tokens, nonfinite/zero-norm rejection and L2 normalization.
The pinned pooling/modules configuration specifies mean pooling followed by
normalization. Independent exact cosine over the cached universe reproduces
**240/240 top-50 orders**; maximum saved-score delta is
`2.220446049250313e-16`. No reversed score sign, norm discrepancy or document
swap was found.

Replay inputs were chosen without scores: one primary passage and one
paraphrase query per domain, across all six domains. Only **12** new inferences
used the original `NativeRuntimeWorker::infer_minilm`, retaining AppContainer,
exact-model SID grant/revocation, Job Object, CPU provider, 256 MiB limit and
confirmed cleanup. All 12 reproduce cached components with maximum difference
**0.0**. A subsequent audit reused this evidence with zero new inferences.
The parent did not load ORT; no full 840-inference rerun occurred.

This is same-backend reproducibility, **not independent reference embedding
parity or FP32 drift measurement**. The existing contained worker only returns
the final pooled vector and has no independent reference-output mode. Adding
runtime instrumentation or running ORT outside containment was excluded here.
Compatibility is demonstrated for the pinned quantized artifact/runtime and
current AVX2 host, not CPUs without AVX2. Poor quality cannot yet be attributed
to quantization rather than model behavior or fixture construction.

## FTS5 and RRF

An in-memory diagnostic SQLite `unicode61` index reproduces saved lexical
membership on **240/240** queries. Nine controls agree with the actual native
FullTextEngine/database adapter. Its enabled-root/observation filtering and
result cap remain intact. The diagnostic clone does not test authorization
or scale.

Whitespace parts become literal quoted phrases joined by AND, with no
stopword removal or stemming. `Find`, `including` and `primary` are absent
for all 60 exact-identifier queries; `find` is absent for all 60 hard-negative
queries. Technical variants contain absent `Technical` (40 queries) or
`Exclude` (20). Every empty baseline query has an individually unmatchable
part. Neither missing rows nor BM25 score direction is needed to explain the
180 empty lists. The 60 paraphrase queries match their verbatim unanswered
tickets. Punctuation-only input is rejected as having no searchable terms.

Identifiers are tokenized text, not exact application keys. In the selected
scenario, current `RD-…` matches **three** passages: primary, example and the
obsolete decoy, which also explicitly mentions the current tag. `RD-…-OLD`
matches one. The entity matches nine passages, including Annex/exclusion
contexts. `clamp_zero` is a two-token phrase matching 16 passages; the two-part
AND query `clamp zero` happens to match the same set here; `clampzero` matches
none. `i32` matches 26 and `Option<u32>` four. Literal
`root:arbitrary OR hidden:true` returns none without interpreting filters.

Independent rank-based RRF reproduces all saved scores/orders at **k=60**,
weights **1:1**, branch depth **50**. Lexical is empty on 180 queries, giving
a monotonic transform of dense rank. The other 60 lists each have one grade-
zero ticket. Top-ten document order changes on **13** queries, but **zero**
top-ten grade sequences differ on any query. All five metrics therefore
agree per query, not just after aggregation or rounding. For example,
`q-03555ed42e04b808554d` swaps two grade-zero tickets while grade-2 and grade-3
answers stay at ranks four and five. RRF is active, not an alias of dense.

## Metrics, changes and checks

There are **no corrected metrics**:

| System | Recall@1 | Recall@5 | Recall@10 | MRR@10 | nDCG@10 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Existing FTS5/BM25 | 0 | 0 | 0 | 0 | 0 |
| MiniLM exact cosine | 0.050694 | 0.327083 | 0.511111 | 0.265433 | 0.284967 |
| Fixed RRF | 0.050694 | 0.327083 | 0.511111 | 0.265433 | 0.284967 |

Changes are restricted to the read-only audit driver, debug-only tokenizer
example, three audit controls, documentation and
[machine-readable evidence](../benchmarks/semantic/results/minilm-d2-audit-20261207.json).
No retrieval/evaluator fix was justified; tokenizer source repairs are
explicitly deferred under the production-change exclusion. Original dataset,
judgments, D.2 report, six measured artifacts and all 840 cache files were
hash-checked and preserved.

Targeted checks passed: **25 Python tests**, **four tensor tests**, **four
tokenizer tests**, strict affected example Clippy, rustfmt and
`git diff --check`. Two acquired/direct-runtime Rust tests remained ignored.
No full workspace or desktop test claim is made.

## Recommendation for D.2.2

Keep gates closed and the v1 scorecard immutable. First close the small-sample
**independent embedding parity** gap using a benchmark reference path that
retains containment; address tokenizer edge cases in a separately authorized
source fix. Compare the same quantized artifact against an independent
reference before attributing failure to quantization. Same-model FP32
measurement is needed to quantify quantization loss.

For the next quality experiment, freeze separately versioned development and
acceptance fixtures with less repetition, independently reviewed answer/scope
judgments and identifier/tokenization controls. Evaluate a future lexical
adapter as a separately named system with semantics fixed in advance; retain
literal-AND D.2 as its original baseline. Do not adjust RRF weights/depth or
judgments against these acceptance queries. Current evidence does not justify
E5 acquisition or a full embedding rerun.

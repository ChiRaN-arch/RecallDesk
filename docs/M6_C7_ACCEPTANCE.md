# M6.C.7 document chunking and integration acceptance

**Date:** 2026-12-09. **Verdict:** PASS for bounded synthetic, Windows debug/test-hook M6.C scope. M6.C is ready to close within that scope. This is not M6.D publication or production acceptance.

## Reproduction and fixture

Run sequentially from the repository root with `CARGO_BUILD_JOBS=1`:

```powershell
cargo test -p recalldesk-app --features test-hooks representative_structure_quality_and_source_coverage --lib -- --nocapture
cargo test -p recalldesk-app --features test-hooks retained_result_budget_fits_exactly_1024_records_and_rejects_1025 --lib
cargo test -p recalldesk-app --features test-hooks acquired_c7_samples_parent_and_worker_memory --lib -- --ignored --nocapture
cargo test -p recalldesk-app --features test-hooks document_inference::tests::acquired_ --lib -- --ignored --test-threads=1
```

The quality fixture uses two ordered ASCII source atoms: `alpha beta gamma. ` repeated 60 times and `delta epsilon zeta. ` repeated 45 times. TXT uses two line atoms; PDF uses two pages; DOCX adds a typed heading before two paragraphs; XLSX uses two cells; PPTX uses two slides. It is independent of the exposed V2.1 acceptance dataset. The public-boundary test separately passes structurally validated synthetic results of all five formats through the original request/budget check. The quality test asserts that every source scalar position, including whitespace, is covered by a source span and that each span's exact ASCII text occurs in its chunk. The table reports non-whitespace counts for compact comparison. The test checks the complete encoded input for every chunk.

## Quality measurements

Token utilization is complete input positions divided by `128 × chunks`, including special tokens and heading context. Fragmented atoms are source atoms contributing to more than one chunk. Extra body positions compare configured overlap with the same format's zero-overlap baseline; they are not unique-content tokens.

| Format | Overlap | Chunks | Complete positions | Utilization | Source coverage | Fragmented atoms | Extra body positions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| TXT | 0 | 4 | 428 | 83.59% | 1665/1665 | 2 | 0 |
| TXT | 16 | 4 | 476 | 92.97% | 1665/1665 | 2 | 48 |
| PDF | 0 | 4 | 428 | 83.59% | 1665/1665 | 2 | 0 |
| PDF | 16 | 5 | 478 | 74.69% | 1665/1665 | 2 | 48 |
| DOCX | 0 | 5 | 440 | 68.75% | 1681/1681 | 2 | 0 |
| DOCX | 16 | 5 | 488 | 76.25% | 1681/1681 | 2 | 48 |
| XLSX | 0 | 4 | 428 | 83.59% | 1665/1665 | 2 | 0 |
| XLSX | 16 | 5 | 478 | 74.69% | 1665/1665 | 2 | 48 |
| PPTX | 0 | 4 | 428 | 83.59% | 1665/1665 | 2 | 0 |
| PPTX | 16 | 5 | 478 | 74.69% | 1665/1665 | 2 | 48 |

The lower DOCX utilization reflects its hard heading boundary. Cell/page/slide isolation can add a chunk when overlap is enabled. No quality threshold was set for utilization or fragmentation, so these are descriptive acceptance measurements, not a tuned score.

## Process memory and managed accounting

The contained memory fixture is a nine-page synthetic PDF, one short paragraph per page. After requests 1, 5 and 9, PowerShell `Get-Process` sampled the parent test process and contained worker separately. Values are bytes; these are point samples, not instantaneous peaks. The existing package verifier checked the pinned local assets before inference. No inference performance benchmark was rerun.

| Sample | Parent working set | Parent private | Worker working set | Worker private |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 41,308,160 | 29,364,224 | 87,126,016 | 69,578,752 |
| 5 | 41,373,696 | 29,368,320 | 87,183,360 | 69,623,808 |
| 9 | 41,381,888 | 29,388,800 | 87,134,208 | 69,578,752 |

The shared ledger high-water reservation was **602,685,532 bytes**, and current reservations returned to **0** after result, worker, tokenizer and package cleanup. The reservation includes conservative worker/runtime allowances and cannot be equated with either process's sampled memory.

## Retained-result capacity

The result reservation is **2,048 bytes per 384-float record**, including a conservative allowance for record/collection overhead. `2 × 1024 × 1024 / 2048 = 1024` records, exactly the planner's 1,024-chunk maximum. A 1,024-page synthetic document returned 1,024 records and held exactly 2,097,152 `RetainedResults` bytes until dropped. A 1,025-page document failed explicitly with no document result and restored the ledger to zero. Thus the effective capacity is **1,024 records**, with no unbounded accumulation. The byte charge is an estimate, not an allocator measurement.

## Acceptance decisions

| Criterion | Decision and evidence |
| --- | --- |
| Determinism, identity and provenance | PASS. Existing C.3/C.4 repeatability, typed-location, overlap and invalidation tests; C.7 repeat fixture and exact source-span coverage. |
| Content coverage and 128-token contract | PASS for bounded fixtures. Every non-whitespace scalar and exact ASCII span text is covered; every complete input is independently encoded and at most 128 positions. Oversized/pathological Unicode and no-truncation regressions remain green. |
| Structure, headings and overlap | PASS. Page/cell/slide/part boundaries and heading context are tested; zero and 16-token overlap have measured counts and overhead. |
| Unicode and source mapping | PASS within the C.2/C.3 contract: NFC/LF normalization tests preserve conservative source ranges where exact mapping is unavailable. Logical locations do not imply byte-accurate highlights. |
| Revision and embedding compatibility | PASS. C.4 tests distinguish content, parser, observation, tokenizer, chunker and model changes and provisional work. |
| Resource limits, cancellation and partial failure | PASS. C.5 cumulative caps, C.6 provisional cancellation/invalid/mismatched-response/sink tests, and C.7 1,024/1,025 record boundary. |
| Source evidence and extraction completion | PASS for contract enforcement. The public path revalidates the original extraction request/result and checks source identity, size and SHA-256; incomplete extraction and invalid evidence return no result. |
| Embeddings and worker lifecycle | PASS. C.6 contained MiniLM smoke matched fresh-worker vectors exactly; 33 requests used distinct session markers across the 32-request recycle; forced exit yielded no final result, read-only ACE was checked, owned stage removed and ledger restored. Existing idle/deadline/quarantine regressions passed. |

## Scope limits and M6.D requirements

The validated source identity and digest prove the bytes associated with the supplied request. Parent structural validation does **not** prove that extracted text faithfully represents those bytes; that remains the contained extractor's fidelity boundary. The tests use synthetic content, and the quality numbers do not establish personal-document relevance or complete parser fidelity.

M6.D must provide database-owned, authorized source observation/generation checks and an atomic vector publication transaction. It must persist ordered chunk identity, typed provenance, complete embedding compatibility identity and document completion state; reject stale generations and disabled/removed roots; roll back partial writes; and use a new historical-safe migration. Private managed storage and explicit production authorization remain prerequisites. No vector publication or production inference is part of M6.C.

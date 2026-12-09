# M6.D.5 bounded exact semantic search

The implementation is private under the database crate's `cfg(test)`
`semantic_publication::semantic_search` module. It shares D.4's immutable
synthetic receipts without exporting a production reader, mutation API, path
input or inference adapter. Migration 5 and historical migrations are unchanged.

## Eligibility and snapshot contract

Search starts its own deferred read transaction and establishes the main-database
snapshot before visiting sets. It rejects an existing caller transaction and
`read_uncommitted=ON`; this prevents reading the caller's uncommitted publication
or using dirty-read configurations. Busy waiting is disabled on these dedicated
test connections. All eligibility, extraction evidence, chunks and returned
provenance refer to that single snapshot.

The set query requires:

- `state='complete'` and the requested compatibility identity;
- the stored semantic generation equal to the database-owned current generation;
- a surviving file whose size and modification timestamp match the set;
- the exact enabled root and membership, with the membership's current session
  equal to the set's session and the session belonging to that root;
- a completed or partial discovery session, but a **complete** extraction source;
- the current database content claim equal to the set's observation, and the
  complete content source agreeing on file, root, session, observation and metadata.

For each candidate set, search requires the matching D.4 receipt. The receipt's
generation must match the independently eligible database generation; a caller
cannot authorize a row merely by presenting a generation value. The native path,
parser identity and exact extraction rows are checked again through D.4's
database routines. Changed native identity or extraction evidence excludes that
set and increments `excluded_stale_evidence`. Stored source/extraction digests,
validation identity, chunk ordinals, typed location discriminator/version/payload
and text digest must match the receipt. The complete expected chunk count is
checked even if only one result was requested.

Missing or outdated evidence for an otherwise eligible set returns
`MissingEvidence`, not an empty or apparently exact subset. The receipt catalog
therefore supplies evidence, not an implicit filter on the database search scope.
Duplicate file entries in the catalog are rejected. Other compatibility identities
are excluded before vectors are decoded. Representation metadata errors for the
requested identity fail the search.

Successful results are exact top-K **over currently eligible sets in that read
snapshot**, with `LastObserved` coverage. They do not assert current filesystem
existence or global indexing coverage. A publication/revocation committed after
the snapshot does not retroactively alter the query; the next query observes it.
No read operation advances generations or changes publication rows.

## Scoring, ranking and identity

The query must contain exactly 384 finite Float32 values satisfying D.3's
nonzero, near-unit squared-norm contract. Every eligible stored vector is decoded
and validated using D.3, including vectors that cannot enter the top K.

For each vector, search accumulates its dot product and squared norm in Float64
and computes:

```text
score = sum(q[i] * v[i]) / sqrt(sum(q[i]^2) * sum(v[i]^2))
```

The denominator uses measured norms. Accepted values such as axis vectors scaled
by 0.996 or 1.004 therefore score identically when their directions agree. The
result is clamped to [-1, 1] only to contain floating-point roundoff; negative
scores are retained. Signed zero is canonicalized to positive zero for ties.

A fixed-capacity binary heap retains the worst of the best K at its root. A
better candidate replaces that root in place, so even transient heap occupancy
never exceeds K. Heap ordering yields descending score, then ascending
`(file_id, chunk_ordinal, chunk_row_id)`, matching the architecture's SQLite chunk
ID tie-breaker. The final heap is sorted in place. No collection of all vectors,
all scores or all source payloads is constructed by search.

Only after the complete scan succeeds are up to K result payloads materialized.
Each hit preserves the SQLite file/set/chunk identity, deterministic document
revision and chunk identity from the validated receipt, root/session/observation
and generation, source metadata, separate source/extraction/text digests,
validation and compatibility identities, and `LocationKind` plus the exact
version-1 location payload. Location payloads remain opaque validated bytes;
this module does not reinterpret extractor formats or claim extraction fidelity.

## Failure and resource contract

Errors never contain a provisional top-K list. Cancellation, deadline, scan
exhaustion, SQLite work exhaustion, memory rejection, missing evidence, corrupt
eligible data and SQL errors all discard the heap and release the read snapshot.
Corruption is not skipped or silently downgraded to a partial exact result.
Ineligible/superseded/unauthorized/incompatible sets are excluded by definition.

Cancellation is checked before work, while validating receipt budgets, between
rows, during result construction, before success and in SQLite's progress hook.
A final cancellation after the last vector is still detected. The progress hook
reports cancellation, deadline and VM-work exhaustion distinctly and is removed
on exit. Connection-reuse tests verify that failures release transactions/hooks.
Bounds are cooperative; SQLite/OS scheduling and allocator behavior are not a
hard wall-clock or RSS guarantee.

| Resource | Bound |
| --- | --- |
| Query vector | 384 Float32 values / 1536 logical bytes |
| Query compatibility identity | 64 ASCII hexadecimal bytes |
| K | 1-100; zero is invalid; fewer eligible rows returns fewer hits |
| Eligible vectors decoded | 0-20,000, configurable downward |
| Evidence catalog | At most 20,000 unique file receipts |
| Borrowed evidence | At most 32 MiB, using D.4 receipt-capacity accounting |
| Search logical reservation | At most 4 MiB, configurable downward |
| Location payload | At most 16 KiB per returned hit |
| SQLite work | At most 10,000,000 VM instructions, checked every 100 |
| Deadline | At most 5 seconds, configurable downward |
| Busy timeout | Zero; caller can retry outside the transaction |

A scan budget of N succeeds only if the entire eligible scan contains at most N
vectors. Discovering the next row returns `ScanLimit`; no partial ranking escapes.
Ineligible-row traversal is still bounded by the SQLite-work/deadline limits.
Per-set chunks are traversed using migration 5's existing `(set_id, ordinal)`
unique index. Top-K ranking occurs in Rust, without sorting vector BLOBs in SQLite.

The logical search reservation is a conservative upper bound: 96 KiB scratch
(including query/decode buffers and bounded observation/validation workspace),
the receipt-reference index, K candidate slots and K worst-case hit records with
16 KiB payloads and bounded identity strings. It covers simultaneous candidate
ordering/output construction. Borrowed receipts are separately accounted and
are never cloned wholesale. This test-only reservation check is not an inference
`ResourceLedger` lease. A later integration must retain its existing leases and
honor tighter shared budgets rather than treating these local caps as additional
unreserved capacity. SQLite pages/caches, allocator overhead and process memory
are separate from the logical reservation.

## Test evidence

Fourteen focused tests cover numeric axes and negative scores, near-unit norms,
reference parity, deterministic ties, empty/K/query boundaries, corrupt and
incompatible records, eligibility and missing evidence, publication failure and
visibility, concurrent publication, cancellation/deadline/SQLite-work exhaustion,
explicit scan/memory limits, and a 20,000-vector scan. An additional ignored test
provides opt-in preliminary measurements.

Reference parity uses 1,500 deterministic synthetic vectors, three query vectors
and K=1/10/100. The independent reference normalizes Float64 components, sums in
reverse component order and fully sorts candidates; it does not call the search
scorer, comparator or heap. All returned file/ordinal identities match and scores
differ by less than 1e-12. Repeated equal-score queries preserve all hit fields.

Separate SQLite WAL connections prove an uncommitted or rolled-back publication
is excluded. A replacement published after the first scanned row does not mix
generations in the existing reader; the next query sees only the replacement.
Superseded rows left behind after failed replacement remain ineligible. Existing
publication, codec, migration, database and FTS5 regressions run alongside these
tests.

## Preliminary measurement, 2026-12-09

Windows x64, OS build 26200, Intel Core i5-1335U (10 cores / 12 logical
processors), Rust/Cargo 1.100.1. Optimized release test binary, debug information
disabled, one test thread and one build job. In-memory databases were populated
through D.4 publication in documents of up to 500 chunks; vector generation and
publication are outside the timed interval. Each configuration has one warm-up
followed by three timed queries. Timings include receipt checks, authorization,
SQLite reads, codec validation, cosine scoring, top-K ordering and result
materialization. Query construction and process-memory sampling are outside the
timed interval.

| Vectors | K | Three scan times (ms) | Median (ms) | Search reservation (bytes) | Borrowed evidence (bytes) |
| ---: | ---: | --- | ---: | ---: | ---: |
| 1,000 | 10 | 1.759, 1.771, 1.734 | 1.759 | 269,440 | 246,415 |
| 1,000 | 100 | 1.744, 1.755, 1.709 | 1.744 | 1,809,520 | 246,415 |
| 5,000 | 10 | 7.014, 7.245, 7.192 | 7.192 | 269,504 | 1,232,095 |
| 5,000 | 100 | 6.658, 7.280, 6.664 | 6.664 | 1,809,584 | 1,232,095 |
| 20,000 | 10 | 31.429, 25.585, 26.995 | 26.995 | 269,744 | 4,928,395 |
| 20,000 | 100 | 33.606, 32.472, 34.695 | 33.606 | 1,809,824 | 4,928,395 |

Heap peak occupancy was exactly K in every measured scan. The additional search
memory is mostly a function of K, not the number of stored vectors. At 20,000
vectors the vector payload is 30,720,000 bytes; SQLite page storage is 41,472,000
bytes, reported separately from borrowed receipts and the search reservation.

PowerShell `Get-Process` sampled the test process before/after each group of three
queries. These are **endpoint samples, not a continuous peak**. The same process
handled all fixture sizes, so allocator retention can carry across groups.

| Vectors | K | Working set before / after (bytes) | Private bytes before / after | SQLite pages (bytes) |
| ---: | ---: | --- | --- | ---: |
| 1,000 | 10 | 10,309,632 / 11,898,880 | 4,952,064 / 4,952,064 | 2,203,648 |
| 1,000 | 100 | 11,898,880 / 11,898,880 | 4,952,064 / 4,952,064 | 2,203,648 |
| 5,000 | 10 | 22,188,032 / 22,204,416 | 14,942,208 / 15,155,200 | 10,473,472 |
| 5,000 | 100 | 22,204,416 / 22,233,088 | 15,155,200 / 15,183,872 | 10,473,472 |
| 20,000 | 10 | 63,176,704 / 63,176,704 | 56,586,240 / 56,586,240 | 41,472,000 |
| 20,000 | 100 | 63,176,704 / 63,176,704 | 56,586,240 / 56,586,240 | 41,472,000 |

These small warm samples are preliminary observations, not p95/p99 acceptance,
cold-start measurements or evidence of a bounded process peak. Comprehensive
performance acceptance, including broader K/workload coverage, belongs to D.8.

## M6.D.6 readiness and remaining limitations

Ready for the next synthetic milestone with a tested exact-search foundation.
The D.4 receipt catalog is still process-local and synthetic. Migration 5 lacks
durable deterministic revision/chunk IDs and full validation/invalidation
history; search refuses to reconstruct those from digests alone. Revocation and
delete/recreate event history remain subject to the later invalidation service.
No persistent production reader, personal-document processing, real inference,
ANN/HNSW, quantization, hybrid ranking or recovery service was introduced.

## Reproduction

Run sequentially in PowerShell; these environment changes are process-local:

```powershell
$env:CARGO_BUILD_JOBS='1'
$env:CARGO_INCREMENTAL='0'
$env:CARGO_PROFILE_DEV_DEBUG='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
$env:CARGO_PROFILE_RELEASE_DEBUG='0'
cargo test -p recalldesk-database semantic_search -- --test-threads=1
cargo test -p recalldesk-database -p recalldesk-fulltext -- --test-threads=1
cargo test --release -p recalldesk-database preliminary_scan_measurement -- --ignored --nocapture --test-threads=1
cargo clippy -p recalldesk-database -p recalldesk-fulltext --all-targets -- -D warnings
cargo fmt --all -- --check
git diff --check
git diff --cached --check
```

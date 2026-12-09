# M6.D.4 atomic semantic publication

This is a database-unit-test-only laboratory service. `lib.rs` includes
`semantic_publication` under `cfg(test)` and exports no semantic mutation API.
It uses migration 5 unchanged. Historical migrations, discovery, FTS5 and the
production database configuration are unchanged. No dependency was added.

## Trust boundary

The sole receipt constructor is the synthetic fixture authority in the unit
tests. It supplies a known complete document revision, source-byte digest,
extraction-content digest, extraction validation identity, compatibility identity
and ordered chunk identities/provenance. The receipt is immutable behind an
`Arc`. It includes the exact synthetic extraction rows already stored through
the database content contract. Claim allocation and publication compare those
rows again, including text, ordinals, location discriminators, payloads and
versions. This detects same-observation extraction replacement as well as
changes to the content claim or parser identity.

The fixture receipt is **not** an implementation of a real extraction adapter.
Its digest constants are trusted synthetic assertions, not computed source
digests. Matching source digests does not prove extraction fidelity. There is no
path for callers to turn arbitrary asserted digests into a production receipt.
An eventual C.6 adapter must validate the complete `DocumentEmbeddings` revision,
compatibility and each chunk/input binding against validated extraction and
planning evidence, retain its resource leases, and produce the versioned typed
location payloads. C.6 results remain provisional; actual inference integration
is intentionally absent here.

## Transaction lifecycle and generation ownership

1. Validate the receipt's resource limits outside SQL. Start a bounded
   `BEGIN IMMEDIATE` transaction. Check the current native-path blob, size,
   timestamp, enabled root, membership, current session, complete content source,
   content observation and exact extraction rows.
2. Insert the per-file counter if absent and advance it with an SQL integer
   upper-bound predicate. A zero-row advance is `GenerationOverflow`; the
   transaction rolls back. Read the allocated value from SQLite and commit.
   Return a private claim containing that value and the immutable receipt.
   There is no caller generation parameter and no editable public token field.
3. Prepare/infer outside the database. The test service accepts bounded immutable
   wire vectors, checks complete status and expected count, revision/digests,
   validation identity, compatibility, unique expected chunk identities,
   contiguous ordinals and exact chunk provenance. Decode every vector using
   D.3 before acquiring the write lock. No normalization or repair occurs.
4. Start another `BEGIN IMMEDIATE` transaction. Recheck all source/extraction
   predicates and compare the claim to SQLite's current generation. Reject a
   stale or unauthorized claim before changing any set. A current generation
   already published returns `AlreadyPublished`, without replacing its vectors.
5. Enforce the database vector ceiling, delete all previous sets for this file
   (including incompatible sets), insert one complete set and every chunk, and
   verify stored count/min/max ordinal. Uniqueness is also enforced by SQLite.
6. Check cancellation and the elapsed-time budget immediately before `COMMIT`.
   Successful commit is the visibility/linearization boundary. Any preceding
   error drops the transaction and restores the previous rows.

Allocation commits separately from publication. Failed publication never
decrements the counter. A newer allocation conservatively makes the older set
ineligible under current-generation equality, although its committed bytes
remain stored until replacement succeeds. Rollback cannot make that old
generation eligible again. A failed allocation never advances the counter and
does not invalidate an otherwise eligible set. This explicitly chooses
fail-closed availability during replacement work.

An unsuccessful publication can retry the same claim while it is current.
After successful commit, a retry receives `AlreadyPublished`; this outcome does
not assert byte equality with a different retry payload. Another allocation
makes the old claim stale. Writer contention returns `Busy`; retry/backoff is
outside transactions. Both allocation and publication take the write lock
before checking generation, preventing a check/write race across connections.

## Cancellation and work bounds

Cancellation is cooperative: before allocation, during result validation,
between chunk inserts, through the SQLite progress handler, and immediately
before commit. Cancellation accepted there produces rollback and `Cancelled`.
Once commit starts, cancellation is no longer accepted for that attempt: a
successful commit returns success even if cancellation arrives in a commit
hook. A commit failure returns the SQL error and rolls back. No post-commit
cancellation check can misreport a committed write as cancelled.

Dedicated test connections use zero busy timeout, a 250 ms cooperative write
deadline and a 1,000,000 SQLite VM-step ceiling checked every 100 instructions.
Hooks are scoped to the operation and removed on exit. Each loop also checks
cancellation/deadline. Commit itself is allowed to finish without interruption.
These are bounded work and cooperative time limits, **not a hard wall-clock
guarantee** over OS scheduling, SQLite I/O or commit/fsync latency. No extraction,
inference, hashing or vector decoding occurs under the write lock. Database
evidence comparisons and the bounded insert/count work do.

## Resource accounting

- Source size: at most 32 MiB, matching C.6.
- Document chunks: 1–1024, matching C.6's maximum. Empty results publish no set
  through this service; they are rejected as invalid receipts.
- Retained logical receipt/result memory: at most 2 MiB. One synchronous borrowed
  result is handled at a time; there is no queue or retained result cache.
- Accounting charges vector records at C.6's conservative 2048 bytes each, plus
  vector-record container capacity, receipt/container storage, extraction text
  capacities, provenance capacities, identity/duplicate-check allowances and
  fixed metadata overhead. The additional evidence accounting can reject a
  document below 1024 chunks. There is no extra encoded-vector heap copy;
  D.3 decoding uses its fixed-size stack array.
- Locations: at most 16 KiB each; extraction rows: at most 4096; extraction text
  segments: at most 256 KiB each, also subject to the 2 MiB aggregate ceiling.
  Native path capacity is bounded to 64 KiB; identities/parser labels are bounded.
- Database retention: at most 20,000 chunk rows after replacement, conservatively
  counting all other files' stored rows, including currently ineligible sets.
- SQLite pages/caches, allocator overhead and OS memory are additional to this
  logical accounting. This service does not replace the shared inference ledger
  or establish an RSS bound. A future adapter must preserve existing ledger and
  `ResourceBudget` reservations and honor any tighter caller budget.

## Evidence and schema limitations

Seventeen focused tests cover complete publication, replacement across
compatibilities, duplicate/retry outcomes, incomplete/missing/duplicate/gapped
chunks, provenance/revision/digest mismatches, D.3 vector errors, compatibility
mismatch, stale observations, native identity changes, file deletion, root and
session revocation, resource rejection, overflow, cancellation and work limits.

Separate connections to an owned disposable WAL database prove that an
overlapping writer receives `Busy`, an older publisher cannot overwrite the
newer generation, and a second connection receives `AlreadyPublished` after a
successful commit. Readers see no rows from an uncommitted first publication.
A reader holding a snapshot sees the previous complete set throughout a
replacement and until it ends its read transaction; its next snapshot sees the
complete replacement. These are actual SQLite operations, not mocked locks.

Injected errors after set insertion, midway through chunk insertion and before
commit preserve every previous set/chunk column. Tests additionally inject an
SQLite insert-trigger failure, an aborted commit, VM-step exhaustion and
cancellation during SQL. They verify autocommit is restored and retry succeeds.
Generation allocation remains committed across publication rollback. Validation
failure without a newer allocation preserves a still-eligible committed set.

Migration 5 supports these process-local publication invariants without change.
It does not persist document revision IDs, deterministic chunk IDs, expected
chunk count, the native identity snapshot or a separate invalidation watermark.
The opaque receipt supplies the validation evidence for this laboratory service;
SQL constraints alone do not certify complete provenance or authorize arbitrary
SQL writers. Reconstructing equivalent claims/evidence after restart is outside
this implementation and must not be inferred from the stored digests. If durable
reconstruction or a distinct active-versus-claimed generation becomes required,
that needs an explicitly reviewed new migration, not edits to migration 5.

## M6.D.5 readiness

Ready as a tested synthetic publication foundation. D.5 must implement its own
authorized, current, complete, compatible reader with generation/observation
checks and D.3 decode validation; the test eligibility probe is not a search API.
No vector scanning, scoring, full invalidation/recovery service, production
persistence, source processing, model acquisition or inference integration was
added. Revocation/change event wiring and protection against revoke/re-enable or
delete/recreate histories require the later invalidation lifecycle before any
production activation. No scan performance or production readiness is claimed.

## Reproduction

Run sequentially in PowerShell with process-local settings:

```powershell
$env:CARGO_BUILD_JOBS='1'
$env:CARGO_INCREMENTAL='0'
$env:CARGO_PROFILE_DEV_DEBUG='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
cargo test -p recalldesk-database semantic_publication -- --test-threads=1
cargo test -p recalldesk-database -p recalldesk-fulltext -- --test-threads=1
cargo clippy -p recalldesk-database -p recalldesk-fulltext --all-targets -- -D warnings
cargo fmt --all -- --check
git diff --check
git diff --cached --check
```

The database/fulltext run includes migration 5, historical migration, D.3 codec,
database authorization/recovery and FTS5 regressions. Opt-in benchmarks and the
subprocess-only recovery helper remain ignored by the ordinary test runner.

# M6.D.6.D durable synthetic semantic receipts

Implemented 2026-12-09. Migration 6 is used unchanged. No schema blocker was
found for the supported synthetic profile. Migrations 1–6, production storage,
discovery, content publication and desktop APIs are unchanged.

The implementation is private to database unit tests:
`semantic_publication::semantic_durable`. It reuses `recalldesk-app::identity`
and `chunking`, the existing extractor location types/encoder, the synthetic
tokenizer test hook and the D.3 vector codec. The database's new **dev**
dependencies reuse existing workspace packages and already locked dependencies;
no package/version, runtime dependency or model is added. Cargo supports this
test-only dependency back to app; production database libraries do not depend
on app/extractor/inference. The historical schema-5 D.4/D.5/D.6.A labs retain
their explicit version-5 gates. The version-6 reader takes no Claim/receipt
catalog and never calls those legacy receipt paths.

## Supported evidence and trust scope

The explicit `synthetic-inline-text-v1` profile supports LineRange, Paragraph
and Heading locations with inline metadata, Line/Paragraph segment kinds,
optional text encoding/language (PlainText or Markdown), optional exact parser
identity, complete extraction, no failure and ordered full warning records.
The extraction revision, option presence, kind sequence and normalization and
identity schema versions are retained. Unsupported encoding, PDF metadata,
nonempty document-part/worksheet/slide lists, other location variants and other
profiles reject. Empty rich-metadata lists and absent PDF metadata are explicit
encoded inputs, not reconstructed guesses. This is a bounded synthetic receipt
adapter, not a general receipt adapter for all extractor formats or C.6 output.

An independent `Policy::synthetic` reconstructs a fixed synthetic manifest,
tokenizer, config and ledger on every open. Its artifact records describe
literal fixtures and its tokenizer is the existing synthetic test tokenizer.
These are **not verified real model assets**, and no inference runs. The stored
descriptor must equal these independent pins, then compatibility is recomputed
with the existing canonical identity functions. Decoding a descriptor cannot
create policy authority. Installing even the same policy advances its epoch.

The source SHA-256 is the trusted synthetic parent assertion, bound into revision
v1. Source bytes and historical extractor execution are unavailable to the
reader. It checks available raw extraction, provenance, input and vector evidence;
it does not recreate an authorized read or establish source-to-extraction
fidelity. Matching digests do not authenticate hostile database modification.
Tests which bypass SQL immutability guards establish corruption detection under
the stated consistency checks, not tamper resistance against coordinated edits.

## Version-1 encoding contracts

All sidecar BLOBs start with the migration-6 canonical frame:

1. `RecallDesk.Identity\0`, followed by schema 1 as u16 big endian.
2. Tag 0 as u16 big endian, domain length as u64 little endian, exact ASCII domain.
3. Tag 1 as u16 big endian, payload length as u64 little endian, payload bytes.

The domains are `semantic-compatibility-descriptor`,
`semantic-revision-evidence` and `semantic-chunk-provenance`. There is exactly
one payload field, with no trailing bytes. Payloads are UTF-8 JSON emitted by
the fixed serde structure field order; options and empty lists are explicit.
The bounded typed decoder must serialize back to identical bytes. It rejects
unknown/duplicate fields, alternative JSON representations, invalid UTF-8,
invalid enums, truncated/overflowing lengths, wrong domains/versions and
frame-only migration-C fixtures. Existing extraction locations must likewise
match the existing synthetic index-location encoder byte for byte, including
version 1, typed discriminator and `Inline` metadata. No deserializer produces
a publishing capability.

The descriptor stores all canonical compatibility derivation inputs: model
repository/revision/manifest version and digest; ordered artifact
name/length/digest records; tokenizer revision, vocabulary artifact/size, token
cap, prefixes and implementation revision; dimensions, pooling, normalization,
runtime compatibility; normalization/base/document chunker and input/heading/
separator revisions; overlap and the four identity schemas. Quantization and
fingerprints are derived by the existing canonical functions. Artifact bytes,
vectors and redundant fingerprints are absent.

The revision payload stores the exact extraction header inputs described above.
Chunk provenance stores a primary location discriminator, ordered
`(segment ordinal, scalar start, scalar end)` spans, ordered
`(heading segment ordinal, level, content tokens)` contexts, elision and
structural separator count. The reader replays these against the typed source
rows; references must be unambiguous and ranges must be within source scalars.
It compares the entire resulting provenance encoding. Heading text, chunk body,
token IDs, source text and vectors are not copied into evidence sidecars.

New transcript hashes use SHA-256 initialized with the above frame with an empty
payload and the specified domain. Each following field is prefixed with its
u64 little-endian byte length:

| Stored digest | Domain and fields |
| --- | --- |
| Native path | `semantic-native-path`; exact current tagged native path BLOB |
| Extraction rows | `semantic-extraction-rows`; exact database parser label, then each ordered row's ordinal (u64 LE), raw UTF-8 text, location-kind UTF-8, exact location BLOB, location version (u64 LE=1) |
| Extraction content | `semantic-extraction-transcript`; exact revision-evidence BLOB and extraction-rows digest |

Chunk text digest is ordinary SHA-256 of the exact UTF-8 planned body. Input
digest is ordinary SHA-256 of each ordered heading's full text plus LF followed
by the body, matching the existing C.6 input construction contract. Vector
digest is ordinary SHA-256 of the existing vector wire BLOB. Every vector also
passes D.3 decoding (f32le/384/schema 1, exact length, finite components, nonzero
near-unit squared norm); matching checksums cannot excuse invalid vectors.

## Identity reconstruction and transactions

The reader independently rechecks migration version, policy/epoch, generation
against the global high-water mark, published phase and invalidation watermark.
It rechecks enabled root membership, discovery session, current content claim,
completed extraction, file size/timestamp tuple and the set's observation tuple
using the database-owned observation join. The parser label and raw row
transcript must still agree, even if normalization would give the same revision.
Native paths remain tagged native identity, never lossy display strings.

`document_revision_identity` receives the actual persisted header, reconstructed
typed segments and source observation. Its LF/NFC normalization and complete
revision-v1 contract are reused. Job ID and statistics are local placeholders
and current-row accounting only: they are excluded from revision v1 and never
presented as recovered historical request/worker statistics. Missing revision
inputs are not replaced with today's defaults.

The existing planner/tokenizer replays ordered chunks. The existing
`chunking_fingerprint`, `embedding_compatibility_identity` and `chunk_identity`
produce the canonical IDs. Complete heading+body input is independently counted
and encoded and must agree with counted token IDs and the 128-token cap.
Expected count must match replay, chunk rows and sidecars; row ordinals must be
exactly 0..expected-1. Deterministic chunk IDs must be unique and every stored
identity, text/input/vector digest and provenance record must match. Legacy,
missing, malformed, stale, incompatible or unverifiable records cause an error
for the entire query, with no apparently complete subset. Success is exact
over the bounded synthetic corpus and carries LastObserved coverage, never
current-file existence.

Claims use bounded BEGIN IMMEDIATE and checked high-water+1 allocation. The
generation trigger advances global authority. Existing file state is updated
directly, since its BEFORE INSERT guard correctly forbids an upsert/replace
attempt. New claims never inherit an interrupted capability. A reader rejects
claimed work and published states missing a set/receipt. A fresh independently
authorized synthetic claim can supersede interrupted work with a newer global
generation; automatic claim discovery/recovery is deferred to D.6.E.

Publication rechecks the claim, policy, observation and complete replay while
holding the writer transaction, then replaces the set, inserts receipt/chunks/
sidecars and transitions claimed→published in one transaction. The schema's
completion trigger checks attachment/counts. Hooks and SQL-trigger failures at
both sidecar insertion boundaries roll back deletion, insertion and completion
state, preserving all prior semantic bytes and the separately committed claim.
Old restored bytes remain ineligible under the newer generation. Cancellation
through the final pre-commit check rolls back; after COMMIT starts its result
wins, using the existing bounded-write guard.

Search holds one deferred transaction, pins the main-database snapshot before
any concurrency hook and performs admission, policy validation, reconstruction,
vector decoding and ranking within it. Separate WAL connections cannot mix an
old receipt with a new vector/publication. There is no read-then-reopen gap.

## Resource admission

All sizes below are logical service bounds, not measurements of SQLite, allocator
overhead, OS working set or a continuous process peak.

| Resource | Bound / accounting |
| --- | --- |
| Source observation | 32 MiB source-size ceiling; native path ≤64 KiB; parser/validator labels ≤256 bytes |
| Revision/descriptor | Each ≤64 KiB (stricter than schema's 2 MiB revision ceiling) |
| Source rows | ≤4096; each text+location ≤256 KiB in preflight; total text ≤1 MiB; locations ≤16 KiB |
| Warnings | ≤64, full message ≤1024 UTF-8 bytes each |
| Document | 2 MiB aggregate: raw row bytes + 128/row, header, provenance + 2048/chunk; at most 1024 chunks |
| Whole query | ≤20,000 sets/chunks; ≤32 MiB aggregate payload admission, including stale/legacy records and all retained extraction rows |
| Payload sum | Descriptor + headers + location/vector bytes + 512/chunk + raw text/location bytes + 128/source row |
| Work reservation | 16× admitted bytes + 20 MiB bounded planner/tokenizer/identity/codec scratch; search adds 256×K, K=1..100 |
| SQL / deadline | 1,000,000 VM-step ceiling; inherited 250 ms cooperative service deadline; zero busy timeout |

SQL length/count aggregation precedes payload copying and evidence decoding.
Claim construction reserves 16×the entire 2 MiB document ceiling plus scratch
before serializing/replaying, then shrinks its shared-ledger lease to the admitted
document size. The claim retains that lease through publication/retry. Reader
reservations cover the entire query before decoding its policy/receipts, with
additional per-document admission checks. JSON framing lengths cannot direct an
allocation. Checked arithmetic, typed length checks and canonical round trips
reject oversized or malformed records. Cancellation/deadline checks surround
bounded decoders and occur per source row, reconstructed chunk and stored vector;
SQLite's progress hook bounds SQL work. Leases and progress hooks release on
success, rejection and cancellation. Revision JSON decoding also checks every
256 consumed bytes and preserves the cancellation error through the decoder;
the test cancels after parsing has consumed 256 bytes. These checks are
cooperative, not a preemptive deadline inside an individual bounded tokenizer,
normalizer or other small typed decode call. The configured shared ledger can
reject work below the format's hard ceilings.

## Restart, corruption and rollback evidence

The close/reopen test uses a real SQLite file inside an owned tempfile directory.
It publishes, records search results, drops the claim, header, policy and
connection, and explicitly closes the file connection. Reopening creates a new
policy, tokenizer and resource ledger without initialization, policy installation,
backfill, republishing or a receipt/vector catalog. All search results, identities,
scores, coverage and scan counts match. A second independent reopen reproduces
the same revision. This is connection restart evidence on disposable disk storage,
not a claimed restart of an in-memory connection or an abrupt-process kill test.

Twenty focused tests cover that restart, deterministic identities, optional
headers/full warning ordering, missing evidence, counts/ordinals/duplicates,
modified preimages/provenance/digests/vectors, codec rejection despite matching
checksum, malformed framing/version/overflow/oversize/profile rejection, stale
generations/epochs/authorization, legacy migration-5 ineligibility, shared-ledger
and combined-document budget exhaustion before decoding, decode/replay/vector
cancellation, exact rollback at hooks and SQL insertion failures, WAL snapshot
consistency, uncommitted evidence exclusion and interrupted-claim retry.

Verification ran sequentially with process-local low-memory settings:

| Check | Result |
| --- | --- |
| Focused durable reconstruction | 20 passed, including cancellation inside JSON decoding |
| Migration-6 regressions | 15 passed |
| Publication/search/lifecycle, including new durable tests | 57 passed, 1 existing benchmark ignored |
| D.3 codec | 4 passed |
| Database + fulltext complete suite | 150 passed, 4 existing ignored tests; includes FTS5 and owned-fixture recovery |
| Existing app canonical identities | 15 passed |
| Strict Clippy, database/fulltext all targets | Passed with `-D warnings` |
| Formatting and tracked/untracked whitespace checks | Passed |

Reproduction commands:

```powershell
$env:CARGO_BUILD_JOBS='1'
$env:CARGO_INCREMENTAL='0'
$env:CARGO_PROFILE_DEV_DEBUG='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
cargo test -p recalldesk-database --lib semantic_durable -- --test-threads=1
cargo test -p recalldesk-database --lib migrations::semantic_evidence -- --test-threads=1
cargo test -p recalldesk-database --lib semantic_publication -- --test-threads=1
cargo test -p recalldesk-database --lib vector_codec -- --test-threads=1
cargo test -p recalldesk-database -p recalldesk-fulltext -- --test-threads=1
cargo test -p recalldesk-app --lib identity -- --test-threads=1
cargo clippy -p recalldesk-database -p recalldesk-fulltext --all-targets -- -D warnings
cargo fmt --all -- --check
git diff --check
git diff --cached --check
```

Exact changed files for D (repository relative):

- Cargo.lock (existing package dev-dependency edges only)
- crates/recalldesk-database/Cargo.toml (dev dependencies only)
- crates/recalldesk-database/src/semantic_publication.rs (private test module)
- crates/recalldesk-database/src/semantic_publication/semantic_search.rs (share existing scorer/coverage privately)
- crates/recalldesk-database/src/semantic_publication/semantic_durable.rs (new)
- crates/recalldesk-database/src/semantic_publication/semantic_durable/encoding.rs (new)
- crates/recalldesk-database/src/semantic_publication/semantic_durable/tests.rs (new)
- docs/M6D6_DURABLE_RECEIPTS.md (new)
- docs/M6D6_LIFECYCLE.md (status/link only)

Pre-existing ROADMAP changes and untracked benchmark directories remain untouched.

## Readiness and remaining limitations

Ready for D.6.E **within the tested synthetic inline profile**. D.6.E still must
wire discovery, content revision, root authorization and compatibility events to
atomic invalidation and add bounded interrupted-claim discovery/recovery. Current
joins cannot supply that missing historical event wiring, including revoke/restore
cycles between reads. General rich-format receipt adapters and independently
verified real assets are outside this synthetic adapter. This does not unblock
production semantic storage/inference or constitute complete D.6/M6.D.7 acceptance.
No source file access, personal-document processing, model download, actual
inference, production persistence, new frontend command/screen, cargo clean,
commit, push or publication is introduced.

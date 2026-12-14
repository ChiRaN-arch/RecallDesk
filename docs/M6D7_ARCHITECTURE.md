# M6.D.7.A rich-format durable evidence and parser provenance architecture

Status: **proposal for independent review**, 2026-12-13. No implementation or
schema change is authorized by this document. D.6.F accepted the private,
bounded `synthetic-inline-text-v1` receipt only. The rich profile, real document
and query inference integration, and production semantic service do not exist.

## Baseline and existing contract

Reviewed on `feature/semantic-search` at
`079b36c1918f93be5949e7f16596de6764f2b179`. The existing unrelated
`docs/ROADMAP.md` edit and two untracked historical benchmark result directories
are outside this task. [D.6.F](M6D6_ACCEPTANCE.md) and the
[durable adapter](M6D6_DURABLE_RECEIPTS.md) describe accepted behavior.

`recalldesk-app::document_inference` already accepts synthetic TXT, PDF, DOCX,
XLSX and PPTX `ExtractionResult`s through `ValidatedContent`, hashes the exact
request bytes, plans structure-aware chunks, and returns only a complete bounded
in-memory `DocumentEmbeddings`. It is Windows debug/test-hook-only and has no
database or public call path. The private database durable adapter separately
publishes and reconstructs only inline LineRange/Paragraph/Heading fixture
evidence with a synthetic tokenizer and fixture vectors. Its reader has no
original source bytes, historical request/worker transcript or model inference.
The two paths have not been joined. D.6.E owns atomic authorization/content
invalidation and interrupted-claim recovery; its lifecycle guarantees remain
mandatory for any D.7 adapter.

**Crate direction.** `recalldesk-app` depends on `recalldesk-database` and
`recalldesk-extractor` in production. The database manifest's reverse edges
to app and extractor are dev-dependencies for synthetic tests only. D.7.B
must keep production database code independent of app/extractor types. Place
shared v2 wire contracts below both crates, or pass bounded database-owned
primitives from an app/extractor adapter. A production database-to-app edge
would cycle. App may orchestrate; database owns claims, publication and reads.

Relevant source contracts: [crate manifests](../crates/recalldesk-app/Cargo.toml),
[database manifest](../crates/recalldesk-database/Cargo.toml),
[parser registry](../crates/recalldesk-extractor/src/registry.rs),
[result validator](../crates/recalldesk-extractor/src/worker.rs),
[Office validators](../crates/recalldesk-extractor/src/worker/docx_validation.rs),
[XLSX validator](../crates/recalldesk-extractor/src/worker/xlsx_validation.rs),
[PPTX validator](../crates/recalldesk-extractor/src/worker/pptx_validation.rs),
[extractor contracts](../crates/recalldesk-extractor/src/contracts.rs),
[parent validator](../crates/recalldesk-extractor/src/worker.rs),
[typed location codec](../crates/recalldesk-extractor/src/index_location.rs),
[canonical identities](../crates/recalldesk-app/src/identity.rs),
[document planner](../crates/recalldesk-app/src/chunking.rs),
[contained document inference](../crates/recalldesk-app/src/document_inference.rs),
[migration 6](../crates/recalldesk-database/src/semantic_evidence_schema.sql),
[durable encoding](../crates/recalldesk-database/src/semantic_publication/semantic_durable/encoding.rs),
and [publication/reader](../crates/recalldesk-database/src/semantic_publication/semantic_durable.rs).
The [synthetic content bridge](../crates/recalldesk-extractor/src/synthetic_index.rs)
shows the present content-source parser-label mapping.

## Proposed bounded rich-format receipt

Introduce an explicitly dispatched `synthetic-rich-v2` **application payload
profile**, not a new SQL receipt or canonical identity schema. Keep
`receipt_version=1`, `descriptor_version=1`, `location_version=1` and the
`RecallDesk.Identity\0` schema-1/domain/tag-1 frames. The revision payload's
`profile` selects the _exact_ typed v2 contract; it is never interpreted as v1.
Use a fixed field-order, deny-unknown-fields UTF-8 encoding, bounded decoding,
and byte-for-byte canonical re-encoding. The profile covers only fixtures that
pass every limit below; larger or unsupported rich documents are limited or
rejected rather than admitted through larger limits. No original source byte,
extracted text, heading text, token stream, path or vector is copied into the
receipt sidecars. `content_segments` remains the one extracted-text store.

The v2 header carries the existing revision-v1 preimage fields **without
defaults**: profile; four identity schema versions; exact extraction revision;
normalization revision; completed state and absent failure; the exact optional
result parser identity (`None` for current text/PDF, `Some` for Office); optional
text and PDF metadata; ordered segment
kinds; full ordered warnings; and ordered DOCX parts/section associations, XLSX
worksheets, and PPTX slide/notes metadata, including explicit empty lists and
option presence. It also carries a bounded format discriminator and the exact
verified parser policy key/revision. The latter is a compact assertion from
the trusted supervisor, checked against an independently supplied allowlist on
publication and each reopen; a worker-supplied string alone is not verified
identity. The existing `content_sources.parser_identity` and header parser
field must agree with that policy key under an explicit format-specific mapping.
Do not silently substitute `Unknown`, an inferred extension or a current parser
default. Identity-v1 receives precisely its existing fields; new policy fields
are checked alongside, not silently added to the v1 hash.

The **installed policy**, not a receipt or worker response, owns parser
authority. Its trusted input is a finite mapping from format to supervised
capability name/version, expected result identity, content-source label and
accepted extraction revision. Install or change that mapping through the
database owner's policy transition, advancing `semantic_control.policy_epoch`
transactionally even when values return to an earlier mapping. Never install
a new parser mapping under an unchanged epoch. Claim and publication compare
their captured mapping and epoch to the current installed policy. Search reads
policy, authority, content and receipt in one snapshot and compares v2
assertions to independently supplied policy. On reopen, reconstruct the trusted
mapping from installation configuration; SQLite cannot supply the allowlist.
The current synthetic `Policy` pins model/tokenizer/chunker and its `install`
advances the epoch. Parser policy integration remains D.7.B/C work.

Persist each ordered validated segment once as its existing `content_segments`
text, ordinal, `location_kind`, canonical v1 typed location/metadata snapshot
and version. Re-decode with `decode_index_location`, enforce exact canonical
re-encoding, resolve each shared metadata reference against the header list,
and run format-specific structural checks. The reader must not reuse the
current inline-only `decode_location` acceptance list for this profile.
Segment kind comes from the same-position header entry; length and ordinal
must agree. Duplicate location coordinates may be legitimate: chunk provenance
must reference **segment ordinals**, never locate a segment by a unique-location
search. The v2 provenance record retains primary typed location kind, ordered
`(segment ordinal, scalar start, scalar end)` source spans, ordered heading
context references with level and content-token count, elision, and structural
separator count. It must replay against the planner byte for byte. Scalar spans
refer to the segment text; byte offsets in `Line`/`ByteRange` refer only to the
source observation and cannot be revalidated against source bytes after restart.

**D.7.B ordinal handoff.** The current app `SourceSpan` carries only a cloned
location and scalar range, and `HeadingContext` likewise has a location but no
source ordinal. The current database `Provenance::from_chunk` searches the
extraction for a unique matching location and rejects duplicates. Neither
object can supply the proposed v2 ordinal after planning. For v2, the app
planner must retain each original zero-based extraction-segment index through
its atoms, spans and heading-context references. Its v2 output (or a lower
shared ordinal-aware planning contract) passes those indices with the ranges
and heading details to a bounded adapter; the database writer checks every
ordinal against the ordered validated segments, checks the referenced typed
location/text and scalar bounds, and encodes the ordinal directly. Replay must
use the same ordered segments and ordinal-aware planner path; it must not infer
an index by matching location or text. Span coalescing/deduplication must also
include the ordinal so distinct segments with identical locations and ranges
stay distinct. The primary location kind comes from the first referenced
ordinal. This is a required interface change for D.7.B, not an existing
`SourceSpan` capability. Keep v1 planner/encoder dispatch and its unique-location
rejection exactly as implemented; do not add ordinals to revision-v1 identity
preimages or change v1 framing, hashes, receipts or replay behavior. For v2,
pass the ordinal-aware spans through the existing identity-v1 encoder as their
ordered location/range projections: an ordinal is not a new hash field, and
two distinct segments with equal locations/ranges remain two projected entries.
V2's provenance payload alone carries the ordinals under explicit profile
dispatch; reconstruct the same projections from ordered extraction rows for
identity replay. This may yield a different v1-schema chunk ID for a newly
admitted duplicate-coordinate document, which the current v1 adapter rejects;
it does not reinterpret any existing v1 receipt.

The initial v2 allowlist is exactly the completed output of the current five
registered document parsers at capability version 1. `parser_identity=None`
for TXT/source and PDF is an expected result field, **not** independent parser
proof. The supervisor must bind the selected capability to the request and
result; the current synthetic content bridge publishes `worker-validated/1`
for these `None` results. Office result and content labels are the exact
`*-core/1` strings below. Registry name/version alone does not authenticate
an arbitrary replacement; trusted parser packaging is a separate gate.
`document_inference` currently accepts a caller-provided `extraction_revision`
string, and its `synthetic-parser/1` examples are test inputs, not a verified
runtime revision. V2 must require the exact format/capability name and `/1`
version shown below as its extraction revision and parser-policy key; reject
other caller labels. This is a proposed v2 rule, not current adapter behavior.

| Request format; supervised capability | Result identity; current content-source label | Accepted `SourceLocation` -> `SegmentKind` -> snapshot metadata                                                                                            | Required result metadata                                                                                                 |
| ------------------------------------- | --------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------ |
| `PlainText`; `trusted-plain-text`/1   | `None`; `worker-validated/1`                  | `Line` or `LineRange` -> `Line` -> `Inline`                                                                                                                | `text_metadata` present; PDF/Office lists absent.                                                                        |
| `SourceCode`; `trusted-source-code`/1 | `None`; `worker-validated/1`                  | `Line` or `LineRange` -> `Line` -> `Inline`                                                                                                                | `text_metadata` present; PDF/Office lists absent.                                                                        |
| `Pdf`; `lopdf-digital-text`/1         | `None`; `worker-validated/1`                  | `Page` -> `Page` -> `Inline`                                                                                                                               | `text_metadata` and `pdf_metadata` present; complete page accounting; Office lists absent.                               |
| `Office` (DOCX); `docx-core`/1        | `docx-core/1`; `docx-core/1`                  | `Paragraph`, `Heading` or `TableParagraph` -> `Paragraph` -> `Inline`; `DocumentPart` with nested paragraph/heading/table -> `Paragraph` -> `DocumentPart` | Ordered `document_parts`; text/PDF, worksheet and slide metadata absent. Empty parts valid only with no part references. |
| `Spreadsheet` (XLSX); `xlsx-core`/1   | `xlsx-core/1`; `xlsx-core/1`                  | `SpreadsheetCell` -> `Cell` -> `Worksheet`                                                                                                                 | Ordered `worksheets`; text/PDF, document parts and slides absent; warnings empty.                                        |
| `Presentation` (PPTX); `pptx-core`/1  | `pptx-core/1`; `pptx-core/1`                  | `PresentationText` or `PresentationTableCell` -> `Paragraph` -> `Slide`                                                                                    | Ordered `presentation_slides`; text/PDF, parts and worksheets absent; warnings empty.                                    |

`Section`, `Sheet`, `Cell`, `Slide` and `ByteRange` remain representable in the
15-discriminator location codec but are **not** emitted by the five parsers
above; v2 rejects them. `Synthetic`, `Unknown`, inferred ZIP/extension dispatch,
the `synthetic-echo` parser and any other combination are outside this profile.
The parent validator accepts some broader shapes, so v2 must enforce this
strict table after `ValidatedContent::validate`, including exact complete state,
no failure, source-format association, matching kind and metadata variant,
canonical location bytes, referenced header metadata and parser policy. Replay
the parent validator's DOCX/XLSX/PPTX ordering and coordinate checks and PDF
accounting from retained fields after restart. Source byte bounds for `Line`
are checked during supervised extraction and cannot be repeated without the
original bytes. Neither check proves parser fidelity to source bytes.

### Binding and reconstruction table

| Evidence                    | Supervised/transient check                                                                                                                                         | Durable assertion and restart check                                                                                                                                                            |
| --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| File/authorized observation | Database owner supplies root/file/session/observation, exact native path and current content claim; read bytes only through the existing authorized boundary.      | Set tuple, native-path digest and current database-owned membership/session/claim join; `LastObserved`, never present-day file existence.                                                      |
| Exact source bytes          | Hash the actual `ExtractionRequest.bytes`; require source observation size/digest and the bytes supplied to the parser and inference adapter to match.             | `embedding_sets.source_byte_digest` and revision identity preimage. Reader cannot rehash unavailable historical bytes.                                                                         |
| Extraction association      | Supervisor binds original request/job ID, worker response, source identity, format, budget, verified worker/parser and complete result before it can be published. | Row transcript digest plus header, validator identity and canonical revision; job ID/timings are excluded from revision v1 and **not** reconstructed as historical proof.                      |
| Parser identity/revision    | Trusted supervisor pins executable/parser capability and revision independently of worker output; compare exact result claim.                                      | V2 header policy key/revision, header parser, `content_sources.parser_identity`, set validator label and independently installed policy must agree. No policy authority is loaded from SQLite. |
| Extraction/structure        | Validate ordered segment types, text, canonical locations, shared metadata, warnings and complete state.                                                           | Header plus canonical content rows; `extraction_rows_digest` covers parser label, ordinals, text, kind, location bytes and version. `extraction_content_digest` binds header and rows.         |
| Normalize/chunk             | Apply pinned LF/NFC revision, planner/tokenizer, overlap and complete heading-context plus body input; check token count and IDs.                                  | Descriptor and independent policy pin revisions/assets; replay revision, chunk fingerprint and every ordinal/chunk ID; compare text digest, provenance and input SHA-256.                      |
| Model/vector                | Verified model/runtime/worker session and request ID/marker bind response to chunk ID, compatibility ID and exact input digest; validate complete result.          | Compatibility identity plus descriptor, vector wire digest and `f32le`/384/schema-1 finite near-unit codec validation. Historical worker session and inference execution are not replayed.     |
| Authority                   | Recheck claim, global generation, policy epoch, root, observation and content immediately before commit.                                                           | `semantic_control`, `semantic_file_state`, receipt epoch and set generation/observation joins are checked in one read snapshot. No persisted row becomes a publishing capability.              |

Digest agreement establishes consistency with the recorded source-byte assertion
and stored transcript under a trusted writer. It does **not** prove extraction
fidelity, the authenticity of a parser build, or resistance to coordinated
hostile database edits/rollback. The parser and model allowlists must be
independent trusted installation/configuration inputs. The same source digest
does not prove the current file still exists or has those bytes.

## Migration 6 field compatibility

Verdict: **EXISTING_SCHEMA_SUFFICIENT** for the bounded synthetic v2 profile
above. This is a representability verdict, not a claim that v2 encoding,
validation, parser verification or integration is implemented. No migration is
proposed before D.7.B. If independent review requires a historical request
transcript or authenticated parser attestation _after restart_, the approved
contract would change and require a separately scoped forward migration; those
claims are deliberately excluded here.

| Existing field or constraint                                                                                   | V2 use and remaining service check                                                                                                                                                          |
| -------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `semantic_control.generation_high_water`, `policy_epoch`                                                       | Global nonreused authority and policy reversal barrier; exact monotonic triggers already exist.                                                                                             |
| `semantic_control.compatibility_identity`, `descriptor_version`, `descriptor`                                  | Exact independent model/tokenizer/chunker descriptor, v1 canonical frame, 64 KiB SQL ceiling. Parser verification is a separate trusted allowlist; descriptor bytes do not grant authority. |
| `semantic_file_state.file_id`, `phase`, `invalidated_through`, `policy_epoch`                                  | Claim/published/invalidation and epoch checks; SQL transitions plus service rechecks.                                                                                                       |
| `embedding_sets.file_id/root_id/session_id/observation_id`, size and optional timestamp                        | Authorized observation tuple and current membership/session/content joins. Native path itself remains in authoritative `files.path`.                                                        |
| `embedding_sets.source_claim_generation`, `source_byte_digest`                                                 | Exact claimed generation and 32-byte source assertion; no source-byte copy or post-restart rehash.                                                                                          |
| `embedding_sets.extraction_content_digest`, `extraction_validation_identity`                                   | Domain-separated header+rows digest and exact bounded validator policy label. Format/parser revision is in the v2 header and checked against independent policy.                            |
| `embedding_sets.compatibility_identity`, `schema_version`, `encoding`, `dimensions`, `state`                   | Recomputed compatibility and fixed vector wire contract; `complete` alone is insufficient.                                                                                                  |
| `semantic_receipts.receipt_version`, `policy_epoch`, `document_revision_id`                                    | SQL receipt v1 remains; revision-v1 identity is replayed from v2 header and current content rows.                                                                                           |
| `semantic_receipts.native_path_digest`, `extraction_rows_digest`                                               | Compare current native blob and exact ordered raw row transcript; lossy display strings are never identity.                                                                                 |
| `semantic_receipts.expected_chunks`, `revision_evidence`                                                       | 1..1024 contiguous count; existing schema-1/domain frame allows 59..2,097,152 bytes. V2 profile dispatch lives in bounded canonical payload; proposed service cap is 64 KiB.                |
| `content_sources.parser_identity`, state/observation and `content_segments` ordinal/text/kind/location/version | One text store and canonical typed location snapshot; header carries non-row revision metadata. Compare complete source state and all rows under same snapshot.                             |
| `embedding_chunks.ordinal`, `location_kind`, `location_data`, `location_version`, `text_digest`, `vector`      | All 15 kinds are in schema 5's enum; v1 provenance domain, 16 KiB sidecar ceiling, exact text digest and 1536-byte vector. Typed decoding/replay remains service work.                      |
| `semantic_chunk_evidence.chunk_row_id`, `chunk_id`, `input_sha256`, `vector_sha256`                            | One evidence row per chunk; rederive canonical ID/input and hash exact vector bytes. SQL uniqueness/cardinality checks do not validate content.                                             |
| FK/immutability/completion triggers                                                                            | Attachment, shape, count, phase and uniqueness guards; full decoding, policy, provenance and aggregate admission remain application checks.                                                 |

The current encoder's single tag-1 JSON payload and `profile` field provide
version dispatch without changing frame or receipt versions. V1 keeps its
existing exact layout and rejection rules. V2 uses an explicit independent
typed payload decoder; canonical round-trip rejects alternate JSON, duplicate/
unknown fields, bad UTF-8, trailing bytes and wrong domain/frame/version.
Changing a v1 field's meaning in place is forbidden. Missing, legacy migration-5,
frame-only, corrupt, oversized and unknown-profile evidence is never upgraded
or synthesized. For current eligible rows, reject the entire query on an
unverifiable row rather than returning an apparently complete subset.

The SQL 2 MiB revision limit is only an outer ceiling; the v2 adapter must
enforce the existing 64 KiB service cap. Header metadata or repeated rich
location snapshots may exceed it or the 2 MiB document budget. Those documents
are explicitly outside v2 admission. No SQL constraint is weakened.

## End-to-end ownership and failure sequence

1. **Authorize and read synthetic source.** Database owner checks enabled root,
   membership, session, current content claim and native path identity, supplies
   a captured observation and generation. The existing authorized reader owns
   bounded source bytes/handle. Frontend input is never a path grant. Failed or
   changed observations stop before extraction.
2. **Contained extraction.** Trusted supervisor pins the parser/worker identity
   and sends a bounded request with job/source/format/bytes. Worker output is
   untrusted. The supervisor associates the exact response and worker identity;
   parent `ValidatedContent` checks job, format, statistics, complete state,
   budget and structure, then v2 checks the typed profile and byte digest.
   Cancellation/failure releases worker and reservations; no semantic row is
   written. Parser fidelity is a separate parser assurance question.
3. **Plan and infer outside SQL write transaction.** App service computes the
   canonical revision and streams structure-aware chunks. Each complete input
   is independently tokenized and hashed. Verified contained model requests
   bind chunk/compatibility/input plus request/session IDs; responses are
   untrusted until every vector and full-document summary pass. Keep all
   records provisional and bounded. Any partial result, mismatch, cancellation
   or cleanup failure yields no publishable document.
4. **Claim and publish atomically.** The database owner alone acquires a fresh
   claim with checked global `high_water + 1`, capturing its file generation,
   policy epoch, authorized root/observation and canonical work identity. The
   claim transaction moves state to `claimed`, making older rows ineligible;
   it can precede bounded inference. Provisional work and its reservation stay
   owned by that in-memory claim. A cancelled, replaced, invalidated or reopened
   claim cannot be reconstructed from SQLite. A retry acquires a new authorized
   generation and recomputes/revalidates work for that claim; a completed
   response from an old claim is never rebound to a new one, even when source
   bytes or compatibility digest match. Evidence preparation occurs outside
   the writer transaction. A short `BEGIN IMMEDIATE` rechecks current
   generation, epoch, policy, native path, root/session/claim, source/rows,
   same-claim work association and complete canonical replay. Delete prior
   derived set; insert set, receipt,
   chunks and sidecars; transition claimed to published; commit together.
   Final pre-commit cancellation rolls back. After COMMIT begins, its outcome
   wins. Do not hold a write transaction across extraction or inference.
5. **Reopen and exact search.** Reopen abandons interrupted claims, rebuilds
   trusted policy/tokenizer independently and never deserializes a claim.
   Search pins one deferred WAL snapshot before admission and reads control,
   authority, content, receipts and vectors from it. Preflight every retained
   payload, decode/replay every eligible receipt and score all authorized
   vectors with exact deterministic top-K. Reject malformed or unsupported
   retained evidence; report cancellation/resource limits and `LastObserved`
   coverage. A pre-revocation snapshot can finish under its old snapshot;
   future UI delivery or source access must revalidate **current** authorization.

Discovery, content, root and compatibility events continue to advance barriers
in their owning transaction, including revoke/restore cycles. No reader may
revive old evidence through a policy A→B→A reversal or a reused file ID.
Publication SQL failure rolls back all new semantic rows, preserving the prior
committed bytes but not making an older generation eligible. WAL snapshot
consistency, stale claim rejection and bounded interrupted recovery retain D.6
semantics. Search never asserts current file existence.

## Resource and failure contract

Existing verified service ceilings are the initial v2 admission ceilings:

| Resource           | Bound and status                                                                                                                                                                                                                                                        |
| ------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Source/parser      | 32 MiB source; 4096 segments; extractor's own response/page/metadata budgets and supervised cleanup. Existing checks; v2 must additionally pin allowed parser revisions.                                                                                                |
| Header/framing     | Canonical frame, exact domain/schema/tag/length; 64 KiB descriptor and proposed 64 KiB v2 revision header (SQL permits 2 MiB); per row or provenance location at most 16 KiB. V2 typed decoding/checkpoint implementation pending.                                      |
| Content            | At most 1 MiB stored segment text; 256 KiB text+location per row; 64 warnings of at most 1024 UTF-8 bytes each; at most 4096 kinds. Existing durable service caps; metadata lists and ancestor counts must additionally fit the 64 KiB header and 16 KiB location caps. |
| Per document       | Existing 2 MiB admission formula: raw rows + 128/row + header + provenance + 2048/chunk, at most 1024 chunks. Count repeated rich snapshot bytes; do not increase this cap.                                                                                             |
| Planner/tokenizer  | 1 MiB normalized input, 16 MiB planner workspace, 8 KiB complete input/chunk, 1024 chunks, 32,768 attempts, 64 MiB charged tokenization work, 128 special-inclusive MiniLM tokens, at most 32 overlap tokens. Existing planner limits.                                  |
| Retained/inference | 2 MiB/1024 provisional result records, 8-chunk inference batch, one active worker and one queued request, worker's existing 32-request recycling and reservation/cleanup rules. Existing prototype limits; integration peak to measure.                                 |
| Search/capacity    | At most 20,000 sets/chunks and 32 MiB total admitted payload including stale/legacy rows; reserve 16× admitted bytes + 20 MiB scratch + 256×K, K=1..100. Existing synthetic reader contract; rich distribution and SQLite page/RSS cost require measurement.            |
| SQLite/time        | 1,000,000 VM steps, zero busy timeout, inherited 250 ms cooperative service deadline; bounded `BEGIN IMMEDIATE` publication and one deferred read snapshot. Existing laboratory limits; v2 replay latency/transaction duration require measurement.                     |

Use checked lengths and SQL count/length preflight before copying payloads.
Reserve against the existing shared ledger for source, extraction, planner,
retained result, worker and receipt/search work; do not create a second budget.
Check cancellation before/after extraction and worker batches, per segment,
within bounded JSON decoding (currently every 256 bytes), per replayed chunk,
per vector/SQL progress interval, before publication commit and before result
return. A single tokenizer/normalizer call remains cooperatively bounded, not
preemptible. Repeated rich metadata and 20,000-vector workloads require measured
memory, SQLite page and latency evidence; the 20,000-vector count is a hard
prototype ceiling, **not** an established rich-format performance guarantee.
Rich evidence can exhaust the 32 MiB total before that count. In fact, the
existing search admission charges at least 1536 vector bytes + 512 bytes per
chunk, so **20,000 chunks already require at least 40,960,000 bytes** before
locations, headers or source rows. Even the current inline profile cannot
reach 20,000 under the 32 MiB aggregate ceiling; its theoretical maximum from
that charge alone is 16,384 chunks. The 2 MiB per-document charge of
2048/chunk likewise leaves no room for source/header bytes at exactly 1024
chunks. D.7.E must measure practical admitted capacity and report the count
ceiling separately. No bound is raised to preserve capacity.

Malformed provenance or metadata, wrong format/version/parser policy, mismatched
source digest/request or row transcript, incomplete extraction/planning/inference,
invalid vector, stale claim/epoch/authorization, cancellation and resource
exhaustion all prevent publication. On read, missing/corrupt/oversized/legacy
evidence produces a typed rejection or explicit limited/cancelled result; it is
never filled from current defaults, current source files or a partial vector
subset. Failed cleanup retains/quarantines owned worker resources according to
the existing worker contract. Only owned synthetic temporary fixtures may be
cleaned; user-selected roots are never cleanup targets.

## Scoped implementation sequence

| Checkpoint                             | Scope, interfaces and affected components                                                                                                                                                                                                                                                                                                                                                                                                                                             | Focused tests and acceptance                                                                                                                                                                                                                                                                                                                                                        |
| -------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| D.7.B: rich evidence adapters          | Add v2 typed header/location/provenance encoding and reconstruction dispatch in the private database service, with a lower shared contract or bounded primitive adapter so database has no production app/extractor dependency. App/extractor side supplies `ValidatedContent`, typed location and ordinal-aware planner/identity inputs; database receives independently pinned parser policy. Preserve the v1 planner and encoder path. No inference, UI, source read or migration. | Round-trip every applicable variant and metadata list; duplicate coordinates (including equal text/ranges) retain distinct span and heading ordinals; verify identity-v1 projection and unchanged v1 acceptance/IDs; wrong parser/format/revision, missing metadata, bad canonical bytes, limits, corruption and restart equality. Accept only bounded complete synthetic fixtures. |
| D.7.C: document inference/publication  | Join authorized synthetic extraction and existing `DocumentEmbeddings` to a database-owned claim and one atomic publication interface. Expose no SQL or path command. Keep inference outside writer transaction.                                                                                                                                                                                                                                                                      | Real contained synthetic fixtures for all five formats, request/response mismatches, worker crash, partial inference, cancellation, stale generation/epoch/root, rollback at each sidecar boundary, WAL readers, 32-request recycle and reservation cleanup. All vectors/receipts complete or none visible. Depends on B.                                                           |
| D.7.D: query inference/exact search    | Add a bounded contained query adapter that pins the same independently verified compatibility, validates query token input/vector, then invokes existing exact reader within a pinned snapshot. No ANN, HNSW, hybrid or public UI.                                                                                                                                                                                                                                                    | Query request/session association, wrong model/prefix/dimension/norm, cancellation, incompatible policy, disabled root, tie order, exact scan/count and whole-query corruption rejection. Depends on C's installed policy/publication.                                                                                                                                              |
| D.7.E: synthetic end-to-end acceptance | Run complete extraction→inference→publish→reopen→query path on synthetic five-format corpus and independently review lifecycle/security/resource evidence. No personal files or production persistence.                                                                                                                                                                                                                                                                               | Cross-format provenance and score parity; restart without retained objects; authorization revoke/restore, content replacement, policy reversal, interrupted claim, rollback, WAL interleavings, max-boundary and measured rich-format capacity/latency. Depends on B–D.                                                                                                             |

Each checkpoint needs independent review of its actual evidence. A requirement
for new historical attestation fields would trigger a separate scoped forward
migration design/review **before** dependent implementation; migrations 1–6
remain immutable.

## Open questions, production blockers and D.7.A acceptance

The initial format/parser-policy allowlist is fixed above. Additional parser
revisions or location variants require separate evidence and policy review;
they cannot enter this v2 profile by permissive decoding. Verify synthetic rich
metadata fits the unchanged 64 KiB header, 16 KiB location, 2 MiB document and
32 MiB query ceilings. Measure v2 replay and SQL/WAL work before claiming a
20,000-vector rich-format service level. These are bounded-profile admission
questions, not migration-6 field omissions.

Production still needs protected managed storage (including WAL/SHM/backups),
parser fidelity and trusted packaged parser identity, release-grade worker and
model/runtime authenticity, image-mapping/startup race resolution, rights and
redistribution review, CPU fallback for non-AVX2 systems, personal-document
quality/resource evidence, explicit product enablement and current-authorization
UI delivery. This document grants none of them.

This D.7.A document is ready for independent acceptance review of the field
mapping, transient-vs-durable claims, strict v1/v2 dispatch, full location
coverage, unchanged lifecycle/limits and scoped B–E sequence against source.
It does not claim any rich receipt or inference path exists. D.7.B remains
gated on that independent review.

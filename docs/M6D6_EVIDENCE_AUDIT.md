# M6.D.6.B durable semantic evidence audit

Architecture proposal, 2026-12-09. No migration or runtime implementation is
included in this B audit. M6.D.6.C subsequently implements the forward schema;
its independent review and DDL deviations are recorded in the
[lifecycle, transactions and acceptance contract](M6D6_LIFECYCLE.md). These are the
companion contract. Migration 5 and its laboratory behavior remain historical.

## Scope and evidence sources

Audited `migrations.rs::migrate_semantic`, `semantic_schema.sql`,
`semantic_publication.rs`, its `semantic_search.rs` and `semantic_lifecycle.rs`
children, `document_inference.rs`, `identity.rs`, `DECISIONS.md` and the previous
`M6D6_LIFECYCLE.md`. Supporting checks covered `content.rs`, discovery/root
mutations in `database.rs`, `chunking.rs`, extractor `index_location.rs`, and
D.4/D.5 documentation and fixture constructors.

**Finding:** migration 5 can store an atomically written set, but cannot alone
represent a verifiable complete receipt, interrupted claim, or invalidation
history. Its `state='complete'` is a label, not a count/completeness proof. Its
generation triggers check set insertion/update, not later generation changes,
authorization transitions or extraction fidelity. D.5 requires live D.4 evidence;
D.6.A intentionally returns `RejectedUnverifiable` for well-shaped old rows.

The D.4 fixture uses fixed digest/identity assertions and one-byte location
fixtures. These are laboratory evidence, not historical C.6 publication records.
`DocumentEmbeddings` is not a receipt adapter; `AcceptValidated` adds no checks.
No current durable source-to-extraction attestation can be inferred from either.

## Field-level evidence matrix

P = persisted in migration 5 or authoritative metadata/content tables;
M = available only during the process/pipeline; R = reproducible **conditionally**
from complete inputs and the matching implementation. Current rows are mutable:
P does not mean a historical snapshot. “Replay” below means no inference or source
read, using stored extraction and an independently verified local tokenizer.

### Publication and observation

| Contract field | Existing durable evidence | Memory / reconstruction gap | Required validation and migration-6 treatment |
| --- | --- | --- | --- |
| `Observation.file`, `.root`, `.session`, `.observation` | P: set IDs; memberships/session; `content_claims`/source observation | Current joins are R; earlier authorization history is not | Recheck exact root/session/claim and completed/partial discovery, complete extraction; store policy epoch and lifecycle barrier |
| `.native_path` | P: **current** `files.path`; M: receipt's exact blob | Historical path cannot be obtained from display text or set | Persist a domain-separated digest of the exact tagged native blob; compare current blob and in-memory snapshot. Do not copy the path |
| `.size`, `.modified_s`, `.modified_ns` | P: set snapshot, file/source values | R: exact tuple including NULL presence | Require both timestamp components or neither; validate ns range and equality, never infer current disk state |
| `.parser` | P: current `content_sources.parser_identity`; M: receipt snapshot | Parser used for an older replaced source cannot be recovered reliably | Bind exact current source rows by digest; preserve extraction header's optional parser identity separately from the database label |
| `ValidatedDocument.revision` / result `revision` | M only | Not R from a source digest, extraction digest or text rows alone | Persist v1 revision ID and missing revision preimage metadata; recompute against current content |
| `source_digest` | P: `source_byte_digest`; M: C.6 hashes exact synthetic bytes | Historical source bytes and proof of their authorized read are absent | Preserve digest, record trusted validator revision; reindex through authorized boundary when evidence is absent. Matching hashes do not prove extraction fidelity |
| `extraction_digest` | P: `extraction_content_digest`; D.4 value is a fixture assertion | No production canonical algorithm is established by that assertion | Receipt v1 defines an extraction transcript digest; do not reinterpret/backfill old values |
| `validation_identity` | P: `extraction_validation_identity` | A nonempty string is not an attestation or signed identity | Allowlisted adapter/validation policy revision, max 256 UTF-8 bytes, no controls; binds only a trusted parent decision |
| `compatibility` | P: opaque text in set; M: descriptor/model/config | Cannot reverse a SHA-256 ID into its descriptor | Persist one current policy descriptor and epoch; recompute and compare with independently verified local configuration |
| `extraction_rows` | P: current ordered `content_segments` text/kind/location/version; M: exact receipt copy | Exact old rows are lost on replacement; equality of a normalized revision need not imply equality of raw rows | Persist one exact-row transcript digest; reconstruct from current rows. Do not duplicate source text |
| `Claim.generation` | P: counter and published set generation; M: claim object | Counter alone cannot distinguish pending, invalidated and published work | Add file lifecycle phase/watermark, global allocation high-water mark and captured policy epoch |
| Claim authority / `Arc` identity | M: private immutable receipt, noneditable claim | Cannot deserialize private ownership or treat a bare generation as authority | Reconstruct validated evidence, never an interrupted publishing capability; new claims are database-owned |
| `DocumentResult.complete` | M; P: set constant `state='complete'` | Persisted label cannot prove successful final validation | Receipt exists only in a completed publication transaction; file phase must also be published |
| `expected_chunks`, actual count, order | M: expected count; P: observed rows and unique `(set_id,ordinal)` | Cannot distinguish valid prefix from deleted suffix using count/min/max alone | Persist independently validated expected count; compare replay, all rows and sidecars |
| `encoding`, `dimensions`, `schema_version` | P: `f32le`, 384, 1 | R: representation metadata, not compatibility | Revalidate using D.3; receipt version is separate from vector schema |
| `ChunkResult.ordinal`, `.compatibility` | P: ordinal; compatibility inherited from set | M: per-result binding | Revalidate every returned record against plan and shared compatibility before publication |
| Vector values / wire bytes | P: 1536-byte BLOB | R: values; not proof of correct inference | D.3 finite/nonzero/squared-norm validation and persisted vector digest; no normalization/repair |

### Document revision identity v1 (`identity.rs`)

Every row below is part of the actual canonical preimage, not an optional
descriptive tag. The document revision does **not** include native path or
discovery session; receipt authorization must bind these independently.

| Input field | Present evidence | Reconstruction / independent check |
| --- | --- | --- |
| Domain `document-revision`, `DOCUMENT_REVISION_SCHEMA=1` | M/code | R only with retained v1 encoder; receipt v1 pins it explicitly |
| Source root ID, file ID, observation generation | P | Compare authoritative joins, do not confuse content and semantic generations |
| Source size, optional modified seconds/ns, source SHA-256 | P | Exact preimage R from set; source digest remains trusted historical assertion |
| `extraction_revision` | M only | Persist exact label; cannot derive from parser label |
| `TEXT_NORMALIZATION_REVISION` | M/code | Persist in compatibility descriptor; never substitute today's default |
| Extraction state, optional failure | Partial P: source state; M: original outcome | Receipt v1 supports only Completed/no failure and complete planning; other outcomes get no final receipt |
| Optional extractor parser identity | M; source parser label is not the same optional contract | Persist option presence and exact value, and validate against original extraction |
| Optional text encoding and source language | M | Persist exact enum values/presence; not inferable from filename or normalized text |
| Optional PDF totals, processed/text/no-text page counts, encrypted flag | M | Persist exact values/presence; validate page relationships and complete extraction; not inferable from source digest |
| Segment count, ordinal and `SegmentKind` | Count/order P; segment kind M | Persist ordered kind list; `location_kind` is a location discriminator, not `SegmentKind` |
| Segment typed `SourceLocation` | P conditionally in valid index-location JSON; D.4 fixtures can be opaque | Decode with known codec, validate variant/metadata/reference consistency; unsupported/opaque old payloads require reindex |
| Segment LF+NFC normalized text | P: raw segment text; R: normalization | Recompute using pinned revision; do not save another normalized copy |
| Ordered warnings: kind **and full message** | M; `warning_summary` is lossy | Persist exact ordered values needed for v1 hash, bounded and local; no substitution of summary |
| Ordered document parts: ID, header/footer kind, package part, associations (section/reference type) | Partial P in referenced location snapshots; M: full ordered list | Persist original ordered metadata table, including unreferenced entries, or reject. A referenced subset cannot reconstruct the list |
| Ordered worksheets: ID, name, workbook ordinal, package part | Partial P in location snapshots | Persist original ordered list; validate every embedded snapshot against it |
| Ordered slides: ID, presentation ordinal, package part, optional notes part | Partial P in location snapshots | Persist original ordered list and optional presence; validate references |
| ExtractionResult job ID and statistics | M; not revision-v1 preimage fields | Validate request/job association and extraction accounting at the original parent boundary; do not persist transient job IDs or claim replay reconstructs historical execution statistics |

Warnings, sheet names and package labels can contain sensitive metadata. Their
bounded persistence is necessary to reproduce the **existing v1** preimage;
silently omitting/redacting them changes the identity. If this evidence cannot
be admitted under the budget/privacy policy, reject the semantic receipt. A
future reduced identity contract needs its own version, never a v1 backfill.

### Chunk identity, input and provenance

| Field | Present evidence | Reconstruction / independent check |
| --- | --- | --- |
| `ChunkEvidence.id` / C.6 `chunk_id` | M only; SQLite chunk ID is unrelated | Persist deterministic ID; replay `chunk_identity` and compare |
| Chunk-ID domain/schema, document revision | M/code | Pin v1 in receipt and recompute revision first |
| Chunking fingerprint | M | R from full compatibility descriptor, not opaque compatibility hash |
| Ordinal | P | Exactly 0..expected-1; ordinal distinguishes repeated/overlapping chunks |
| Exact chunk body text | M; `text_digest` P | Replay planner from extraction; digest cannot recreate text or LF separators |
| Body token count and ordered token IDs | M only | Replay with verified tokenizer assets; hash or ordinal is insufficient |
| Ordered source spans: typed location, segment-relative scalar start/end | M only; one opaque chunk location BLOB P | Receipt-v1 chunk payload stores ordered segment references/ranges; replay validates their origin and conservative mapping |
| Ordered heading contexts: level, text, typed location, content-token count | M only | Replay exact text/count/location from referenced extraction segments; store references, no heading-text copy |
| Heading-context elision flag | M only | Store in typed chunk payload and compare replay |
| Structural separator count | M only | Store and compare replay; inserted LF has no fabricated source location |
| `text_digest` | P, fixture assertion in D.4 | Receipt v1 defines SHA-256 of exact UTF-8 body; independently recompute |
| `location_kind`, `.location`, `location_version` | P | Existing enum/version/size checks do not validate all typed contents. Require explicit receipt-v1 codec, exact typed replay and reference checks |
| C.6 `input_sha256` | M only | Persist to bind complete heading+body input, independently re-encode/count/compare tokens |
| C.6 `request_id`, `session_marker` | M only | Not R after restart; validate nonzero/unique pair during inference, then discard. Process correlation is not durable authenticity evidence |
| C.6 `plan` | M: state/failure, emitted count, empty-segment count, input bytes, three revision labels | R by replay; persist expected count and revision labels only, compare all summary fields before minting receipt |
| C.6 resource reservations | M ownership only | Not R or reusable; reacquire bounded replay reservations after reopen |

### Compatibility preimage

All these inputs are M/code or local verified model metadata, **not** recoverable
from migration 5's opaque compatibility string. The v1 policy descriptor stores
them once per active configuration. It is checked against a trusted locally
verified manifest and tokenizer before it can authorize replay or new claims.

| Subidentity | Exact fields that must be retained/reproducible |
| --- | --- |
| Tokenizer fingerprint v1 | Tokenizer revision; `TOKENIZER_IMPLEMENTATION_REVISION`; vocabulary artifact name; vocabulary size; max tokens; query/passage prefixes; ordered vocabulary, `tokenizer.json`, `tokenizer_config.json`, `special_tokens_map.json` artifact name/length/SHA-256 records |
| Chunking fingerprint v1 | Tokenizer fingerprint; text-normalization, base chunker and document chunker revisions; overlap content tokens; input construction, heading-context and structural-separator revisions |
| Embedding compatibility v1 | Chunking fingerprint; model repository/immutable revision; manifest version/SHA-256; sole ONNX graph name/length/SHA-256; quantization derived by the existing filename rule; pooling revision; output-normalization revision; dimensions; runtime compatibility |

The descriptor retains derivation inputs, not redundant fingerprint columns or
artifact bytes. Derived quantization/fingerprints are recomputed. A descriptor
hash agreeing with an ID proves internal consistency; independent local artifact
verification establishes which configuration the trusted process actually used.

## What can safely be reconstructed

Current authorization and observation tuples, raw extraction rows, typed
locations in supported payloads, vector values and structural counts are
reconstructible now, subject to validation. A SHA-256 output is not reversible.
Complete revision/chunk/compatibility preimages, old native path, full warning
and metadata lists, expected final count, historical validator decision and
interrupted-claim intent cannot be recovered from migration 5 alone.

With the proposed evidence, a trusted adapter can reconstruct v1 identities by
deterministic normalization, metadata decoding and planner/tokenizer replay.
It can reconstruct a **validated read receipt**, not repeat or prove historical
inference. Recomputed IDs, exact row fingerprints, vector checksums and counts
are consistency checks. Source-to-extraction fidelity still depends on the
original authorized-read/extractor/parent boundary; no digest supplies that
missing proof. Missing implementations/assets, unknown versions, budget failure,
incomplete provenance or mismatched rows cause typed rejection/limited coverage,
never a fabricated receipt or silent exact-success subset.

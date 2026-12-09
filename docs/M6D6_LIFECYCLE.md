# M6.D.6 semantic lifecycle and durable evidence architecture

M6.D.6.A provides private synthetic lifecycle probes. M6.D.6.B is this audit and
design, dated 2026-12-09. **Migration 6 is proposed, not implemented.** No runtime,
inference, production persistence, automatic indexing or frontend API is enabled.
The [field-level evidence matrix](M6D6_EVIDENCE_AUDIT.md) is part of this contract.

## Existing D.6.A behavior and acceptance gap

semantic_lifecycle::invalidate uses D.4's bounded BEGIN IMMEDIATE guard to
advance the database-owned per-file semantic generation and optionally delete
sets. Overflow, cancellation, resource/SQL errors roll back both operations.
Retry advances again; logical row deletion is idempotent. invalidate_root
does this for at most 20,000 current memberships, atomically rolling back on a
later failure. Its caller-order requirement is insufficient as an integration
boundary: root/metadata/content changes must share the invalidation transaction.

D.5 independently joins enabled membership, current discovery session, matching
file metadata, current content claim/completed source, compatibility and semantic
generation in one snapshot. It additionally requires the live D.4 receipt.
D.6.A recovery checks basic row shapes and ordinals, then deliberately returns
RejectedUnverifiable. It cannot distinguish a complete valid prefix from lost
trailing chunks or recreate the missing receipt from hashes. The probe does not
decode all vectors or establish extraction fidelity.

Migration 5 cannot durably represent complete publication and invalidation
evidence safely by itself. Preserve it byte-for-byte. The additive design below
keeps its vector/content rows and adds only evidence and lifecycle authority.

## Proposed migration 6: exact schema

The following DDL is a specification in documentation, **not an executable
migration file**. Four sidecar tables suffice. Existing tables, indexes, FTS5
objects, migration functions and historical rows are not rewritten. INTEGER
ranges below use SQLite's signed 64-bit limit; every increment must also use a
checked upper-bound predicate. Receipt v1 pins revision/chunk/fingerprint/
compatibility schemas 1 and vector schema 1; these version namespaces are distinct.

~~~sql
CREATE TABLE semantic_control(
    id INTEGER PRIMARY KEY CHECK(id=1),
    generation_high_water INTEGER NOT NULL
        CHECK(typeof(generation_high_water)='integer'
          AND generation_high_water>=0),
    policy_epoch INTEGER NOT NULL
        CHECK(typeof(policy_epoch)='integer' AND policy_epoch>=0),
    compatibility_identity TEXT,
    descriptor_version INTEGER,
    descriptor BLOB,
    CHECK(
      (compatibility_identity IS NULL AND descriptor_version IS NULL
        AND descriptor IS NULL)
      OR
      (typeof(compatibility_identity)='text'
        AND length(compatibility_identity)=64
        AND length(CAST(compatibility_identity AS BLOB))=64
        AND compatibility_identity NOT GLOB '*[^0-9a-f]*'
        AND typeof(descriptor_version)='integer' AND descriptor_version=1
        AND typeof(descriptor)='blob' AND length(descriptor) BETWEEN 1 AND 65536)
    )
);
CREATE TABLE semantic_file_state(
    file_id INTEGER PRIMARY KEY
        REFERENCES semantic_generations(file_id) ON DELETE CASCADE,
    phase TEXT NOT NULL CHECK(phase IN ('invalidated','claimed','published')),
    invalidated_through INTEGER NOT NULL
        CHECK(typeof(invalidated_through)='integer' AND invalidated_through>=0),
    policy_epoch INTEGER NOT NULL
        CHECK(typeof(policy_epoch)='integer' AND policy_epoch>=0)
);
CREATE INDEX semantic_file_state_recovery
    ON semantic_file_state(phase,file_id);
CREATE TABLE semantic_receipts(
    set_id INTEGER PRIMARY KEY REFERENCES embedding_sets(id) ON DELETE CASCADE,
    receipt_version INTEGER NOT NULL
        CHECK(typeof(receipt_version)='integer' AND receipt_version=1),
    policy_epoch INTEGER NOT NULL
        CHECK(typeof(policy_epoch)='integer' AND policy_epoch>=0),
    document_revision_id BLOB NOT NULL
        CHECK(typeof(document_revision_id)='blob'
          AND length(document_revision_id)=32
          AND document_revision_id<>zeroblob(32)),
    native_path_digest BLOB NOT NULL
        CHECK(typeof(native_path_digest)='blob' AND length(native_path_digest)=32),
    extraction_rows_digest BLOB NOT NULL
        CHECK(typeof(extraction_rows_digest)='blob'
          AND length(extraction_rows_digest)=32),
    expected_chunks INTEGER NOT NULL
        CHECK(typeof(expected_chunks)='integer' AND expected_chunks BETWEEN 1 AND 1024),
    revision_evidence BLOB NOT NULL
        CHECK(typeof(revision_evidence)='blob'
          AND length(revision_evidence) BETWEEN 1 AND 2097152)
);
CREATE TABLE semantic_chunk_evidence(
    chunk_row_id INTEGER PRIMARY KEY
        REFERENCES embedding_chunks(id) ON DELETE CASCADE,
    chunk_id BLOB NOT NULL
        CHECK(typeof(chunk_id)='blob' AND length(chunk_id)=32
          AND chunk_id<>zeroblob(32)),
    input_sha256 BLOB NOT NULL
        CHECK(typeof(input_sha256)='blob' AND length(input_sha256)=32),
    vector_sha256 BLOB NOT NULL
        CHECK(typeof(vector_sha256)='blob' AND length(vector_sha256)=32)
);
CREATE TRIGGER semantic_control_monotonic BEFORE UPDATE ON semantic_control
WHEN new.id<>old.id
  OR new.generation_high_water<old.generation_high_water
  OR new.policy_epoch<old.policy_epoch
  OR ((new.compatibility_identity IS NOT old.compatibility_identity
       OR new.descriptor_version IS NOT old.descriptor_version
       OR new.descriptor IS NOT old.descriptor)
      AND new.policy_epoch<=old.policy_epoch)
BEGIN SELECT RAISE(ABORT,'semantic control must advance'); END;
CREATE TRIGGER semantic_control_no_delete BEFORE DELETE ON semantic_control
BEGIN SELECT RAISE(ABORT,'semantic control must survive'); END;
~~~

The control row is initialized in the migration transaction with
generation_high_water=COALESCE(MAX(semantic_generations.generation),0),
policy_epoch=0 and all descriptor columns NULL. For every existing generation
row, insert a file-state row with phase invalidated, watermark equal to its
current generation, and epoch 0. Insert **no receipts or chunk evidence**. This
is a new conservative cutover barrier, not a claim about an earlier invalidation.
Validate foreign keys and existing generation types/ranges before initialization;
inconsistent legacy data causes a structured migration failure, not guessed repair.

No additional secondary indexes are proposed. Receipt/chunk primary keys cover
evidence joins; existing (set_id,ordinal), membership, session and compatibility
indexes cover candidates and cascades. The recovery index supports bounded
keyset scanning of claimed files. No duplicate text, vector, path, artifact or
FTS index is introduced. The control-row trigger prevents accidental rollback
of barriers; it does not protect against privileged arbitrary SQL.

These four lifetimes need separate sidecars because historical set/chunk tables
stay unchanged: control survives deletion, file state survives publication
replacement, receipt follows a set, and chunk evidence follows one vector.
One large receipt blob could reduce table count but would lose per-vector FK
attachment/shape checks. No compatibility-history registry is needed: only the
current policy is eligible; older descriptors are not needed to revive stale
sets. No active-set pointer, duplicate source tuple, durable claim payload or
append-only event journal is proposed.

### Justification for every new persisted field

| Table / field | Purpose; why existing evidence is insufficient |
| --- | --- |
| control id | Enforces exactly one possible policy/allocation row; startup rejects an absent row |
| generation_high_water | Nonreused database-wide semantic generation allocator. Per-file counters disappear on file deletion, allowing ID/generation reuse otherwise |
| control policy_epoch | Atomic configuration/revocation barrier, including A→B→A. Also permits constant-size conservative invalidation when root fan-out exceeds bounds |
| compatibility_identity | Authoritative current allowed identity; NULL explicitly denies semantic claims/reads |
| descriptor_version | Selects a strict decoder; unknown versions cannot fall back to current defaults |
| descriptor | Missing compatibility preimage, once per active policy; no model/tokenizer asset bytes |
| state file_id | Links lifecycle authority to the existing per-file generation and its deletion cascade |
| phase | Distinguishes interrupted claims from committed publications and invalidations |
| invalidated_through | Durable rejection of all claims at or below a barrier, independent of retained rows |
| state policy_epoch | Captures the policy under which the current claim/state was issued; old work cannot adopt a restored configuration |
| receipt set_id | One-to-one receipt for the existing publication, deleted with that set |
| receipt_version | Pins the evidence layout, digest domains, provenance codec and identity schemas; separate from vector encoding version |
| receipt policy_epoch | Binds this particular publication to its authorization/configuration era |
| document_revision_id | Missing trusted completed revision commitment; compare independent deterministic recomputation |
| native_path_digest | Binds exact native identity without another sensitive path copy. Cannot recover the old path; a mismatch rejects |
| extraction_rows_digest | Replaces the process-local exact extraction-row copy with a fingerprint of the raw authoritative row transcript |
| expected_chunks | Independently validated final cardinality; detects deleted suffixes and distinguishes completeness from observed count |
| revision_evidence | Missing non-body-text revision preimage and original segment kinds/metadata order, defined below |
| chunk chunk_row_id | Attaches one evidence record to each stored vector; SQLite row ID is not deterministic chunk identity |
| chunk_id | Missing deterministic completed chunk commitment, checked by replay |
| input_sha256 | Commits to C.6's complete heading+body input, not merely its body or ordinal |
| vector_sha256 | Binds validated vector bytes to this receipt's chunk/input; catches valid-shaped vector substitution and bit changes |

The receipt reuses set source/extraction digests, validator and compatibility
labels, source tuple, generation and vector metadata. Chunk ordinal, body digest
and typed provenance remain in embedding_chunks; none is copied to sidecars.
Request/session markers, publication timestamps, source bytes, full chunk
text/token arrays, serialized claims, job logs and redundant derived hashes
are unnecessary for recovery and are not persisted.

## Versioned receipt and typed evidence encoding

The logical DurableSemanticReceiptV1 is the join of one receipt, one set,
exactly expected_chunks chunks and their evidence, current control/file-state
rows and authoritative content. It is not an arbitrary deserializable authority.
The trusted adapter can mint it only after source/request/extraction validation,
complete planning and final C.6 result validation. Synthetic fixture receipts
remain a separate test authority and cannot be upgraded by filling defaults.

All new binary evidence uses the existing identity encoder's framing: magic
RecallDesk.Identity followed by a NUL byte, big-endian u16 schema, then fields
with big-endian u16 tag, little-endian u64 byte length and exact payload.
As in CanonicalEncoder::new, tag 0 contains the domain. Integers are fixed-width
little-endian; enums and booleans are u8; strings are exact UTF-8; optional values
have explicit presence; lists carry a u64 count and ordered repeated records.
Schema is 1 for the following distinct domains. Reject missing, duplicate
nonrepeated, unknown/out-of-order tags, invalid enum values/widths/UTF-8, excessive
nesting/counts, inconsistent lengths, overflow and trailing bytes. No JSON
serialization order or Rust debug representation participates in a new digest.

| Domain | Exact top-level tags and fields |
| --- | --- |
| semantic-native-path | 1: exact existing tagged native path BLOB (including platform/version); SHA-256 of this record is native_path_digest |
| semantic-content-rows | 1: source parser label; 2: source state string; 3: exact warning-summary string; 4: segment count u64; 5 repeated: segment records (ordinal u64, raw UTF-8 text, location kind string, location version u16, exact location BLOB). SHA-256 is extraction_rows_digest |
| semantic-revision-evidence | 1: extraction revision label; 2: original extraction header using identity.rs's v1 layout; 3: segment count u64; 4 repeated: original SegmentKind u8 in ordinal order; 5: ordered warning list; 6: ordered document-part list; 7: ordered worksheet list; 8: ordered slide list |
| semantic-extraction-transcript | 1: extraction header; 2: segment count u64; 3 repeated: existing canonical extraction-segment records (ordinal, kind, typed location, LF+NFC text); 4/5/6/7: ordered warning/part/worksheet/slide lists. SHA-256 defines new-receipt extraction_content_digest |
| semantic-chunk-provenance | 1: span count u64; 2 repeated: span references (extraction segment ordinal u32, raw-segment scalar start/end u64); 3: context count u64; 4 repeated: context references (segment ordinal u32, heading level u8, content-token count u64); 5: heading-context-elided bool; 6: structural-separator count u64 |
| semantic-compatibility-descriptor | 1: tokenizer record; 2: chunking record; 3: embedding record, with preimage fields in the audit's compatibility matrix and exact layouts below |

For each revision/transcript metadata list use one nested list record with
tag 1 count u64 and tag 2 repeated canonical records from the corresponding
existing identity encoder (warning, document-part, worksheet, slide), preserving
order, option presence and every field listed in the audit. Their wrapper domains
are semantic-warnings, semantic-document-parts, semantic-worksheets and
semantic-slides, respectively, schema 1. Nested new segment,
span-reference and context-reference records use respective domains
semantic-content-row, semantic-span-reference and semantic-context-reference,
schema 1, with their fields numbered consecutively from 1. Completed/no failure is mandatory;
planning completion is established by replay. Source tuple/digest comes from
the set, normalization from descriptor; they are not copied into revision evidence.

The compatibility descriptor's tokenizer record retains the vocabulary artifact
name first, then the tokenizer-fingerprint preimage fields in identity.rs order:
tags 1..8 are vocabulary name, revision, implementation revision, vocabulary size
u32, max tokens u64, query prefix, passage prefix, artifact-list record. The
artifact list uses domain semantic-tokenizer-assets, tag 1 count u64 and tag 2
repeated records (domain semantic-tokenizer-artifact, tags 1/2/3: name, length u64,
SHA-256), schema 1. The four assets retain the existing fixed order. Chunking record retains its three revision strings,
overlap u64 and three input-construction strings in identity.rs order; tokenizer
fingerprint is derived. Embedding record retains repository, immutable revision,
manifest version u32/SHA-256, graph name/length u64/SHA-256, pooling revision,
output normalization, dimension u64 and runtime compatibility. Chunking
fingerprint and graph quantization are derived. Use respective new domains
semantic-tokenizer-descriptor, semantic-chunking-descriptor and
semantic-embedding-descriptor, schema 1, with sequential field tags.
These records provide all preimage inputs without storing a model manifest twice.

vector_sha256 is SHA-256 of the exact 1536 stored wire bytes. input_sha256 is
the existing C.6 SHA-256 of complete UTF-8 input. text_digest is SHA-256 of exact
replayed UTF-8 body. These existing-input hashes are deliberately not reframed.
Revision and chunk IDs retain identity.rs's current domains/preimages exactly.

Receipt v1 identifies the new semantic provenance codec. Its payload occupies
embedding_chunks.location_data; location_version stays 1 as migration 5
requires. location_kind is the typed kind of the first contributing span.
This is a different explicit domain from extractor index-location JSON and old
opaque synthetic bytes. Dispatch requires the v1 receipt; a version-1 column
alone never selects or upgrades a codec. Historical FTS/content JSON is unchanged.

Decode referenced content locations with the existing known index-location
decoder, then apply full structural validation. Validate all 15 SourceLocation
variants: line number/byte bounds; line-range and byte-range ordering; page,
paragraph and heading coordinates/levels; table row/cell/paragraph and ancestor
tuples; document-part ID/location; worksheet ID/row/column/value kind/role;
slide/shape/frame/table/cell/paragraph/ancestor/title kind/content role; named
section/sheet, cell and legacy slide. Preserve each variant's own numbering
convention. Check shared part/sheet/slide ID and metadata equality against the
complete original ordered tables; existing decoder checks alone do not prove
extraction completeness or all coordinate semantics.

Resolve span references by original **ordinal**, never by nonunique location or
text. Check scalar ranges against their exact raw segment and conservative
normalization mapping. Resolve heading text by replay from referenced heading
segments; compare level, order, token count and location. Repeated overlap spans
are permitted; silent deduplication is not. The trusted planner adapter must
retain origin ordinals through planning; current SourceSpan contains only
location/range, so selecting a plausible matching segment is forbidden.
Empty span lists, dangling references, wrong discriminators, fabricated separator
locations, unsupported mappings and provenance exceeding 16 KiB reject the set.

## Reconstruction and completeness algorithm

1. Establish one read snapshot with dirty reads disabled. Require a non-NULL,
   independently verified control descriptor. Recompute tokenizer, chunking and
   compatibility identities and compare the canonical lowercase 64-hex ID to
   active policy and set. Do not fetch assets/models during recovery.
2. Join existing D.5 authorization/source predicates **before candidate limits**.
   Additionally require receipt v1, state published, and
   set.source_claim_generation = semantic_generations.generation >
   invalidated_through. File-state, receipt and control policy epochs must agree.
   The generation must not exceed control's high-water mark. Missing sidecars
   cannot be bypassed by a process-local receipt.
   Audit otherwise-current candidates with outer evidence joins (or an equivalent
   bounded completeness check); an inner join must not silently hide a missing
   receipt. Report legacy/unverifiable exclusions as limited coverage or an
   evidence error. Disabled policy is explicit unavailable state, not exact
   empty search success.
3. Check every persisted type/range, source tuple and exact native-path digest.
   Hash bounded authoritative content rows and compare extraction_rows_digest.
   Decode revision evidence and typed locations, check segment counts/kinds,
   ordered metadata/references and validator-policy support. Recompute extraction
   transcript digest and **v1 document revision** independently; compare both.
4. Replay normalization/planning/tokenization with retained v1 implementations
   and verified local assets. No inference or source read is needed. Require
   Completed/no failure, correct summary, nonempty final plan, and emitted count
   equal to expected_chunks. Recompute each fingerprint, ordinal, chunk ID,
   body digest, provenance, complete input/tokens and input digest. Compare
   every stored field, including exact canonical provenance bytes.
5. Require one chunk and one chunk-evidence row per ordinal, total count
   expected_chunks, min 0, max expected-1, unique deterministic chunk IDs
   within the set, no missing/extra ordinals or sidecars. Inspect **all** chunks
   even for K=1. Decode every vector through D.3 and compare its byte digest.
6. Return a private validated **read** receipt scoped to that snapshot's source,
   generation, policy and evidence. It cannot authorize publication. Search must
   validate in its own snapshot or recheck the entire evidence binding there;
   an unversioned cross-snapshot receipt cache is insufficient.

Hash consistency is not independent extraction-fidelity validation. Decoder,
validator-policy support, authoritative joins, artifact verification and replay
are independent checks required in addition to matching hashes. Unknown codecs,
unsupported historical implementations or unavailable tokenizer assets leave
records ineligible with a typed reason, not repaired identities. A known
invalidated/stale set is excluded; an otherwise current malformed/unverifiable
candidate yields an evidence error or explicit limited coverage, preserving
D.5's refusal to return an apparently exact subset.

## Database-owned state and transaction lifecycle

The database is the sole allocator. In one write transaction increment control's
high-water mark with WHERE generation_high_water<9223372036854775807, read the
result, and set the affected file's semantic generation to that value. Allocate
separately for each file when needed. Never reset/recycle counters, even after
purge or failed publication. The existing per-file monotonic trigger still
applies. New tracked files get a database-allocated generation, not a reset value.
Version-5 publication/claim writers must not run against a version-6 database;
all allocation must use this authority once the upgrade commits.
The singleton survives file/root deletion, preventing delete/recreate ABA even
if SQLite reuses file IDs. Claims are private capabilities scoped to the owning
database instance; bare numbers are not accepted from callers or other databases.

Cross-table requirements below are **service transaction predicates**, not
claims that SQL CHECK constraints enforce them. Foreign keys/types/local shapes
are SQL-enforced; replay, aggregate bounds, generation/watermark agreement,
complete cardinality and state transitions are checked by the database-owned
service before commit and independently on read. Unsupported direct SQL writes
are outside this boundary. For invalidated state require watermark=generation;
for claimed/published require 0<=watermark<generation; in all phases require
generation<=high-water and state epoch<=control epoch. Equal epoch is mandatory
for any new claim/publication or eligible read. Published state must have exactly
one matching complete set/receipt; claimed state may retain only older sets.

| Operation | One bounded BEGIN IMMEDIATE transaction and visibility rule |
| --- | --- |
| Claim allocation | Verify validated input snapshot still matches file/root/session/content, policy and captured generation (including absence). Allocate fresh global generation; create/advance semantic_generations; set phase claimed, retain watermark, capture policy epoch. Commit before returning opaque claim |
| Preparation | Outside write transaction, retain admitted immutable evidence/vectors and leases. Perform adapter validation/replay/hashing/encoding. Write no provisional rows |
| Publication | Recheck private claim, current generation, claimed phase, watermark<generation, policy epoch/config, native/source/content authorization and captured authority versions. Enforce 20,000 retained vectors. Delete previous sets; insert set, receipt, all chunks/evidence; validate expected counts/continuity/IDs; change phase to published; commit everything together |
| File/content invalidation | Allocate fresh generation; set watermark to that generation and phase invalidated; delete semantic sets/evidence; perform authoritative mutation in this same transaction |
| Root authorization transition | Collect old affected memberships, advance each file/barrier and delete sets; change root/memberships/session authority before same commit. Disable, revoke and restoration all invalidate; overlapping roots conservatively invalidate shared files too |
| Policy/compatibility change | Validate new descriptor outside SQL; increment policy_epoch and install descriptor/identity (or NULL to deny) atomically. Older receipts/pending claims become ineligible without scanning files. A→B→A advances twice; same descriptor may also advance for explicit invalidation |
| Cleanup | Delete only owned derived semantic rows in bounded transactions; preserve watermarks/high-water/policy. Before removing a set still referenced by published state, invalidate that file in the same transaction so no published-without-receipt state remains. No selected-root filesystem cleanup. Stale rows can await cleanup without eligibility |

Claim allocation deliberately preserves D.4's fail-closed availability choice:
advancing a claim makes the previous complete generation ineligible, even though
its bytes survive until replacement. Publication rollback restores previous
rows, but never rolls back separately committed allocation or revives an older
set. No active/pending dual-generation fallback is introduced.

Hashing/replay occurs outside the write lock in a pinned read snapshot. Recheck
its captured semantic generation and policy epoch when claiming/publishing.
This is safe only after **every** supported source/content/authorization
mutation advances a barrier in its own transaction, including replacements
that reuse observation/size/timestamp/parser values. D.6.C must not enable this
optimistic binding before that wiring exists. Keep bounded snapshot values for
final native/source comparisons; the persisted path hash is for reopen, not a
replacement for native identity checks. Database-controlled mutations must not
publish caller assertions as validated evidence.

Keep the existing 250 ms cooperative write budget, 1,000,000 VM steps, zero busy
wait for laboratory connections and checks between rows. Last cancellation
check precedes commit; once COMMIT starts its outcome wins. Rollback and commit
finish without interruption hooks. Busy/limit/SQL/overflow failures report
typed errors with no partial success. No inference, tokenizer work, source reads
or user callbacks under the write lock.

Root fan-out is bounded at 20,000 files and can hit time/VM budgets sooner.
Do not split an authorization change into separately visible partial
invalidations. A conservative fallback is one atomic **policy-epoch advance**
plus the root change, invalidating all semantic work while preserving the same
descriptor. It needs no membership fan-out; bounded cleanup follows. If a bounded
operation or checked counter cannot commit, roll back and report failure; never
report successful revocation with a live stale publication.

### Interrupted claims, recovery and retry

After acquiring the normal exclusive database-owner lock, before accepting new
semantic work, scan phase=claimed in bounded keyset batches. Each committed
recovery transaction allocates fresh generations, sets watermark/phase to
invalidated, and removes old sets for those files. A crash during recovery rolls
back that batch; committed batches remain invalidated. New work is not admitted
until recovery completes. No receipt can be minted from a pending claim,
provisional vectors or a counter alone. Clean published rows are read-validated;
invalid/missing/legacy evidence is rejected and eligible only after new authorized
work, with derived-row cleanup kept separate.

Before successful publication, retry the **same in-process claim** after
Busy/rollback/cancellation with a fresh cancellation token only while generation,
phase, policy and input remain current. On successful commit or ambiguous
acknowledgement, inspect current state/receipt: same published claim returns
AlreadyPublished without asserting equality with a different retry payload.
Missing/current inconsistency fails closed. A newer allocation or invalidation
makes the old claim stale. After restart, abandon interrupted claims and
reacquire/revalidate/recompute through authorized work; do not resume serialized
capabilities. Retrying logical invalidation can advance again; it remains
idempotent with respect to row absence. No automatic inference/reindex loop is
authorized by this design.

## Integration plan and historical compatibility

| Boundary | Required D.6.C integration |
| --- | --- |
| Initialization / migration dispatch | Preserve migrations 1–5; accept version 6 only after transactional creation, validation, schema_migrations(6,applied_ms) and user_version=6 commit. Fresh DB runs historical sequence then 6; reopen idempotent; future versions reject. Update current-version validation only during implementation |
| Discovery database.rs::write_batch | Invalidate within existing batch transaction before size/mtime/native-identity or membership-session replacement. A new session changes receipt authority even when metadata matches. Untouched membership need not invalidate. Failed/partial scans do not infer deletion |
| Sessions / source authorization | Any transition making a source ineligible invalidates in same transaction. Partial discovery can authorize an actually observed file; extraction must be complete. Session recovery/deletion participates |
| Roots update_root/remove_root; membership deletion/recreation | Replace separate invalidation calls with shared transaction helper; invalidate before cascades erase affected membership list. Restoration is a new barrier. Handle no-op options and policy changes explicitly |
| purge_unreferenced; supported file deletion | Invalidate before deletion where needed, cascade evidence, preserve global high-water. Recreated IDs reject old capabilities. No new missing-file reconciliation |
| Content claim_synthetic_content | Content-claim advance and semantic invalidation share existing transaction; content and semantic generations remain distinct namespaces |
| publish_synthetic_content; replacement helpers; delete_synthetic_content | Always invalidate in content/FTS transaction, including same-observation replacement. Rollback preserves content/FTS/semantic state together. New complete source permits a separately allocated semantic claim |
| App extraction/planner adapter | Validate request/source/extraction, retain original kinds/header/ordered metadata/origin ordinals; verify C.6 revision/chunks/input bindings, response correlation and D.3 values; give database a sealed bounded receipt capability |
| Compatibility policy | Install only independently verified descriptor, never frontend ID/config assertions. Epoch invalidates configuration changes/restoration; parser/validation-policy changes must use the same barrier even if embedding compatibility ID stays equal |
| Search / reconstruction | Snapshot validation above, typed LastObserved/limited results. No source opening, claim allocation or inference in search; no live-receipt bypass for legacy rows |

Keep the database independent: app owns trusted planning/replay, extractor owns
typed extraction validation, database owns authoritative rows, allocation, final
predicates and transactions. Use narrowly scoped internal snapshot/capability
interfaces, avoiding a database→app/extractor/inference dependency cycle, public
raw receipt constructors, arbitrary SQL and frontend paths. Replay results bind
captured authority versions and are rechecked by the database. A stored validator
string alone cannot substitute for the adapter.

Existing migration-5 records get no invented revision/chunk IDs, counts, parser
defaults, current descriptor or historical validation decisions. They stay
ineligible even if structural checks pass or a live fixture receipt exists.
Retain temporarily as explicitly unverifiable derived data or delete only their
semantic rows in bounded cleanup; preserve discovery/content/FTS. Reindex is an
explicit authorized operation through normal source/extraction/planning/inference
boundaries, creating fresh evidence. Unavailable authorization/assets or changed
bytes leave rows ineligible with a reason. Never repair a receipt from digest
agreement. No automatic source reads/reindexing on upgrade/recovery.

## Trust, storage, privacy and resource implications

Durable means enough committed evidence for a supported reopen; today's
personal database and SQLite temporary work stay in memory. Only disposable
owned synthetic fixtures may exercise disk close/reopen/crash tests. This design
does not activate production writes, alter storage/WAL configuration, download
assets, execute inference or add desktop screens. Future persistence still needs
private ManagedStorage provisioning, explicit milestone enablement and protected
DB/WAL/SHM/staging.

Durable consistency is **not cryptographic authenticity against hostile database
modification**. An attacker editing SQLite can replace vectors, receipts,
descriptors and hashes coherently, or roll back the whole DB and its barriers.
Hashes detect inconsistent data under a trusted writer; they are not signatures
or MACs. Foreign keys, application ID, private Rust objects and generation checks
do not authenticate historical extraction/inference. No secret, external rollback
anchor or authenticated log is proposed. Whole-DB rollback and noncooperating SQL
writers are outside the guarantee. Source fidelity still depends on the original
authorized-read/extractor/contained-parent trust chain and separate production
gates, never source digest agreement alone.

Retain at most one current complete compatible set per file after publication;
no partial job journal, source bytes, extra text copy or token arrays. Raw text
remains in existing content rows/FTS; body/heading text and tokens are transient
replay products. A path digest reduces duplication but is not anonymous;
metadata/hashes/embeddings can reveal information. Revision v1 requires exact
warning messages, names and package labels: admit only within the protected,
bounded local receipt. Lists may repeat content-location metadata because their
original global order/unreferenced members cannot be recovered from snapshots;
this is necessary v1 preimage evidence, not another body-text store. If privacy
or budgets prevent retaining exact evidence, reject rather than redact into v1.

Semantic deletion cascades receipt/chunk sidecars; content deletion/authorization
change invalidates vectors atomically. Only small per-surviving-file barriers and
the singleton allocation/policy persist as tombstones; no unbounded event/reason
history. Logical SQL deletion is not forensic erasure of pages, journals, WAL,
backups or storage-device remnants.

Fixed new chunk evidence is three digests (96 bytes) plus integer key/SQLite
overhead: 1,920,000 digest bytes at 20,000 vectors. Receipt digests/counts/keys,
metadata, indexes/pages and descriptor add to the existing 30,720,000 vector
bytes. Measure DB/WAL/page/CPU costs in D.6.C; no new latency/RSS claim here.

Keep D.4's aggregate 2 MiB receipt/result admission, 1–1024 chunks, 32 MiB source,
4096 extraction rows, 16 KiB per chunk provenance, 64 KiB native path and bounded
labels. Charge new evidence/replay structures to admission and existing shared
ledger; tighter limits win, so some documents below 1024 chunks will reject.
SQL per-field ceilings do not authorize multiplying them past aggregate budgets.
Charge the ≤64 KiB descriptor once per operation while borrowed. Replay honors
C.5/C.6's 1 MiB raw/normalized text, tokenizer attempts/work, metadata/workspace and
retained-result ceilings. No all-document token matrix or increased limits to
make recovery pass. Keep D.5's 20,000-vector scan, K≤100, evidence/memory/work/
cancellation limits and explicitly charge reconstruction work. Prior D.5 timings
exclude replay and do not establish durable-search performance.

## Acceptance tests required for D.6.C

These are planned tests, **not executed evidence** for this architecture task.
Documentation verification checked local audit/lifecycle links and diff whitespace.
The proposed SQL was syntax/shape checked in a disposable in-memory SQLite
connection: four tables, one index and two triggers; eight malformed control/
rollback cases rejected. This wrote no database or migration file and is not
migration, lifecycle or backend acceptance evidence.

| Area | Required cases and assertions |
| --- | --- |
| Historical migration | Versions 1–5/fresh upgrade through 6; repeated reopen; preserve discovery/content/FTS and historical migration records; migration-5 SQL unchanged; legacy sets ineligible, zero invented receipts; future/foreign versions reject |
| Migration rollback | Object collision, malformed legacy generation/FK state, SQL/page limit, injection before version commit roll back all tables/state/version rows; retry succeeds |
| SQL shapes | Wrong storage classes, half/NULL descriptor, invalid version/length/hex, negative/overflow values, orphan sidecars, missing singleton, control rollback; distinguish SQL constraints from service predicates |
| Durable positive case | Owned on-disk publication, close all objects, reopen with no live receipt; TXT/PDF/DOCX/XLSX/PPTX identities/provenance/counts/results match; no source reread or inference |
| Completeness | Missing first/middle/last chunk, contiguous deleted suffix, wrong expected count, empty/gapped/duplicate/reordered/extra rows, missing/misattached evidence and duplicate chunk IDs reject, including K=1 |
| Revision/preimage mutation | Mutate every audit field: option presence, segment kind/order, raw text with same normalized form, revision/parser/encoding/PDF counts, warnings/order, unreferenced part/sheet/slide metadata, timestamps/native blob and source/extraction digest; mismatches reject |
| Typed provenance | All variants, duplicate locations with distinct origin ordinals, invalid scalar bounds/roles/ancestry/IDs/metadata/discriminator, heading elision, repeated overlap and separators; unknown tags/versions/trailing/oversized/deep payloads reject |
| Compatibility | Verified descriptor reproduces identities; mutate each artifact/config field; missing assets/old code reject without network; A→B→A cannot revive old work |
| Vector/binding corruption | D.3 length/nonfinite/zero/norm/encoding cases; substitute valid unit vector, swap vectors, mismatched input/body digest/chunk ID reject; nonzero/unique response markers validated before discard |
| Publication atomicity | Failure after set/receipt, each chunk/evidence, phase update and before/during commit restores prior rows; allocation stays advanced; no partial visibility; cancellation/ambiguous acknowledgement/AlreadyPublished behavior |
| Event atomicity | Discovery/session, same-observation content replacement/deletion/claim, root disable/remove/restore, membership remove/recreate, overlapping roots, purge/reused file ID; inject failure on both sides and verify authority/barrier/content/FTS rollback together |
| Concurrency | Separate SQLite connections: claim/publish versus invalidate/authority change in both orders; stale publisher cannot commit; Busy; old pinned snapshot sees complete old set, next snapshot rejects/sees complete new set; no dirty reads or stale cached receipt bypass |
| Crash/recovery | Terminate owned fixture subprocess before/after claim, midway publication, before/after commit and during recovery batch; pending claims abandoned, older rows never revive, repeated recovery safe |
| Limits | Per-file/global/epoch boundary values; high-water survives deletion/reused IDs; >20,000-root/VM/deadline exhaustion uses atomic epoch fallback or rollback; no partial authority success |
| Privacy/regression | No stored extra source/body/heading/token copies; bounded malformed decoding/cancellation/replay/ledger cleanup; measure evidence/DB/WAL overhead; metadata/FTS/native authorization/fixture isolation pass; mocked frontend tests are separate evidence |

## D.6.C readiness

**Ready for D.6.C implementation and independent review in synthetic scope.**
The evidence gap, four-table schema, replay contract, legacy policy and atomic
integration boundaries are specified. D.6.C must implement the migration,
trusted typed adapter/decoders, event wiring and tests together before claiming
restart reconstruction or D.6 acceptance. Do not enable optimistic binding before
mutation barriers are complete. D.6 and M6.D.7 remain blocked until those checks
pass; production persistence and actual inference integration retain separate
authorization/trust gates.

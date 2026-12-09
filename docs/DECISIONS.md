# Architecture decisions

## Foundation

Use Tauri 2 with a React/TypeScript frontend and a stable Rust workspace. Keep native services in Rust and UI in the frontend. npm and Cargo lockfiles support reproducibility. No native discovery commands are exposed to the UI yet. The application uses a restrictive content security policy and limited Tauri permissions.

SQLite is used by the independent metadata database. ONNX Runtime and the
pinned quantized MiniLM graph are approved only for the contained debug
prototype described in [M6.B.3.E](SEMANTIC_SEARCH.md#m6b3e-initial-embedding-model-selection);
production inference and model bundling remain unapproved.

## Discovery traversal

Use standard-library directory iterators with a capped depth and synchronous callbacks. This avoids a runtime traversal dependency and provides backpressure and bounded open handles; `walkdir` offers convenient traversal and handle limits, but can buffer directory entries when the handle limit is reached. Check metadata without reading content, reject reparse points and offline placeholders, and report errors and exclusions. These checks are not race-free security confinement. See [filesystem discovery](FILESYSTEM_DISCOVERY.md).

## SQLite metadata

Use rusqlite with bundled SQLite, single-writer coordination, WAL and FULL synchronization for the independent metadata store. Store native paths as tagged blobs, not lossy display text. Defer missing-file reconciliation until scanner coverage can be proven. See [database design](DATABASE_DESIGN.md) for tradeoffs and recovery limitations. `rusqlite` and `libsqlite3-sys` report MIT; the newly added fallible iterator and vcpkg crates report MIT or Apache-2.0, and SQLite itself is public domain according to its [copyright notice](https://www.sqlite.org/copyright.html). Include applicable license notices when distributing dependencies; complete redistribution review remains required.

The final review retains these dependencies unchanged. The SQLite build helpers and shared transitive crates report MIT or Apache-2.0 alternatives; slash-separated legacy metadata is interpreted as a dual-license declaration subject to checking actual license files. Retain the applicable copyright/license texts and Apache notices when redistributing source or binaries. Metadata inspection is not a complete legal review, and existing workspace redistribution obligations remain outstanding.

## Filename search

Use B-tree indexes over the authoritative normalized and display filename columns, with a new transactional migration rather than changing M2. Actual bundled SQLite probes confirm FTS5/trigram support, but a shadow table and its synchronization/storage cost are not justified for the initial measured exact/prefix workload. Literal fallback and metadata sorting can scan rows; bound candidate memory and SQLite work and report incomplete coverage. Fuzzy matching uses a small indexed-prefix candidate set and bounded edit distance, always disclosed as heuristic. Use the existing database owner with scoped read snapshots and progress handlers. The `time` crate is used for explicit calendar-date/fixed-offset parsing, avoiding hand-written calendar arithmetic; its license metadata is MIT OR Apache-2.0. See [search design](SEARCH_ENGINE.md).

The M3 final review measured FTS5 trigram retrieval on the same synthetic distribution. Optimized FTS row-ID ordering benefits selective, no-match and broad 100,000-record queries, but the tested full-content variant adds about 65.4 MB and roughly triples 1,000-record update time. Retain the current lower-storage foundation while evaluating external-content alternatives and a complete transactional synchronization contract separately. Use existing filename indexes for substring predicates and a bounded narrow SQL selection for metadata sorting; no new index or migration is added by this review. Preserve historical measurements and disclose candidate/fuzzy limits rather than promising exhaustive ranking.

## Controlled desktop prototype

Use an independent `recalldesk-app` service with one SQLite owner, a four-slot queue and asynchronous replies. Reuse the existing engines rather than duplicating discovery or ranking in React. Prefer a capped in-memory database with `temp_store=MEMORY` over storing personal metadata before managed ACL provisioning exists. Keep native folder authorization entirely in Rust; expose only typed ID-based operations to the local main window. Use request/generation guards, cooperative cancellation and a throttled status snapshot; pause search during scans rather than adding unsafe competing database owners.

Keep synthetic demo and selected-folder modes isolated. Create only owned synthetic fixtures in the development working directory, preserving AppData and other default exclusions. Bundle local Lucide icons and the official Tauri JavaScript API; use Windows-only `rfd` without default features for the native chooser. No shell/filesystem plugin is required. See [desktop design, tests and remaining boundaries](DESKTOP_PROTOTYPE.md). Low-memory build overrides are process-local, not repository/global development restrictions.

## M4.A storage and extraction foundation

Keep permanent metadata persistence and document extraction opt-in and disabled until separate engineering approval. Use `ManagedStorage` for a Windows-first private directory and marker-controlled adoption. A new directory receives a protected DACL or Unix `0700`; existing directories are never recursively repaired or automatically adopted. Future database, WAL, SHM, lock, backup and temporary files must remain inside the verified boundary.

Future extraction will consume internal file and root IDs, never frontend paths. It will use bounded read-only file access, revalidate authorization and metadata and reject links/reparse/offline placeholders. `ResourceBudget` is the common contract, while an isolated parser-worker process remains required for formats where strong crash and memory containment is necessary. These foundations do not implement parsers or activate content indexing.

## M4.B extraction architecture

Use a separate `recalldesk-extractor` crate with no Tauri or UI dependency. Reuse `recalldesk_database::ResourceBudget`; do not duplicate resource limits. Represent sources by internal authorized identities and bounded synthetic bytes, never unrestricted paths.

Use deterministic parser registration and explicit parser versions. Keep real document parsers outside M4.B. Use a versioned bounded IPC frame and a synthetic worker executable for lifecycle testing. Parent scheduling owns deadlines and cancellation. IPC and subprocess separation are not OS sandboxing. The targeted M4.B review implements Windows Job Object resource containment now: kill-on-close, one active process and configurable process/job committed-memory limits. Assignment must succeed before delivery of untrusted bytes. Filesystem/network sandboxing and release executable trust remain production gates. Reserve bounded terminal slots at submission and expose consuming result retrieval; never retain unbounded job or thread history.

The review reuses the existing `windows-sys` 0.61.2 package with JobObjects and synchronous-I/O cancellation features; no new third-party package version is added. Cargo metadata reports MIT OR Apache-2.0 for `windows-sys`, `windows-link`, `serde`, `serde_json` and the test-only `tempfile`. Preserve applicable license texts and notices in redistribution; metadata inspection is not a complete packaged-release license audit.

## M4.C text extraction

Use one bounded decoder and conservative binary detector for trusted plain-text and source-code adapters. Support only UTF-8/BOM and UTF-16 BOM encodings; never guess legacy encodings or silently replace malformed data.

Preserve original line and accurate byte locations. Reuse M4.B IPC, worker validation and resource budgets. Do not add AST parsing, source execution, document rendering or project intelligence.

## M4.D PDF extraction

Use lopdf 0.48.0 as the Rust-native digital-text PDF adapter. It provides bounded stream loading and page text extraction without a Pdfium runtime. Strict signature/loading checks, PDF object/stream budgets and page-level locations remain synthetic-only controls.

Do not add OCR, PDF rendering, JavaScript execution or password cracking. Production activation remains blocked on a complete parser dependency, filesystem/network isolation and persistence review.

## M4.E.1 Office package foundation

Use exactly pinned MIT-licensed zip 9.9.0 with defaults disabled and only Deflate support, plus quick-xml 0.42.0 with defaults disabled. Defer calamine 0.39.0: its spreadsheet/compound-file/encoding layers exceed the shared package scope. Preflight ZIP32 directory structure before library allocation and count actual chunked decompression, including repeated reads. Use borrowed XML events with lexical token preflight, bounded namespace/attribute retention and no DTD, custom entity, XInclude or resource resolution.

Identify transitional DOCX/XLSX/PPTX using package content types, root relationships and expanded main-root names. Reject macros, external relationships and all binary parts under this initial conservative policy. Keep graph metadata internal for future adapters, detect cycles and enforce aggregate relationship count/longest-path limits. Reuse IPC 2 and the Windows-contained worker through a controlled synthetic fixture without registering an Office extractor. See [versions, license obligations, budgets and limitations](OFFICE_EXTRACTION.md).

## M6.B.3.D.4.C reusable inference architecture decision

**Status:** Retain for the test-only prototype; production reuse is not approved.

Retain the contained, serial MiniLM worker with Windows CNG SHA-256 for its
full per-request loaded-module audit. CNG replaces the reusable prototype's
hashing provider only. Every audit still inventories loaded modules, validates
origins and exact file identities/bytes, and performs required Authenticode
checks. Do not cache audit results across requests, sessions or workers.
Keep fresh-worker production v1 unchanged as the fallback.

### Evidence and comparison

The final D.4.B.3 run used the fingerprinted C.3 implementation and fixed
synthetic 8/64/128-token inputs: 9 warmups and 90 measured requests in each of
ordinary and instrumented modes. Each mode used four workers (32/32/32/3
requests), preserving the 32-request recycle limit and producing three
recycles. The [full report and per-profile results](SEMANTIC_SEARCH.md#m6b3d4b3-full-reusable-inference-validation)
and [final bundle](../benchmarks/semantic/results/minilm-reuse-validation-m6b3d4b3-final/)
are authoritative; fingerprint SHA-256 is
`1f477e1e609786c7089638c42259d4e9af99da0f3e5063b3928bf20a772ba0a0`,
summary SHA-256 is
`1dfa9ae935a926864976ba008181e8e7f6ca2a92764d3d3746fb009ba54ceff0`.

| D.4.B.3 measurement | Ordinary | Instrumented |
| --- | ---: | ---: |
| Warm-only aggregate throughput | 8.707 req/s | 8.174 req/s |
| Amortized latency per measured request, including warmups, all launches and cleanup | 214.831 ms | 207.997 ms |
| Amortized throughput | 4.655 req/s | 4.808 req/s |
| Launch-to-ready startup p50 / max | 1,643.361 / 2,981.890 ms | 1,643.668 / 1,731.567 ms |
| Mean staging copy / confirmed cleanup | 37.374 / 55.684 ms | 39.995 / 45.805 ms |
| Parent peak working set / private bytes | 37,490,688 / 27,529,216 B | 38,277,120 / 27,566,080 B |
| Worker peak working set / private bytes | 87,748,608 / 70,799,360 B | 88,629,248 / 71,598,080 B |
| Reservation high-water / final package baseline / after package release | 580,934,470 / 23,766,939 / 0 B | 580,934,470 / 23,766,939 / 0 B |

Warm p50s for 8/64/128 tokens were 99.320/103.975/106.559 ms ordinary
and 101.766/105.577/104.989 ms instrumented. Worst warm p95 was
180.188 ms ordinary and 170.948 ms instrumented. These are warm-only
measurements; the amortized figures separately include the full session startup
and recycle cost. The package was exactly 23,766,939 bytes. CPU busy samples
were 20.18% and 16.53% respectively (system-wide, descriptive only).
Memory samples were taken at request boundaries and may miss transient peaks;
ledger reservations are ceilings, not measured allocations or RSS.

The original fresh-worker D.3 performance run measured p50s of 1,936.1,
2,008.5 and 1,945.5 ms, p95s of 2,202.6, 2,168.9 and 2,050.9 ms for
8/64/128 tokens, and 0.503 requests/s overall. D.4.B.3 warm p50s are about
18–20 times lower, but this is a directional comparison, not a paired
speedup: the runs used different worker builds and lifecycle/latency boundaries.
The D.4.B.3 amortized figures include all reusable launches and cleanup; the
D.3 fresh-worker figures use a different end-to-end request boundary, so neither
comparison is a paired estimate.

The matched C.2/C.3 comparison independently supports the hashing change:
ordinary reusable p50s changed from 653.164/626.207/681.138 ms to
76.708/79.677/75.606 ms; instrumented p50s changed from
442.538/506.849/521.716 ms to 75.806/74.919/75.058 ms. C.2's measured
mean hash phase fell from 358.387 ms to 11.165 ms in C.3, while
Authenticode verification remained. These small matched runs are historical
evidence, not a substitute for the longer D.4.B.3 validation. The C.2 and C.3
bundles remain preserved with their own checksums.

### Decision rationale and trust/lifecycle contract

C.2 retained handles, file identities and stage locks do not prove that no
writable image mapping predates verification. A path or session cache would
therefore turn an unproven artifact-lifetime assumption into skipped checks.
Retain complete verification on every reusable request. CNG reduces the
cost of computing SHA-256 without weakening what is read, compared, signed,
or audited. Parent preparation, worker initialization, fresh-worker auditing,
and production v1 continue using their existing independent verification.

The prototype remains one CPU-only, serial worker/session per authorized
artifact identity, contained by the existing AppContainer and Job Object. It
permits one in-flight request and bounded admission, and recycles at 32
requests or 10 minutes, with a 60-second idle expiry. Existing bounds include
the 128-token/fixed-frame contract, 5-second startup and 1-second request
deadlines, one active worker, and the 256 MiB worker limit. The worker owns
its ORT environment/session and retained leases; the parent owns authorization,
queueing, request identity, cancellation, deadlines and resource reservations.

Retained non-write/delete handles and Windows identities bind the staged model,
directory and authorization state to the session. A fresh worker has a fresh
AppContainer SID; only that worker receives exact model-read authorization.
Identity, reparse, module, protocol, scope or health uncertainty invalidates
the session before another request. Cancellation, deadline, crash or malformed
response discards the worker. Cleanup confirms process/I/O exit before ACL
revocation, profile removal, deletion of only the owned synthetic stage, and
lease/ledger release. If cleanup cannot be confirmed, quarantine the stage and
retain ownership and reservations; do not report success or reuse the worker.
Parent-crash recovery likewise checks process identity and ACL state and only
touches exact application-owned synthetic paths.

D.4.B.3 verified CNG equality with `sha2::Sha256` for lengths 0, 1, 65,535,
65,536, 65,537 and 2,000,003 bytes, plus fail-closed read-error handling.
Fresh-worker embedding parity was exact at all three token profiles. The
recorded regression log confirms the artifact tampering/identity and unexpected
module checks, scope isolation, actual worker crash, cancellation/deadline,
quarantine, forced-crash ACL/ledger handling and malformed-timing cleanup.
The full inference crate suite passed 63 unit and 23 integration tests; seven
acquired-model regressions also passed. All eight benchmark sessions confirmed
worker exit, ACL revocation before stage deletion, stage cleanup and ledger
restoration. Production v1 remains unchanged.

### Budget disposition and remaining gates

| Existing budget | D.4.B.3 disposition |
| --- | --- |
| Model package <=160 MiB | **PASS** — 23,766,939 B |
| Warm query p95 <=250 ms through 128 tokens | **PASS** — worst 180.188 ms |
| Startup <=5 s | **PASS_PROXY** — worst launch-to-ready 2,981.890 ms; not OS-cold or isolated model-load p95 |
| Worker <=256 MiB private bytes | **PASS_SAMPLED** — 71,598,080 B maximum; request-boundary sampling |
| Managed reservation <=768 MiB | **PASS** — 580,934,470 B high-water |
| Exact vector scan p95 <=100 ms at 20,000 vectors | **NOT_MEASURED** |
| End-to-end hybrid query p95 <=500 ms | **NOT_MEASURED** |
| Quantization loss <=0.02 nDCG@10 | **NOT_MEASURED** |

No CPU-utilization or throughput threshold is defined; those observations are
descriptive. D.4.B.3 is synthetic/debug inference validation, not retrieval
quality evidence or production acceptance.

Production reuse remains blocked by writable debug roots/recovery metadata,
the worker image-mapping and pre-main DLL loading race, absence of protected
installation and release-artifact authenticity, broad ONNX Runtime ACL and
unresolved external System32/VC++ dependency identity, and incomplete
filesystem/network isolation and redistribution review. The separate
authorization/source-broker and private managed-storage gates also remain.
Before production reuse, provide a protected installation/update boundary with
verified release identity, resolve the mapping and startup trust races, review
and narrowly authorize runtime dependencies, complete OS isolation and
packaging/license review, and retain fail-closed lifecycle/cleanup guarantees.
Persistent document/vector data additionally requires approved private managed
storage and explicit enablement.

### M6.C/M6.D integration and D.5 readiness

M6.C must accept only validated typed extraction segments, produce deterministic
tokenizer-aware chunks with bounded overlap/size, preserve one-to-one source
provenance, and propagate cancellation. It must not read files in the
frontend. The inference boundary receives bounded chunk text/token inputs and
returns validated finite, normalized 384-dimensional embeddings; it does not
authorize source paths or publish them.

M6.D must use a new historical-safe SQLite migration and key cached vectors by
source claim/observation and model, tokenizer, chunker and pooling revisions.
Publication must be atomic, invalidation must cover changed/disabled/removed
roots and stale generations, and synthetic-mode data remains in memory and
isolated. No permanent production persistence is authorized by this decision.

### M6.D.1 vector storage and exact search architecture

**Decision:** Store one complete embedding set per document revision in the
existing SQLite database. Keep the first search implementation as bounded exact
cosine scanning. Do not add a vector extension, ANN index, external service or
quantization until measured limits require one.

Add a versioned migration after schema version 4. It must only add tables and
indexes; it must not rebuild discovery tables, alter FTS5 objects, or reinterpret
historical migration rows. The proposed normalized tables are:

```sql
embedding_sets(
  id INTEGER PRIMARY KEY,
  file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
  root_id INTEGER NOT NULL,
  session_id INTEGER NOT NULL,
  observation_id INTEGER NOT NULL,
  source_size INTEGER NOT NULL,
  modified_s INTEGER,
  modified_ns INTEGER,
  source_claim_generation INTEGER NOT NULL,
  extraction_content_digest BLOB NOT NULL,
  extraction_validation_identity TEXT NOT NULL,
  compatibility_identity TEXT NOT NULL,
  schema_version INTEGER NOT NULL CHECK(schema_version=1),
  encoding TEXT NOT NULL CHECK(encoding='f32le'),
  dimensions INTEGER NOT NULL CHECK(dimensions=384),
  state TEXT NOT NULL CHECK(state='complete'),
  UNIQUE(file_id,compatibility_identity),
  FOREIGN KEY(root_id,file_id) REFERENCES memberships(root_id,file_id) ON DELETE CASCADE,
  FOREIGN KEY(session_id,root_id) REFERENCES sessions(id,root_id)
);
embedding_chunks(
  id INTEGER PRIMARY KEY,
  set_id INTEGER NOT NULL REFERENCES embedding_sets(id) ON DELETE CASCADE,
  ordinal INTEGER NOT NULL,
  location_kind TEXT NOT NULL,
  location_data BLOB NOT NULL,
  location_version INTEGER NOT NULL CHECK(location_version=1),
  text_digest BLOB NOT NULL,
  vector BLOB NOT NULL CHECK(length(vector)=1536),
  UNIQUE(set_id,ordinal)
);
```

`f32le` means exactly 384 IEEE-754 binary32 values serialized least-significant
byte first (1536 bytes); schema and compatibility identities are mandatory and
unknown versions/identities fail closed. Validate finiteness, nonzero norm,
normalization tolerance and payload length both before write and after read.
Compatibility identity canonically covers model artifact digest, tokenizer,
embedding dimension, pooling, normalization, chunker and text-normalization
revisions. Preserve source-byte identity separately from validated extraction
content identity. A caller-provided digest is only an asserted value; database
publication must bind it to the extraction result and source observation the
database itself validated, and must never treat a digest alone as proof that
extraction faithfully represents source bytes.

The database owns monotonically increasing per-file claim generations. Begin
work by checking current enabled-root membership, latest discovery observation,
source size/timestamps, and claim generation, then increment the claim in a
short transaction and return an opaque claim token. Build chunks/vectors outside
the write transaction under existing `ResourceBudget`/ledger reservations.
Publish in one transaction: recheck token, generation, membership, root enabled
state, observation and compatibility; insert the set and every chunk; verify
expected chunk count and contiguous ordinals; atomically make the set visible
and remove superseded incompatible sets. Any insert error, cancellation,
validation failure, stale claim or count mismatch rolls back, leaving the prior
complete set untouched. File modification, deletion, root disable/removal,
parser/extraction invalidation and compatibility changes advance claims or
remove affected sets transactionally. FTS5 data and discovery rows are preserved.

Persistent writes are allowed only through the existing Rust-owned
`ManagedStorage` authorization boundary after explicit milestone enablement;
M6.D.2 remains synthetic/in-memory only. Temporary staging and SQLite WAL/SHM
remain inside that authorized directory. Retention is limited to the current
complete compatible set; no raw extracted text, source path, or abandoned
partial set is retained. Synthetic fixtures remain isolated and only owned
fixtures may be cleaned.

Exact search scans only authorized, current, complete compatible sets after
enabled-root and observation membership predicates. Bound active vectors to
20,000, K to 100, query bytes and scan work using the shared resource ledger;
check cancellation between rows and account for query vector, decode buffers,
candidate heap and ordering workspace. Score normalized vectors with cosine
(dot product), reject corrupt rows rather than silently ranking them, and sort
by descending score then stable `(file_id, chunk_ordinal, chunk_id)` ascending.
Return explicit limited/LastObserved coverage when limits or stale metadata
prevent a complete scan. Preserve chunk location and extraction provenance in
results so a later hybrid layer can fuse exact vector candidates with existing
FTS5 candidates (for example bounded reciprocal-rank fusion) without conflating
their scores.

Acceptance remains prototype-only: synthetic migration tests must prove old
discovery and FTS5 rows/search survive upgrades; transaction fault injection at
each publication boundary must prove rollback and preservation of the previous
set; cancellation, stale claims, concurrent writers, deletion/root disable and
compatibility invalidation must fail closed. Fixtures cover valid vectors,
ties, duplicates, zero/nonfinite values, truncation/oversize, wrong encoding,
schema and compatibility mismatch, and source-byte versus extraction-content
identity disagreement. Measure authorized SQLite read, decode, cosine scoring,
ordering and peak ledger reservation together for 1k/5k/20k vectors at K=10/50/100;
proposed gates are p95 <=100 ms at 20k and <=32 MiB logical vector payload,
with the database/page overhead reported separately. These are NOT_MEASURED
until M6.D.2 supplies reproducible synthetic runs. Retain the implementation
sequence: schema/contracts, atomic publication/invalidation, bounded exact
search, then hybrid integration and benchmark. M6.D.1 is architecture only.

M6.D.2 implements database migration 5; the exact DDL is
[`semantic_schema.sql`](../crates/recalldesk-database/src/semantic_schema.sql).
It adds `semantic_generations`, `embedding_sets`, and `embedding_chunks`.
The generation counter is separate from extraction `content_claims`: advancing
it preserves an old complete set while a replacement is prepared. Insert/update
triggers require the current generation; the later publication service must
recheck observation, enabled membership and extraction validation. It owns counter
allocation and checked advancement; no public semantic mutation API is enabled.
Source-byte and extraction-content SHA-256 columns remain separate assertions
until validated by that service. Location payloads preserve the existing typed
discriminator and version; payload decoding and fidelity checks remain later work.
SQLite checks blob type/length and encoding metadata, not Float32 finiteness or
normalization. Atomic completeness/count checks, invalidation services, vector
encoding and scanning remain deferred. Scan performance budgets above remain
NOT_MEASURED until the later exact-search measurement task, not schema work.

### M6.D.6.B durable semantic evidence and lifecycle decision

**Decision (architecture only):** migration 5 remains unchanged. Its stored
digests and complete-state label cannot reconstruct the process-local D.4
receipt. The [field-level audit](M6D6_EVIDENCE_AUDIT.md) and
[proposed migration 6 / lifecycle contract](M6D6_LIFECYCLE.md) define four additive
sidecars: singleton policy/global generation authority, per-file lifecycle state,
versioned publication receipts and per-chunk identity/input/vector evidence.
This is the forward design for D.6.C, not an installed migration or D.6 acceptance.

Preserve D.4's conservative eligibility: a newly committed claim makes an older
set ineligible while replacement is prepared. Add a nonreused database-wide
generation high-water mark to prevent file-ID reuse from reviving claims, and
a policy epoch to prevent compatibility/authorization A→B→A resurrection.
Discovery, content revision/claim, session and authorization changes must share
the transaction that advances their semantic barrier; separate ordered calls
are insufficient. Large root invalidations may atomically advance the policy
epoch, conservatively invalidating all semantic work without unbounded fan-out.

New receipts preserve the missing v1 revision preimage metadata, expected count,
deterministic chunk IDs and typed provenance. Reconstruct by validating current
authoritative content and replaying the pinned planner/tokenizer, without source
reads or inference. Keep existing extracted text as the only body-text store;
derive heading/body/token inputs transiently. Exact warnings and ordered format
metadata are necessary for current v1 identities and must fit bounded admission.
Reject unsupported/unavailable evidence rather than silently changing identities.

Never fabricate migration-5 receipts or infer extraction fidelity from source
hashes. Legacy semantic rows remain ineligible; bounded derived-row cleanup or
explicit authorized reindexing is required. Persisted hashes and deterministic
replay validate consistency under a trusted writer, not cryptographic authenticity
or resistance to hostile whole-database rollback. Interrupted claims are abandoned
and invalidated after reopen; published receipts reconstruct read evidence, not
publishing capabilities. Permanent production persistence and inference remain
separately gated. The D.6.C acceptance matrix includes restart, crash, transaction,
identity/provenance corruption, concurrency, historical migration and resource
checks; none is claimed executed by this documentation change.

### M6.D.6.C forward evidence migration

Migration 6 implements the four sidecars; the [C review and deviations](M6D6_LIFECYCLE.md#m6d6c-implemented-schema-and-independent-review)
supersede B's draft SQL where noted. Keep historical migrations 1–5 unchanged.
Generation writes consume values strictly above global high-water and advance
authority in the same statement; do not reserve a value then allow its reuse.
Initialize from retained counters, mark legacy state invalidated and mint no
receipts. Reject old laboratory capabilities on version 6. SQL guards enforce
local shapes, phase transitions, publication cardinality and chunk uniqueness;
canonical framing checks are not full decoding or receipt validation.
Aggregate resource admission, durable identity replay and authoritative event
wiring remain later service work. D.6.D owns reconstruction; D.6.E owns event
integration/recovery. Production semantic persistence/inference remain disabled.

### M6.D.3 vector representation

M6.D.3 adds the reusable `recalldesk_database::vector_codec` module without
changing migration 5. Encoding accepts exactly 384 finite Float32 components;
decoding accepts exactly 1536 bytes with schema version 1, `f32le`, and dimension
384. Both validate a positive squared L2 norm with absolute error <=0.01 from
1.0, matching the parent `Embeddings::validate` contract. This is a squared-norm
tolerance, not a tolerance of 0.01 on the square root. The worker's preliminary
norm check is followed by this stricter parent check. Document inference reuses
the codec validator through its existing database dependency; the general
inference contract remains dimension-generic.

Fixed-order Float64 accumulation safely represents squares of all finite
Float32 components and their 384-element sum without overflow or underflow.
The codec uses fixed-size stack arrays and explicit little-endian conversion,
preserving component bits, including signed zero and accepted subnormals. It
does not normalize or repair data. Typed errors distinguish dimensions, BLOB
length, encoding/schema metadata, nonfinite components, zero norm and invalid
normalization. Representation validation does not establish model compatibility,
extraction fidelity, authorization or atomic publication; those checks remain
required at their later service boundaries.

D.5 completed the original minimum of 100 measured warm requests per profile
across at least three runs: the D.4.B.3 bundle was admitted as run one only
after its full source, executable, artifact, host and workload fingerprints
matched three sequential additional runs. The resulting 120 observations per
profile/mode are prototype benchmark acceptance, not retrieval-quality or
production acceptance. Frozen V2.1 and supplemental lexical decisions, the
complete performance tables, hashes and remaining NOT_MEASURED budgets are in
the [D.5 acceptance report](SEMANTIC_SEARCH.md#m6b3d5-final-inference-benchmark-acceptance).
The D.5 result supplied prototype evidence for the M6.B.3.E model decision
below; statistical prototype acceptance does not close any production release
blocker.

## M6.B.3.E initial embedding model selection

**Decision:** Select the already acquired and pinned quantized
`sentence-transformers/all-MiniLM-L6-v2` artifact as RecallDesk's initial
**English semantic-search prototype** model. Use immutable repository revision
`1110a243fdf4706b3f48f1d95db1a4f5529b4d41`, ONNX graph
`onnx/model_quint8_avx2.onnx`, SHA-256
`b941bf19f1f1283680f449fa6a7336bb5600bdcd5f84d10ddc5cd72218a0fd21`,
23,046,789 bytes. Its complete ten-file pinned package is exactly 23,766,939
bytes. The model/tokenizer identity is recorded in
[the acquisition manifest](minilm-manifest.json).

This closes M6.B **within its prototype scope** and unblocks M6.C integration
against a stable model contract. It does not select a production model, approve
redistribution, enable production inference/persistence, or establish
multilingual or personal-document quality. Production v1 remains unchanged.
The [full selection record and evidence](SEMANTIC_SEARCH.md#m6b3e-e-initial-embedding-model-selection)
defines tokenizer behavior, runtime requirements, compatibility/versioning,
M6.C/M6.D interfaces, and remaining gates.

Selection is based on the pinned artifact's reproducibility, package-size and
warm-inference budgets, independent embedding parity, and frozen V2.1
synthetic retrieval acceptance. It is not a claim that MiniLM outperforms E5
or BGE. Defer E5/BGE acquisition and comparison until a separately authorized,
equally pinned and licensed candidate can be evaluated against frozen,
comparable quality and resource gates. The supplemental improved lexical
comparator's exact-identifier gate fails and remains an explicit quality
limitation; it does not get folded into or used to retune the official V2.1
verdict.

Before any production release, complete model/runtime redistribution and
attribution review, training-data provenance/rights review, protected
installation and artifact authenticity, worker image-mapping/startup trust
race remediation, narrow runtime dependency authorization and OS isolation,
private managed storage and explicit enablement. The selected AVX2 graph has
no non-AVX2 fallback; unsupported CPUs must fail closed. Same-model FP32
quantization loss, exact vector-scan latency, end-to-end hybrid latency, and
multilingual quality remain unmeasured.

## M6.C.6 contained document inference boundary

**Decision:** Keep document inference integration Tauri-independent and
Windows debug/test-hook-only. The app service revalidates the original
synthetic extraction request/result, source identity and source-byte SHA-256;
streams bounded chunks; independently encodes each complete heading-plus-body
input; binds every contained v2 request/response to its chunk and embedding
compatibility identity; and returns bounded, provisional 384-vectors only
after complete validation. A rejecting validator, cancellation, stale or
mismatched response, worker failure or resource exhaustion yields no successful
document. The worker retains its 32-request recycle and fail-closed cleanup
contract. [Implementation and evidence](SEMANTIC_CHUNKING.md#m6c6-contained-synthetic-document-integration).

This does not authorize personal-document processing, production inference,
database/vector publication or new source paths. The original M6.D ownership
and protected-storage gates still apply.

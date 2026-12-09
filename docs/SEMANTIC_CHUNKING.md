# Semantic chunking architecture (M6.C.1)

**Status: architecture plus M6.C.2 tokenizer/single-container foundation,
M6.C.3 structure-aware planner, M6.C.4 identity/invalidation contracts, and
M6.C.5 resource-limit/cancellation validation, M6.C.6 contained synthetic
inference integration, and M6.C.7 final synthetic acceptance.** M6.B is complete within
prototype scope.
The selected identity is the pinned quantized
`sentence-transformers/all-MiniLM-L6-v2` artifact, with a strict 128-token
input ceiling including `[CLS]` and `[SEP]`, and normalized 384-dimensional
output. This document authorizes design and synthetic contract work only. It
does not authorize production inference, personal-document persistence,
personal extraction, model acquisition, runtime changes or vector storage.

## Decision

Add a pure, deterministic chunk planner in `recalldesk-app` (or a small
Tauri-independent app-owned module if the M6.C.2 dependency graph warrants it).
It consumes already validated `ExtractionResult` segments and their typed
`SourceLocation`s. It does not open files, invoke parsers, authorize paths,
write SQLite, or invoke ONNX. It returns bounded chunk records to the existing
contained inference adapter; future vector storage remains a separate M6.D
database-owned boundary.

Use the exact pinned MiniLM tokenizer implementation as the sole token-count
authority. Preserve input text until tokenization; do not estimate from bytes,
characters or words. Reserve two positions for special tokens by asking the
tokenizer to encode the complete candidate with special tokens enabled. If it
exceeds 128, split and retry. The tokenizer must reject over-limit input and
must never silently truncate. Final chunks carry the exact token IDs (or a
bounded encoding handle) used for inference so the worker cannot reinterpret
text under a different tokenizer revision.

## Contracts

### Inputs and text normalization

- Input is a completed or explicitly partial extraction result already
  accepted by the existing parent validation boundary. Cancelled, failed,
  encrypted, timed-out and resource-limited results are not silently treated
  as complete documents; callers may retain only their explicitly validated
  partial segments and must preserve that state.
- Apply one versioned normalization policy before segmentation: convert CRLF
  and CR to LF, replace invalid Unicode only if the extractor already reported
  replacement, and normalize to Unicode NFC. Do not strip zero-width characters,
  controls, punctuation, or combining marks in the chunker. Tokenizer-specific
  normalization remains in the tokenizer. Preserve source locations in the
  extractor's original coordinate system; normalized offsets are never
  presented as original byte offsets. Maintain a deterministic mapping from
  normalized scalar ranges back to input segment scalar ranges. If normalization
  combines scalars, retain the full contributing input range. Do not claim an
  original byte range unless the extraction location already supplies it.
- Empty/whitespace-only normalized segments produce no chunk. An oversized
  single grapheme/word/sentence is split only at Unicode scalar boundaries
  selected by tokenizer feedback; every split retries the exact tokenizer.
  If a single scalar plus required special tokens cannot fit, return a
  structured `UnchunkableInput`/resource outcome, never discard it silently.

### Structure and boundaries

Treat extraction segments as ordered source atoms. Keep paragraphs, PDF pages,
DOCX paragraphs/headings/table paragraphs, XLSX cells, and PPTX slide
paragraphs/table cells as hard provenance containers. Do not concatenate
across pages, worksheets, slides, separate cells, DOCX header/footer parts, or
unrelated source ranges. Within a compatible container, combine adjacent
paragraph atoms until the token budget would be exceeded. Sentence boundaries
are preferred split points, then paragraph boundaries; if no sentence boundary
fits, split at tokenizer-confirmed token boundaries while preserving exact
text. A format adapter may expose stronger structure later, but the chunker
must not infer a heading hierarchy from plain text alone.

Sentence splitting uses a small deterministic rule, not a language model or
new sentence-detection dependency: recognize `.`, `!`, `?`, and their common
Unicode sentence-terminal equivalents only when followed by whitespace or
container end; retain the delimiter with the preceding sentence. Paragraph
boundaries come from blank-line runs or typed extractor atoms. Abbreviation
and locale edge cases may remain unsplit; the final token limit still applies.

Retain heading context as a separate typed context path attached to a chunk,
not duplicated into source text or falsely attributed to the body location.
For DOCX, a heading is a typed `Heading`/`TableParagraph.heading_level` and
ancestor data from the extractor. For Markdown and other plain text, heading
recognition is a deterministic, versioned heuristic and is only enabled when
the segment's `TextMetadata.language` permits it. PDF headings remain ordinary
page text unless the extractor provides explicit structure. XLSX worksheet
name and PPTX slide identity are context metadata sourced from extraction
metadata. Heading/context tokens count against the same 128-position ceiling;
the planner elides lower-priority context before body text and records that
decision in chunk metadata.

### Overlap and source provenance

Overlap is configurable in **tokens**, defaults to zero for the initial
implementation, and is bounded to at most 32 content tokens and strictly less
than the chunk's content capacity. Overlap copies only a suffix from the same
provenance container and never crosses a page, cell, slide, paragraph group,
or source identity. The next chunk must advance by at least one non-overlap
token. Reject invalid settings; do not silently clamp them.

Every chunk carries an ordered, deduplicated list of source spans, each pairing
the original `SourceLocation` with the segment-relative scalar range used.
When several atoms contribute, the list preserves their order. Repeated
overlap spans remain explicit. Search results resolve to these locations and
must not imply byte-accurate highlighting when only logical locations exist.
The current tokenizer returns token IDs without offsets. M6.C.2 must add a
bounded tokenizer-owned mapping from token boundaries to normalized scalar
ranges; it must follow the exact pinned tokenizer normalization/WordPiece
behavior and pass reference parity. If a reliable range cannot be produced,
retain the enclosing source location without fabricated sub-segment offsets.
Existing `SourceLocation` variants are sufficient; no extraction IPC or parser
contract change is required.

### Identity, revisions and compatibility

Chunk output is deterministic for identical validated input, normalization
revision, chunker configuration, tokenizer identity and structure metadata.
`recalldesk-app::identity` assigns schema-versioned SHA-256 identities using
domain-separated canonical records with tagged, length-prefixed fields.
Document revision inputs include discovery-owned root/file/observation IDs,
the caller-validated source-byte digest and observation metadata, the explicit
extraction revision, parser identity, extraction state/metadata, normalization
revision, and ordered segment kinds, typed locations and normalized text.
Chunk IDs include the document revision, tokenizer/chunker fingerprint,
chunk ordinal, exact text and token IDs, ordered typed source spans, heading
context/elision and structural separator count. Ordinals distinguish repeated
or overlapping chunks even when conservative source ranges are identical.
Display paths and process-random hashes are not identity inputs.

The separate embedding-compatibility identity covers model repository/revision,
manifest and ONNX graph digests, graph quantization, tokenizer asset digests
and implementation revision, tokenizer prefixes, text normalization,
chunker configuration/revision, heading and structural-separator input
construction, pooling, output normalization, runtime compatibility and output
dimension. A changed compatibility identity requires re-embedding; it does not
by itself change chunk IDs when the tokenizer and chunking inputs are
unchanged. A content, source-observation, parser, normalization, tokenizer or
chunk-configuration change changes the applicable document/chunk identities.
Pure invalidation decisions distinguish new, unchanged, modified, deleted,
incompatible and provisional work. Partial/incomplete/failed/cancelled or
resource-limited extraction/planning never yields final identities, so
streamed chunks remain provisional until complete success. These are identity
and invalidation contracts only, not permission to persist in M6.C.

### Budgets and cancellation

The planner works incrementally over one segment/candidate at a time, checks
the existing cooperative cancellation token between segments and tokenization
attempts, and emits a bounded stream/batch rather than retaining a document's
entire token matrix. Reuse the existing inference `ResourceAdmission` and
contained worker admission for encoded IDs, padded tensors and outputs. Never
hold an inference reservation longer than the synchronous request lifecycle.
Use existing extraction defaults as upstream ceilings (32 MiB decoded/output
text and 4,096 segments), the inference batch ceiling of eight, and the fixed
128-token sequence width. M6.C.2 must define explicit validated positive caps
for total normalized input, output chunks, per-chunk text and retained batch
bytes, each no greater than the upstream budget that feeds it. Process and
release one bounded inference batch at a time; do not retain a document's
complete chunk list or token matrix. Reject before allocation where
estimable, use checked arithmetic, and return typed cancellation/resource-limit
results. These limits are per operation; they do not claim an exact parent RSS
ceiling. Do not add a second global ledger or weaken worker containment.

## Format compatibility

| Format            | Extraction atoms and chunk boundary                                     | Provenance carried                                    |
| ----------------- | ----------------------------------------------------------------------- | ----------------------------------------------------- |
| TXT / source text | line/paragraph segments; deterministic sentence splits inside a segment | line range or exact original byte range when supplied |
| PDF               | page-local text; never join pages                                       | one-based page                                        |
| DOCX              | paragraphs, headings, table paragraphs, distinct header/footer parts    | paragraph/heading/table coordinates and part identity |
| XLSX              | cell value/formula/cached-result segments; each cell isolated           | worksheet ID and cell coordinates/role                |
| PPTX              | slide text, table cells and notes with separate roles                   | slide/shape/table coordinates and text/notes role     |

Compatibility means consuming the existing typed extractor output without
flattening away its locations, not increasing format support or claiming
complete extraction fidelity. Partial and unsupported coverage remains visible.

## Tokenizer edge cases and acceptance

The historical M6.B audit reported three mismatches outside its 840-input
baseline: `[MASK]`, `«hello»`, and `a` + U+200B + `b`. The existing tokenizer
regressions passed before M6.C.2 changes. A fresh read-only comparison of the
current executable against Hugging Face `tokenizers` 0.22.2 passed all 840
frozen inputs and ten edge probes, including the three historical mismatches.
The earlier report is preserved as historical evidence; its unresolved-defect
wording no longer describes the current implementation. The pinned model and
tokenizer assets were not changed. Each emitted chunk is independently encoded
and checked against tokenizer-owned counts and IDs; disagreement fails closed.

### M6.C.2 foundation implemented

`recalldesk-inference::tokenizer::MiniLmTokenizer::count_with_offsets` is the
bounded authority for a complete candidate. Its implementation revision is
`minilm-wordpiece-count-offsets-v1`. It accepts at most 8 KiB UTF-8, returns
content IDs and tokenizer-normalized scalar ranges, and rejects above
126 content tokens. The existing encoder independently verifies every final
chunk at 2–128 positions, including `[CLS]` and `[SEP]`; no truncation occurs.
Literal `[PAD]` maps to ID 0 under the pinned tokenizer, so chunking rejects
it as active content under the existing embedding batch contract.
Exact input scalar and UTF-8 byte offsets are returned only for one-to-one
tokenizer mapping. Changed case, removed controls or combining marks, and
other lossy paths return a containing scalar range with no exact byte offset.

`recalldesk-inference::chunking::stream_text_chunks` is a pure, synchronous
single-container foundation. It converts CRLF/CR to LF and normalizes to NFC.
Its revisions are `nfc-lf-v1` and
`minilm-single-container-sentence-paragraph-v2`. Chunk records
distinguish normalized scalar/UTF-8 positions from source scalar
provenance. When normalization changes the input, each chunk conservatively
retains the full containing source scalar range and no source byte range.
This avoids fabricated highlights until M6.C.3 supplies a finer source map.
It emits one chunk at a time to a caller-owned sink; sink retention and
publication remain caller responsibilities.

Per operation caps are 1 MiB source and normalized text, 8 KiB final chunk
text/count input, 1,024 emitted chunks, 32,768 tokenization attempts, 64 MiB
cumulative candidate/tokenization bytes, 16 MiB estimated planner workspace
budget, and 256 KiB for one retained chunk record. Overlap defaults to zero
and rejects settings above 32 content tokens. A chunk advances past the prior
end or fails with a typed cancellation/resource/request error. These are
operation caps, not a process RSS bound or authorization for personal data.

M6.C.1 is accepted when this document defines: 128-token special-inclusive
limits with no truncation; deterministic sentence/paragraph/structure rules;
bounded overlap; typed source spans; stable revision and compatibility keys;
invalidation; Unicode and oversized-input behavior; cooperative cancellation
and bounded processing; the supported extraction-format mapping; and explicit
production/persistence boundaries. Those decisions are recorded above.

## M6.C staged implementation acceptance

The M6.C.2 tokenizer and single-container foundation plus the M6.C.3 planner
cover synthetic planning only. Worker integration and publication guards
belong to later tasks.

### M6.C.3 planner implemented

`recalldesk-app::chunking::plan_document` consumes completed or explicitly
partial `ExtractionResult`s; it never opens source files or invokes an
extractor. Partial state and any extraction failure remain in `PlanSummary`.
Other extraction states, completed results carrying a failure, invalid
headings, unsupported future source-location variants, and rejected tokenizer
content return explicit errors.

The planner preserves segment order and handles the current typed
`SourceLocation` variants: `PresentationText`, `PresentationTableCell`,
`SpreadsheetCell`, `DocumentPart`, `LineRange`, `Line`, `Page`, `Paragraph`,
`Heading`, `TableParagraph`, `Section`, `Sheet`, `Cell`, `Slide`, and
`ByteRange`. Compatible adjacent atoms are grouped with a planner-owned
structural newline, counted separately and not attributed to any source span.
Incompatible containers are never joined: PDF pages; worksheet cells and
roles; presentation slides, roles and table cells; DOCX document parts and
nested table cells; and legacy cell/slide/section identities. Overlap is
limited to the active grouped container. TXT line atoms and DOCX/PPTX paragraph
atoms may be grouped when their typed boundaries are compatible.

Sentence terminals, then newline/typed paragraph boundaries, are preferred by
the inference-owned splitter when a candidate must be divided. DOCX heading
locations and Markdown headings (only when extraction
metadata says Markdown) become a separate source-backed context path. Context
is not copied into body text; its token count reserves positions under the
same 128-token ceiling, with lower-priority ancestors elided and flagged when
needed. Final emitted token-ID lengths and reserved context counts are checked
again by the app planner. Exact source scalar ranges are retained when the
normalization mapping is one-to-one; otherwise the planner conservatively
retains the containing atom locations and never claims source byte offsets.

One shared tokenizer `ChunkingBudget` accounts normalized input bytes,
tokenization attempts/work bytes and output chunks across the full document.
The app also enforces the 4,096-segment, 1 MiB raw text, planner metadata
workspace and 256 KiB retained-record limits. The stream retains only the
current compatible container and passes each bounded chunk to the caller's
sink; sink failures and cancellation propagate. Empty/whitespace segments are
reported in the summary, while active `[PAD]` and other rejected content fail
explicitly. Synthetic fixtures cover TXT, PDF, DOCX (including nested tables),
XLSX, and PPTX.

M6.C.4 implements deterministic document/chunk identities, embedding
compatibility fingerprints, and pure invalidation decisions. It does not
implement database persistence, atomic vector replacement, inference
execution, production enablement, or embedding reuse. Structural newlines are
planner separators, not extractor text or source locations. No format
completeness beyond the existing extraction contracts is claimed.

### M6.C.5 resource-limit and cancellation validation

The existing operation limits are tested cumulatively across segments,
compatible groups and repeated budget charges: 1 MiB raw and normalized text,
4,096 extraction segments, 16 MiB planner/identity metadata estimates, 8 KiB
chunk text, 1,024 chunks, 32,768 tokenizer attempts, 64 MiB tokenizer work
bytes, 16 MiB estimated workspace, and 256 KiB retained records. Overlap
remains limited to 32 content tokens; tests check rejection above the limit,
forward progress and the maximum legal chunk/record boundary.

These are logical or estimated allocation budgets, not measured process RSS.
Workspace tests establish that the estimate for a legal 1 MiB input fits its
cap and that arithmetic overflow fails closed. Source locations are rejected
before scope copying if their estimated size cannot fit the retained-record
budget. Identity encoding preflights its 16 KiB canonical source-location
limit and enforces a 16 MiB cumulative metadata ceiling.

Cancellation is checked before work, between extraction segments and chunk
attempts, for each scalar during line/NFC normalization and identity
normalization, every 64 scalars while constructing tokenizer-normalized
streams, and every 256 source scalars while appending planner atoms. Tokenizer
WordPiece work is bounded by its 8 KiB input and 100-scalar word limit.
Cancellation after a sink accepts a chunk is checked before success is
reported; already emitted chunks remain provisional if the overall operation
then fails. Sink errors propagate, and no final identity is returned after
cancellation or resource failure.

Synthetic validation covers repeated tiny segments, nested source-location
metadata, heading-context elision, oversized/unbroken and pathological Unicode,
counter overflow, cumulative budgets and cancellation during tokenization,
planning and identity generation. Workspace and retained-record estimates
remain estimates rather than process-memory guarantees; no production data or
inference is involved.

- Same fixture and configuration produce byte-identical ordered chunk
  metadata, text, token IDs, spans and identities across repeated runs.
- Every encoded input is 2–128 tokens including special tokens; an input over
  the limit is split or returns a structured failure, never truncated.
- Reference parity covers all 840 frozen cases and the three known mismatches,
  added-token literals, combining forms, astral text, CJK, punctuation,
  zero-width/control characters, long unbroken strings and special tokens at
  boundaries. Token IDs and scalar offsets are tested together; offsets must
  cover the represented normalized text monotonically without crossing source
  segment boundaries.
- Sentence/paragraph/heading context and format boundaries are tested, as are
  zero/max overlap, invalid overlap, source-span union and overlap provenance.
- Revision changes caused by content, parser, observation, normalization,
  tokenizer, model or chunker configuration invalidate the appropriate chunk
  and vector compatibility identity; stale/cancelled work cannot publish.
- Synthetic fixtures cover TXT, PDF, DOCX, XLSX and PPTX; no personal source is
  read. Resource exhaustion and cancellation stop work promptly and expose a
  structured partial/limited outcome.
- Contained inference receives only chunks within the pinned contract and
  returns the already validated finite normalized 384-vector. No frontend
  command, production model path, permanent database write, new dependency or
  vector-store implementation is part of M6.C.2.

## Ownership and sequence

1. **M6.C.2 tokenizer parity gate:** complete; retain the versioned
   normalization/tokenizer behavior and fail-closed unresolved cases.
2. **M6.C.3 extraction adapter and typed planner:** complete; app-owned pure
   planning, source-span mapping, structure boundaries and bounded overlap.
3. **M6.C.4 identity and invalidation:** complete as pure contracts; no
   database schema, vector persistence, inference execution or production
   activation.
4. **M6.C.5 resource-limit and cancellation validation:** complete; validate
   existing per-operation caps and cooperative cancellation without changing
   persistence or inference boundaries.
5. **M6.C.6 contained synthetic integration:** complete within the test-hook
   boundary described below. M6.D publication remains a separate milestone.
6. **M6.C.7 final acceptance:** complete for bounded synthetic/debug scope;
   [measurements and decisions](M6_C7_ACCEPTANCE.md) record quality, memory,
   result capacity and the M6.D handoff.

Module ownership: `recalldesk-extractor` owns extraction fidelity and source
coordinates; `recalldesk-inference` owns tokenization, token validation and
contained embeddings; `recalldesk-app` owns orchestration, chunk planning,
generation/cancellation and compatibility DTOs; `recalldesk-database` remains
the sole future owner of persistent document revisions and vectors. M6.C must
not broaden any of these trust boundaries.

## M6.C.6 contained synthetic document integration

`recalldesk-app::document_inference` is compiled only on Windows debug builds
with `test-hooks`. Its public entry point revalidates the original synthetic
`ExtractionRequest` and `ExtractionResult` through `ValidatedContent` and the
supplied extraction budget, checks the authorized source identity, and hashes
the exact source bytes against the caller's `ValidatedSourceObservation`.
Parent validation establishes structure and request association; it does not
prove that extracted text faithfully represents source bytes. That fidelity
remains the extractor's contained-parser responsibility.

The pipeline computes a document revision privately, streams the existing
structure-aware planner, assigns each ordinal a chunk ID and embedding
compatibility ID, and builds the complete input from ordered heading-context
lines followed by the body. Planner-owned structural newlines stay in the
body. For every chunk it independently counts WordPiece offsets and encodes
the **complete** input, compares both token sequences, and rejects any input
outside the 128-position special-inclusive MiniLM contract. The request
binding contains the exact chunk ID, compatibility ID and SHA-256 of that
complete UTF-8 input. The response must echo that binding and carry a unique
session-marker/request-ID pair. The existing v2 worker protocol separately
checks its request ID, model identity, batch shape and embedding values.

All 384-value vectors remain provisional in a capped in-memory result. The
orchestrator checks finite values and L2 norm, full planning completion,
summary/fingerprint agreement, final cancellation and a pure result validator
before returning the only successful `DocumentEmbeddings`. The validator may
reject but must not publish or retain records. Any failure aborts the worker,
drops provisional vectors and ledger reservations, and returns no document.
There is no database, frontend command, vector publication or production
inference path.

The operation admits at most 32 MiB synthetic source bytes, reserves the exact
source length plus 17 MiB of active-input planning/identity allowance in the
shared ledger, and retains at most 1,024 result records at a conservative
2,048 bytes each (2 MiB total) in `RetainedResults`. The existing planner's
1 MiB text, 16 MiB metadata/workspace, 8 KiB complete-input/chunk,
1,024-chunk and tokenizer-work caps remain in force. The contained worker keeps
its separate model/runtime/worker/tensor/IPC reservations and 32-request,
single-queue-slot, deadline, idle-expiry, audit, cleanup and quarantine rules.
The adapter launches a newly verified worker only after confirmed session
recycling. These are logical reservations, not an RSS guarantee.

Synthetic tests pass TXT, PDF, DOCX, XLSX and PPTX typed results through the
public parent-validation boundary and exercise their chunk locations;
heading context, overlap, repeated content, deterministic associations,
validated-request rejection, cancellation, invalid/mismatched vectors and
final-validator failure. The ignored acquired-artifact tests were explicitly
run on 2026-12-09 after exact size and SHA-256 checks of all ten pinned model
assets and both ONNX Runtime DLLs. A two-chunk contained Markdown fixture
matched fresh-worker output exactly for its heading-context body input; its
L2 norm was approximately 1.000000003. A 33-page contained PDF fixture
crossed the 32-request boundary with distinct session markers. A forced worker
exit after the first provisional page left no successful document; the
worker-specific model read ACE was verified as read-only before exit, and the
owned stage and ledger reservations were released after supervised cleanup.
The measured shared-ledger high-water totals were 602,671,196 bytes for the
two-chunk parity smoke, 602,734,684 bytes for 33 requests, and 602,669,660
bytes for the forced-exit case; each finished at zero current bytes after
dropping the package and tokenizer. These are reservations, not measured RSS.
All tests use synthetic bytes only. The tests do not establish personal-file
fidelity, production artifact trust, vector-store atomicity or retrieval
quality.

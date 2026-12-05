# Extraction engine architecture

M4.G.3 adds opt-in native adaptive worker concurrency with injected system
observations and time, bounded sampling, hysteresis and recovery. Fixed remains
the default; unchanged aggregate admission remains authoritative. See
[adaptive dispatch policy and concurrency evidence](EXTRACTION_RESOURCES.md#m4g3-adaptive-worker-dispatch).

M4.G.2 now integrates aggregate admission and queue accounting into JobManager.
Returned/status results share immutable reservation-owning handles; cancellation
alone never releases worker charges. See [current resource ownership and sizing](EXTRACTION_RESOURCES.md#m4g2-manager-integration).
Historical G.1 statements below describe the earlier standalone phase.

M4.G.1 adds the standalone `resources` aggregate reservation ledger: typed byte
categories, atomic admission/replacement, unique RAII tokens and bounded internal
snapshots. It is not yet wired into `JobManager`; existing extraction behavior
and IPC v5 remain unchanged. See [aggregate resource reservations](EXTRACTION_RESOURCES.md)
for current ownership paths, default/configurable caps, managed boundaries,
unaccounted allocations and the concrete M4.G.2 integration plan. Neither the
ledger nor existing individual job limits establish a process-wide RAM ceiling.

M4.F.1/F.2 add validated borrowed consumption and constant-time shared metadata
resolution. M4.F.3 reviews the implementation, enforces budget/input admission at
the shared parent validation boundary, tightens observable PDF page accounting
and resets statistics when a late PDF resource failure discards output. See
[Structured extraction consumers](STRUCTURED_OUTPUT.md) for the actual API,
reproductions, ownership, validation costs, acceptance and M5 expectations.
Validation establishes structure under the caller-supplied request/budget, not
worker provenance, source fidelity or file authorization. Initial validation
allocates; subsequent segment resolution does not. IPC remains version 5 and
personal extraction remains disabled.

M4.E.4.F closes reproduced PPTX relationship-cycle/depth, notes-ownership and
parent structural-accounting gaps, and requires common shape trees in extracted
slides/notes. See [PPTX final acceptance](PPTX_EXTRACTION.md#m4e4f-final-engineering-acceptance-2026-12-05)
for findings, verification and concrete M4.G aggregate-memory/retention follow-up.
Synthetic scope, IPC v5 and existing containment remain; production security
and personal-source integration gates remain open.

M4.E.3.F tightens XLSX parent validation: StoredString is permitted only as a
formula CachedResult, never as an ordinary Value. See [XLSX extraction](XLSX_EXTRACTION.md)
for reproduction evidence, acceptance checks and remaining security limitations.

M4.B provides an independent, in-memory extraction architecture. M4.C adds synthetic-only text parsers within that architecture; no personal extraction is enabled.

## Crate boundaries

`recalldesk-extractor` is independent of Tauri, React, indexing and AI. It reuses `recalldesk_database::ResourceBudget` so the M4.A input/output, queue, concurrency and deadline contract has one implementation. It does not read filesystem paths and accepts only synthetic bytes plus an internal authorized source identity.

Future database integration must continue to obtain bytes through `Database::read_authorized_file`; extractor APIs must not become path or SQL surfaces.

## Public contracts

- `ExtractionRequest` carries a job ID, authorized root/file identity, format hint, optional filename hint and bounded bytes.
- `JobId` is an application-owned monotonically assigned identifier.
- `DocumentFormat` identifies formats while names and extensions remain hints.
- `ParserCapabilities` declares parser name, explicit version and supported formats.
- `TextSegment` carries deterministic text plus a typed source location.
- `ExtractionResult` carries an explicit state, segments, warnings, statistics and structured failure.
- States include completed, partial, unsupported, encrypted, cancelled, timed out, resource-limit exceeded, source changed and parser failed.

## Structured content

Segments use line, page, paragraph, section, sheet, cell, slide and source-range kinds. Locations preserve future highlighting and citation coordinates. M4.C/D implement text/PDF adapters; Task 5 adds contained DOCX extraction with shared header/footer metadata. Personal extraction remains disabled.

M4.E.4.E registers `pptx-core/1` for contained Presentation requests and connects
the bounded PPTX publication pipeline to the existing worker. Typed slide,
table and notes locations reference shared visible-slide metadata. A dedicated
parent validator independently checks identities, observable ordering,
shape/ancestor/table consistency and aggregate representation/structural limits.
See [PPTX extraction](PPTX_EXTRACTION.md) for exact checks and fidelity limits.
Personal extraction and frontend extraction APIs remain disabled.

## Parser registry

The registry rejects empty capabilities and duplicate name/version registrations. Selection is deterministic by format, parser name and descending explicit version. Unknown formats produce an unsupported result. The synthetic echo parser exists only to validate contracts and resource enforcement.

## IPC and worker process

The worker binary is `recalldesk-extractor-worker`. It accepts the `--recalldesk-extractor-worker` mode and communicates over stdin/stdout.

Each frame is 8-byte little-endian header:

1. Payload length in bytes.
2. Protocol version.

The JSON envelope contains only the protocol version and exactly one request or result. The current protocol is version 5 and rejects malformed JSON, invalid versions (including v4), wrong message combinations and oversized payloads.

The parent owns:

- Authorization and source identity.
- Job scheduling.
- Bounded queues and concurrency.
- Deadline enforcement.
- Cancellation.
- Worker termination and reaping.

Synthetic worker modes cover normal, partial, timeout, crash and unsupported/encrypted responses. No arbitrary executable is selected by a frontend or IPC caller.

## Resource enforcement

M4.E.1 keeps Office support internal: the native `office-package` fixture validates packages and returns no text. It reuses this worker and IPC version 2, transmitting new ZIP/XML/relationship caps as numeric startup arguments. Office is not added to the document registry. See [Office budgets and actual enforcement](OFFICE_EXTRACTION.md).

All sizes below are bytes (MiB = 1,048,576 bytes). `ResourceBudget::validate` accepts configurable values within these ceilings. Invalid budgets fail before scheduling or spawning.

| Limit                           |               Default |     Maximum permitted | Enforcement                                                                            |
| ------------------------------- | --------------------: | --------------------: | -------------------------------------------------------------------------------------- |
| Input bytes                     |   67,108,864 (64 MiB) | 536,870,912 (512 MiB) | Parent admission, worker synthetic parser; serialized request cap can be tighter       |
| Output text bytes               |   33,554,432 (32 MiB) | 268,435,456 (256 MiB) | Synthetic parser and independent parent sum of returned segment text                   |
| IPC request payload             |     4,194,304 (4 MiB) |   16,777,216 (16 MiB) | Bounded serialization and header validation before read allocation                     |
| IPC response payload            |   33,554,432 (32 MiB) |   67,108,864 (64 MiB) | Independent response cap and parent result validation                                  |
| Queued jobs                     |                    16 |                    64 | Admission under one state mutex                                                        |
| Concurrent jobs                 |                     2 |                    16 | Active reservations and cancellation tokens under the same mutex                       |
| Retained results                |                    32 |                   128 | Each accepted job reserves a terminal slot; admission stops until results are consumed |
| Parsing duration                |                  30 s |                 300 s | Parent monitors subprocess IPC every at most 5 ms; in-process parsing is cooperative   |
| Windows worker committed memory | 268,435,456 (256 MiB) | 1,073,741,824 (1 GiB) | Job Object process and aggregate job commit limits                                     |

Input/output sizes have a minimum of 1,024 bytes; IPC payload limits also have a minimum of 1,024 bytes. Duration must be positive. Queue, concurrency and retention counts have a minimum of one. Worker memory has a minimum of 33,554,432 bytes (32 MiB). Worker limits are passed through native-only numeric arguments, never document content or frontend values.

Frames add an eight-byte header outside the payload budget. JSON byte arrays and escaped strings expand, so raw inputs below the input ceiling can still exceed IPC limits. Submission validates actual serialization before admission, allowing for the largest assigned ID. Serialization borrows payloads and grows only a capped frame buffer; no full cloned envelope or uncapped intermediate JSON string is created. Decoder allocation is bounded by the validated frame size and Rust/Serde representation overhead, rather than an exact parent RSS ceiling. The response frame cap includes warnings, location names, statistics and failures. Parent validation also caps results at 4,096 segments and 64 warnings, verifies IDs, terminal state/failure combinations and independently recomputes byte/count statistics. Worker parser-error strings are replaced by a fixed error message before returning to callers.

Queued requests are moved, not cloned, and their byte/name capacity is trimmed before retention. Every accepted job (queued, active or completed) counts toward `max_retained_results`; therefore outstanding jobs cannot grow without bound even if results are never consumed. At default caps, queued raw bytes are at most 16 times 4 MiB and retained serialized results at most 32 times 32 MiB, plus bounded active frames, decoded object overhead and thread/process overhead. These are ceilings, not preallocations or a promise that the machine can allocate them. Caller-held inputs and cloned `status()` snapshots are caller-owned memory; prefer `take_result` to transfer ownership. There is no exact parent process memory sandbox.

Format-specific page, archive-entry, decompression, compression-ratio and nested-depth controls remain future parser controls. Their M4.A budget values are validated but cannot be enforced without format implementations.

M4.C adds trusted plain-text and source-code adapters. They enforce input, decoded-text, output-text and segment-count limits through the shared budget. See [plain-text extraction](TEXT_EXTRACTION.md).

M4.D adds a lopdf-backed PDF adapter with page-level locations and PDF object/stream budgets. See [PDF extraction](PDF_EXTRACTION.md).

## Job lifecycle and shutdown

Queued cancellation removes and drops the input immediately and leaves a consumable terminal cancellation result. Active cancellation registers under the same lock as admission, so cancellation cannot race a missing token. Queued handoff preserves the original request/ID; there is no fallback to another request. IDs advance with checked addition and fail closed at exhaustion without wrapping or reusing an ID. Parser panics release active reservations and become structured failures; arbitrary in-process callbacks remain trusted code.

`take_result(id)` moves a terminal result out and removes the record. It returns `None` for unknown, active or previously consumed jobs. Nothing silently evicts unconsumed results. Scheduling uses at most `max_concurrent_jobs` job thread handles, reaps completed handles and reuses a running thread for pending requests. Admission can temporarily report that a previous thread is still stopping; it never grows a history of handles. Mutex ordering is state then handles, and shutdown never holds state while waiting for threads. The registry is immutable and shared, so parsing does not hold a registry mutex or poison later scheduling after a panic.

Each subprocess has one bounded response channel and two I/O threads. Both stdin writing and stdout reading run outside the supervisor, which monitors cancellation/deadline during blocked IPC. The reader only frames bytes; deserialization and result validation remain on the supervising job thread. Deadline accounting includes encoding and IPC; bounded parent serialization/deserialization and OS scheduling can add latency and are not hard real-time operations. Each worker serves one request. After any outcome, the parent terminates its owned job/process rather than waiting for EOF, then polls reaping and joins only finished I/O threads for at most 250 ms. Windows synchronous pipe I/O is repeatedly cancelled during that interval. Worker stderr is sent to the null device, never an undrained pipe or log.

If cleanup cannot confirm both process reaping and I/O-thread completion within that interval, the request reports `WorkerCleanupFailed`; its manager stops admission and dispatch, cancels pending work and active tokens, and retains at most the existing bounded work. It does not keep launching workers over unresolved I/O threads. `Drop` repeats bounded cleanup, and closing the Job Object is the final Windows kill-on-close backstop. Exceptional OS failures may still prevent proving prompt process/thread reclamation.

Manager shutdown closes admission, drains queued inputs and cancels active tokens, then waits up to one second for finished job threads. It never joins an unfinished thread. The last manager-owner drop initiates the same shutdown even when active threads still hold internal state. An uncooperative in-process callback can outlive shutdown and retain its bounded job state; production parsers must use process isolation. No claim is made that Rust can safely terminate arbitrary in-process code.

## Windows containment and remaining production gates

Windows workers use an unnamed, non-inheritable Job Object configured through `windows-sys` APIs with kill-on-job-close, a one-process active limit, process and job committed-memory limits, and no breakaway flags. The trusted worker executable starts by waiting for stdin; assignment must succeed before any request bytes are sent. Job creation, policy setup or assignment failure prevents extraction; no uncontained retry occurs. Existing job membership is handled by Windows nested-job rules; incompatible parent restrictions fail closed. This is assignment before untrusted input processing, not suspended process creation or proof that arbitrary executable startup is safe.

The kill policy covers all job members. Production's one-process limit prevents worker child creation. Tests additionally exercise job-wide termination with two synthetic members under a test-only policy, without changing production limits. Policy readback verifies memory limits without deliberately exhausting memory. Not every external job hierarchy or Windows security product is covered.

Job Objects do **not** restrict filesystem or network access, disable all executable behavior, encrypt memory or defend against same-user malware/administrators. Cross-platform process-tree and memory containment are not implemented or verified. The native-only worker path must be absolute, have the expected binary name and be a regular, non-reparse file; this is not an authenticity check. Native application code remains responsible for selecting the trusted bundled executable from a protected installation location; Cargo tests select the build artifact directly. No frontend or document can select it. Ancestor replacement and writable installation/DLL-search concerns still need release hardening.

Personal document extraction, automatic extraction, frontend extraction APIs, permanent personal persistence and M4.C parsers remain disabled. Before personal extraction: approve executable packaging/trust, format-specific parser limits, filesystem/network isolation and dependency behavior, hostile-file authorization handling, privacy/log/dump policy and persistence provisioning as separate engineering gates.

## Targeted review verification (2026-12-04)

The Windows review passed `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -j 1 -- -D warnings`, `cargo test --workspace --locked -j 1`, `cargo build --workspace --locked -j 1` and `git diff --check`. The workspace ran 124 passing Rust tests with six expected ignored entries. Extractor coverage is 22 passing tests (the original seven plus 15 regressions), with one ignored synthetic child helper invoked by its parent tests. Large historical benchmarks were not run. Frontend files were unchanged and frontend checks were not rerun; the historical 18-test frontend result is not a new verification claim.

Actual synthetic subprocess tests cover blocked stdin with cancellation/deadline, incomplete responses, valid responses with held-open stdout, stderr flooding, oversized frame headers and output text, forged job IDs/statistics/states, invalid versions, truncated responses, crashes, shutdown/submission races and termination/reaping. Windows tests read back configured memory/process/kill policies, exercise assignment failure on an exited process, verify kill-on-close, reject worker child creation, and terminate multiple synthetic members under a test-only two-process policy. Memory limits were queried without exhausting memory. A trusted, uncooperative in-process test parser also verifies bounded shutdown, then is released and joined.

High-severity findings resolved: blocked write before deadline supervision, unbounded shutdown waits, missing parent response validation, unbounded result/thread history, lost cancellation and shutdown/dispatch races. Medium-severity findings resolved: wrapping IDs, panic-related lost slots, uncapped serialization/cloning and worker/default budget mismatch. No architecture replacement, document parser, frontend extraction API or persistence activation was introduced. Synthetic-fixture-only M4.C work can proceed within the documented limits; personal extraction and production-release approval remain blocked on the security gates above. No commit, push or merge was performed.

## Synthetic DOCX part contract (Task 4B.3)

`ExtractionResult.document_parts: Vec<DocumentPartMetadata>` shares canonical package identity, `DocumentPartId`, Header/Footer kind and direct `SectionAssociation` values once per result. `SourceLocation::DocumentPart` references that ID and a typed `DocumentPartLocation` (paragraph, heading or table paragraph). IDs are one-based first-reference ordinals; body locations stay unchanged. Empty metadata is omitted on the wire and defaults to empty when absent. The DOCX synthetic harness returns body first and unique parts next with aggregate statistics, and Task 5 registers a contained-worker admission marker.

Publication charges fixed metadata/location representation sizes, canonical identity bytes, association elements and nested table ancestor tuples cumulatively against a separate allowance equal to the decoded-text limit. Existing Work and output limits remain active. See DOCX_EXTRACTION.md for the accounting formula and supported subset.

Protocol version 5 carries optional `parser_identity` (`docx-core/1`, `xlsx-core/1` or `pptx-core/1`). Frame and envelope versions must both match; older versions fail explicitly. Registry markers fail closed without a configured contained worker, while worker dispatch calls the bounded DOCX, XLSX and PPTX pipelines. Native format probes are debug-only regression tools. No personal extraction is enabled.

The independent parent validator checks DOCX parser identity, terminal states, recomputed text/count statistics, unique contiguous IDs, canonical package identities, direct association slot uniqueness, part references, body/part ordering, local ordinals, heading levels, table positions, stable nested ancestors and aggregate metadata/location allowances. Empty referenced parts are permitted. Other formats reject DOCX metadata. Failed DOCX extraction returns no staged text or parts. See DOCX_EXTRACTION.md for exact rules and the semantic properties that require original-package reparsing.

All existing Windows Job Object protections, bounded IPC frames, memory caps, admission/queue limits, deadlines, cancellation and cleanup remain active. Existing numeric startup arguments transmit all applicable DOCX/Office resource limits; shared database resource-budget contracts are unchanged. The earlier M4.E.1 validation-only Office fixture remains isolated from extraction and still does not implement PPTX extraction.

## M4.E.2 final engineering acceptance (2026-12-05)

Task 6 fixed two reproduced medium-severity parent-validation defects: the supervisor-failure exception now rejects forged parser identities and text/PDF metadata, and the DOCX parent validator independently sums observed per-part table row/cell lower bounds against worker structural caps. Three additional synthetic regressions bring extractor acceptance to 155 passing, zero failed and one existing ignored helper. No parser feature, shared database contract or dependency changed. The release-only absence of the native DOCX probe was verified by an expected compile failure followed by a successful release library check.

Separate decoded-work, retained-type metadata, published part metadata, output and IPC allowances are additive; they are not a global application RSS bound. Worker commit caps do not cover parent deserialization/validation, frame overlap, retained results, container overhead or concurrent queues. M4.G must measure and budget aggregate parent/worker memory and retention; no scheduler redesign is included here. M4.H must close packaging/trust, DLL loading, filesystem/network isolation, privacy/dumps, dependency review and personal-source authorization/lifecycle gates before production activation. See DOCX_EXTRACTION.md for accounting details, validation limits and acceptance evidence. Scoped engineering acceptance does not authorize personal extraction or production release.

## Prepared XLSX source contracts (M4.E.3.D)

`ExtractionResult.worksheets` shares `WorksheetMetadata` once per visible worksheet: logical WorksheetId, name, original workbook ordinal and canonical package identity. `SourceLocation::SpreadsheetCell` references the worksheet ID with row, column, SpreadsheetValueKind and SpreadsheetContentRole. Ordinary values use Value role; formulas and available caches become separate FormulaText and CachedResult segments at the same coordinate, in that order. Hidden sheets expose no metadata/content, while visible empty worksheets retain metadata. These are logical locations, not rendered Excel coordinates or verified calculation results.

Private publication moves validated staged strings into results, recomputes byte/count statistics, enforces actual segment expansion and cumulatively charges worksheet metadata/name/identity bytes and each SourceLocation representation against a separate decoded-text-sized allowance. Existing Work and staging limits remain intact. Cancellation/deadline or late failure returns no partial text or worksheet metadata. See XLSX_EXTRACTION.md for exact limits, visibility policy and remaining aggregate-memory exposure.

Non-XLSX constructors initialize empty worksheet metadata, omitted on serialization and defaulted when absent. At E.3.D, XLSX source-location contracts remained inactive; that historical record is superseded by current protocol v5 semantics and independent parent validation.

## M4.E.3.E contained XLSX worker integration

The registry admits `xlsx-core/1` only for `DocumentFormat::Spreadsheet`, using an admission marker that returns `WorkerExited` if called directly. Actual parsing runs only in the existing supervised worker; there is no in-process fallback. The contained worker reuses the established Office package, XML and XLSX extraction pipeline. Format selection is based on the request's spreadsheet hint and validated package contents, not the filename extension.

Protocol v4 is required consistently in frame headers and JSON envelopes. Protocol v3 and other incompatible versions fail closed. Existing TXT, PDF and DOCX paths continue to use the same frame limits, bounded serialization, supervised pipe reads/writes, Windows Job Object assignment-before-input, resource caps, cancellation/deadlines, termination and reaping. All XLSX-relevant configured limits are sent as numeric worker arguments; no content is logged.

The parent treats responses as untrusted. It verifies job/parser identity, terminal states and failure consistency, forbids DOCX or unrelated-format metadata, and independently checks worksheet IDs, original ordinal order, names, unique canonical package identities, cell references, bounds, deterministic cell ordering, unique roles, formula-before-cache ordering and stored Boolean/numeric/error/date syntax. It recomputes output bytes, segment counts and the decoded-text-sized worksheet/location representation allowance, and enforces the published-count lower bounds implied by observed IDs, ordinals and cell locations. It does not interpret emitted segments as proof of the total rows, cells, hidden sheets or other source elements.

Synthetic subprocess regressions exercise successful multi-sheet extraction (including formulas, caches, typed locations, hidden-sheet omission and visible empty-sheet metadata), custom limits, deadlines/cancellation, malformed and late-failing packages, incompatible IPC and direct-registry rejection. Forged metadata, identities, locations, roles, statistics, resource totals, cross-format fields and supervisor failures are rejected by parent-validation regressions. Existing TXT/PDF/DOCX and worker-lifecycle tests remain required.

Structural response checks cannot independently prove extraction fidelity, source visibility or hidden-content filtering without inspecting the original document. Parser identity is a protocol declaration, not cryptographic attestation. Job Objects enforce process/resource lifecycle limits, not filesystem/network isolation. Personal extraction, automatic indexing, frontend extraction APIs and persistence remain disabled; M4.G/M4.H memory-admission, packaging/trust, sandboxing, privacy and authorization gates remain open.

# M4.G.4 launch policy

Worker resolution, environment, working directory, identity checks and DLL
startup limitations are documented in [WORKER_TRUST.md](WORKER_TRUST.md).
Release builds fail closed; the older path description below is historical.

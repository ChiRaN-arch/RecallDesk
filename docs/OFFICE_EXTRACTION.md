# Office package and XML foundation

Current status, M4.E.4.F: contained `docx-core/1`, `xlsx-core/1` and
`pptx-core/1` share IPC protocol v5 and the existing worker containment path.
The older milestone records below retain their historical protocol/status
statements. See [PPTX extraction](PPTX_EXTRACTION.md) for slide/notes contracts,
independent parent validation, accounting and subprocess/adversarial coverage.
PPTX uses all existing Office numeric limits; direct uncontained registry
extraction fails closed. Acceptance validates unique reciprocal slide/notes
ownership globally and contracts each pair while retaining both members'
outgoing edges and charging internal depth. Longer, wrongly typed and
cross-format cycles are rejected. See the PPTX final acceptance record for
reproductions, regressions and verification.
Personal extraction, automatic indexing, frontend APIs and persistence remain
disabled; existing trust/sandboxing and aggregate-memory gates remain open.

This document records the Office package foundation and subsequent contained parser milestones. The historical M4.E.2 and M4.E.3 records describe DOCX and XLSX work at their then-current protocol versions. Current contained DOCX, XLSX and PPTX extraction uses IPC protocol 5. See [DOCX acceptance and limitations](DOCX_EXTRACTION.md), [XLSX extraction](XLSX_EXTRACTION.md) and [PPTX extraction](PPTX_EXTRACTION.md).

M4.E.1 implemented reusable package validation and identification for generated synthetic Office packages; later milestones add the format-specific private/contained paths described in their documents. Personal extraction, automatic extraction, Tauri extraction commands, content indexing and permanent persistence remain disabled.

## Architecture and future adapters

The private `recalldesk-extractor::office` module contains:

- `package::Package`: a borrowed in-memory ZIP archive, validated part namespace and bounded entry reader. No archive extraction or filesystem API is used.
- `xml::parse`: a callback-based XML 1.0 event reader with expanded namespace names, attributes, text, CDATA and balanced end events. No DOM is retained. Consumers maintain any required element context from start/end events.
- `Identification`: DOCX/XLSX/PPTX kind, main part and per-source relationships retaining relationship ID, type and resolved package target.
- One request-scoped `Work`: cancellation, deadline and cumulative decompression/XML accounting shared by all parts and repeated reads.

The relationship depth check rejects cycles except for a reciprocal PPTX
slide-to-notes-slide association with the exact slide and notes-slide content
types, relationship types and reverse canonical targets. The private notes
consumer additionally checks uniqueness and association with the originally
selected slide. This narrow graph exception does not permit other package
relationship cycles.

Future adapters can consume the validated main part, read explicitly selected parts using the same `Work`, and map XML events to existing typed segments. They must preserve aggregate counters, propagate partial/limited states and independently bound format-specific traversal and output. At M4.E.1 no Office parser was registered; M4.E.2 registers a DOCX contained-worker admission marker in `ParserRegistry::with_document_parsers`, with no direct native parsing fallback. The hidden native `office-package` synthetic worker fixture validates a package and returns zero text segments; its `Completed` means validation succeeded, not document extraction completed. This fixture does not grant authorization to read any path.

## Libraries and dependency review

Versions and feature declarations were verified using Cargo registry metadata, downloaded source/API inspection, `cargo metadata --locked` and Cargo feature trees on 2026-12-04.

| Candidate | Version | License | Decision                                                                                                                                       |
| --------- | ------- | ------- | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| zip       | 9.9.0   | MIT     | Selected; seekable memory reader, streaming entry reads and CRC validation.                                                                    |
| quick-xml | 0.42.0  | MIT     | Selected; borrowed slice events and explicit namespace resolver. Already present in the workspace lockfile; now a direct extractor dependency. |
| calamine  | 0.39.0  | MIT     | Deferred; spreadsheet parser adds CFB, encoding/codepage and number-parsing dependencies and format-specific behavior outside this foundation. |

Both selected direct dependencies are pinned exactly. ZIP disables defaults and enables only `deflate-flate2-zlib-rs`, supporting Stored and Deflate. AES, Bzip2, Deflate64, LZMA, PPMd, XZ, Zstd, time integration and parallel features are not requested. quick-xml disables defaults; no encoding conversion, Serde, async or HTML entity feature is requested. Entity resolution explicitly uses only the five XML predefined entities, independent of possible future Cargo feature unification.

New lockfile packages:

| Package          | Version | Declared license               |
| ---------------- | ------- | ------------------------------ |
| zip              | 9.9.0   | MIT                            |
| constant_time_eq | 0.6.2   | CC0-1.0 OR MIT-0 OR Apache-2.0 |
| typed-path       | 0.13.0  | MIT OR Apache-2.0              |
| zeroize          | 1.9.2   | Apache-2.0 OR MIT              |
| zeroize_derive   | 1.5.0   | Apache-2.0 OR MIT              |
| nix              | 0.32.0  | MIT; Unix dependency           |
| cfg_aliases      | 0.2.2   | MIT; Unix build dependency     |

ZIP also reuses locked `crc32fast 1.5.6`, `flate2 1.1.11`, `getrandom 0.4.3`, `indexmap 2.14.2`, `memchr 2.8.3` and Windows `windows-sys 0.61.2`; Unix uses `libc 0.2.191`. quick-xml reuses memchr. The Deflate feature enables already-locked `zlib-rs 0.6.9` (Zlib); the existing lopdf graph also enables flate2's Rust backend. ZIP's randomness feature adds existing wasm-bindgen/js-sys edges to getrandom in the cross-target lock graph. Existing versions are not upgraded. Proc-macro dependencies reuse locked proc-macro2, quote and syn 2.0.119.

The reused packages above offer MIT/Apache-2.0 alternatives except memchr (Unlicense OR MIT) and zlib-rs (Zlib). Downloaded license files for the selected and new packages were inspected, including cfg_aliases' MIT third-party notice. Preserve applicable copyright/license texts, Apache notices if that license is selected, the Zlib notice and cfg_aliases' third-party notice in future distribution. No incompatible obligation was identified in this scoped metadata/source review; this is not a complete release redistribution audit.

`cargo-audit` is unavailable locally. No trusted advisory-database audit was performed and no absence-of-vulnerabilities claim is made. Such an audit remains a production gate.

## Package profile and ZIP validation

The supported profile is single-disk ZIP32, starting at byte zero, with an exact end-of-central-directory record and no trailing data. ZIP64, self-extracting prefixes, split disks, archive gaps, overlapping local entries and unsupported compression/encryption fail closed. Signed and unsigned ZIP32 data descriptors are supported and checked against central metadata. Local/central names, versions, flags, compression, timestamps, CRC and sizes must agree; descriptor-mode local CRC/sizes may be zero or agree. Needed versions are limited to 1.0/2.0, with Deflate requiring 2.0. Ordinary archive comments are supported; end-record signatures in comments and a ZIP64 locator before the real end record are rejected before library allocation to prevent alternative archive selection. The library's archive offset/comment and per-read CRC, method and header positions must match preflight metadata.

Before `ZipArchive::new` allocates its directory map, a bounded preflight validates entry count, record boundaries, extra-field structure, entry names, duplicate/case-fold collisions, file/directory aliases, declared entry sizes and declared compression ratios. Local ranges must form a contiguous, non-overlapping region ending at the central directory. ZIP64, Unicode path alias, strong-encryption and AES extra fields are unsupported. Symlink and other special Unix file types are rejected.

Names use a conservative ASCII package namespace, with a hard 1,024-byte name ceiling. They reject absolute/UNC/drive paths, backslashes, empty/dot/parent components, control characters, whitespace, trailing dots, percent escapes, query/fragment markers and other ambiguous path punctuation. Directory entries are permitted only as empty Stored entries. Case variations in implicit parent directories are rejected as well as complete-name collisions. Native OS path APIs are never involved.

Every part, including unreferenced parts, is read through a stack buffer of at most 4,096 bytes and validated to EOF for CRC/actual length. A read requests at most the remaining allowance plus one detection byte. Actual decompressed bytes, declared-vs-actual size, individual size, aggregate bytes and compression ratio are checked before appending to the output buffer. The vector grows from observed chunks using fallible reservation; declared sizes never determine an initial allocation. Repeated reads charge the same cumulative budget again. Content types are read once and reused as parsed metadata.

The ratio denominator is the physically bounded compressed entry length. Declared ratios are admission checks; actual-output ratio limits are enforced while streaming. Metadata does not prove decompressed length. Any failed read or XML parse permanently invalidates that request's `Work`: retries fail before further processing, including errors for which the library produced bytes but returned no count. Trusted callers must not create a fresh context to continue a failed request. Library decompressor allocations and the ZIP map are additionally subject to worker containment, rather than an exact allocator quota. Deflate bitstream validity is delegated to the library decoder; this foundation does not independently audit bit-level framing or prove exact compressed-byte consumption. The synthetic truncation regression includes a non-final Deflate block whose output size and CRC would otherwise match.

## Streaming XML restrictions

Only well-formed UTF-8 XML 1.0, with optional UTF-8 BOM/declaration, is supported. UTF-16/32, legacy encodings, XML 1.1 and non-ASCII QNames are explicitly unsupported. Unicode text and attribute values remain supported. XML declarations validate attribute syntax, ordering, duplicates, version, encoding and standalone values.

A conservative lexical preflight bounds complete markup, comment, CDATA, reference and text tokens before quick-xml can copy element names to its internal stack. The slice reader borrows token storage. Each parse first enforces the individual-entry byte limit and charges a separate cumulative raw-XML counter against `max_decompressed_bytes`, including cached bytes parsed again without another archive read. This counter includes markup, comments and declarations; it does not double-charge the decompression counter. Event, nesting, attribute and decoded-text limits are then checked while processing events. Depth includes empty elements; event accounting includes comments, declarations, reference events and each part's EOF. It is cumulative across all parsed parts. Text accounting precedes line-ending normalization allocation, and an XML declaration is accepted only as the first event (with an optional initial BOM).

Attributes are checked for duplicate lexical and expanded names, excessive counts, invalid characters and malformed references before namespace bindings are added. Namespace declarations count as attributes. Attribute raw UTF-8 lengths, including namespace declarations, conservatively charge the decoded-text budget before decoding; text/CDATA charge raw UTF-8 lengths and references charge decoded UTF-8 lengths. Literal line endings and attributes follow XML 1.0 normalization. Only `amp`, `lt`, `gt`, `apos`, `quot` and valid numeric XML character references are allowed. The predefined attribute resolver has expansion depth one and supplies no custom entities.

DTD declarations, external/custom entities, XInclude elements, processing instructions, unknown namespace prefixes, malformed nesting, invalid XML characters, multiple roots and incomplete documents fail explicitly. There is no resource-loading callback, filesystem resolution or network operation. Namespace URIs containing character references are rejected to avoid raw/decoded namespace ambiguity in the library. Expanded element/attribute names are supported; schema validation, markup-compatibility semantics and Strict OOXML namespace variants are deferred. End events are balanced and require the consumer's start-element context.

quick-xml is a token parser, not a complete XML/schema security validator. Application checks enforce the stated conservative subset. Token checks do not cap every library allocation independently; nesting/attribute checks occur immediately after a bounded borrowed event, with a possible one-event stack overshoot inside the library. Production requires independent review and fuzzing.

## Identification and conservative content policy

Identification ignores filename extensions. It requires `[Content_Types].xml`, `_rels/.rels`, exactly one transitional `officeDocument` root relationship, an existing main part with the expected content-type override and the matching expanded XML root:

| Kind | Main content type suffix             | Root                                    |
| ---- | ------------------------------------ | --------------------------------------- |
| DOCX | wordprocessingml.document.main+xml   | wordprocessingml/2006/main : document   |
| XLSX | spreadsheetml.sheet.main+xml         | spreadsheetml/2006/main : workbook      |
| PPTX | presentationml.presentation.main+xml | presentationml/2006/main : presentation |

Content types and package relationships require their exact package namespaces. All overrides must reference existing entries. Other XML parts need a declared XML content type. This is package identification, not proof of complete format validity: body, workbook/sheet and slide semantics are deferred.

Encrypted ZIP flags return `Encrypted`. Compound-file magic is recognized as `LegacyOrEncrypted` internally and reported as unsupported: it may be legacy DOC/XLS/PPT or encrypted OOXML. Without a compound-file parser this phase cannot distinguish those safely. No password or decryption is attempted.

Macro content types, VBA/ActiveX/embedding/external-link paths and executable/embedded relationship types are rejected. The identification profile accepts XML parts only: all binary media, embedded packages and arbitrary binary objects are explicitly unsupported, including benign images. This conservative foundation cannot silently approve a renamed executable as media. No macro, formula, object or source code executes. Future media support requires an explicit policy review.

## Relationships

Each relationship retains its ID, type and resolved target, grouped by source part. Root and part-specific `.rels` names map to package sources; source parts and targets must exist. Duplicate IDs, unknown target modes, external targets and targets naming package-control parts are rejected.

Only an explicitly parsed ASCII relative-path URI subset is accepted. Percent escapes are checked and decoded exactly once before internal component normalization and containment checks. Escaped ASCII letters, digits, hyphen, underscore and tilde are supported; encoded dots, separators, delimiters, controls, non-ASCII bytes and percent itself are rejected, including double encoding. Raw non-URI punctuation is rejected. Parent components may remove an existing package directory; an attempt to escape the package root fails. Absolute paths, schemes, backslashes, empty/dot components, query/fragment syntax and OS paths fail. This deliberately restricted parser requires no new URI dependency. External links are rejected even if otherwise unused. Nothing is fetched or followed outside the package.

The entire internal relationship graph is checked, including disconnected components. Traversal uses a bounded recursion depth, an active-path set for cycles and memoized longest-path heights so shared nodes cannot bypass the depth limit. Relationship count is aggregate across `.rels` parts, and cancellation/deadlines are checked during graph work. Cycles are rejected conservatively, even if a future format adapter could ignore a particular cyclic edge type.

## Exact budgets and enforcement

All values are validated by the existing database-owned `ResourceBudget`. MiB means 1,048,576 bytes. New fields:

| Field                   | Minimum |   Default |    Maximum | Enforcement                                                       |
| ----------------------- | ------: | --------: | ---------: | ----------------------------------------------------------------- |
| max_archive_entry_bytes |   1,024 |    16 MiB |    256 MiB | Declared preflight and actual streaming output                    |
| max_xml_depth           |       1 |       128 |        256 | Every start/empty event                                           |
| max_xml_events          |       1 | 1,000,000 | 10,000,000 | Aggregate events across all parts, including EOF                  |
| max_xml_token_bytes     |      64 |    65,536 |  1,048,576 | Lexical preflight before library name copies; event span check    |
| max_xml_attributes      |       1 |       128 |      1,024 | Attributes per element/declaration before binding/value retention |
| max_relationships       |       1 |    10,000 |    100,000 | Aggregate relationships before graph retention                    |
| max_relationship_depth  |       1 |        64 |        256 | Traversal depth and computed graph height                         |

Existing applicable fields:

| Field                   |           Minimum |    Default |     Maximum | Enforcement                                                              |
| ----------------------- | ----------------: | ---------: | ----------: | ------------------------------------------------------------------------ |
| max_input_bytes         |             1,024 |     64 MiB |     512 MiB | Parent admission and package preflight                                   |
| max_archive_entries     |                 1 |     10,000 |     100,000 | ZIP32 directory preflight; profile itself permits at most 65,534 entries |
| max_decompressed_bytes  |             1,024 |    256 MiB |       2 GiB | Aggregate actual bytes on every read, including repeated reads           |
| max_compression_ratio   |                 1 |        500 |      10,000 | Declared and streaming actual bytes / compressed entry bytes             |
| max_decoded_text_bytes  |             1,024 |     32 MiB |     256 MiB | Aggregate XML text and attribute accounting                              |
| parsing_duration        | Positive duration | 30 seconds | 300 seconds | Cooperative parser checks; parent deadline and worker termination        |
| max_worker_memory_bytes |            32 MiB |    256 MiB |       1 GiB | Windows process/job committed-memory limits before input delivery        |
| max_ipc_request_bytes   |             1,024 |      4 MiB |      16 MiB | Bounded frame serialization/read before payload allocation               |
| max_ipc_response_bytes  |             1,024 |     32 MiB |      64 MiB | Worker framing and independent parent validation                         |

No nested archives are opened, so `max_nested_archive_depth` is not consumed. Existing queue, job, segment and output caps remain unchanged; this foundation emits zero segments. Arithmetic for resource totals, ratios, graph depth and untrusted range endpoints is checked. Fixed ZIP32/u16 record widths and the validated input ceiling bound record-field offset additions on the initial Windows x64 target.

Pre-allocation controls cover ZIP count/name admission, token length, namespace/attribute retention and streaming output appends. Library ZIP-directory/decompressor allocations remain bounded indirectly by validated input/entry counts and worker memory. XML event/depth checks follow one borrowed library event. UTF-8 validation and individual library calls are not interruptible midway; checks occur around them and throughout traversal/chunk loops. The parent kills an unresponsive worker. No post-allocation size check is represented as a hard allocator limit, and an in-process caller does not receive OS containment.

## Worker and IPC

The existing executable, bounded pipes, parent result validation, deadlines and Windows Job Object are reused. Numeric startup arguments transmit every Office field plus existing input, decoded-text, aggregate decompression, ratio and parsing-duration limits. Aggregate/ratio switches retain their existing `--pdf-aggregate-limit` and `--pdf-compression-ratio-limit` names but populate shared budget fields. New argument values fail startup validation if invalid, zero, overflowing or out of range. The request/result frame shape is unchanged, so IPC stays at version 2. No unrestricted path, executable selector or fallback parser is added.

The controlled `--synthetic-fixture office-package` mode is selected only by the native harness. Office requests on the ordinary document registry remain unsupported. Parent cancellation and deadlines terminate the subprocess; internal APIs additionally check the shared cancellation token. Process memory policy is read back by existing synthetic Windows tests without attempting memory exhaustion.

## Verification and production gates

Fixtures are generated in memory and never use personal documents. Tests cover package kind/extension mismatch, required components, hostile ZIP structure, duplicates/paths/aliases, descriptors, unsupported compression/encryption/CFB, actual sizes/CRC, repeated reads, resource limits, XML syntax/entities/namespaces/declarations, relationship resolution/cycles/depth/count, cancellation and actual worker budget transmission. Existing M4.B/C/D regressions remain in place. The integration test deliberately gives the child a lower input cap than the parent to demonstrate worker-side input enforcement.

The prerequisite branch was `feature/document-extraction`, the tree was clean, and M4.D was committed at `5bcd041`; HEAD was `1ccfc4d3ecf7b7d4742dc13fb56c72ee39a12301`. Approximately 6.2 GiB physical memory and 93.3 GiB disk space were available. The committed baseline's [Windows CI run 28](https://github.com/ChiRaN-arch/RecallDesk/actions/runs/47381489979) succeeded. That result does not verify these uncommitted changes. No commit, push, PR or new remote CI run is created by this milestone.

Production remains blocked on trusted dependency advisory checks and packaged license notices, parser fuzzing/security review, executable trust and filesystem/network process sandboxing, private managed-storage provisioning and separately approved personal-source integration. Job Objects constrain resources, not filesystem/network privileges. Compound-file discrimination, ZIP64, additional encodings/namespaces, binary media policies and full Office semantics remain unsupported. Synthetic M4.E.2 DOCX adapter work may proceed on this bounded subset after review; this is not production DOCX readiness.

## Completion record

The M4.E.1 verification commands passed locally on Windows with one Cargo build job:

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets --locked -j 1 -- -D warnings`
- `cargo test -p recalldesk-extractor --locked -j 1`
- `cargo test -p recalldesk-database --locked -j 1`
- `cargo test -p recalldesk-search --locked -j 1`
- `cargo test -p recalldesk-indexer --locked -j 1`
- `cargo build -p recalldesk-extractor --locked -j 1`
- `git diff --check`

| Suite     | Passed | Ignored | Notes                                                 |
| --------- | -----: | ------: | ----------------------------------------------------- |
| Extractor |    107 |       1 | 61 library, 17 M4.B, 5 Office worker, 10 PDF, 14 text |
| Database  |     45 |       2 | Existing benchmark and recovery helper ignored        |
| Search    |     27 |       2 | Existing benchmarks ignored                           |
| Indexer   |     17 |       1 | Existing benchmark ignored                            |
| Total     |    196 |       6 | Zero failures; empty worker/doc-test suites add zero  |

The original 48 Office tests are preserved. Targeted acceptance adds 13 regressions (12 internal and one subprocess), bringing Office coverage to 61 tests: 56 internal security tests and 5 integration tests. Existing extractor regressions account for the remaining 46 passes and one ignored Job Object child helper. The extractor totals above are from the acceptance run; database/search/indexer results are retained from the initial M4.E.1 verification and were not rerun during acceptance because their code and public budgets did not change. Ignored subprocess helpers are invoked by their parent tests where applicable. No large benchmark or memory-exhaustion workload was run. Frontend tests, full workspace tests/build and new-change remote CI are not claimed; workspace Clippy did include the desktop crate and completed without the previous memory failure. No global or system build configuration was changed.

Created files:

```text
crates/recalldesk-extractor/src/office/mod.rs
crates/recalldesk-extractor/src/office/package.rs
crates/recalldesk-extractor/src/office/xml.rs
crates/recalldesk-extractor/src/office/tests.rs
crates/recalldesk-extractor/tests/office.rs
crates/recalldesk-extractor/tests/support/office.rs
docs/OFFICE_EXTRACTION.md
```

Modified files:

```text
Cargo.lock
crates/recalldesk-database/src/resource_budget.rs
crates/recalldesk-extractor/Cargo.toml
crates/recalldesk-extractor/src/lib.rs
crates/recalldesk-extractor/src/worker.rs
crates/recalldesk-extractor/src/bin/recalldesk-extractor-worker.rs
CHANGELOG.md
docs/ARCHITECTURE.md
docs/DECISIONS.md
docs/DEVELOPMENT.md
docs/EXTRACTION_ENGINE.md
docs/EXTRACTION_SECURITY.md
docs/PRIVACY.md
docs/ROADMAP.md
```

The scoped patch is ready for review and an approved commit; production activation remains blocked by the gates above. No commit, push, merge or pull request was made. Recommended commit message: `feat(extractor): add secure Office package and XML foundation`. Stop at M4.E.1; M4.E.2 requires a separate request.

## Targeted security acceptance

Review covered the complete uncommitted patch on `feature/document-extraction`, including untracked Office implementation/fixture files, resource-contract changes, worker startup/IPC, registry and desktop integration boundaries. No Critical or High finding was confirmed in this scoped review; that statement is not an advisory or production-security certification.

| Severity                             | Confirmed finding                                                                                                                                                                                                                                                                                               | Fix and regression evidence                                                                                                                                                                                                              |
| ------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Medium                               | ZIP comment archive substitution: preflight accepted the outer directory while the library chose a nested ZIP in its comment and returned `<y/>` instead of validated `<x/>`. This also undermined pre-library directory admission.                                                                             | Reject competing end-record signatures before library allocation and ZIP64 locators before the EOCD; verify library offset/comment and per-entry CRC/method/header positions. Benign comments still pass.                                |
| Low                                  | Failed work remained reusable. A library declared-size error could produce bytes without returning a count, allowing a future internal consumer to retry unaccounted work after errors. The current probe already aborted on its first error. Cached XML reparsing also lacked independent raw-byte accounting. | Permanently fail the shared context on read/parse errors; independently cap cumulative raw XML processing using existing limits. Regressions cover CRC/size errors, retries, attributes and markup-only cached reparsing.                |
| Low                                  | Local/central needed versions were not compared or restricted, accepting mismatched or unsupported version declarations.                                                                                                                                                                                        | Compare versions, flags, method and timestamps; allow only the stated ZIP32 versions/method combinations. Reject strong-encryption extra fields and invalid Stored option flags.                                                         |
| Low                                  | Leading whitespace before an XML declaration was accepted, and text normalization could allocate before the decoded-text check (still bounded by the token cap).                                                                                                                                                | Require declaration position zero, retain BOM support, and account text before normalization.                                                                                                                                            |
| Contract gap, previously fail-closed | Relationship resolution rejected all percent escapes rather than implementing the requested safe decode-before-containment contract. No encoded traversal bypass was demonstrated.                                                                                                                              | Parse the conservative relative URI grammar and decode supported escapes once before canonical containment; reject encoded traversal, structural delimiters, double encoding, malformed escapes, external targets and fragments/queries. |

Additional regressions exercise valid distinct local headers with overlapping ranges, malformed offsets/comments, ZIP64 locators in directory comments, encryption/alias extras, namespace spoofing, disconnected cycles and memoized longest-path enforcement. An actual contained child receives a one-nanosecond deadline while its parent uses a generous deadline; the child reports `TimedOut` and is reaped. Existing memory-policy, cancellation and termination regressions remain passing.

No public resource-limit values, dependencies or IPC frame fields changed during acceptance. The seven Office budget defaults/ranges above remain accurate. The raw-XML processing counter reuses the existing aggregate cap; actual decompression, decoded text, events and traversal retain separate counters. One detection byte and bounded library/token allocations remain explicitly distinguished from hard Windows committed-memory containment. Complete Office parser registration, Tauri extraction APIs, personal/automatic extraction and permanent persistence remain disabled. M4.E.2 is not implemented.

## M4.E.3.E status record (historical)

The earlier M4.E.1/E.2 completion notes above are historical. The current Office package/XML foundation serves contained `docx-core/1`, `xlsx-core/1` and `pptx-core/1` extraction in the same worker architecture. Format-specific hints select the parser while validated package identities and roots remain authoritative; filename extensions do not select a parser. Direct registry calls remain admission markers and return `WorkerExited` without a contained worker. IPC version 5 is enforced in request/response frame headers and JSON envelopes.

## M4.E.5 combined Office integration acceptance (2026-12-05)

Verdict: accepted for synthetic contained-worker integration. The individual
DOCX, XLSX and PPTX parser acceptances remain the source of format-specific
security evidence; this phase checked their shared infrastructure and combined
dispatch proportionately.

The verified pre-edit baseline was 259 extractor tests passing, zero failing and
one ignored, with 361 workspace tests passing, zero failing and six ignored.
Source inspection confirmed that all three parsers reuse the same ZIP32
preflight, canonical package names, content-type/root identification, XML
namespace resolver, relationship graph and cumulative `Work` accounting. The
PPTX reciprocal slide/notes exception is constructed only for exact PPTX part
types and relationship roles; DOCX and XLSX graph traversal stays on the normal
cycle/depth path. Existing wrong-role, wrong-type, cross-format and disconnected
cycle tests cover this boundary.

New synthetic subprocess coverage in
`tests/office_integration.rs` exercises:

- sequential contained DOCX, XLSX and PPTX extraction with wrong filename extensions;
- parser identities and format-specific metadata isolation;
- three mixed-format JobManager jobs, result association and concurrency limits;
- malformed PPTX failure followed by successful DOCX recovery;
- direct registry admission failure for each Office format, proving no uncontained fallback.

The tests also confirm that a valid package with an incorrect filename is still
selected by its explicit format hint and validated package identity. `Unknown`
ZIP input retains the documented conservative Office/DOCX route; XLSX and PPTX
require their explicit spreadsheet/presentation hints. No parser silently falls
back to another format after malformed package identification.

No combined integration defect was confirmed. Shared limitations remain: package
validation is a conservative XML-only ZIP32 profile; parent validators cannot
prove source fidelity from worker output alone; and package, parser, parent,
queued-result and concurrent-worker allocations are additive rather than an
application-wide RSS or retention ceiling. M4.G aggregate memory/retention
admission remains open. Job Objects constrain worker lifecycle/resources but do
not provide filesystem or network isolation. Personal extraction, automatic
indexing, frontend extraction APIs and persistent content storage remain disabled.

### M4.E.5 verification

The final command set passed:

| Command                                                               | Result                          |
| --------------------------------------------------------------------- | ------------------------------- |
| `cargo test -p recalldesk-extractor --locked -j 1`                    | 262 passed, 0 failed, 1 ignored |
| `cargo build -p recalldesk-extractor --locked -j 1`                   | Passed                          |
| `cargo test --workspace --locked -j 1`                                | 364 passed, 0 failed, 6 ignored |
| `cargo build --workspace --locked -j 1`                               | Passed                          |
| `cargo fmt --all --check`                                             | Passed                          |
| `cargo clippy --workspace --all-targets --locked -j 1 -- -D warnings` | Passed                          |
| `npm run format`                                                      | Passed                          |
| `git diff --check`                                                    | Passed                          |

No dependencies, lockfiles, operating-system settings or unrelated files changed.
No production security gate was closed by this milestone. Recommended commit
message: `test(extractor): accept combined Office worker integration`.

XLSX worker resource limits use the established numeric startup arguments and Windows Job Object memory/process controls. Parent validation independently checks worksheet metadata, cell location/role structure, byte/count statistics and public representation budgets. It cannot prove extraction fidelity, source visibility or hidden-element filtering without independently inspecting the original document. Windows Job Objects are not a filesystem/network sandbox. Personal extraction, automatic indexing, frontend extraction APIs and persistence remain disabled. M4.G/M4.H aggregate-memory, executable trust, broader sandboxing, privacy and authorization gates remain open.

# Contained XLSX extraction

## M4.E.3.F engineering acceptance (2026-12-05)

Independent source review covered package/discovery, staged cells, publication,
parent validation, IPC and worker lifecycle. Existing uncommitted implementation
changes were preserved. Acceptance is conditional for synthetic engineering use;
this is not production security approval or complete OOXML fidelity certification.

One Low severity contract defect was reproduced: changing an ordinary cell's
published kind to StoredString, retaining Value role and correct statistics,
passed parent validation. The parser rejects `str` cells without formulas.
The parent now rejects StoredString in Value role; it remains allowed as a
CachedResult following FormulaText. Regression
`parent_rejects_stored_string_without_formula_role` failed before the correction
(`Ok(())` versus expected `Err(IpcProtocol)`) and passes after it. Acceptance code
changes are limited to `src/worker/xlsx_validation.rs` and `tests/xlsx_worker.rs`.

Review traced retained Package/Work reuse, cumulative ZIP/XML counters, canonical
relationships, sparse coordinates, typed values, inert formulas and atomic
publication. Hidden sheets omit public metadata and cells; hidden rows/columns
omit values, formulas and caches. Shared strings are lookup data only. Visible
formulas and caches can still disclose hidden data indirectly.

Publication and parent independently count segments, output bytes and public
metadata. Discovery, XML and staging have separate additive allowances. Payload
accounting excludes allocator capacity, collection nodes, library overhead and
serialization overlap; it is not an application memory ceiling. Parent checks
cannot reconstruct private allocations, cumulative reads, omitted rows or source
visibility, and cannot prove extraction fidelity. Job Objects constrain worker
resources, without filesystem/network isolation.

Production blockers remain executable trust, broader sandboxing, fuzzing,
dependency advisory/license review, private managed storage and separately
approved personal-source integration. No dependencies, protocol or parser identity
changed. Personal extraction, indexing, frontend APIs and persistence remain
disabled. No commit, push or merge was made. Recommended commit message:
`fix(extractor): enforce XLSX stored-string cache roles at parent boundary`.

Final local Windows verification passed:

| Command                                                               | Result                                   |
| --------------------------------------------------------------------- | ---------------------------------------- |
| `cargo test -p recalldesk-extractor --locked -j 1`                    | 203 passed, 0 failed, 1 existing ignored |
| `cargo build -p recalldesk-extractor --locked -j 1`                   | Passed                                   |
| `cargo fmt --all --check`                                             | Passed                                   |
| `cargo clippy --workspace --all-targets --locked -j 1 -- -D warnings` | Passed                                   |
| `git diff --check`                                                    | Passed                                   |
| `npm run format`                                                      | Passed                                   |
| `cargo test --workspace --locked -j 1`                                | 305 passed, 0 failed, 6 ignored          |
| `cargo build --workspace --locked -j 1`                               | Passed                                   |

The baseline extractor run passed 202 tests with one ignored; the focused new
regression accounts for the increase. No resource-related verification failure
occurred. Single-job builds used existing local configuration; paging settings
and unrelated processes were untouched. No remote CI, fuzzing or advisory audit
is claimed. No Critical, High or Medium defect was confirmed in this review.

M4.E.3.A-E implement a bounded XLSX extraction path inside the existing contained Office worker. `xlsx-core/1` is registered only for `DocumentFormat::Spreadsheet`; direct registry extraction fails closed with `WorkerExited`. Parser dispatch uses the format hint and validates the package contents, not the filename extension. The worker reuses the established DOCX containment, IPC framing, startup budgets, cancellation, deadlines and cleanup. All tests use generated in-memory fixtures; no personal extraction, indexing, frontend API, filesystem access or persistence is enabled.

`discover` creates one `Work` and opens one secure `Package`. `discover_package` accepts caller-owned instances, performs one existing whole-package validation, then retains those same instances for bounded workbook/worksheet reads. The workbook comes from the validated root Office relationship, never an assumed `xl/workbook.xml` path. Its kind, resolved content type, transitional SpreadsheetML namespace and workbook root must match. Nonstandard internal paths use the existing relationship resolver and package namespace checks.

The workbook reader collects declarations in XML workbook order. Each worksheet retains a checked one-based logical ordinal, original Unicode name, positive numeric sheet ID, relationship ID, Visible/Hidden/VeryHidden state and validated canonical package-part identity. Missing state means Visible. Sheet IDs need not match logical ordinals. Each declaration must resolve to an internal worksheet relationship with the worksheet content type and a `worksheet` root in the transitional SpreadsheetML namespace. Chartsheets and other sheet kinds are unsupported. Targets cannot be shared by different declarations. ZIP entry order, relationship order and compression do not determine worksheet order.

The supported workbook structure is deliberately narrow: `workbook/sheets/sheet`, with optional `fileVersion`, `workbookPr`, `bookViews/workbookView` and `calcPr` metadata containers. Their metadata attributes are not interpreted. Duplicate top-level containers, unknown structures, non-whitespace text and non-leaf sheet declarations fail. Sheet attributes are limited to name, sheetId, state and the namespaced relationship ID. Empty workbooks are rejected. This is not complete OOXML schema validation.

Names are nonempty, at most 31 UTF-16 code units, contain no controls or `:`, backslash, `/`, `?`, `*`, `[` or `]`, and cannot begin or end with an apostrophe. Name collisions use a conservative locale-independent Unicode uppercase-then-lowercase key; this rejects ASCII case aliases and expanding case aliases such as Straße/STRASSE. It is not complete Unicode normalization or an implementation of every Excel locale rule. Numeric sheet IDs and relationship IDs must be unique. IDs must be positive u32 decimal values; relationship IDs are nonempty, contain no whitespace and are at most 1,024 UTF-8 bytes. Canonical targets must be unique. Missing relationships, wrong relationship roles/types, external targets, mismatched content types, wrong roots/namespaces and late package failures all return only a structured internal error.

## Resource accounting

- Worksheet count is capped at the minimum of `max_document_pages` (reused here as a logical worksheet count), `max_archive_entries` and `max_relationships`. No shared resource-budget contract changes are introduced.
- A separate cumulative metadata allowance equals `max_decoded_text_bytes`. Charges include `size_of::<Workbook>()`, workbook identity bytes, each `size_of::<Worksheet>()`, worksheet-name bytes, comparison-key bytes, two copies of relationship-ID bytes (declaration and uniqueness set), canonical target bytes, and `size_of::<(&str, &Relationship)>()` per workbook relationship in the borrowed lookup index. Count limits also bound uniqueness/index containers. This accounts for payload representations, not allocator capacity, BTree node overhead or an exact RSS ceiling.
- Existing XML decoded-text, retained content-type metadata and discovery metadata allowances remain separate and additive. Whole-application memory admission remains deferred to M4.G as described in DOCX_EXTRACTION.md.
- Whole-package validation reads every entry once. Discovery then re-reads the workbook and each unique declared worksheet once, charging actual bytes and XML processing against the original cumulative `Work.decompressed`, `Work.xml_bytes`, `Work.xml_events` and `Work.xml_text` counters. There is no archive reopen, full validation repeat, counter reset or cache of all entry contents. A worksheet is inspected sequentially for its XML root; cell events have no extraction semantics.
- Discovery and relationship indexing/resolution preserve cancellation/deadline checks; the shared XML parser checks between events and the shared reader checks between chunks. All identifiers and totals use checked conversions/addition. Metadata is returned only after all selected worksheet checks succeed.

## Visibility and deferred policy

Visibility is descriptive workbook metadata, not authorization. Discovery records hidden and veryHidden declarations without exposing cell content. E.3.B extracts visible worksheets only, excluding explicitly hidden rows and columns. Any future inclusion of hidden content requires an explicit policy milestone. Neither Visible nor any other state grants a new source-reading permission.

E.3.C adds inert ordinary formulas and validated stored Boolean/error/date/cache representations. Formula evaluation, date/style conversion, public worksheet worker semantics, defined names, Strict OOXML, workbook feature extensions and worker integration remain deferred. Existing Office security restrictions still reject external relationships, macros, active/embedded content and binary package entries, including ordinary images. Discovery validates package/XML structure and selected roots; it does not establish worksheet cell semantics or text fidelity.

Synthetic regressions cover single/multiple sheets, workbook ordering, Unicode names, all visibility states, nonstandard paths, missing/incompatible/conflicting and external relationships, duplicate IDs and ambiguous names, malformed declarations, content types, roots/namespaces, ZIP ordering/compression, count/metadata/identifier limits, cancellation/deadline, late failure and exact cumulative selected-read/XML accounting. Existing DOCX, Office, PDF, plain-text and extraction-engine regressions remain required.

## E.3.B private cell extraction

`cells::extract` owns one retained Package and Work. It runs full package validation once, passes the validated Identification into the discovery helper, then resolves the optional shared-string relationship and extracts eligible worksheets. Discovery still validates all declared worksheet roots. Extraction re-reads visible worksheet parts through the same bounded reader and XML parser; it does not reopen the archive or repeat whole-package validation. All reads and XML processing remain cumulative, including discovery/root checks and generic XML validation of the shared-string part.

The optional shared-string part is selected solely through the validated workbook sharedStrings relationship, with canonical identity, content-type, root and namespace checks. Multiple sharedStrings relationships fail, including aliases to the same target. Its semantic table is parsed once after generic package validation; declared count/uniqueCount attributes are checked as unsigned integers but never used as capacity reservations or trusted entry counts. Entries support a plain t or ordered rich-text runs, with an explicit formatting-property allowlist. Phonetic rPh text and phoneticPr metadata do not enter cell values. Foreign/unknown structures and mixed plain/run text fail. Literal text is preserved after XML normalization, including Unicode, spaces, tabs and line breaks; xml:space accepts default or preserve. Spreadsheet-specific `_xHHHH_` escape decoding is not implemented in this stage.

E.3.B introduced Empty, Number, SharedString and InlineString private value kinds. Omitted cell type means numeric; supported explicit types are n, s and inlineStr. Numeric lexical values remain stored text with decimal/sign/exponent validation and no floating-point or date conversion. Explicit style indices are not interpreted. Empty cells retain coordinates and a None value, never a fabricated zero/string; an explicit empty inline/shared string retains an empty string. Missing tables, negative/noninteger/overflowing indices and indices beyond actual shared-string entries fail. E.3.C extends these private kinds with validated Boolean/error/date values and stored string formula results as described below.

Each staged visible worksheet owns its discovered identity and sparse ordered Cell records containing the original reference, one-based row/column, typed kind and optional resolved text. Worksheets follow workbook order; rows and cells must appear in strictly increasing row/column order. Duplicate or descending coordinates, contradictory row/cell references, duplicate value/inline containers and malformed structures fail. Cell references require uppercase A1 notation within A1:XFD1048576 and checked arithmetic. No array or allocation uses dimensions, row numbers or sparse coordinate distances as capacity. Dimension and row spans are hints only. All staged output is discarded if any required later part fails.

The supported worksheet structure is a narrow subset: optional dimension, sheetFormatPr and nonoverlapping ordered cols ranges before sheetData, followed by explicit row/c elements. It accepts basic width/style hints but does not interpret them. Missing row/cell references, unsupported elements or attributes, overlapping column declarations, malformed hidden flags, outline/grouping metadata and default zeroHeight visibility fail closed. Hidden column intervals are sparse and searched by binary partitioning. Hidden and veryHidden worksheets produce no extracted worksheet or cell records; they still undergo package/XML and root validation. Explicitly hidden rows and columns produce no cells or text. Shared strings never become independent output, even if unused or referenced only by ineligible cells. This visibility filter is an engineering policy, not a complete authorization or confidentiality mechanism: it does not interpret arbitrary workbook rendering/protection semantics, and source authorization remains a separate boundary.

## E.3.B cumulative limits

Existing discovery metadata and Work allowances remain unchanged. One additional extraction retention counter, capped at max_decoded_text_bytes, charges each shared-string String header and its logical text bytes, every parsed Cell representation and reference bytes, inline text and numeric/index value-buffer bytes (including transient hidden-cell values), stored hidden-column interval tuples and each staged worksheet wrapper. This is cumulative conservative payload accounting; vector capacity, parser stacks, BTree overhead and temporary publication overlap are not exact RSS measurements. Discovery/retained-type, XML-decoded, cell-retention and output allowances remain separate and additive; global memory admission remains M4.G work.

Shared-string entry count, parsed row count, parsed cell count and eligible returned cell count are each capped at max_segments. Row/cell counters are shared across all visible worksheets and include their explicitly hidden rows/cells. Empty eligible cells consume a returned-cell/segment slot. Logical worksheets remain subject to discovery's existing count caps. max_output_text_bytes charges each emitted resolved text value, including every repeated shared-string reference, before copying it. Shared-string references borrow table text during resolution and copy only for eligible budget-admitted cells; numeric and inline values move into results. Text buffer growth and emitted shared-string copies use fallible reservation. No aggregate counter resets between worksheets. XML checks preserve cancellation/deadlines between events; request and part boundaries check the same Work. No private staged result escapes after cancellation or a late validation failure.

E.3.B regressions cover multiple worksheets, plain/rich/inline strings, phonetic exclusion, Unicode/whitespace, repeated references, numeric/empty values, sparse and maximum coordinates, malformed/duplicate cells, missing/malformed/duplicate shared strings, hidden sheets/rows/columns, ambiguous visibility, unsupported cell and structured-formula types, string-entry/retention and row/reference metadata limits, aggregate output across sheets, in-flight cancellation during a later worksheet, late failure and archive-order independence. At that stage XLSX remained unregistered; E.3.E below records the contained-worker integration.

## E.3.C stored types and inert formulas

The existing private cell parser now accepts b (Boolean), e (stored error), d (explicit ISO-style date) and str (stored string formula result), in addition to n/s/inlineStr. Boolean values accept exactly 0 or 1; the raw lexical value remains stored text with a Boolean kind. The supported error tokens are #NULL!, #DIV/0!, #VALUE!, #REF!, #NAME?, #NUM!, #N/A and #GETTING_DATA. Unknown tokens are rejected rather than interpreted as ordinary strings. No rendered Excel display formatting is inferred.

Explicit date cells use a deliberately narrow ASCII ISO profile: YYYY-MM-DD with a real Gregorian date and year 0001 through 9999; optionally T followed by HH:mm:ss, optional fractional seconds and optional Z or signed HH:mm offset. Hours are 00 through 23, minutes/seconds 00 through 59, offsets at most 14:00 (exactly zero minutes at hour 14). Leap years and month/day ranges are checked. Reduced dates/times, year zero, leap seconds and 24:00 are rejected. Valid stored text is retained unchanged; no timezone, locale or Excel serial-date conversion occurs. Numeric cells remain numeric stored text regardless of style indices.

Ordinary f elements contain inert nonempty text. The parser accepts no attributes or only t='normal'. The formula must precede the optional v and cannot be duplicated or coexist with inline/shared-string cell types. Unknown attributes, shared/array/data-table formula types, ref/si reconstruction metadata and unsupported dynamic-array structures fail explicitly. Nested elements, misplaced formulas, duplicate values and contradictory structures fail. Formula text is not evaluated, executed, rewritten, expanded, syntax-checked as an Excel expression or resolved; existing XML normalization/entity decoding is the only text processing. Formulas are not prefixed with an invented equals sign. External-workbook, hyperlink-function or DDE-looking text can remain inert text without any lookup. Actual external package relationships and connections remain rejected by the existing Office policy.

Each private Cell now has optional formula text and an optional CachedValue carrying its own value kind and raw stored text. For a formula cell, ordinary text is None and only cached contains an available result, avoiding duplicated result strings. Cell.kind mirrors the cache kind or Empty when no result exists. A non-formula cell keeps its previous kind/text fields and has no formula/cache. Caches may be numeric, stored string, Boolean, error or explicit date values; they are unverified data and may be stale. RecallDesk never claims it calculated or verified them. The str kind is supported only with a formula. Missing v yields no cache, not a fabricated zero or empty string; an explicit empty str v yields an explicitly present empty cache. The previous empty numeric-v behavior remains an absent value.

Visibility filtering is unchanged. Hidden/veryHidden sheets and explicitly hidden rows or columns emit neither formula nor cached text. Supported formulas/caches in hidden rows/columns are still structurally validated and retention-limited, while hidden sheets remain package/root-validated without cell extraction. Visible formulas or cached values can indirectly reference or reveal hidden content. Filtering is therefore not a confidentiality or authorization boundary. Shared-string entries remain internal lookup data only.

Formula and cache buffers charge the same cumulative retained/decoded allowances before growth. Eligible scalar formula/cache buffers also check their combined size against remaining output allowance before allocation. On publication both formula UTF-8 bytes and cached text bytes count toward aggregate output, across all worksheets; each eligible cell still consumes one cell/segment slot. The enlarged Cell representation (including the optional CachedValue header) is included in existing cell metadata charges. Formula and cache strings move into staged cells without text duplication. Shared Package/Work, sparse coordinates, ordering, cancellation/deadlines and atomic discard on late failure are preserved; counters never reset between cells or sheets. These payload allowances remain additive and are not an exact allocator/RSS ceiling.

Nine E.3.C regression groups cover valid/invalid Booleans, stored errors, valid/invalid dates without style inference, typed formula caches, absent versus explicitly empty caches, unsupported/contradictory formula structures, inert external-reference text and hidden formulas, aggregate formula/cache limits, and cancellation/late failure. At that stage XLSX remained private and unregistered. E.3.D/E add the public source locations, result metadata and versioned contained-worker semantics without changing dependencies or enabling personal extraction, indexing, frontend APIs or persistence.

## E.3.D structured source locations

The extraction contracts now define `WorksheetId`, `WorksheetMetadata`, `SpreadsheetValueKind` and `SpreadsheetContentRole`. `ExtractionResult.worksheets` stores each visible worksheet's ID, name, original one-based workbook ordinal and canonical package-part identity once. IDs are contiguous one-based logical identifiers among visible worksheets in workbook order, including visible empty worksheets. Original ordinals may have gaps where hidden sheets were omitted. Hidden and veryHidden worksheet metadata and content are absent. Neither a name nor a canonical package identity is repeated in each segment.

`SourceLocation::SpreadsheetCell` contains worksheet_id, one-based row/column, value_kind and role. `SpreadsheetValueKind` distinguishes Empty, Number, SharedString, InlineString, Boolean, Error, Date, StoredString and Formula. `SpreadsheetContentRole` distinguishes Value, FormulaText and CachedResult. All spreadsheet segments use SegmentKind::Cell. Locations retain logical cell coordinates, not physical pages or rendered Excel display coordinates.

The private `cells::public::public_result` converts successfully staged values after full extraction validation. Output follows visible workbook order, then row/column order, with formula text first and an available cache next at the same coordinate. Formula segments have Formula kind and FormulaText role; caches retain their stored kind with CachedResult role. A formula with no cache emits only its formula. An explicitly present empty string cache remains a distinct empty cache segment. Ordinary cells emit one Value segment, including an explicit empty text marker of kind Empty for a stored empty cell; no zero or cached result is fabricated. Visible empty worksheets retain metadata with no cell segments. Strings and identities move from staging without cloning their text.

Publication independently recomputes output bytes and cell counts against staged totals. Public segment_count counts actual returned segments, so one formula/cache cell contributes two segments and both text lengths contribute to output_text_bytes. The existing max_segments cap is enforced again against this expansion; exceeding it fails atomically with no text, worksheet metadata or nonzero output statistics. This is intentionally stricter than the private parsed-cell count alone.

A separate cumulative publication metadata allowance equals max_decoded_text_bytes. It charges `size_of::<WorksheetMetadata>()` plus name and canonical identity UTF-8 bytes per visible worksheet, and `size_of::<SourceLocation>()` per emitted segment. Count/ID/byte arithmetic is checked; worksheet counts retain discovery's minimum page/entry/relationship cap. Tests verify the exact cumulative boundary across worksheets. Existing discovery, shared-string/cell retention, decoded XML, output and Work allowances remain unchanged and additive; these limits do not constitute an exact allocator or whole-application RSS ceiling. Publication checks cancellation between cells and between formula/cache emission, checks the original end-to-end deadline, and releases all locally staged metadata/text on any failure.

All non-XLSX result constructors initialize worksheets to empty. The field defaults to empty when absent and is omitted from serialization when empty, preserving the wire output of existing formats. The E.3.D serialization-only state was superseded by E.3.E: protocol version 4 now carries XLSX results, and the parent independently validates their public structure and resource totals.

E.3.D regressions cover public locations and roles, formula/cache separation, hidden metadata omission, visible empty worksheet metadata, deterministic IDs and ordering, local IPC serialization round trips, empty metadata compatibility, exact metadata budgets, formula/cache segment expansion, cancellation during publication and late parser failure. E.3.C formula/date/cache semantics remain unchanged.

## M4.E.3.E contained-worker integration and parent checks

The worker calls the existing staged XLSX extraction pipeline only after the parent has selected the contained worker for the spreadsheet format. The worker returns parser identity `xlsx-core/1`, including on parser-generated failures. Incompatible XLSX or Office package content fails as a structured result and never falls back to in-process parsing. The previous Windows Job Object memory/process policy, assignment before request bytes, one-worker-per-request lifecycle, bounded/supervised IPC, cancellation/deadlines, termination and reaping are unchanged. Existing startup arguments propagate the configured input, output, decoded-text, segment, archive entry/count, decompressed-byte, compression-ratio, XML depth/event/token/attribute, relationship/count/depth, IPC and parsing-duration limits; the process memory cap remains Job Object policy. No content is logged.

Protocol version 4 is required by both the eight-byte frame header and JSON envelope. Version 3 and all other mismatches are rejected. Serialization remains bounded by configured request/response frame caps; reads and writes remain supervised off the parent job thread. TXT, PDF and DOCX continue using the same worker protocol and containment path.

The independent parent validator rejects unexpected DOCX metadata on XLSX and worksheet metadata/SpreadsheetCell locations from other parsers. For XLSX it checks job/parser identities, terminal state/failure shape, contiguous one-based visible worksheet IDs, strictly increasing original workbook ordinals, unique names and package identities, canonical package paths, the parser's supported worksheet-name subset, worksheet references, one-based row/column coordinates within 1,048,576 × 16,384, row/column and worksheet ordering, unique value/formula/cache roles, formula-before-cache ordering, compatible kind/role pairs and stored Boolean, number, error and explicit-date representations. It independently sums emitted UTF-8 output bytes, actual segment counts and the decoded-text-sized representation allowance for worksheet metadata and each cell location. It also checks limits implied by the published ordinals and observed cell locations.

Observed segments establish only lower bounds. They do not prove the total parsed row/cell counts, hidden worksheet/row/column counts or the absence of omitted source elements. More generally, parent structural validation cannot independently prove extraction fidelity, source visibility or correct hidden-content filtering without inspecting the original document. Parser identity is a checked protocol declaration, not cryptographic attestation. Formula evaluation, macro execution and external reference resolution remain absent.

Synthetic subprocess tests cover both direct worker supervision and JobManager dispatch; successful multiple worksheets with typed cells, formulas/caches, an eligible empty worksheet and hidden-sheet omission; custom resource limits; cancellation and deadlines; malformed and late-failing packages; incompatible protocol versions; and direct uncontained rejection. Parent regressions reject forged worksheet IDs/references, duplicate/out-of-order locations, invalid coordinates/roles, caches without formulas, metadata/statistics/resource-total forgeries, cross-format metadata and forged supervisor failures. Existing TXT/PDF/DOCX and worker lifecycle regressions remain required. No dependency, personal extraction, automatic indexing, frontend API or persistence is enabled.

# Structured extraction consumers

M4.G.2 now integrates aggregate admission and queue accounting into JobManager.
Returned/status results share immutable reservation-owning handles; cancellation
alone never releases worker charges. See [current resource ownership and sizing](EXTRACTION_RESOURCES.md#m4g2-manager-integration).
Historical G.1 statements below describe the earlier standalone phase.

M4.F.1/F.2 introduce borrowed consumption of `ExtractionResult`. M4.F.3 reviews
the actual implementation and closes the reproduced validation/accounting gaps
below. This remains synthetic-only extraction, with IPC version 5 unchanged.

## Public API and validation boundary

`ValidatedContent::validate(&ExtractionRequest, &ExtractionResult, &ResourceBudget)`
returns `Result<ValidatedContent<'_>, ValidatedContentError>`. It reuses
`worker::validate_result`, including the format-specific DOCX, XLSX and PPTX parent
validators. There is no second, weaker consumer validator.

`ValidatedContent` has a private field and no public unchecked constructor,
`Default`, deserialization, conversion or mutable accessor. Its lifetime borrows
only the result; safe Rust prevents changing or destroying that result while its
borrowed content is used. The request and budget are checked at construction and
are not retained. `ResolvedSegment` also has private fields and only borrowed
accessors. Public `ResolvedMetadata` values do not construct a validated view.

Parent validation checks the budget configuration, input-size admission, job ID,
state/failure consistency, recomputed text/count statistics, output/decoded-text
limits, response serialization limit, and applicable format metadata/location
invariants. Office parser declarations must match `docx-core/1`, `xlsx-core/1` or
`pptx-core/1`; TXT/source and PDF currently have no `parser_identity` declaration.
Shared Office metadata and locations cannot cross formats. PDF deliberately
also carries text encoding metadata. A malformed result returns
`ValidatedContentError::Invalid(ExtractionFailure)`.

Only `Completed` and parser-supported `Partial` results create content. TXT/source,
PDF and the synthetic parser support partial output; current Office validators
reject partial DOCX/XLSX/PPTX output. Valid failed/cancelled results return
`NoContent(state)`; malformed failed results can instead return `Invalid`.
Successful empty results are valid and yield empty iterators. A partial PDF can
count a processed page whose text was withheld at the segment limit; its
published page count still equals its published segments. Consumers must retain
partial status, warnings and statistics rather than present it as complete.

### Structural validity is not provenance

The caller must supply the original request and applicable budget from its own
job lifecycle. `ExtractionResult` carries a job ID, not the authorized source
identity or a digest of request bytes. A caller can supply another same-ID,
same-length request or a more permissive valid budget and obtain structural
acceptance. Parser identity is a declaration, not attestation. Validation does not
reparse source bytes, compare emitted text to the document, establish worker
origin, authorize a file, or verify source visibility/fidelity.

Budget validation does not retroactively measure parser work, elapsed time,
worker memory, original IPC request admission, decompression, total hidden source
elements or global retained memory. Existing scheduling, containment and parser
checks remain responsible for those limits. Observable output establishes only
the structural lower bounds checked by each parent validator. Legacy inline
location variants receive the existing parent checks, not a new source-reparsing
guarantee. Keep the application-owned job/source association alongside the view.

## Resolution and original coordinates

| API                                  | Result                                                                                                   |
| ------------------------------------ | -------------------------------------------------------------------------------------------------------- |
| `result()`                           | `&ExtractionResult`, including state, optional parser identity, warnings, statistics and format metadata |
| `segments()`                         | Exact-size iterator over `&TextSegment` in published order                                               |
| `resolve(index)`                     | `Result<ResolvedSegment<'_>, LocationResolutionError>` for a position in this result                     |
| `resolved_segments()`                | Exact-size iterator over resolution results in that same order                                           |
| `ResolvedSegment::segment()`         | Original `&TextSegment`, including format-specific `kind`                                                |
| `text()`, `location()`, `metadata()` | Borrowed text, original typed location, and a copy of the borrowed metadata enum                         |

There is no resolver accepting an external raw segment. An index is local to its
view and cannot identify a segment from another extraction. Reusing a numeric
index with another view resolves that other view's segment; callers must keep
the job association. Out-of-range indexes, including `usize::MAX` and index zero
on an empty result, return `SegmentOutOfBounds`.

| Location                                           | Resolution and retained information                                                                                                                                                                             |
| -------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| TXT/source `Line`, `LineRange`, `ByteRange`        | `Inline`; original line numbers and source byte ranges, including encoding-dependent byte offsets                                                                                                               |
| PDF `Page`                                         | `Inline`; original page number, with empty/unpublished-page gaps retained                                                                                                                                       |
| DOCX body `Paragraph`, `Heading`, `TableParagraph` | `Inline`; original paragraph/heading level, physical table/row/cell/paragraph coordinates and nested ancestors                                                                                                  |
| DOCX `DocumentPart`                                | `DocumentPart(&DocumentPartMetadata)`; header/footer kind, canonical identity, direct section/reference associations, plus original part-local typed location                                                   |
| XLSX `SpreadsheetCell`                             | `Worksheet(&WorksheetMetadata)`; worksheet name, canonical identity, original workbook ordinal, plus physical row/column, value kind and content role                                                           |
| PPTX `PresentationText`, `PresentationTableCell`   | `Slide(&PresentationSlideMetadata)`; canonical slide/optional notes identity and original presentation ordinal, plus shape/frame ID, ancestor groups, title kind, table coordinates, paragraph and content role |
| Remaining legacy inline variants                   | `Inline`; preserve the recorded typed fields without inferring rendered layout                                                                                                                                  |

Formula text and cached values remain separate roles at the same coordinate;
caches are stored, unverified values, not recalculated answers. Speaker notes
remain distinguishable from slide text and require a notes identity. Shared IDs
are dense one-based indexes; original workbook/presentation ordinals are separate
and may have gaps. Resolution never renumbers either source coordinates or
published order. Missing/contradictory references are rejected at construction;
the resolver also defensively returns `MissingMetadata` for an absent identity.

## Ownership and actual cost

Resolution uses checked subtraction, checked `u32` to `usize` conversion, slice
`get` and an ID equality check. DOCX and XLSX validators explicitly enforce
one-based metadata IDs in vector order; PPTX independently enforces the same
invariant. Resolution therefore uses direct indexing without metadata scans,
caches or added lookup structures. There is no unchecked consumer indexing,
string formatting, cloning, allocation or repeated full-result validation.

`result()`, `resolve(index)` and the segment accessors take O(1) time and O(1)
extra space. Creating either iterator takes O(1); traversing n segments takes
O(n) and constant iterator space, excluding work the caller performs. All text,
locations and metadata remain owned by the original result. These claims follow
from source inspection and pointer-identity assertions, not an allocator or
throughput benchmark.

Initial validation is deliberately more expensive: it makes full output passes,
allocates Office `BTreeMap`/`BTreeSet` state and normalized identity strings, and
serializes a bounded result frame into a temporary `Vec<u8>`. With n segments,
m shared entries/associations/observed structures, bounded ancestry depth and b
serialized bytes, a conservative cost is O(b + (n + m) log(n + m + 1)) time and
O(b + n + m) auxiliary storage. Inline-only formats avoid the Office tree work.
The serialization buffer is bounded by the configured response cap; the
validation allocations as a whole are not an application RSS bound. Calling
`validate` again repeats all this work. Keep one view while consuming a result.

## Minimal Rust usage

The same API example is compiled as a Rust documentation test in `consumer.rs`.
Real consumers can retain the structured errors instead of mapping them to
static messages as this small example does.

```rust
use recalldesk_extractor::{
    ExtractionRequest, ExtractionResult, ResourceBudget, ValidatedContent,
};

fn consume(
    request: &ExtractionRequest,
    result: &ExtractionResult,
    budget: &ResourceBudget,
) -> Result<(), &'static str> {
    let content = ValidatedContent::validate(request, result, budget)
        .map_err(|_| "invalid or unavailable content")?;
    let _status = content.result().state;
    for item in content.resolved_segments() {
        let resolved = item.map_err(|_| "invalid location reference")?;
        let _borrowed = (resolved.text(), resolved.location(), resolved.metadata());
    }
    Ok(())
}
```

## M5 expectations and remaining limits

Future consumers can use `result()` for status, optional parser identity,
warnings/statistics, and `resolved_segments()` for deterministic borrowed text,
original typed coordinates, content roles and shared metadata. Preserve segment
boundaries, physical coordinates, ordinal gaps, formula/cache distinctions and
notes roles. Do not store borrowed references beyond the result's lifetime or
invent completeness from a partial result. An index is not a persistent segment
ID. Citation formatting, persistent identifiers, indexing and storage are outside
M4.F.3.

M4.G.1 implements the standalone [aggregate reservation ledger](EXTRACTION_RESOURCES.md).
Parent/worker admission and retention wiring remain M4.G.2 work. Initial content
validation scratch, caller-owned results and status clones must be covered by
that ownership design; consuming a result does not necessarily free its memory.
Worker packaging/trust, filesystem/network isolation, privacy and personal-source
authorization/lifecycle remain production gates. This acceptance introduces no
personal extraction, automatic indexing, frontend APIs or persistent content.

## M4.F.3 engineering acceptance (2026-12-05)

Actual pre-change baseline: **267 passed, 0 failed, 1 ignored**. The reported
borrowed API and constant-time/allocation-free per-segment lookup were confirmed
by inspecting `consumer.rs`, contracts, all parent validators and actual tests.
No consumer construction bypass or unrelated-result metadata lookup was found.

Findings, ordered by severity (all medium; no high-severity finding):

1. **Public validation skipped budget/input admission.** A 1,025-byte synthetic
   TXT request passed with a valid 1,024-byte input cap; a budget with zero
   concurrent jobs also passed. The regression observed `[false, false]` for
   expected rejections. The shared parent entry now calls `reject_input_size`,
   which also runs the existing budget validator, before format checks.
2. **PDF parent validation accepted observable contradictions and over-budget
   successful output.** Two-page synthetic output passed with zero declared
   text pages, one processed page, a forged larger completed total, or Line
   segment kind; it also passed a one-page budget. Regressions failed before
   the fix. Parent checks now enforce successful page admission, published-page
   counts, completed page accounting, Page kinds and processed-page bounds.
   Partial output keeps its supported weaker processed-page accounting.
3. **Late PDF resource failure retained discarded-output statistics.** A short
   first page followed by a 2,048-character page under a 1,024-byte output cap
   discarded segments but reported `(6 bytes, 1 segment)`. Statistics now report
   `(0, 0)`, and the failed result passes parent structural validation while
   remaining unavailable to content consumers.

The resolver also uses explicit checked integer conversion; its prior casts were
lossless on the Windows x64 target. No new lookup architecture was needed. The
existing PPTX exact-metadata-cap regression now uses a longer synthetic canonical
identity so both boundary budgets satisfy the shared 1,024-byte minimum.

Five focused test functions were added, and existing assertions were extended
for borrowed text/shared metadata, exact iterator size, extreme invalid indexes,
metadata-vector reordering and nested DOCX header/footer resolution. Existing
tests already cover failed/cancelled content, empty success, partial TXT, invalid
shared IDs/references, statistics, parser/job identity and cross-format isolation;
those checks are reused rather than duplicated. Partial PDF coverage preserves
page 2 after an empty page and verifies a withheld processed page is permitted.
One compiled usage example supplements runtime tests.

**Verdict: accepted for the M4.F.3 synthetic structured-consumer scope after the
targeted fixes.** All required checks completed on Windows x64 without resource
exceptions or operating-system changes:

| Command                                                               | Final result                                                                 |
| --------------------------------------------------------------------- | ---------------------------------------------------------------------------- |
| `cargo test -p recalldesk-extractor --locked -j 1`                    | 273 passed, 0 failed, 1 ignored: 272 runtime tests and 1 compiled usage test |
| `cargo build -p recalldesk-extractor --locked -j 1`                   | Passed                                                                       |
| `cargo test --workspace --locked -j 1`                                | 375 passed, 0 failed, 6 ignored: 374 runtime tests and 1 compiled usage test |
| `cargo build --workspace --locked -j 1`                               | Passed                                                                       |
| `cargo fmt --all --check`                                             | Passed                                                                       |
| `cargo clippy --workspace --all-targets --locked -j 1 -- -D warnings` | Passed                                                                       |
| `npm run format`                                                      | Passed                                                                       |
| `git diff --check`                                                    | Passed                                                                       |

Extractor runtime breakdown: 168 library tests, 19 DOCX core, 8 DOCX worker,
17 extractor/worker lifecycle, 5 Office, 4 Office integration, 14 PDF, 11 PPTX,
16 TXT/source and 10 XLSX; the existing ignored library helper remains ignored.
Workspace totals by crate, including the usage test: extractor 273, application
service 13, database 45, discovery/indexer 17, search 27, desktop 0.

The first broad run caught the PPTX test's invalid sub-minimum budget. Its
boundary fixture was corrected; both the workspace run and the final
extractor-only rerun passed. No remaining verification failure was suppressed.
Verification/reproduction logs are local temporary artifacts under
`$env:TEMP\recalldesk-m4f3-acceptance`. If future Windows commit pressure prevents
builds, use only the process-local low-memory options in
[desktop development](DESKTOP_PROTOTYPE.md); no global configuration change is
part of this acceptance.

Files changed during M4.F.3:

| File                                                      | Change                                                                                      |
| --------------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| `crates/recalldesk-extractor/src/consumer.rs`             | Checked lookup conversion, boundary/cost documentation and compiled example                 |
| `crates/recalldesk-extractor/src/worker.rs`               | Shared budget/input admission and PDF structural checks                                     |
| `crates/recalldesk-extractor/src/pdf.rs`                  | Clear discarded-output statistics on late resource failure                                  |
| `crates/recalldesk-extractor/src/office/docx/tests.rs`    | Resolve existing nested header/footer fixture and assert borrowed identities                |
| `crates/recalldesk-extractor/tests/support/resolution.rs` | Strengthen shared borrowing, order and invalid-index assertions                             |
| `crates/recalldesk-extractor/tests/text.rs`               | Budget/input admission regression                                                           |
| `crates/recalldesk-extractor/tests/pdf.rs`                | Contradictory metadata, page budget, discarded statistics and supported partial regressions |
| `crates/recalldesk-extractor/tests/pptx_worker.rs`        | Keep exact metadata-boundary test within valid shared budgets                               |
| `docs/STRUCTURED_OUTPUT.md`                               | Final API, boundary, cost, limitations and acceptance record                                |
| `docs/EXTRACTION_ENGINE.md`                               | Current M4.F.3 behavior and trust/cost distinction                                          |

All uncommitted M4.F.1/F.2 work was preserved, including unchanged existing edits
to `src/lib.rs`, `tests/docx_worker.rs`, `tests/office_integration.rs` and
`tests/xlsx_worker.rs` in the extractor crate. No dependencies, manifests,
lockfiles, IPC fields or protocol version changed. No M5 indexing, M4.G
architecture, production activation, commit, push or merge was performed.

Recommended commit message: `fix(extractor): finalize M4.F structured-output acceptance`.

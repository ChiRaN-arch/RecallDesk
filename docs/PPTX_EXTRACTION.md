# Contained PPTX slide and speaker-note extraction

Current milestone: M4.E.4.F completes engineering acceptance of contained
`pptx-core/1` extraction over IPC version 5 with independent parent validation.
The final acceptance section records fixes, verification and production gates.
Earlier milestone sections below retain their historical status statements.

M4.E.4.A adds private discovery in `office/pptx.rs`. No PPTX parser is registered,
no worker dispatch or public source-location contract is added, and IPC remains
version 4. Discovery emits no text, tables, titles or speaker notes. Synthetic
fixtures are the only callers; the module's intentional dead-code allowance keeps
the prepared implementation compiled without creating a production entry point.

## Discovery contract

The existing Office root relationship identifies the presentation main part.
Its content type must be
`application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml`
and its root must be `presentation` in the transitional PresentationML namespace
`http://schemas.openxmlformats.org/presentationml/2006/main`.

The supported presentation subset is `presentation/sldIdLst/sldId`. An omitted
list or an empty list is a valid empty presentation. Duplicate lists, non-leaf
slide declarations, non-whitespace text, unknown attributes/elements and foreign
namespaces fail explicitly. Other presentation structures, including custom
shows, masters, dimensions and extension containers, are deferred in this narrow
subset. Discovery is not full OOXML schema validation or general PPTX compatibility.

Slides retain their one-based original presentation ordinal, numeric slide ID,
relationship ID, canonical package identity and visibility. IDs use the supported
decimal range 256 through 2,147,483,647; numeric aliases collide. Relationship IDs
are nonempty, at most 1,024 UTF-8 bytes and contain no whitespace. Both ID kinds
must be unique. Order comes solely from the presentation list, independent of
filenames, ZIP order, compression and relationship declaration order. No title
is inferred from a filename or common-slide name.

Each declaration must select an existing internal relationship of exact type
`http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide`,
with content type
`application/vnd.openxmlformats-officedocument.presentationml.slide+xml` and
root `sld` in the transitional PresentationML namespace. Canonical targets must
be unique, including different URI spellings resolving to the same target.
Nonstandard internal paths use the existing decode-once relationship resolver.
Missing, duplicate, conflicting, external or incompatible relationships fail.

## Visibility

Visibility is read only from the slide root's unqualified `show` attribute.
Absent means visible, following the [OOXML slide definition](https://learn.microsoft.com/en-us/dotnet/api/documentformat.openxml.presentation.slide?view=openxml-3.0.1).
The supported Boolean spellings are `true`, `1`, `false` and `0`; whitespace-padded
or other spellings fail conservatively. Duplicate attributes, namespaced `show`
spoofs, unsupported root attributes and visibility on slide-list declarations
fail. The other supported root attributes, `showMasterSp` and `showMasterPhAnim`,
must also be valid Booleans; they do not determine whole-slide visibility.

Hidden slides remain private discovery records and undergo the same validation
and accounting. `eligible_slides()` excludes them without renumbering later slides.
Future text and notes consumers must use this eligibility rule. No content or
metadata is publicly published at this milestone. Visibility is descriptive
policy, not source authorization or complete confidentiality: other slides and
future notes/content may indirectly reveal information about a hidden slide.
Shape-level visibility and rendering semantics are not implemented.

Slide descendants receive bounded generic XML validation only. Their semantics
are not approved for extraction by successful discovery. Future extraction must
validate supported shape/text/notes structures independently; it cannot treat
this discovery result as proof of rendering, content fidelity or hidden shapes.

## Resources and failure behavior

`discover` opens one secure `Package` and one `Work`. `discover_package` validates
the whole package once; `discover_identified` also supports reusing an existing
validated identification with those same caller-owned objects. It then rereads
the presentation once and each unique selected slide once. No archive reopen,
second full validation, all-entry cache or per-slide counter reset is introduced.

Every reread charges actual decompression; every parse charges raw XML bytes,
events and decoded text against the original cumulative counters. All existing
ZIP entry/count/ratio, relationship count/depth and XML limits remain in force.
Slide count is capped at the minimum of `max_document_pages`,
`max_archive_entries` and `max_relationships`, including hidden slides.

A separate discovery metadata allowance equals `max_decoded_text_bytes` and
charges `size_of::<Presentation>()`, the presentation identity bytes, each
`size_of::<Slide>()`, two copies of each relationship ID (record and uniqueness
set), each canonical target's bytes, and
`size_of::<(&str, &Relationship)>()` for each indexed presentation relationship.
Checked count/byte arithmetic and admission precede metadata retention; slide
vector reservation is fallible. Count limits also bound sets and indexes.
This is payload accounting: allocator capacity, tree-node overhead, parser/library
allocations and transient entry buffers are not an exact RSS ceiling. Existing
XML, package metadata and discovery allowances are separate and additive;
application-wide admission/memory work remains M4.G.

Cancellation and the original deadline are checked by shared readers/parsers and
through relationship/discovery loops. Any late package, slide, resource,
cancellation or deadline failure returns only a structured error; all local
staged discovery metadata is discarded. No partial result is published.

## Regression coverage and deferred work

Twelve synthetic test groups cover single/empty/multiple presentations, list
order versus filenames/ZIP/compression, nonstandard paths and escaped aliases,
visibility defaults/Boolean validation, hidden eligibility and original ordinals,
duplicate/malformed identifiers, missing/duplicate/external/conflicting/wrong-role
relationships, content types/roots/namespaces, count/metadata/identifier limits,
exact cumulative reread/XML boundaries, cancellation during a later slide,
deadline and late failure. Existing extractor regressions remain required.

The verified pre-edit baseline was 203 extractor passes (one ignored) and 305
workspace passes (six ignored). No existing changes were present at task start.

Final verification passed: `cargo test -p recalldesk-extractor --locked -j 1`
ran 215 passing tests, zero failed and one existing ignored helper, including
the 12 new PPTX test groups. `cargo fmt --all --check`,
`cargo clippy -p recalldesk-extractor --all-targets --locked -j 1 -- -D warnings`,
`git diff --check` and `npm run format` passed. Full workspace tests were used
to establish the 305-pass baseline before edits; a post-change full workspace
run is not claimed. No commit, push or merge was performed.

Text, tables, shape visibility, layouts/master semantics, rendering, public PPTX
contracts and worker integration were deferred at E.4.A. The shared Office
profile still rejects external relationships and binary media, including ordinary
images, and validates the complete relationship graph. Normal cyclic master/layout
graphs may therefore be unsupported. No external resource, embedded object or
executable is followed or run. Dependencies and shared budget fields are unchanged.
Personal extraction, automatic indexing, frontend APIs and persistence remain
disabled. Existing managed-storage, packaging/trust, sandboxing, fuzzing and
dependency/security review production gates remain open. The discovery milestone
stopped at M4.E.4.A; the following sections record separately requested E.4.B
and E.4.C work.

## M4.E.4.B private slide text, shapes and tables

`pptx/content.rs` reuses one Package and Work: whole-package identification runs
once, discovery validates the presentation and selected slide identities, then
each eligible visible slide is read once more for content. All rereads and XML
processing charge the original cumulative counters. Hidden slides receive
package/root validation and never enter the staged content collection. The
existing uncommitted E.4.A implementation and documentation were preserved.

The private staged presentation owns slide identities once. Each slide owns
visible ShapeMetadata records (numeric ID, ancestor group IDs and explicit title
classification) and ordered Paragraph records (shape ID, local paragraph ordinal,
optional physical table/row/cell location, text). Complete slide identities and
ancestor vectors are not copied into every paragraph. Empty paragraphs remain
explicit empty strings; empty slides retain identity without invented content.

### Text and ordering

The supported content subset is `p:sld/p:cSld/p:spTree`, with ordinary `p:sp`
text shapes, nested `p:grpSp` and table-bearing `p:graphicFrame`. Each shape/group
requires its corresponding nonvisual wrapper before properties/content. IDs are
positive decimal u32 values, unique across the entire slide, including the root
shape-tree group and hidden shapes. They are local to each slide. Duplicate or
contradictory wrappers, unsupported shape children and late nonvisual metadata
fail explicitly. Shapes and paragraphs follow XML tree order; no visual reading
order, geometric positioning or slide-layout ordering is inferred.

Text bodies require `a:bodyPr`, `a:lstStyle`, then ordered `a:p` paragraphs.
Ordinary runs (`a:r/a:t`), fields (`a:fld/a:t`) and `a:br` are supported. Adjacent
runs join within one paragraph; breaks append a line feed. Paragraphs remain
separate. Unicode, spaces, tabs and newlines in `a:t` survive XML normalization;
`xml:space` accepts default/preserve. Duplicate text containers, nested text,
unknown text-bearing structures and invalid xml:space values fail. Field IDs must
be nonempty bounded identifiers; only their stored display text is retained.
Field types, values and update state are not evaluated or verified.

Explicit `p:nvSpPr/p:nvPr/p:ph type='title'` and `type='ctrTitle'` classify a
shape's paragraphs through its shared shape metadata. Shape names, descriptions,
font size and position never imply titles. Missing or inherited placeholder type
does not imply a title; layouts, masters and inherited placeholder semantics are
not resolved. Other supported placeholder types remain ordinary content.

Hyperlink display text remains ordinary run text. `a:hlinkClick`/`hlinkMouseOver`
metadata is accepted in supported run/nonvisual properties, without emitting
attributes, executing actions or loading targets. A specified relationship ID
must name a validated slide relationship of hyperlink type. It is not opened.
The shared package profile still rejects external relationships, including normal
external web hyperlinks, even when unused. Thus display-only support does not
make externally linked packages acceptable.

### Supported visibility and non-content properties

The unqualified `p:cNvPr hidden` Boolean controls explicit shape visibility; absent
means visible. Supported spellings are true/false/1/0; malformed, duplicate or
namespaced declarations fail. Hidden groups suppress all descendants even when
a child says hidden=false. Hidden shapes/groups emit neither paragraphs nor
ShapeMetadata, but their supported structures still undergo validation and
consume shape/paragraph/table/retention limits. The enclosing slide's eligibility
check precedes all content extraction.

This is not complete rendered visibility or confidentiality. Geometry, clipping,
opacity, animations, off-slide placement and presentation application settings
are not interpreted. Layout/master inheritance and alternative renderings remain
unsupported. No content is currently published through public APIs.

Formatting is ignored only through explicit parent/child and attribute
allowlists: selected shape/group transforms and preset geometry, simple fills,
lines and locks, basic body/paragraph/run properties, font references, autofit,
table/cell properties and table style IDs. These values never become content;
geometry formula attributes are inert. Unknown elements, unknown attributes,
text in non-text properties and unsupported nesting fail. Property values are
not a complete OOXML schema or renderer validation. Empty list styles and a
limited paragraph-format subset are supported; general inherited styles are not.

Charts, SmartArt, pictures, connectors, embedded objects, animation/timing,
extension lists and other unknown shape/graphic content fail as Unsupported,
including inside hidden shapes on an eligible slide. They are never generic text
sources. Harmless allowlisted formatting is safely ignored; unsupported content
that might carry text is rejected rather than silently omitted. The Office
XML-only package policy additionally rejects binary images/media and executable
or embedded relationships before slide extraction.

### Physical tables and merges

Only a graphic frame containing one `a:graphic/a:graphicData` with the exact
DrawingML table URI and one `a:tbl` is supported. Tables require `a:tblPr`, a
nonempty `a:tblGrid`, then rows. Each `a:tr` has exactly one physical `a:tc` per
grid column. Grid widths and row heights use the supported positive-u32 lexical
subset. Each cell contains one text body followed by cell properties.

Table ordinals start at one per slide in shape-tree order, including hidden
tables. Rows and cells are one-based physical positions. Paragraph ordinals
restart in each cell text body. Multiple runs, breaks, fields and paragraphs use
the same text rules as ordinary shapes.

The supported merge subset consists of nonoverlapping rectangular regions whose
top-left anchor specifies positive gridSpan/rowSpan within actual table bounds.
Covered cells must have exactly the hMerge/vMerge flags implied by their
positions relative to that anchor. Continuations must have absent/unit spans;
variants repeating nonunit spans on continuations are explicitly unsupported.
Orphan flags, missing flags, overlapping regions, out-of-range/zero spans and
wrong physical row widths fail. An admitted physical-slot ownership matrix
validates the declarations; declared spans cannot allocate arbitrary logical
cells. Each physical cell's stored paragraphs are retained once, including any
stored continuation text. Anchor text is never copied into covered cells and no
rendered/logical geometry is invented. This is a conservative merge profile;
it is not a general PowerPoint table renderer. See Microsoft's
[DrawingML merge rules](https://learn.microsoft.com/en-us/openspecs/office_standards/ms-oi29500/f9366bfc-1f6c-4e97-a2f5-40f83aebb61c).

### Cumulative resources and atomic staging

No shared resource-budget fields were added or unrelated PDF limits reused.

| Existing limit                                                             | E.4.B mapping                                                                                                                                         |
| -------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------- |
| max_segments                                                               | Separate aggregate caps for parsed shapes (including root groups), paragraphs, tables, physical rows, physical cells and potential emitted paragraphs |
| max_xml_depth                                                              | Existing XML cap; group traversal also checks it and has a conservative maximum of eight group levels including the root tree                         |
| max_decoded_text_bytes                                                     | Existing cumulative decoded XML cap plus a separate cumulative content retention allowance                                                            |
| max_output_text_bytes                                                      | Aggregate eligible paragraph UTF-8 bytes, including explicit breaks, checked before paragraph-buffer growth                                           |
| Existing entry/decompression/XML/event/token/attribute/relationship limits | Continue unchanged across identification, discovery and content reads                                                                                 |
| parsing_duration and cancellation                                          | Original Work, checked during XML, semantic traversal, merge validation, hyperlink validation and text accumulation                                   |

The same bounded XML event parser builds a one-slide arena to validate
nonvisual ordering, visibility and table structures before returning content.
No additional ZIP/XML parser or all-package cache is introduced. Arena nodes
move parsed elements instead of cloning attributes. Its allowance charges each
TreeNode header, namespace/local-name bytes, attribute tuple headers and payload,
child indices and stored text/style-ID bytes. Before staging, the same retention
counter charges SlideContent and ShapeMetadata/Paragraph headers, ancestor/group
path payload, output text copies and table ownership slots. Counts and byte
arithmetic are checked; growing arena/output vectors and text buffers use
fallible reservation. Counts and retention are conservative cumulative work
charges, even after earlier slide arenas and table scratch buffers are dropped.

These are additive payload allowances, not an allocator/RSS ceiling. Discovery
and package metadata have their existing separate allowances. XML emits bounded
temporary owned tokens before arena admission, and parser stacks, BTree nodes,
vector capacity, entry buffers and allocator overhead remain outside exact
payload accounting. No claim of application-wide memory admission or process
isolation follows from this private parser; M4.G/M4.H gates remain open.

Nothing is published while parsing. Cancellation, timeout, resource failure or
any later unsupported/malformed slide discards all staged slide/shape/text
records and returns only an error. Synthetic traversal hooks are compiled only
under cfg(test) and do not create a runtime dispatch mode.

### E.4.B regression coverage and boundaries

Seventeen new synthetic test groups cover ordered visible slides and hidden
ordinal gaps; explicit title types; Unicode/whitespace/entities/fields/breaks;
hyperlink display and external rejection; nested ancestor context; hidden shapes,
groups and tables; malformed visibility and duplicate identities; physical table
locations; supported merges and contradictory grids/flags; cell paragraphs and
aggregate table limits; unsupported content versus safely ignored formatting;
empty paragraphs/slides; cumulative shape/paragraph/table/output/metadata/depth
limits; cancellation during a later slide; deadline and late atomic failure;
and exact retained-Package read/XML counters.

Speaker notes, public PPTX contracts, worker registration, rendering and personal
source integration were deferred at E.4.B. No dependencies, IPC version, frontend
API, indexing or persistence behavior changed. No commit, push or merge was performed.
Stop after M4.E.4.B.

E.4.B final local verification (2026-12-05):

| Command                                                                           | Result                                   |
| --------------------------------------------------------------------------------- | ---------------------------------------- |
| `cargo test -p recalldesk-extractor --locked -j 1`                                | 232 passed, 0 failed, 1 existing ignored |
| `cargo fmt --all --check`                                                         | Passed                                   |
| `cargo clippy -p recalldesk-extractor --all-targets --locked -j 1 -- -D warnings` | Passed                                   |
| `git diff --check`                                                                | Passed                                   |
| `npm run format`                                                                  | Passed                                   |

The verified E.4.B pre-edit extractor baseline was 215 passes and one ignored.
The first Clippy run flagged the private title enum naming; renaming its type
resolved the warning and the final command passed without lint suppressions.
Full workspace tests/build, remote CI and a new advisory/fuzzing audit were not
requested or run for E.4.B. No resource-related verification failure occurred.

## M4.E.4.C private speaker notes

Speaker notes are staged only for visible slides and only after that slide's
ordinary shape/table paragraphs. A slide without a notes relationship is valid.
Notes are selected solely through the slide's validated internal
`relationships/notesSlide` edge; filenames and slide-number suffixes are never
used to infer a notes part. The notes part must have the notes-slide content
type and a `p:notes` root in the supported PresentationML namespace. It must
contain exactly one reciprocal `relationships/slide` edge back to the original
slide. Notes-part identities cannot be shared by multiple slides. Duplicate or
ambiguous associations, missing targets, invalid roles/types, wrong roots,
unsupported relationship structures and external targets fail closed.

At most one correctly typed notes-master relationship is accepted; its target
is validated by package identification but is never read as speaker-note text.
Notes-part relationships are limited to the reciprocal slide link, an optional
notes-master link and supported hyperlink relationships. Hyperlink display text
is staged as ordinary run text; relationship targets undergo package-level
validation but target content is not opened or fetched for notes extraction. The
shared Office package policy still rejects external relationships globally.

Only a notes shape with an explicit `p:ph type="body"` is a speaker-notes
source. Arbitrary text boxes and shapes without that explicit placeholder are
never classified as notes. Other recognized placeholders—including slide image,
slide number, date, header and footer—are validated through the existing
DrawingML text grammar when they carry text, but their text is discarded.
Supported body paragraphs reuse the slide parser's ordered run, Unicode,
whitespace, explicit line-break, field-display and inert hyperlink-display
handling. Fields are not evaluated. Notes paragraph ordinals are one-based and
local to the body placeholder. Empty body placeholders retain notes-part and
visible body-shape identity without inventing paragraphs.

Placeholder inheritance from layouts and masters is not resolved. A body
placeholder whose type is inherited rather than explicitly stored is therefore
not treated as speaker notes; layout/master text and placeholder styling are
not incorporated. This can omit notes that rely on inherited placeholder
semantics, and does not attempt general PowerPoint rendering compatibility.

The original slide visibility boundary runs before notes-part reads or staging.
Hidden-slide notes produce no private notes record, body identity or text. For
eligible slides, explicit shape/group `hidden` declarations are validated;
hidden notes shapes/groups suppress body identity and text, and a descendant
explicitly marked visible under a hidden ancestor is rejected as contradictory.
This limited policy does not reproduce rendered visibility or establish
confidentiality; other visible presentation content may disclose related facts.

The private staged slide keeps its original presentation ordinal and owns one
optional speaker-notes record containing the validated notes-part identity,
supported body shape ID and ordered note paragraphs. Shared metadata is stored
once per slide/notes part, not copied into each paragraph. The common
`Package`/`Work` is reused: notes-part rereads, XML events/text, shapes,
paragraphs, retained metadata and emitted text/segments all consume the existing
cumulative budgets. Checked limits, cancellation and the original deadline
remain active through notes parsing. Any late relationship, XML, structure,
resource, cancellation or deadline failure returns only an error and discards
all staged slide and notes content.

The shared relationship-graph depth check now treats only an exact reciprocal
PPTX slide/notes-slide pair (validated part content types plus reverse
relationship types and targets) as a paired association rather than a cycle.
The notes consumer independently requires uniqueness and the exact slide
association. All other relationship cycles remain rejected.

Eight synthetic regression groups cover ordered/multiple slide-note association,
nonstandard notes paths, no relationship and empty notes, Unicode/runs/fields/
breaks, excluded placeholders, hidden-slide and hidden-shape filtering,
visibility conflicts, duplicate and contradictory relationships, notes-master
exclusion, malformed content type/root/namespace, late atomic failure,
cumulative decompression/output limits, cancellation and deadline handling.
The existing Office/DOCX/XLSX/PPTX regressions remain required. No dependency,
public PPTX contract, worker registration, IPC change, frontend API, personal
extraction, indexing or persistence behavior was added.

## M4.E.4.D structured public slide locations

The private PPTX staging model is published into shared extraction contracts
without registering PPTX with the worker. Each eligible visible slide gets a
deterministic one-based `PresentationSlideId` and metadata containing its
presentation ordinal, package part and validated optional notes part. Hidden
slides remain excluded, while visible slides with no text retain metadata.

Published paragraphs use typed locations for slide text, table cells and speaker
notes. Shape ancestry, paragraph/table coordinates, title classification and
content role are preserved. Segments are emitted in slide order, with ordinary
content before notes; empty slides do not invent text segments. Metadata is
stored once in `ExtractionResult` rather than duplicated on each segment.

Publication is private and fail-closed for the later E.4.E worker/IPC boundary.
It rechecks cancellation and deadlines, charges metadata and segment allocations
against existing budgets, and rejects accounting mismatches. Generic parent
validation rejects presentation metadata or locations on unrelated requests. No
The historical milestone added no IPC v4, registry, frontend API, filesystem
access, persistence or indexing; current contained extraction uses IPC v5.

The extractor suite reports 241 passing tests and one ignored test, including
round-trip coverage for slide metadata and typed source locations.

## M4.E.4.E contained integration

`ParserRegistry::with_document_parsers` registers the `pptx-core/1` admission
marker for Presentation requests. Direct registry extraction fails closed with
WorkerExited. JobManager uses the existing contained worker, which dispatches to
the existing bounded PPTX staging/publication pipeline before synthetic text
controls. Filename extensions are not authority. Only synthetic in-memory
fixtures are integrated; personal-source extraction remains disabled.

IPC version 5 is required in both frame headers and JSON envelopes. Version 4
and other mismatches fail without fallback. TXT, PDF, DOCX and XLSX retain the
same bounded framing and supervised pipe I/O. Windows Job Object assignment
precedes delivery of document bytes; memory/process/kill-on-close controls,
deadlines, cancellation, termination, reaping and fail-closed cleanup are reused.

All applicable limits already cross the numeric startup boundary: input/output,
decoded text, segment count, document pages, decompression and compression ratio,
archive entry size/count, XML depth/events/token/attributes, relationship
count/depth and parsing duration. Existing switches with PDF names continue to
populate shared fields. No dependency or shared resource-budget field was added.

### Independent parent checks

`worker/pptx_validation.rs` treats results as untrusted. It checks job/parser
identity, terminal state and failure consistency, empty failure output, input
statistics, contiguous nonzero logical slide IDs, strictly increasing original
ordinals (gaps allowed), unique canonical slide/notes identities, valid slide
references and cross-format exclusion. Empty eligible slides retain metadata.
Supervisor failures must have no parser identity, text, warnings, format
metadata or statistics.

Locations require positive shape/group identities, unique bounded ancestor
paths, stable group/shape roles and ancestry, stable title/table classifications,
contiguous local paragraph ordinals, monotonic physical table positions and
consistent graphic-frame/table identities. Closed shape/group paths cannot
reappear. Numeric shape IDs do not establish XML traversal order. Notes require
corresponding notes metadata, one stable body identity, no table/title/ancestor
semantics, and follow all ordinary content for their slide.

Checked arithmetic independently sums actual emitted text/counts, shared slide
headers and package/notes identity bytes, SourceLocation headers and every
ancestor u32 payload. This publication allowance is capped separately at
max_decoded_text_bytes. Unique observable shapes/groups/notes bodies, table
ordinal gaps, row maxima and rectangular physical-cell lower bounds consume
aggregate max_segments structural caps. Text also obeys decoded/output caps.
Each eligible slide and notes part also implies a root shape-tree minimum,
even with no returned text. Ordinary shape paths share one root per slide.
Publication now charges ancestor payloads and allows a validated notes part
without a body; no note paragraph is invented.

These checks do not reconstruct the presentation. The parent cannot prove
extraction fidelity, original visibility, actual source relationships, title
semantics or omitted empty/hidden structures without inspecting the source.
Internal decompression, XML events and discarded parsing work cannot be
recomputed from output; worker counters and OS containment enforce those.
Representation allowances are not an exact parent RSS ceiling; allocator,
container, deserialization and concurrent-retention overhead remain M4.G work.
Job Objects do not provide filesystem/network isolation. Existing M4.H trust,
sandboxing, fuzzing and private-source authorization gates remain open.

### Regression coverage

Actual subprocess tests cover multi-slide extraction with original ordinal gaps,
titles, nested groups, physical tables, notes, hidden content and empty eligible
slides; JobManager dispatch; custom limits; cancellation/deadline cleanup; and
late malformed input. Header/envelope v4 rejection and direct uncontained
admission rejection are tested. Adversarial mutations cover IDs, identities,
references, ancestry, duplicate/contradictory locations, notes ordering,
statistics, metadata boundaries, rectangular lower bounds, cross-format
metadata and forged supervisor failures. Focused private publication tests
exercise metadata failure, cancellation, timeout and empty notes.

The shared graph exception remains restricted to exact reciprocal PPTX
slide/notes roles and content types. Added regressions reject wrong reciprocal
roles/types and cross-format attempts; existing unrelated-cycle tests remain.
No macros, fields, animations, embedded objects or external references execute.
No frontend API, indexing or persistence activation is included. Work stops at
M4.E.4.E.

### E.4.E verification

On `feature/pptx-extraction`, the final extractor run passed 250 tests with
zero failures and one existing ignored synthetic Job Object child helper.
This is the 241-pass baseline plus seven PPTX integration/adversarial test
groups and two focused publication/relationship regressions. Existing changes
were preserved.

All requested checks passed:

- `cargo test -p recalldesk-extractor --locked -j 1`
- `cargo build -p recalldesk-extractor --locked -j 1`
- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets --locked -j 1 -- -D warnings`
- `git diff --check`
- `npm run format`

No new dependency, lockfile change, personal document, commit, push or merge was
introduced. Full workspace tests, fuzzing, memory exhaustion and remote CI are
not claimed by this verification.

## M4.E.4.F final engineering acceptance (2026-12-05)

Verdict: accepted for the synthetic-only M4.E.4.F scope after the fixes below.
This does not approve personal extraction or production release. Review used
the actual source and generated in-memory fixtures on `feature/pptx-extraction`.
The reported baseline was independently reproduced: 250 extractor tests passed,
zero failed and one existing synthetic child helper was ignored. Existing
uncommitted work was preserved; no commit, push or merge was performed.

### Confirmed findings and reproduction

No Critical or High defect was confirmed in this review. Five Medium findings
and one Low finding were reproduced before their fixes:

| Severity | Finding and pre-fix evidence                                                                                                                                                                                                                          | Fix and regression                                                                                                                                                                                                                                                                                                                                             |
| -------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Medium   | `office/mod.rs::graph_height` discarded both edges of a reciprocal pair. A package containing slide 1 -> notes 1 -> slide 2 -> slide 1 was accepted as `Ok(StagedPresentation)` despite the longer cycle.                                             | Globally validate unique, correctly typed pairs, contract each pair and traverse outgoing edges from both members. `acceptance_reciprocal_notes_cannot_hide_a_longer_cycle`, `acceptance_paired_components_retain_both_members_edges` and the actual-worker rejection regression cover longer cycles, two pairs, wrong-type parallel edges and atomic failure. |
| Medium   | The same exception erased relationship depth. Root -> presentation -> slide -> notes completed under `max_relationship_depth=2`.                                                                                                                      | Charge one internal hop per pair, plus inter-component edges; include cached heights in depth checks. `acceptance_reciprocal_notes_still_charge_relationship_depth` rejects two and accepts three.                                                                                                                                                             |
| Medium   | Notes ownership was checked only after visibility filtering. A hidden slide could link to the visible slide's notes while the notes linked back to the visible slide; extraction succeeded.                                                           | `GraphContext::new` validates one-to-one forward/reverse ownership throughout the package, including hidden and disconnected sources. `acceptance_hidden_slide_cannot_share_another_slides_notes` now fails closed.                                                                                                                                            |
| Medium   | `worker/pptx_validation.rs` counted skipped table ordinals as tables without counting their required frames, rows or cells. A forged sole segment at table 3 was accepted under a three-shape cap, although its root plus three frames requires four. | Charge every skipped table's minimum frame, row and cell in addition to observed shapes and physical rectangles. `acceptance_parent_charges_unpublished_tables_implied_by_ordinals` checks shape, row and cell rejection/admission boundaries.                                                                                                                 |
| Medium   | The parent accepted metadata for original slide ordinal 3 with notes under either nine archive entries or five relationships. The observable structure requires at least ten entries and six relationships. Both validations returned `Ok(())`.       | Independently sum three package controls, ordinal-implied slides, presentation relationships and three entries per notes association; count the root, slide declarations and reciprocal notes relationships. `acceptance_parent_charges_required_package_parts_and_relationships` checks both one-below and exact boundaries.                                  |
| Low      | `content.rs::Parser::{slide,notes}` accepted roots without `p:cSld/p:spTree`, contradicting the parent's root-shape minimum. `<p:sld/>` returned a staged slide with no shapes.                                                                       | Require the common shape tree in eligible slide and notes parsing. `acceptance_slide_and_notes_require_a_common_shape_tree` covers both roots; valid empty-slide fixtures now contain an empty shape tree. Discovery alone still does not validate descendant semantics.                                                                                       |

The reproductions were Rust assertion failures showing unexpected successful
results, rather than inferred defects from previous reports. All reproductions
now pass with rejection as expected. Nine new synthetic test groups were added.
Existing notes hyperlink coverage now targets a separate acyclic XML part:
additional incorrectly typed edges inside a slide/notes pair are rejected,
including a hyperlink parallel to the reciprocal edge. Display text stays covered.

### Review scope and publication coverage

Source review covered package identities, content types, namespace and relationship
validation, presentation ordering, DrawingML text/format allowlists, explicit
visibility and title handling, nested groups, physical table merges, speaker-note
selection, publication, independent parent checks, registry admission, IPC and
Windows worker lifecycle. Existing regressions exercise Unicode/whitespace,
hidden descendants, prohibited metadata, unsupported text sources, merge
contradictions, physical coordinates, cumulative work, late failures and notes
exclusion. No complete OOXML-schema or rendered-visibility guarantee follows.

Publication now admits shared metadata and location payloads before their
allocation, moves slide identities and borrows shape metadata instead of cloning
the entire ancestor lookup. Shape-lookup construction checks cancellation and the
original deadline. A deterministic test-only hook cancels after the first
paragraph has been admitted, verifying that publication returns only an error.
`acceptance_publication_has_exact_metadata_limits_and_late_cancellation` also
checks the exact cumulative metadata allowance and one byte below it, including
slide identities, notes identity and ancestor payloads. Existing malformed-location,
title/ancestor consistency, serialization and forged-state regressions remain.

The reciprocal index retains references to existing graph strings. Its payload
is charged against the same package-metadata allowance, without resetting XML,
decompression or relationship counters. Pair contraction conservatively charges
one internal hop even when a particular route could avoid it. This can reject
some graphs at a tight depth cap; it cannot reduce their required depth.

PPTX remains contained-only. Registry calls fail without a worker; there is no
native fallback. IPC frame and envelope version 5, bounded serialization,
numeric budgets, assignment before input, Job Object memory/one-process limits,
cancellation, deadlines, termination, reaping and fail-closed cleanup remain in
place. Worker stderr is discarded; parser failures returned to callers are fixed
content-free messages. Existing TXT, PDF, DOCX and XLSX regressions remain required.

### Resource, fidelity and production limits

The parent proves observable structural consistency and output statistics. It
cannot prove source fidelity, actual hidden-content filtering, original titles,
relationship truth or omitted content without independently parsing the original
package. Parser identity is a declaration, not attestation. Worker-internal XML,
decompression and discarded work remain enforced at their original boundaries.

M4.G must budget aggregate parent/worker memory and retention. In particular:

- Worker dispatch currently materializes a lossy UTF-8 copy of the whole request
  before format dispatch (`worker.rs::run_synthetic_worker`), including Office ZIPs.
- Input bytes, IPC frames, deserialized results, the current XML entry/tree and
  whole-presentation staging can coexist; publication overlaps staging and output.
- Package, discovery, content-retention and publication allowances are additive.
  BTree nodes, parser/library allocations, vector capacity and allocator overhead
  are not exact payload charges or a global RSS bound.
- Concurrent workers, queued inputs, retained results and caller-held `status()`
  clones multiply memory. Result slots are bounded, but no application-wide byte
  admission or retention policy is established by this milestone.
- Parent deserialization/validation and individual library calls remain bounded
  operations without hard real-time interruption. Memory is not zeroized; paging,
  crash dumps and forensic retention require a separate policy.

No engine/scheduler redesign is included. Production still requires M4.G memory
admission/retention work and M4.H executable packaging/authenticity, protected
installation/DLL loading, filesystem/network sandboxing, advisory/license review,
fuzzing, privacy/dump policy and private-source authorization/lifecycle approval.
Job Objects provide resource/lifecycle containment, not filesystem/network denial.
External relationships, binary media, normal master/layout cycles, inherited
placeholder/rendering semantics and unsupported text-bearing structures remain
outside this conservative profile. Personal extraction, automatic indexing,
frontend extraction commands and permanent persistence remain disabled.

### Changed files and verification

Acceptance changes, relative to the preserved working-tree baseline:

- `crates/recalldesk-extractor/src/office/mod.rs`
- `crates/recalldesk-extractor/src/office/tests.rs`
- `crates/recalldesk-extractor/src/office/pptx/content.rs`
- `crates/recalldesk-extractor/src/office/pptx/content/tests.rs`
- `crates/recalldesk-extractor/src/worker/pptx_validation.rs`
- `crates/recalldesk-extractor/tests/pptx_worker.rs`
- `docs/PPTX_EXTRACTION.md`
- `docs/OFFICE_EXTRACTION.md`
- `docs/EXTRACTION_ENGINE.md`

Final Windows verification used ordinary local profiles and one Cargo build job.
No resource limitation prevented workspace verification.

| Command                                                               | Final result                        |
| --------------------------------------------------------------------- | ----------------------------------- |
| `cargo test -p recalldesk-extractor --locked -j 1`                    | 259 passed, 0 failed, 1 ignored     |
| `cargo build -p recalldesk-extractor --locked -j 1`                   | Passed                              |
| `cargo test --workspace --locked -j 1`                                | 361 passed, 0 failed, 6 ignored     |
| `cargo build --workspace --locked -j 1`                               | Passed                              |
| `cargo fmt --all --check`                                             | Passed                              |
| `cargo clippy --workspace --all-targets --locked -j 1 -- -D warnings` | Passed                              |
| `npm run format`                                                      | Passed after formatting this report |
| `git diff --check`                                                    | Passed                              |

Extractor breakdown: 168 library, 19 DOCX core, 7 DOCX worker, 17 shared
extractor/worker, 5 Office worker, 10 PDF, 10 PPTX worker, 14 text and 9 XLSX
worker passes. Workspace totals additionally include 13 application-service,
45 database, 17 indexer and 27 search passes. Empty desktop/worker/doc-test
suites add zero. Ignored entries are the existing benchmarks and child helpers;
no new test was ignored. The initial formatting check identified the new report's
table layout; Prettier corrected it before the final check. Frontend behavior,
manual desktop integration, remote CI, advisory auditing, fuzzing and deliberate
memory exhaustion are not claimed as new verification.

No dependencies, licenses, lockfiles, global configuration or OS settings changed.
All fixtures were synthetic; unrelated processes were untouched.
Recommended commit message: `fix(extractor): close PPTX acceptance validation gaps`.
Work stops at M4.E.4.F.

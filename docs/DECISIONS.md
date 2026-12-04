# Architecture decisions

## Foundation

Use Tauri 2 with a React/TypeScript frontend and a stable Rust workspace. Keep native services in Rust and UI in the frontend. npm and Cargo lockfiles support reproducibility. No native discovery commands are exposed to the UI yet. The application uses a restrictive content security policy and limited Tauri permissions.

SQLite is used by the independent metadata database; Tantivy and ONNX Runtime remain candidates pending evaluation, including licensing, resource use and packaging. No models are bundled.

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

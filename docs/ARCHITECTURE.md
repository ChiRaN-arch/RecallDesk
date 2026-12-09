# Architecture

## V1.0 direction and boundaries

M6.D.6.B audits the durable semantic evidence gap and proposes an additive
migration 6 with versioned receipts, bounded deterministic identity/provenance
reconstruction and database-owned claim/invalidation barriers. See the
[field-level evidence audit](M6D6_EVIDENCE_AUDIT.md) and
[schema, transaction lifecycle and acceptance plan](M6D6_LIFECYCLE.md).
M6.D.6.C implements migration 6's four evidence/lifecycle sidecars and SQL guards;
migrations 1–5 remain unchanged and legacy unverifiable vectors stay ineligible.
Durable decoding/reconstruction is deferred to D.6.D, authority-event wiring to
D.6.E. Production semantic persistence remains disabled.

The [V1.0 product scope](PRD.md) extends authorized search across supported text, image, audio and video content. M5 owns full-text retrieval; M6 owns local embeddings and hybrid retrieval; M8 and M9 own media-specific observations; M10 owns project-level context. M7 presents these capabilities through a universal quick-search launcher, intelligent previews and bounded natural-language filters. M11 consumes their authorized signals for file relationships, versions, collections, offline-drive history, observed activity and local ranking. Each result must retain source identity, observation/provenance, coverage and limit state. Derived similarity, versions and activity are evidence-based suggestions, not proof of current file state.

New analysis belongs behind Tauri-independent services and the existing database-owned authorization boundary. Future schemas need new migrations; candidate selection must enforce enabled-root membership before limits. Native path blobs remain identity. Work stays bounded, cancellable and resource-adaptive, with CPU-only operation and optional acceleration. Original user files remain read-only; offline-drive memory is retained local observation subject to user controls. Production persistence still requires its managed-storage gate and separate milestone authorization.

Typed results and provenance can support a future V2.0 assistant, but V1.0 does not add an LLM runtime, chat service, prompt storage, generative summary path or assistant UI. The descriptions below record current and historical implementation status; this section is a target architecture, not an activation of planned features.

M4.G.4 confines synthetic worker resolution to the local debug Cargo output,
clears inherited environment, controls working directory and rejects release
worker launches. See [worker trust policy](WORKER_TRUST.md) for the launch audit,
DLL limits and production packaging gate.

M4.G.3 adds opt-in native adaptive worker concurrency with injected system
observations and time, bounded sampling, hysteresis and recovery. Fixed remains
the default; unchanged aggregate admission remains authoritative. See
[adaptive dispatch policy and concurrency evidence](EXTRACTION_RESOURCES.md#m4g3-adaptive-worker-dispatch).

M4.G.2 now integrates aggregate admission and queue accounting into JobManager.
Returned/status results share immutable reservation-owning handles; cancellation
alone never releases worker charges. See [current resource ownership and sizing](EXTRACTION_RESOURCES.md#m4g2-manager-integration).
Historical G.1 statements below describe the earlier standalone phase.

M4.G.1 implements a Tauri-independent aggregate extraction reservation ledger
with atomic category/total admission, ownership-based release and bounded
diagnostics. It remains separate from `JobManager` until M4.G.2 and changes no
extraction activation or persistence behavior. See [extraction resource ownership
and integration boundaries](EXTRACTION_RESOURCES.md); reservations are not measured
resident memory or a hard application-wide memory ceiling.

The React/TypeScript UI owns presentation; Tauri owns native integration through narrowly scoped commands. M3.1 connects the independent engines through `recalldesk-app`, a Tauri-independent service with one database worker and a bounded queue. Native folder selection authorizes roots in Rust; adding a folder never scans it automatically. Tauri capabilities restrict the local main window to the declared prototype commands.

The independent `recalldesk-database` crate supports SQLite metadata persistence using explicit roots, bounded transactions and conservative recovery. The desktop prototype deliberately uses its in-memory mode, memory-only SQLite temporary work and a main-database page cap. It does not infer missing files. See [database design](DATABASE_DESIGN.md) and the [desktop architecture and lifecycle](DESKTOP_PROTOTYPE.md). Tantivy and ONNX Runtime remain candidates, not implemented components. Discovery reads metadata without opening original contents; future content processing must preserve originals. CPU is the baseline; acceleration is optional.

See [filesystem discovery](FILESYSTEM_DISCOVERY.md) for the API, exclusions, limits, and filesystem race conditions.

The M2 review adds an application-format identifier, root-chain revalidation, root/session ownership constraints and durable batch statistics. Reconciliation remains disabled pending the [coverage plan](RECONCILIATION_PLAN.md). Desktop persistence must implement the [managed-storage security contract](STORAGE_SECURITY.md) before provisioning production databases.

`recalldesk-search` provides typed parsing, bounded candidate matching/ranking and offset pagination over last-observed metadata. A narrow database query API enforces enabled-root membership in a single read snapshot on the existing database owner. Migration 2 adds authoritative filename B-tree indexes; no shadow FTS table is used. See [search design and measurements](SEARCH_ENGINE.md). There is no production desktop search UI or automatic background indexing.

The final M3 review aligns SQL and Rust parent-path matching before limits, retains exact/stem relevance priority, and sorts bounded file/root IDs before decoding wide metadata. Query normalization is shared across candidates; cancellation is checked after bounded sorting. FTS5 is evaluated only in automatically cleaned synthetic fixtures and remains outside the production schema. Future Tauri integration needs request ownership, safe error/result serialization and managed private storage provisioning.

M3.1 implements request ownership, safe DTOs, debounce/cancellation and generation-based invalidation for the controlled prototype. Scans occupy the single database owner; search is explicitly paused while status and cancellation remain responsive. Progress delivery uses one throttled latest-value snapshot rather than an event backlog. Managed storage provisioning remains a prerequisite for permanent production persistence. Demo files are synthetic, isolated, temporary and owned by the application; no original-file operations or automatic production indexing are exposed.

M4.A adds two Rust-only foundations: `ManagedStorage` for application-private directory provisioning and `Database::read_authorized_file` for bounded read-only access by internal file/root IDs. Neither is exposed through a Tauri command or connected to the UI. The file reader rejects disabled roots, links, reparse points, offline placeholders, non-regular files and modification/replacement between observations. `ResourceBudget` defines conservative limits for future extractors. See [extraction security](EXTRACTION_SECURITY.md). M4.B may add isolated parser workers, but document parsers and content indexing remain disabled.

M4.B adds `recalldesk-extractor`, an independent synthetic extraction architecture. It owns typed extraction contracts, extensible content segments, parser selection, bounded IPC and a subprocess prototype. It reuses M4.A resource budgets and remains disconnected from Tauri and the UI. Personal persistence, real parsers and content indexing remain disabled. See [extraction engine architecture](EXTRACTION_ENGINE.md).

M4.C adds trusted plain-text and source-code parsers to that registry. They decode supported encodings, preserve line/source locations and return structured binary, malformed-encoding and resource-limit outcomes. They do not execute source or alter the UI.

M4.D adds a trusted synthetic-only PDF parser adapter using lopdf. It produces page-level segments and bounded extraction outcomes without OCR, rendering or persistence.

M4.E.1 adds an internal shared Office ZIP/XML foundation: bounded in-memory ZIP32 reads, UTF-8 XML events, package identification and contained internal relationship resolution. Only a native synthetic worker fixture invokes identification; no Office parser is registered. See [Office limits, policies and future adapter interfaces](OFFICE_EXTRACTION.md).

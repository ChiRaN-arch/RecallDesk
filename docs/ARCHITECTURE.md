# Architecture

The React/TypeScript UI owns presentation; the Tauri Rust application owns native integration and will expose narrowly scoped commands as features arrive. The independent `recalldesk-indexer` workspace crate streams read-only file metadata from explicitly supplied roots; it is not connected to the UI and does not persist an index. Tauri capabilities restrict native access. Local data storage and permissions need explicit design before implementation.

The independent `recalldesk-database` crate persists scanner metadata in SQLite using explicit roots, bounded transactions and conservative recovery. It does not infer missing files and is not connected to the desktop UI. See [database design](DATABASE_DESIGN.md). Tantivy and ONNX Runtime remain candidates for full-text search and local inference, not implemented components. Future indexing must read originals without modifying them, support resource limits and recovery, and avoid network uploads. CPU is the baseline; acceleration is optional.

See [filesystem discovery](FILESYSTEM_DISCOVERY.md) for the API, exclusions, limits, and filesystem race conditions.

The M2 review adds an application-format identifier, root-chain revalidation, root/session ownership constraints and durable batch statistics. Reconciliation remains disabled pending the [coverage plan](RECONCILIATION_PLAN.md). Desktop persistence must implement the [managed-storage security contract](STORAGE_SECURITY.md) before provisioning production databases.

`recalldesk-search` provides typed parsing, bounded candidate matching/ranking and offset pagination over last-observed metadata. A narrow database query API enforces enabled-root membership in a single read snapshot on the existing database owner. Migration 2 adds authoritative filename B-tree indexes; no shadow FTS table is used. See [search design and measurements](SEARCH_ENGINE.md). There is no production desktop search UI or automatic background indexing.

The final M3 review aligns SQL and Rust parent-path matching before limits, retains exact/stem relevance priority, and sorts bounded file/root IDs before decoding wide metadata. Query normalization is shared across candidates; cancellation is checked after bounded sorting. FTS5 is evaluated only in automatically cleaned synthetic fixtures and remains outside the production schema. Future Tauri integration needs request ownership, safe error/result serialization and managed private storage provisioning.

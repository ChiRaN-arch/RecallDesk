# Architecture

The React/TypeScript UI owns presentation; the Tauri Rust application owns native integration and will expose narrowly scoped commands as features arrive. The independent `recalldesk-indexer` workspace crate streams read-only file metadata from explicitly supplied roots; it is not connected to the UI and does not persist an index. Tauri capabilities restrict native access. Local data storage and permissions need explicit design before implementation.

SQLite is planned for metadata; Tantivy and ONNX Runtime are candidates for full-text search and local inference. These are decisions to validate, not implemented components. Future indexing must read originals without modifying them, support resource limits and recovery, and avoid network uploads. CPU is the baseline; acceleration is optional.

See [filesystem discovery](FILESYSTEM_DISCOVERY.md) for the API, exclusions, limits, and filesystem race conditions.

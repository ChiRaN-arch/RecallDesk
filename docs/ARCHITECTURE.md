# Architecture

The React/TypeScript UI owns presentation; the Tauri Rust application owns native integration and will expose narrowly scoped commands as features arrive. The root Cargo workspace permits future separate crates under `crates/`; no indexing engine exists yet. Tauri capabilities restrict native access. Local data storage and permissions need explicit design before implementation.

SQLite is planned for metadata; Tantivy and ONNX Runtime are candidates for full-text search and local inference. These are decisions to validate, not implemented components. Future indexing must read originals without modifying them, support resource limits and recovery, and avoid network uploads. CPU is the baseline; acceleration is optional.

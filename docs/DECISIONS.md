# Architecture decisions

## Foundation

Use Tauri 2 with a React/TypeScript frontend and a stable Rust workspace. Keep native services in Rust and UI in the frontend. npm and Cargo lockfiles support reproducibility. No native discovery commands are exposed to the UI yet. The application uses a restrictive content security policy and limited Tauri permissions.

SQLite is used by the independent metadata database; Tantivy and ONNX Runtime remain candidates pending evaluation, including licensing, resource use and packaging. No models are bundled.

## Discovery traversal

Use standard-library directory iterators with a capped depth and synchronous callbacks. This avoids a runtime traversal dependency and provides backpressure and bounded open handles; `walkdir` offers convenient traversal and handle limits, but can buffer directory entries when the handle limit is reached. Check metadata without reading content, reject reparse points and offline placeholders, and report errors and exclusions. These checks are not race-free security confinement. See [filesystem discovery](FILESYSTEM_DISCOVERY.md).

## SQLite metadata

Use rusqlite with bundled SQLite, single-writer coordination, WAL and FULL synchronization for the independent metadata store. Store native paths as tagged blobs, not lossy display text. Defer missing-file reconciliation until scanner coverage can be proven. See [database design](DATABASE_DESIGN.md) for tradeoffs and recovery limitations. `rusqlite` and `libsqlite3-sys` report MIT; the newly added fallible iterator and vcpkg crates report MIT or Apache-2.0, and SQLite itself is public domain according to its [copyright notice](https://www.sqlite.org/copyright.html). Include applicable license notices when distributing dependencies; complete redistribution review remains required.

The final review retains these dependencies unchanged. The SQLite build helpers and shared transitive crates report MIT or Apache-2.0 alternatives; slash-separated legacy metadata is interpreted as a dual-license declaration subject to checking actual license files. Retain the applicable copyright/license texts and Apache notices when redistributing source or binaries. Metadata inspection is not a complete legal review, and existing workspace redistribution obligations remain outstanding.

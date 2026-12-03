# Architecture decisions

## Foundation

Use Tauri 2 with a React/TypeScript frontend and a stable Rust workspace. Keep native services in Rust and UI in the frontend. npm and Cargo lockfiles support reproducibility. No native discovery commands are exposed to the UI yet. The application uses a restrictive content security policy and limited Tauri permissions.

SQLite is the planned metadata store; Tantivy and ONNX Runtime remain candidates pending evaluation, including licensing, resource use and packaging. No models are bundled.

## Discovery traversal

Use standard-library directory iterators with a capped depth and synchronous callbacks. This avoids a runtime traversal dependency and provides backpressure and bounded open handles; `walkdir` offers convenient traversal and handle limits, but can buffer directory entries when the handle limit is reached. Check metadata without reading content, reject reparse points and offline placeholders, and report errors and exclusions. These checks are not race-free security confinement. See [filesystem discovery](FILESYSTEM_DISCOVERY.md).

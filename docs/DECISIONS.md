# Architecture decisions

## Foundation

Use Tauri 2 with a React/TypeScript frontend and a stable Rust workspace. Keep native services in Rust and UI in the frontend. npm and Cargo lockfiles support reproducibility. No native commands or indexing are exposed yet. The application uses a restrictive content security policy and limited Tauri permissions.

SQLite is the planned metadata store; Tantivy and ONNX Runtime remain candidates pending evaluation, including licensing, resource use and packaging. No models are bundled.

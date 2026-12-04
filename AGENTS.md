# RecallDesk project instructions

RecallDesk is an Apache-2.0, privacy-first, local-first desktop search project. Windows 11 x64 is the initial target. Use stable Rust, Tauri 2, React, TypeScript and npm. Keep frontend presentation separate from Rust services; introduce workspace crates as boundaries become useful. The independent database crate uses SQLite for metadata; Tantivy and ONNX Runtime remain candidates, not implemented.

Never modify original user files during indexing. Do not upload files or extracted content, require accounts, telemetry, cloud services, or subscriptions. Support CPU-only systems and make GPU acceleration optional. Avoid unnecessary dependencies; review licenses and redistribution obligations. Use structured errors, avoid production panics, add meaningful tests, and preserve reproducible lockfiles. Do not download models or implement indexing or inference in Milestone 0. Do not commit, push or publish without approval.

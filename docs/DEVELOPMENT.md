# Development

Prerequisites: Windows 11 x64, Node.js and npm, stable Rust with the x86_64-pc-windows-msvc target, Visual Studio C++ build tools and Windows SDK, and WebView2 Runtime. Install prerequisites separately using their official instructions.

Run `npm ci` and `npm run tauri dev`. Use `npm run build`, `npm run typecheck`, `npm run lint`, `npm run format`, `npm test`, `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --locked`. `npm run format:write` and `cargo fmt --all` apply formatting. Commit both lockfiles when dependencies change. CI builds on Windows. Review dependency licenses and redistribution terms before release.

If a Rust build runs out of memory, limit parallel compilation with `cargo build --workspace --locked -j 1`. The same `-j 1` option can be used for Cargo tests and Clippy. CI uses the current stable Rust toolchain and Node 24; dependency lockfiles fix resolved package versions, but the toolchain and action tags can change over time.

Run `cargo test -p recalldesk-indexer --locked -j 1` for the independent discovery crate. The benchmark accepts one explicit absolute directory; see [filesystem discovery](FILESYSTEM_DISCOVERY.md). Do not benchmark personal files without authorization.

Run `cargo test -p recalldesk-database --locked -j 1` for the metadata store. Its synthetic database benchmark and security assumptions are documented in [database design](DATABASE_DESIGN.md). Test databases are temporary; production callers must use a private per-user directory and must not store databases in the repository.

The ordinary database suite includes a subprocess recovery test; its ignored `recovery_worker` is launched by the parent test and must not be run independently. The parent only kills the worker it spawned and uses a bounded readiness wait. Failure tests use SQLite page limits rather than filling the disk. For a small 10,000-record/500-record-batch benchmark, set the command-local `RECALLDESK_BENCH_SMALL=1` environment variable before the documented release benchmark. Do not run the million-record workload on a disk with limited space.

Run `cargo test -p recalldesk-search --locked -j 1` for filename search. The opt-in release benchmark generates only temporary synthetic metadata and has a small-dataset environment option; see [search](SEARCH_ENGINE.md). The developer example requires an explicit existing test database and hides paths unless `--show-paths` is supplied. Opening that example database can migrate its schema and recover interrupted sessions. CI's workspace commands automatically include the search crate. No filename-search UI or automatic indexing task is configured.

The separate `cargo test --release --locked -p recalldesk-search --test trigram_experiment -j 1 -- --include-ignored --nocapture` comparison creates temporary FTS tables only. It checks bounded result IDs, Unicode/literal matching, authorization, storage, creation and update costs. Production has no FTS schema or synchronization triggers. Both search benchmarks use the shared fixture generator; set command-local `RECALLDESK_SEARCH_BENCH_SMALL=1` to restrict them to 10,000 records. Do not launch measurement workloads concurrently when comparing timings, and do not claim controlled cache conditions.

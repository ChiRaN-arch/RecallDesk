# Filesystem discovery

The independent `recalldesk-indexer` crate provides a synchronous, read-only discovery API. No scan runs automatically, and the desktop application does not yet invoke it. Callers must supply explicit absolute directory roots and obtain any necessary user authorization first.

```rust
use recalldesk_indexer::{scan, CancellationToken, ScanConfig, ScanEvent};
use std::path::PathBuf;

let config = ScanConfig::new(vec![PathBuf::from(r"C:\Example")]);
let token = CancellationToken::default();
let _summary = scan(&config, &token, |event| {
    if let ScanEvent::File(metadata) = event {
        // Process metadata immediately rather than retaining all results.
        let _ = metadata;
    }
});
```

`FileMetadata` holds native `PathBuf` and `OsString` values, the canonical origin root, parent, extension, size, regular file kind, hidden and read-only attributes, and optional creation, modification and access `SystemTime` timestamps. Unsupported timestamps are `None`; timestamp precision and semantics depend on the filesystem. There is no content hash or file identity. Metadata is a point-in-time observation and may become stale immediately.

Each file, skipped entry, error, and progress update is delivered synchronously via `ScanEvent`. Slow callbacks apply backpressure. The final progress event and return value carry counts, total bytes, elapsed time and completed or cancelled state. `files_skipped` counts skipped entries, including directories whose unvisited contents are unknown; it is not a count of all files under those directories. Errors identify path, operation and `io::Error`. Errors do not abort remaining roots. Directory enumeration order and therefore error order depend on the filesystem. Callback code must avoid accumulating unbounded events. The scanner retains roots and at most 257 open directory iterators (maximum depth 256); OS iterator buffering and root configuration consume additional memory. No worker threads or queues are created.

`ScanConfig` sets exclusions by absolute path or root-relative path, directory name, extension without a leading dot, hidden attribute, and maximum depth (root is depth zero; default 64, maximum 256). Absolute existing exclusions are canonicalized; root-relative exclusions must not contain `..`. Matching is component-based, with ASCII case-insensitive comparisons over native UTF-16 units on Windows and native case-sensitive comparisons elsewhere; Windows Unicode case folding and per-directory case sensitivity are not fully modeled. In case-sensitive Windows directories, ASCII folding can conflate distinct paths, so overlapping-root deduplication and exclusions are not a security boundary. The default list excludes Windows system locations, AppData (including browser profiles), credential directories, recycle bins, and common build and cache directory names. Explicitly selecting a root does not override defaults: roots beneath AppData, including typical Windows temporary directories, are skipped. Defaults are deliberately broad; callers who disable them with `use_default_exclusions = false` must supply appropriate protections and authorization themselves. Exclusions are reported as `Skipped` events, without enumerating descendants. Symlinks, Windows reparse points, offline or recall-marked placeholders, and unsupported objects are always skipped.

Overlapping roots are deduplicated in favor of the shallowest canonical root. Consequently, a separately supplied nested root is not rescanned even if the parent scan reaches a depth limit, excludes it, or encounters an error. Callers requiring independent policies or coverage must run separate scans and handle duplicates themselves.

Cancellation is cooperative through a clonable thread-safe token, checked between filesystem operations; a blocked filesystem call or callback can delay cancellation. Metadata failures, missing roots, and enumeration errors are reported and scanning continues. Windows junction and symlink creation may require privileges or developer mode. Long paths depend on Windows, filesystem and process support. Network shares and cloud providers may block or alter behavior even on metadata calls; the scanner does not open file contents but cannot guarantee that a provider will never hydrate data.

This is not a security sandbox. Metadata checks and opening directories are separate operations; a directory can be replaced by a link or reparse point in between. Root canonicalization may resolve links in ancestor components, and path checks alone do not prevent all races or enforce authorization. This design is suitable only for ordinary user-selected directories where these limitations are accepted. Hostile-filesystem processing requires a separate handle-based design that opens roots and descendants without following reparse points, validates identity and containment at each step, and is tested against concurrent replacement and platform-specific behavior. The application must obtain user consent, choose roots and appropriate permissions, and avoid scanning protected or personal paths without authorization.

For development, `cargo run --release -p recalldesk-indexer --example scan_benchmark -- "C:\TestFiles"` reports counts and throughput without printing file names. Use only an explicitly authorized directory; benchmark fixtures should be synthetic. No performance guarantee is implied.

On 2026-12-03, the opt-in `cargo test --release --locked -p recalldesk-indexer --test benchmark -- --ignored --nocapture` test created 10,000 four-byte files in 100 directories and scanned them five times on Windows 11 x64, an Intel i5-1335U (10 cores, 12 logical processors), and approximately 16.8 GB RAM. Elapsed minimum, median and maximum were 496.3 ms, 544.8 ms and 686.6 ms. The fixture was just created and cache state was not controlled; these are not established cold-cache or warm-cache measurements. The benchmark uses temporary synthetic data and reports no file names.

The API returns OS-native paths and optional timestamps. The separate [database crate](DATABASE_DESIGN.md) stores these in tagged native encodings and does not infer missing files. Stable identity and rename semantics for monitoring remain future work. No monitoring, content extraction or search is implemented here.

The database integration now additionally validates root ancestors before registration and before each scan, rejecting observed ancestor junctions and links. These preflight checks are in the database layer; the standalone scanner retains the limitations above. Neither layer establishes race-free containment. The [reconciliation follow-up](RECONCILIATION_PLAN.md) specifies directory coverage events that are not yet available from M1.

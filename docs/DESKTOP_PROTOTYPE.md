# Desktop search prototype (M3.1)

This is a controlled Windows development prototype, not a production release. It connects the real discovery, database and filename-search crates to Tauri and React. Search, folder management, an index dashboard, metadata details and settings are implemented. No original-file opening, previews, content extraction, automatic scanning, reconciliation, AI or permanent personal metadata storage is implemented.

## Architecture and ownership

```mermaid
flowchart LR
  UI[React presentation and request guards] --> IPC[Typed Tauri commands]
  IPC --> Q[Bounded queue: four waiting requests]
  Q --> W[One database worker]
  W --> DB[Session-only SQLite in memory]
  W --> S[Existing search library]
  W --> D[Existing discovery and ingestion]
  IPC --> C[Independent cancellation tokens]
  W --> P[Latest progress snapshot]
  P --> UI
```

`recalldesk-app` is independent of Tauri. Its service owns one worker thread, a four-slot synchronous request queue, asynchronous one-shot replies, cancellation controls and a bounded shared status snapshot. The worker alone owns SQLite and its current result page. No connection pool, competing writer, unbounded event stream or thread per request is created. Tauri handlers submit work and await replies without blocking the webview event loop. Queue overflow returns `busy`.

Frontend presentation lives in components. IPC adaptation, preferences, status polling and search scheduling live in `src/desktop`. Backend authorization, storage, filters and resource validation remain in Rust. The existing core crates keep their boundaries; migrations 1 and 2 are unchanged.

Initialization is idempotent and creates only an empty in-memory database. It never selects or scans a root. The service exposes status even while the worker scans. React polls one status request at a time every 500 ms; the worker updates one progress snapshot at most every 100 ms. There is no queued progress event backlog and no native event-listener permission is needed.

## Storage and lifetime

The prototype calls `Database::open_in_memory_limited`. SQLite `temp_store=MEMORY` prevents temporary sorts from spilling personal metadata to disk. The main database has a 32,768-page limit, approximately 128 MiB with SQLite's default 4 KiB page size. This is not an RSS cap: SQLite caches and temporary sorts, M3's candidate pool, serialization, React and WebView2 use additional memory. Application ingestion batches contain at most 100 records and retain the existing byte limit. SQLite-full errors fail the operation while preserving earlier committed batches.

There is no personal database, WAL, SHM, lock or backup file. Closing or resetting the service discards its database, roots and result cache. Metadata is **not encrypted**: RAM may appear in OS paging, crash dumps or diagnostics. Logical deletion is not forensic erasure. The existing [private managed-storage contract](STORAGE_SECURITY.md) is still required before permanent production persistence. This prototype does not implement ACL provisioning or change permissions on selected folders.

Only validated non-sensitive UI preferences are saved in localStorage: theme, debounce, page limit, sort and fuzzy preference. Roots, search text, results and search history are not saved by RecallDesk. WebView2 maintains its own application profile/cache, and Windows' native dialog may maintain OS-level recent-location state outside this preference schema.

Shutdown sets a closing flag, cancels active scan/search tokens, joins the one worker and explicitly closes its synthetic fixture. Queued receivers disconnect safely. Blocking filesystem operations can delay shutdown; the app never kills an unrelated process or forcibly terminates a scanner in the middle of I/O. Cleanup errors have a structured code and shutdown diagnostics contain the code only.

## Folder authorization and synthetic isolation

`select_folder` takes no path parameter. One Rust-owned native Windows picker is allowed at a time. Only its returned native `PathBuf` reaches `register_root`; the frontend cannot register arbitrary path strings. Picker cancellation is a successful no-op. The trusted backend checks the directory chain and root identity using M2's existing policy. Duplicate roots reuse their identity; overlapping selected roots remain supported. A maximum of 32 registered roots bounds management snapshots.

Adding a folder never starts a scan. Manual scanning requires a separate action. Default exclusions, including AppData, credential stores, build/cache directories and system locations, remain enabled even for explicit roots. Reparse points, junctions and observed ancestor links are rejected/skipped according to the existing engine. These checks have replacement races and are not hostile-filesystem confinement. See [filesystem discovery](FILESYSTEM_DISCOVERY.md).

Folder management may show enabled and disabled roots that the user registered. Search results and metadata details disclose only an enabled root observation. Root mutations run on the same worker, increment an authorization/index generation, clear the backend result-page cache and invalidate frontend results/pages. A metadata lookup takes an opaque file ID and generation, requires membership in the current bounded page and rechecks that its selected root remains enabled. No lossy display path is used as identity or as a filesystem-operation argument.

Synthetic and selected-folder modes are isolated. Unload the demo before adding selected folders; remove/reset selected folders before loading the demo. This prevents overlapping selected roots from retaining or mislabelling synthetic records after demo cleanup.

The demo creates 96 small synthetic files in eight nested groups, including Unicode names, then uses real discovery and ingestion followed by real SQLite search. Their bytes are labelled sample text, not valid image/PDF/media files; the UI shows extension icons, not fabricated thumbnails. No contents are read back for previews.

The fixture is a unique `.recalldesk-demo-*` directory under the **development working directory**. Windows' usual temporary directory lies below AppData and is deliberately excluded by discovery; the prototype does not weaken that protection. Launch from an ordinary writable project workspace. An excluded working directory fails the demo with a structured error and cleans up its root/fixture. Only the owning temporary-directory handle is recursively cleaned; arbitrary selected roots are never deleted. A crash can leave a synthetic directory behind. Startup does not sweep directories based only on their name. Such leftovers contain synthetic data only and require deliberate inspection/removal.

## Tauri command contracts

All asynchronous replies are tagged as `status`, `page` or `metadata`; errors contain `code` and a safe static `message`. Malformed DTOs are rejected by serde, including unknown search fields. The frontend maps unexpected transport errors to a generic connection error rather than exposing traces or paths.

| Command                | Input                      | Result / behavior                                                                    |
| ---------------------- | -------------------------- | ------------------------------------------------------------------------------------ |
| `app_status`           | None                       | Latest bounded status snapshot                                                       |
| `initialize_prototype` | None                       | Idempotent empty in-memory database initialization                                   |
| `select_folder`        | No filesystem path         | Native Windows selection and trusted root registration; cancellation changes nothing |
| `list_roots`           | None                       | Snapshot containing registered root DTOs                                             |
| `set_root_enabled`     | Root ID, boolean           | Update enabled state and invalidate results                                          |
| `remove_root`          | Root ID, `confirmed=true`  | Remove metadata memberships and unreferenced records; never originals                |
| `start_scan`           | Registered enabled root ID | Manual discovery/ingestion and final status                                          |
| `cancel_scan`          | None                       | Signal the active/queued scan token                                                  |
| `scan_status`          | None                       | Latest counters and state, available during scanning                                 |
| `execute_search`       | Validated `SearchInput`    | One bounded result page with request ID, generation, state and limit reasons         |
| `cancel_search`        | Request ID                 | Cancel that active request only                                                      |
| `get_file_metadata`    | Opaque file ID, generation | Reauthorized metadata from the current result page                                   |
| `reset_index`          | `confirmed=true`           | Replace only in-memory metadata and clean the owned synthetic fixture                |
| `load_demo`            | None                       | Explicit synthetic fixture creation, actual scan and ingestion                       |
| `unload_demo`          | None                       | Remove demo metadata and close only its owned fixture                                |

Pagination uses the same `execute_search` command with `limit` and `offset`. A file-details copy button first reauthorizes metadata, then uses the browser's user-initiated text clipboard write. There is no clipboard-read API, SQL command, file-open command, shell plugin or unrestricted filesystem plugin.

The application manifest lists these commands; the capability grants their generated permissions only to the local `main` window. No remote webview capability is configured. Production CSP permits bundled resources and local Tauri IPC, rejects objects/frames/forms and does not permit inline scripts/styles. Development CSP additionally permits Vite's local HTTP/WebSocket connection and style injection. Native window decorations are preserved.

## Scanning, search and completion semantics

Scanning occupies the one database owner. Searches and incompatible mutations return `busy`; the UI pauses search and keeps status/cancellation available. It shows discovered files, committed records, skips, errors, elapsed time and the scan execution state. `scan_session_with_commits` reports actual previously committed batches alongside discovery events; final counters come from the session/outcome. An execution error reports `failed` even if database failure prevents recording a terminal session state. No tentative record is labelled committed, and no percentage is invented. Cancelled, partial and failed sessions retain their distinct states. Confirmed Reset remains available after initialization or database-capacity failure; a terminated worker requires an application restart. Reconciliation remains disabled.

Search uses M3's existing engine, authorization joins, work/memory limits and ranking. The UI debounces initially for 200 ms (settings allow 100–1,000 ms), assigns unique safe-integer request IDs and cancels superseded work. Responses must match the current request revision, query key and index generation before rendering. Mutations hide current results immediately; generation changes also invalidate pages and selection. A cancelled request cannot clear a newer request's token. The fuzzy preference is a fallback only for eligible single, unquoted filename tokens of 3–64 characters; it does not break short-prefix typing or override explicit matching modes/distances. Explicit fuzzy operators retain M3's validation.

Empty input explicitly browses stored non-hidden metadata using a typed metadata restriction; it does not change M3's empty-query library contract. Categories are extension-based groups, not content classifications. “Other” is disabled because exclusion-of-known-extension groups is not supported. Extension/root/sort/page toolbar options explicitly override their parsed query groups; size/date bounds intersect. Advanced grammar, Unicode lowercase limitations and heuristic fuzzy coverage remain described in [SEARCH_ENGINE.md](SEARCH_ENGINE.md).

Pages are bounded to 100 results, offset to 1,024, with the existing default 2,048-candidate / 8 MiB estimated candidate pool and SQLite/fuzzy work limits. A limited pool is not exhaustive ranking. The UI says additional matches may exist and separately explains `FuzzyHeuristic`. It reports rows shown and whether more matching rows exist within retained candidates, never a fabricated total. Offset pagination is stable for an unchanged database/query only.

Every result is `LastObserved`. The details panel labels its time as the start of the membership observation's scan, not an exact per-file observation or verification timestamp. Unknown creation/modification times remain unavailable. Search never probes the originals to establish existence, and original files cannot be opened, executed, moved, renamed or deleted through the application.

Error codes include `invalid_query`, `database_unavailable`, `busy`, `database`, `filesystem`, `unauthorized`, `not_found`, `stale_request`, `stale_generation`, `root_limit`, `demo_active`, `folders_active`, `demo_location`, `cleanup` and `worker_unavailable`. Tokens are cooperative; SQLite progress hooks and Rust matching are cancellable, but OS I/O, locks, scalar calls and bounded sorting can delay cancellation.

## Interface and accessibility

The sidebar exposes Search, Folders, Index and Settings. Search includes category, extension, size, date, enabled-root and sort controls; list selection, bounded pagination, advanced help and a collapsible metadata panel. Folder and reset removal use a native HTML modal confirmation and explicitly state that original files remain. Index statistics come from the service, not placeholders.

CSS tokens define the requested dark/light palettes, system font stack, borders, spacing and visible focus. Lucide icons are bundled locally. No remote fonts, icons, accounts or CDN resources are loaded. System/light/dark themes and reduced motion are supported. Layouts adapt to the native resizable window (minimum 900×620).

| Shortcut                     | Action                                               |
| ---------------------------- | ---------------------------------------------------- |
| Ctrl+K (Cmd+K also accepted) | Focus search                                         |
| Up / Down in the result list | Select a result                                      |
| Enter in the result list     | Show metadata, never execute a file                  |
| Escape                       | Dismiss an appropriate panel/modal and release focus |
| Tab                          | Navigate labelled semantic controls                  |

## Development and verification

Run `npm ci`, then `npm run tauri dev` from the workspace. For a stable manual test session, `npm run tauri dev -- --no-watch` disables Rust restart watching while retaining Vite frontend updates. The prototype has no browser-only fake backend: opening the Vite page without Tauri shows a connection error.

Start with single-job compilation (`$env:CARGO_BUILD_JOBS="1"` for that shell). If constrained Windows commit headroom still prevents a desktop build, the following two-terminal alternative was verified without changing repository/global profiles or Git configuration. Keep the normal dependencies cached and limit the override to the desktop crate.

Terminal 1:

```powershell
npm run dev
```

Terminal 2:

```powershell
cargo run -p recalldesk --no-default-features --locked -j 1 `
  --config 'profile.dev.package.recalldesk.debug=0' `
  --config 'profile.dev.package.recalldesk.incremental=false'
```

This changes only that invocation's desktop-crate debug information/incremental cache, retaining development assertions. A normal single-job rebuild initially failed allocation with roughly 1.9 GB free commit headroom despite about 4.7 GB available physical memory. A broad zero-debug profile retry also failed while rebuilding Windows bindings and is not recommended as a proven fix. The narrower desktop-crate override launched successfully; later the complete requested suite and normal Tauri development command also passed with ordinary profiles once headroom was available. No system pagefile or unrelated process was changed.

Run the complete npm formatting/lint/typecheck/test/build suite, `cargo fmt --all --check`, workspace all-target Clippy with `--locked -j 1 -- -D warnings`, workspace tests/build with `--locked -j 1`, and `git diff --check`. CI's workspace commands discover the service crate and tests automatically. Preserve both lockfiles.

Frontend tests mock only the IPC boundary for isolated behavior, including debouncing, out-of-order replies, generation invalidation, filtering/sorting/pages, limited/historical states, progress, keyboard actions, errors, confirmations and themes. They are not end-to-end tests. Separate Rust service tests execute real initialization, discovery, ingestion and search, cancellation, root changes, reset, queue bounds, lifecycle and cleanup. Database tests verify memory-only temporary work, the page cap and committed-count/cancellation semantics.

Desktop smoke tests use the actual Tauri WebView2 window and native picker with synthetic fixtures. A test-only loopback DevTools port may be enabled through the launching process environment for automation; it is not configured or enabled by the application. Screenshots and automation scratch data belong in the ignored `.desktop-review/` directory and must contain synthetic data only. Do not claim mocked IPC tests establish desktop behavior.

## Dependency and release boundaries

The service reuses locked serde, Tokio synchronization and tempfile versions; it creates no Tokio runtime. Windows native selection adds `rfd` with default features disabled. JavaScript adds the official Tauri API and local Lucide icons; jsdom/Testing Library are test-only. Review the resolved dependency metadata and applicable notice texts before redistribution. Existing workspace redistribution obligations remain outstanding; metadata inspection is not a complete legal review.

This milestone is ready for review only with the recorded verification results below. It does not establish production storage protection, hostile-tree containment, exhaustive typo matching, cold-cache performance, platform portability, crash/power-loss durability or current existence of search results.

## Recorded engineering verification

On 2026-12-04, the requested npm format/lint/typecheck/test/build commands, Rust formatting, workspace all-target Clippy with warnings denied, workspace tests/build with `--locked -j 1`, and `git diff --check` passed. The final Rust run used ordinary profiles and passed **95 tests**: 38 database, 17 indexer, 27 search and 13 application-service tests (19 unit and 76 integration). Five expected entries remain ignored: the four opt-in historical measurement workloads and the recovery worker helper invoked by its parent test. The frontend passed **18 tests** across the original shell test and isolated desktop tests. Recovery regressions cover a real SQLite capacity failure and confirmed frontend reset after initialization failure. No historical automated tests or migration fixtures were removed. Large historical benchmarks were not rerun.

The actual development launch `npm run tauri dev -- --no-watch` was verified with command-local `CARGO_BUILD_JOBS=1`. Actual WebView2 automation exercised demo creation/discovery/search (96 records), extension category filters, sorting, pagination, rapid typing, enabled-root invalidation, metadata details, keyboard selection, and light/dark themes. A native Windows dialog was confirmed against a synthetic fixture: registration initially stored zero records, and a separate manual scan committed its two files. Native dialog cancellation left the index unchanged. A second scan over an expanded 1,002-file synthetic fixture cancelled after 82 observations/82 commits; its cancellation response was 9 ms in that run. The fixture's original content hash was unchanged. No personal-file scan was used as test evidence.

The actual screenshots are synthetic-only WebView2 viewport captures, not fabricated images or full-desktop captures. Visual inspection found and corrected a CSS grid minimum-height issue that could push the status bar below the viewport. With the fix, the workspace height matched the 820-pixel CSS viewport and the status bar began at 787. Native resizing was verified at a smaller 1,126×783 CSS viewport with no document-wide horizontal overflow and a visible status bar, then restored. This is not an exhaustive DPI, accessibility or minimum-size matrix. A later normal window close exited the owned process in an observed 966 ms (polling/process-check overhead included).

### Small synthetic performance observations

Hardware: Windows 11 x64, Intel Core i5-1335U (10 cores/12 logical processors), 16,794,910,720 bytes RAM. Initial system-drive free space was about 11.4 GB; after development builds it remained about 7.2 GB before scratch cleanup. Measurements use debug development builds, 96 synthetic demo files and uncontrolled cache/background conditions. They are individual observations, not throughput guarantees or percentile benchmarks.

| Observation                              | Actual measurement                                     | Boundary                                                           |
| ---------------------------------------- | ------------------------------------------------------ | ------------------------------------------------------------------ |
| Demo action to status showing 96 records | 121.1 ms in the later run (140.5 ms in an earlier run) | Includes fixture creation, discovery, ingestion and status polling |
| Representative search backend            | 0.7 ms                                                 | Rust parse/retrieval/matching/page DTO work                        |
| Same request response                    | 3.2 ms                                                 | IPC request to response; excludes debounce/paint                   |
| Typing to visible 12-result update       | 217.2 ms                                               | Includes configured 200 ms debounce and a 10 ms observation poll   |
| Frontend DOMContentLoaded                | 161.7 ms                                               | Browser navigation timing, not complete OS process startup         |
| Two-file manual scan response            | 5.7 ms                                                 | Actual Tauri request through final scan status                     |
| Scan cancellation response               | 9 ms                                                   | Cancel request through final scan reply, one run                   |
| Normal window close                      | 966 ms observed                                        | Includes process polling overhead                                  |

One idle-like sample after demo use showed the main process at 76,374,016 bytes working set / 15,478,784 private bytes. The main process plus six WebView2 descendants summed to 544,579,584 working-set bytes and 268,374,016 private bytes. Summed working sets can double-count shared pages; this is not a unique physical-RAM measurement or idle-memory distribution. Full process startup, sustained idle CPU, exact progress-event frequency and a latency distribution were not isolated. Progress update/poll rates above are configured bounds, not fabricated measurements.

### Dependency findings

The final npm lockfile adds 54 resolved packages relative to M3, including runtime `@tauri-apps/api 2.13.0` (Apache-2.0 OR MIT) and `lucide-react 1.87.0` (ISC). New direct test dependencies are `@testing-library/react 16.3.3` and `jsdom 29.1.1` (MIT). An unused user-event dependency was removed. Added npm license metadata spans MIT, MIT-0, ISC, Apache-2.0 alternatives, BSD-2-Clause, BSD-3-Clause, BlueOak-1.0.0 and CC0-1.0; no missing license metadata was found. npm reported zero known audit vulnerabilities for this installation; that is not a security proof.

Rust adds `rfd 0.18.0` (MIT) and the platform-specific locked `objc2-uniform-type-identifiers 0.3.2` (Zlib OR Apache-2.0 OR MIT); the latter is not an initial Windows runtime component. Existing reused serde reports MIT OR Apache-2.0, Tokio MIT and tempfile MIT OR Apache-2.0. No incompatible new license was identified from this metadata inspection. Actual Lucide license text also contains a Feather-derived icon list and Cole Bemis MIT notice, which must be preserved alongside ISC when distributing those icons. Retain applicable copyright/permission texts, chosen Apache license/notices and existing workspace dependency notices in any packaged release. Redistribution review remains outstanding; this is not a complete legal review or a complete bundled-notice inventory.

### Remaining review risks

- Host memory/commit pressure caused two compiler failures and later a paging-file allocation error during automation. Repeated experimental debug launches also lost inspector connections; one stale, known test process did not close within a five-second grace period and was forcibly cleaned up. It was not counted as a clean shutdown. A subsequent normal window closed cleanly as recorded above. WebView2 recovery/teardown under severe host resource failure remains a production follow-up.
- Private managed persistent storage, encrypted metadata, durable settings beyond non-sensitive preferences, hostile-filesystem confinement, file opening, reconciliation and exhaustive typo matching remain out of scope.
- Native selection is Windows-only in this milestone. Linux/macOS, exhaustive DPI/accessibility testing, packaged installer execution, power-loss behavior and a current remote GitHub Actions run were not verified.
- Demo creation requires a writable, non-excluded development working directory. Crash leftovers are synthetic-only and are not automatically swept. Normal cleanup uses owned temporary-directory handles; no selected user root is recursively deleted.
- Final scratch cleanup was blocked by the execution environment's automatic approval policy. Owned synthetic manual-test fixtures, test WebView profiles and automation artifacts remain in the ignored `.desktop-review/` directory alongside the two synthetic-only screenshots. They are not tracked or staged and require deliberate local cleanup; this does not affect the passing automated temporary-fixture cleanup tests.

The prototype is suitable for final M3.1 engineering review with these recorded boundaries, not a production release. Recommended eventual commit message: `feat(desktop): add session-only search prototype`. No commit, push, merge or pull request was made.

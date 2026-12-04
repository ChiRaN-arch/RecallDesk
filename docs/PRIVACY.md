# Privacy

RecallDesk is designed for local-first operation with no mandatory cloud services, accounts, telemetry, subscriptions, or uploading user files or extracted content. Indexing must never modify originals. Milestone 0 does not index files, perform inference, or collect telemetry. Future features must document local data, permissions, retention and deletion before release. Development dependency installation uses package registries; it does not upload user documents.

The discovery library only scans explicit caller-supplied roots and reports metadata in memory. It does not read contents, persist results, or send network requests. Filesystem providers can themselves perform network operations; see [limitations](FILESYSTEM_DISCOVERY.md).

The separate database library can persist that metadata locally when explicitly invoked. Database files, WAL, shared memory, lock files and backups are sensitive; SQLite does not provide encryption at rest by default, and logical deletion is not forensic erasure. Directory access controls are the caller's responsibility. See [database design](DATABASE_DESIGN.md).

The [managed-storage design](STORAGE_SECURITY.md) requires private ACLs or modes at creation and verification before adopting existing storage. This provisioning is not implemented by `default_database_path()`. Existing lookup APIs can retrieve retained historical metadata; future result APIs must filter disabled roots and label stale observations as described in the [reconciliation plan](RECONCILIATION_PLAN.md). No automatic presence or deletion inference is made.

M3 search enforces enabled-root membership during SQL retrieval and returns only an eligible root observation for each file. Results explicitly carry `LastObserved` freshness, never a current-existence guarantee. Search does not probe original files or read contents, does not reconcile missing files, and emits no diagnostic logs. Candidate limits, byte/work budgets and cancellation are reported; a limited result is not exhaustive. Per-user storage permissions and encryption remain subject to the existing storage design.

M3.1 connects these engines to a controlled desktop prototype with Rust-owned folder selection and separate manual scans. Personal metadata and SQLite temporary work stay in memory; no permanent database or selected-root history is provisioned. Memory is not encrypted and OS paging/dumps can retain data. Only non-sensitive theme/search preferences are saved in localStorage. The native OS dialog and WebView2 have their own profile/recent-location behavior. Demo mode creates and cleans only owned synthetic files under the development working directory; a crash can leave synthetic fixtures. Metadata removal/reset never deletes original user files. Clipboard writing is an explicit user action over reauthorized display metadata. See [prototype storage, isolation and limitations](DESKTOP_PROTOTYPE.md).

M4.A adds no content indexing or document reading UI. Future extraction must remain local, emit no extracted text in normal logs, never upload or send content to a remote parser, never execute embedded code and require explicit user opt-in. Sensitive folders and formats must be excludable. Access-controlled storage is not encryption. OS paging, crash dumps, snapshots, backups and forensic deletion limits apply to metadata and extracted content.

M4.B creates synthetic in-memory extraction data only. It does not read personal files, persist extracted text, send bytes to a network service or expose extraction through Tauri. Subprocess logging is disabled and protocol payloads are bounded.

M4.C adds synthetic-only text adapters. Future personal extraction must be explicitly opt-in and exclude credential files, private keys, environment files and sensitive folders; permanent extracted-text storage remains disabled.

M4.D processes only generated synthetic PDFs. It does not read personal PDFs, execute PDF actions, extract embedded files or persist text.

M4.E.1 validates generated synthetic Office ZIP/XML bytes entirely in memory. It never extracts ZIP entries to disk, follows external relationships, fetches resources or executes embedded content. Office text extraction, personal-source integration and permanent persistence remain disabled. See [Office security restrictions](OFFICE_EXTRACTION.md).

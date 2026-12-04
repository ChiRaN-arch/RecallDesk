# Privacy

RecallDesk is designed for local-first operation with no mandatory cloud services, accounts, telemetry, subscriptions, or uploading user files or extracted content. Indexing must never modify originals. Milestone 0 does not index files, perform inference, or collect telemetry. Future features must document local data, permissions, retention and deletion before release. Development dependency installation uses package registries; it does not upload user documents.

The discovery library only scans explicit caller-supplied roots and reports metadata in memory. It does not read contents, persist results, or send network requests. Filesystem providers can themselves perform network operations; see [limitations](FILESYSTEM_DISCOVERY.md).

The separate database library can persist that metadata locally when explicitly invoked. Database files, WAL, shared memory, lock files and backups are sensitive; SQLite does not provide encryption at rest by default, and logical deletion is not forensic erasure. Directory access controls are the caller's responsibility. See [database design](DATABASE_DESIGN.md).

The [managed-storage design](STORAGE_SECURITY.md) requires private ACLs or modes at creation and verification before adopting existing storage. This provisioning is not implemented by `default_database_path()`. Existing lookup APIs can retrieve retained historical metadata; future result APIs must filter disabled roots and label stale observations as described in the [reconciliation plan](RECONCILIATION_PLAN.md). No automatic presence or deletion inference is made.

M3 search enforces enabled-root membership during SQL retrieval and returns only an eligible root observation for each file. Results explicitly carry `LastObserved` freshness, never a current-existence guarantee. Search does not probe original files or read contents, does not reconcile missing files, and emits no diagnostic logs. Candidate limits, byte/work budgets and cancellation are reported; a limited result is not exhaustive. Per-user storage permissions and encryption remain subject to the existing storage design.

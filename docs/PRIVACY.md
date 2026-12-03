# Privacy

RecallDesk is designed for local-first operation with no mandatory cloud services, accounts, telemetry, subscriptions, or uploading user files or extracted content. Indexing must never modify originals. Milestone 0 does not index files, perform inference, or collect telemetry. Future features must document local data, permissions, retention and deletion before release. Development dependency installation uses package registries; it does not upload user documents.

The discovery library only scans explicit caller-supplied roots and reports metadata in memory. It does not read contents, persist results, or send network requests. Filesystem providers can themselves perform network operations; see [limitations](FILESYSTEM_DISCOVERY.md).

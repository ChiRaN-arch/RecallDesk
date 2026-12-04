# Changelog

## 0.1.0-dev

- Add bounded filename/metadata search with authorization-filtered candidates, deterministic ranking, optional heuristic typo tolerance and migration-2 filename indexes.
- Review M3 authorization and parsing; align parent filters before candidate limits, preserve dotted-stem priority, reduce repeated normalization and improve cancellation completion reporting.
- Measure narrow SQLite candidate sorting and existing filename-index fallback; retain production B-trees after a documented synthetic FTS5 storage/performance evaluation.
- Add an independent SQLite metadata database with bounded ingestion and conservative recovery.
- Harden database identity, root ancestor checks and batch/session ownership; test abrupt worker termination and controlled SQLite write failures.
- Add an independent read-only filesystem discovery library with exclusions, progress and cancellation.
- Establish the Tauri desktop foundation and local-first welcome screen.
- Document the planned architecture and privacy principles.

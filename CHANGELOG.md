# Changelog

## 0.1.0-dev

- Add an independent SQLite metadata database with bounded ingestion and conservative recovery.
- Harden database identity, root ancestor checks and batch/session ownership; test abrupt worker termination and controlled SQLite write failures.
- Add an independent read-only filesystem discovery library with exclusions, progress and cancellation.
- Establish the Tauri desktop foundation and local-first welcome screen.
- Document the planned architecture and privacy principles.

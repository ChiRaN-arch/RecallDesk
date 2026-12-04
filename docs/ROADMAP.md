# Roadmap

- Milestone 0: foundation and welcome screen.
- Milestone 1: independent read-only filesystem discovery library; no persisted index or search.
- Milestone 2: independent local metadata persistence and bounded ingestion; missing-file reconciliation remains deferred.
- M2 follow-up prerequisites: coverage evidence and stale-result semantics ([plan](RECONCILIATION_PLAN.md)); private managed-storage provisioning before production desktop integration ([design](STORAGE_SECURITY.md)).
- Milestone 3: independent bounded filename and metadata search, with authorization-filtered historical results; no desktop search UI or automatic production indexing.
- Milestone 3.1: controlled functional desktop search prototype, native folder selection, explicit manual scanning, session-only metadata, isolated synthetic demo, bounded search, metadata details and prototype settings. Permanent production persistence and automatic indexing remain deferred.
- M4.A: managed-storage security foundation, extraction threat model, resource-budget contract and authorized read-only file-reading foundation. Personal persistence and document extraction remain disabled.
- M4.B: independent extraction contracts, synthetic parsers, bounded IPC, subprocess lifecycle and job scheduling; personal extraction and content indexing remain deferred.
- M4.C: real synthetic-only plain-text/source-code decoding and source locations; personal extraction remains deferred.
- M4.D: synthetic-only lopdf PDF text extraction and page locations; OCR, personal extraction and persistence remain deferred.
- V0.1: discovery, metadata, filename and full-text search.
- V0.2: local embeddings and hybrid retrieval.
- V0.3: desktop UI, previews, shortcuts and background indexing.
- V0.4: OCR and visual search.
- V0.5: audio and video intelligence.
- V0.6: local AI assistant and project intelligence.
- V0.9: security, optimization and public beta.
- V1.0: stable free open-source release.

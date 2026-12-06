# Product requirements

## V1.0 product direction

RecallDesk V1.0 is a universal privacy-first intelligent desktop search engine for personal files. It should help people find, understand, compare and rediscover local content across supported document, image, audio and video formats, projects and previously observed offline drives. Windows 11 x64 is the initial platform. "Universal" describes the product direction, not a promise to parse every format or search every device: each released format and source needs documented coverage and limits.

The product remains free and open source, offline-capable and local-first. It must not require accounts, subscriptions, telemetry or cloud services, or upload user files or extracted content. Indexing and analysis must never modify original files. CPU-only systems must work; GPU acceleration is optional. Processing, storage and background work must adapt to available resources, expose limits and support cancellation. Users control authorized roots, exclusions, retention and removal. Search results describe last-observed data; an offline-drive memory result must not claim that a file is currently present.

## V1.0 capabilities and boundaries

| Area               | V1.0 requirement                                                                                                                                                                                                                                                      | Milestone owner |
| ------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------- |
| Discovery and text | Authorized read-only discovery, metadata, filename and bounded full-text search with provenance and visible coverage limits.                                                                                                                                          | M1-M5           |
| Meaning            | Local embeddings and hybrid semantic/text retrieval, with authorized, provenance-bound results.                                                                                                                                                                       | M6              |
| Search experience  | Universal quick-search launcher, intelligent previews, natural-language search filters, shortcuts and controlled background indexing. Natural-language filters interpret a bounded query vocabulary; they do not require generation or open-ended question answering. | M7              |
| Visual media       | OCR and visual search over supported images and document imagery.                                                                                                                                                                                                     | M8              |
| Time-based media   | Local audio and video search over explicitly supported media and derived observations.                                                                                                                                                                                | M9              |
| Project context    | Project intelligence that groups and retrieves related files and project context without generating answers.                                                                                                                                                          | M10             |
| File intelligence  | Exact duplicates, semantic similarity, near-duplicates, document version discovery/comparison, smart collections, offline drive memory, observed file activity timeline and local personalized ranking.                                                               | M11             |

M11 owns discovery and comparison of related files; M6 owns embeddings and semantic retrieval, while M8-M9 own media-specific signals. M11 may consume those signals but must not duplicate their pipelines. M10 owns project-level context rather than file-version comparison. M7 owns presentation and query interaction rather than the underlying analysis. Exact duplicate detection must distinguish byte identity from probable similarity. Version and activity findings must identify their evidence and uncertainty; historical observations alone cannot prove edits, deletion or current existence. Personalized ranking uses only local, user-controlled signals and has a predictable fallback.

## V2.0 boundary

The local conversational AI assistant, generative summaries, document chat and LLM integration are deferred to V2.0. V1.0 may retain typed result, citation, provenance and service boundaries that a future V2.0 feature could use. It does not introduce an LLM runtime, model download, prompt store, chat API or assistant UI for that future work.

## Delivery state

Milestone 0 delivered the development foundation and welcome screen. The controlled desktop prototype currently exposes manual selected-folder scanning and bounded filename/metadata search with session-only personal metadata. Later V1.0 capabilities above are roadmap targets, not claims about the current build. See the [roadmap](ROADMAP.md) for release acceptance and the [architecture](ARCHITECTURE.md) for current boundaries.

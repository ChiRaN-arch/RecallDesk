# RecallDesk

RecallDesk is a free, open-source, privacy-first desktop search project. Its V1.0 goal is universal intelligent search across supported local files and media, with semantic retrieval, a quick-search launcher, previews, project context and smart file discovery. It remains offline-capable, resource-adaptive and read-only toward original files. A local conversational assistant, generative summaries, document chat and LLM integration are planned for V2.0. See the [product requirements](docs/PRD.md) and [roadmap](docs/ROADMAP.md) for scope and acceptance criteria.

The controlled Windows prototype currently connects filesystem discovery, SQLite metadata and bounded filename search to a Tauri desktop interface. Select a folder and explicitly scan it, or load the isolated synthetic demo. Personal metadata and selected roots stay in memory for this session; production persistence is not enabled. The broader V1.0 features are roadmap targets. See the [desktop prototype](docs/DESKTOP_PROTOTYPE.md) for setup, controls and security limits, and [filename search](docs/SEARCH_ENGINE.md) for historical-result and retrieval semantics.

Windows 11 x64 is the initial target. Development requires Node.js and npm, stable Rust with the MSVC target, Visual Studio C++ build tools and Windows SDK, and WebView2. See [development](docs/DEVELOPMENT.md), [architecture](docs/ARCHITECTURE.md), and [privacy](docs/PRIVACY.md).

Run `npm ci`, then `npm run tauri dev`. Apache-2.0 licensed; see [LICENSE](LICENSE).

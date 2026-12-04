# RecallDesk

RecallDesk is a planned free, open-source, local-first AI desktop search application. The desktop UI is a welcome screen. Independent filesystem discovery, metadata persistence and bounded filename/metadata search libraries are available; they are not connected to the UI. Document-content search, semantic search and AI are not implemented. See [filename search](docs/SEARCH_ENGINE.md) for query syntax, authorization and historical-result limits.

Windows 11 x64 is the initial target. Development requires Node.js and npm, stable Rust with the MSVC target, Visual Studio C++ build tools and Windows SDK, and WebView2. See [development](docs/DEVELOPMENT.md), [architecture](docs/ARCHITECTURE.md), and [privacy](docs/PRIVACY.md).

Run `npm ci`, then `npm run tauri dev`. Apache-2.0 licensed; see [LICENSE](LICENSE).

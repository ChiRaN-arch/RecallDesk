# RecallDesk

RecallDesk is a free, open-source, local-first desktop search project. Its controlled Windows prototype connects real filesystem discovery, SQLite metadata and bounded filename search to a Tauri desktop interface. Select a folder and explicitly scan it, or load the isolated synthetic demo. Personal metadata and selected roots stay in memory for this session; production persistence is not enabled. Document-content search, semantic search and AI are not implemented. See the [desktop prototype](docs/DESKTOP_PROTOTYPE.md) for setup, controls and security limits, and [filename search](docs/SEARCH_ENGINE.md) for historical-result and retrieval semantics.

Windows 11 x64 is the initial target. Development requires Node.js and npm, stable Rust with the MSVC target, Visual Studio C++ build tools and Windows SDK, and WebView2. See [development](docs/DEVELOPMENT.md), [architecture](docs/ARCHITECTURE.md), and [privacy](docs/PRIVACY.md).

Run `npm ci`, then `npm run tauri dev`. Apache-2.0 licensed; see [LICENSE](LICENSE).

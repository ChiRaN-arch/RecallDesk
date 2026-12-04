# Plain-text and source-code extraction

M4.C adds only trusted plain-text and source-code parser adapters. It does not execute source, render markup or persist extracted text.

## Supported formats

The plain-text parser supports TXT, LOG, Markdown, reStructuredText, CSV, TSV and common configuration filenames including `.cfg`, `.conf`, `.properties`, `.env` and `.ini`.

The source-code parser supports Python, Java, C, C++, Rust, Go, JavaScript, TypeScript, JSX, TSX, HTML, CSS, SQL, PowerShell, Bash and batch filenames. JSON, XML, YAML, TOML and INI are treated as raw text.

Extensions are hints only. Content is validated conservatively before decoding and extraction.

## Character encodings

Supported encodings:

- ASCII-compatible UTF-8, including printable ASCII
- UTF-8
- UTF-8 with BOM
- UTF-16 little-endian with BOM
- UTF-16 big-endian with BOM

Malformed UTF-8 and malformed UTF-16 produce structured parser failures. Unsupported legacy encodings return an unsupported/unsupported-encoding result rather than guessing. Binary heuristics may reject some valid text containing control bytes; they are heuristic and not format identification.

## Binary detection

Detection checks:

- UTF-16 BOM before null-byte heuristics
- Recognizable PDF, ZIP, PNG, ELF, DOS executable and OLE signatures
- Null bytes
- Unexpected control-character density
- Invalid UTF-8 and unsupported legacy byte patterns

Valid UTF-16 null bytes in UTF-16 code units are not treated as binary. No binary detector can identify every format.

## Source locations

Lines use one-based line numbers. LF, CRLF and CR endings are supported.

UTF-8 BOM and UTF-16 BOM offsets include the BOM in their original source-byte range where the line range is available. `Line` locations contain exact original source byte start/end offsets. When accurate mapping is unavailable, only a line-range location is emitted.

Decoded UTF-8 offsets are not reported as original source byte offsets. UTF-16 astral characters are represented using their original two- or four-byte source span where supported.

## Resource enforcement

M4.C reuses M4.A/M4.B budgets. It currently enforces:

- Input bytes
- Decoded text bytes
- Output text bytes
- Segment count
- IPC request and response payloads
- Parsing cancellation
- Worker deadlines and memory policies

`max_decoded_text_bytes` defaults to 32 MiB, with a minimum of 1 KiB and maximum of 256 MiB. `max_segments` defaults to 4,096, with a minimum of 1 and maximum of 100,000.

The IPC protocol is version 2. Workers receive decoded-text and segment limits as native startup arguments. Protocol version mismatches and malformed/unknown fields fail closed.

If the segment or output limit is reached, extraction returns a partial result or resource-limit state rather than silently truncating. Empty valid text is a completed result with no segments.

## Worker integration

Both parsers are registered in the trusted extractor registry and are routed through the existing worker by document format or safe filename hint. The worker does not execute source or accept a frontend-selected executable. Parent IPC validation and bounded response checks remain in force.

## Remaining limitations

No AST, symbol, dependency or project parsing is implemented. Markdown and HTML are raw text only. Encoding detection is intentionally narrow. Legacy encodings are not guessed. Binary detection remains heuristic. Personal-file opt-in, sensitive-format exclusions and persistence are future production gates.

Production activation must exclude environment files, private keys, credential stores, secret configuration and user-selected sensitive folders before any personal extraction. Synthetic fixture tests may exercise `.env`, `.ini`, shell, batch and configuration names, but must not substitute synthetic files for real credentials.

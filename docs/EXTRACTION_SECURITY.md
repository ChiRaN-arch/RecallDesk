# Document extraction security

M4.A establishes the security boundary for future document extraction. It does not add PDF, Office, text, OCR or archive parsers.

## Implemented controls

- Internal file reads use a stored file ID and authorized root ID; they do not accept frontend paths.
- Reads require an enabled root, an existing membership and a contained regular file.
- Registered directory chains and file parent chains are rechecked.
- Symbolic links, Windows reparse points and offline cloud placeholders are rejected.
- Files are opened read-only. Windows opens with `FILE_FLAG_OPEN_REPARSE_POINT` and normal files are then validated.
- Metadata, size and modification values are checked before opening, after opening and after reading.
- Reads are bounded, cooperative cancellation is checked between chunks, and structured resource-limit/cancellation/security errors are returned.
- Synthetic tests preserve original files and cover disabled roots, cancellation and oversized inputs.
- Resource budgets validate configurable upper bounds for input/output, pages, archive work, nested depth, duration and queue/concurrency limits.
- Managed storage can provision an application-owned directory, reject unknown existing directories, validate reparse-free chains and require an application marker. Windows uses a protected DACL descriptor with the current user and SYSTEM; verification fails closed.

These checks are best-effort and are not a hostile-filesystem or same-user malware sandbox.

## Threat classification

| Severity | Threat                                            | Mitigation or status                                                                                               |
| -------- | ------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| Critical | Malicious documents crash or exploit a parser     | M4.B synthetic worker crash/resource containment; real parser filesystem/network sandbox planned                   |
| Critical | Memory exhaustion or decompression bombs          | Input/output and Windows worker commit limits implemented for synthetic jobs; decompression/ratio controls planned |
| Critical | Unauthorized extracted-content disclosure         | No production extraction UI/API and no persistent content; future access checks and private storage required       |
| High     | Infinite or expensive parsing                     | In-process cooperative budgets; M4.B subprocess deadline monitoring and termination implemented                    |
| High     | Archive entries, nesting or oversized documents   | Archive/page/entry/depth limits planned in extractor contract                                                      |
| High     | Executable objects or macros                      | Reject or disable embedded executable/macro behavior; never execute document content                               |
| High     | External references or network access             | Future parsers must disable networking and external-resource resolution                                            |
| High     | Password-protected documents                      | Fail closed or explicitly unsupported; never prompt for credentials automatically                                  |
| High     | File replacement or modification                  | Revalidate metadata around read; TOCTOU remains possible                                                           |
| High     | Symbolic links and reparse points                 | Reject before and around reads; handle replacement races remain                                                    |
| High     | Hardlink aliases                                  | Native path plus metadata checks where supported; no complete hardlink identity proof                              |
| High     | Offline cloud placeholders                        | Reject offline/reparse attributes where Windows exposes them                                                       |
| High     | Content in logs, caches or crash dumps            | Future content must be omitted from normal logs/errors; separate dump and paging controls are OS-dependent         |
| Medium   | Access-controlled storage mistaken for encryption | Storage remains unencrypted metadata/content unless separate encryption is approved                                |
| Medium   | Database and temporary leakage                    | Private directory, SQLite sidecar handling and memory/temp controls; no permanent content yet                      |
| Medium   | Files changing during extraction                  | Detect pre/post reads; future extraction can retain a bounded snapshot only through a separate secure design       |

## M4.B architecture proposal

Future content extraction should use:

1. An internal file identity lookup through the database's authorized root/membership APIs.
2. Format dispatch through a narrow extractor interface with no unrestricted paths or parser callback to the frontend.
3. Separate parser-worker processes for formats requiring strong isolation.
4. Shared resource budgets with bounded input/output, queue/concurrency, parsing duration and format-specific archive/page limits.
5. Cooperative cancellation plus worker termination and process-level memory/time limits.
6. Explicit user opt-in, format/folder exclusions and in-memory text until persistent storage approval.

Cooperative cancellation is not an enforceable timeout. A process cannot be guaranteed to interrupt an unsafe in-process parser. Hard isolation requires a worker process and OS limits.

M4.B implements a bounded synthetic subprocess and parent-controlled queue. The targeted engineering review adds Windows Job Objects for kill-on-close, committed-memory and one-process limits, with assignment required before request delivery. This is resource containment, not filesystem/network sandboxing. Independent parent response validation, bounded serialization, result consumption and cancellation/deadline monitoring cover the IPC prototype. Real personal source integration and document persistence remain disabled. The worker still has its normal account's filesystem/network privileges; the absence of a network feature is not OS-enforced network denial. See [engine limits and residual risks](EXTRACTION_ENGINE.md).

M4.C adds only trusted text/source adapters for synthetic bytes. It rejects binary heuristics and malformed or unsupported encodings rather than guessing. It does not execute source, resolve imports or expose filesystem/network behavior.

M4.D adds lopdf page text extraction with strict signature/loading checks, bounded stream decompression and PDF-specific budgets. PDF JavaScript, actions and external references are not executed. Synthetic-only operation and existing Job Object limits do not provide filesystem/network sandboxing.

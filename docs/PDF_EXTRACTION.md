# PDF document extraction

M4.D adds a controlled digital-text PDF adapter using `lopdf 0.48.0`. It does not render pages or implement OCR.

## Library evaluation

`lopdf 0.48.0` was selected because it is a maintained Rust-native parser with memory-bounded stream loading, bounded page-content extraction, page/chunk text extraction, font and ToUnicode handling, strict/lenient load modes and encrypted-document detection.

`pdf-extract 0.12.1` was evaluated as a text-oriented wrapper but was not selected: it adds a separate extraction layer and indirect parser integration while also depending on lopdf. `pdfium-render 0.9.6` was not selected because it adds native Pdfium binaries and rendering/runtime packaging. This repository does not need a renderer in M4.D.

Dependency license: `lopdf 0.48.0` is MIT.

The existing IPC protocol remains compatible at version 2. PDF-specific budgets are transmitted as native worker startup arguments, not by expanding the JSON extraction request.

## Supported PDF features

- Valid `%PDF-` documents.
- Digital text content.
- One-based page ordering.
- Page-level text segments.
- Page font/encoding and ToUnicode handling provided by lopdf.
- Flate and other streams supported by lopdf within bounded decoding APIs.
- Encrypted-document detection.
- Empty pages and pages with no extracted text.

## Unsupported features

- OCR and image rendering.
- JavaScript, actions and external references.
- Embedded executables or embedded-file extraction.
- Password cracking or password prompts.
- Fabricated text positions or byte offsets.
- Office, HTML, semantic or AI processing.

## Page locations

Each extracted page uses `SourceLocation::Page { number }`. The page number is one-based and deterministic.

`PdfMetadata` reports total pages, processed pages, pages with text and pages without text. It distinguishes empty or image-only uncertainty only through warnings; lopdf cannot reliably prove that a page was scanned.

## Scanned and image-only pages

A page with no extracted text produces `PossibleOcr` and `EmptyPage` warnings. This is a heuristic, not proof that the page is empty or image-only.

## Encryption

Encrypted PDFs return `Encrypted` and `EncryptedDocument`. No password is requested or stored, and no password-based extraction is attempted.

## Resource enforcement

M4.D adds:

| Limit                     | Default |   Maximum |
| ------------------------- | ------: | --------: |
| PDF objects               | 100,000 | 1,000,000 |
| Raw PDF stream bytes      |  16 MiB |   256 MiB |
| Decompressed stream bytes |  64 MiB |   512 MiB |

Existing limits also apply:

- Input: 64 MiB, maximum 512 MiB.
- Output text: 32 MiB, maximum 256 MiB.
- Decoded text: 32 MiB, maximum 256 MiB.
- Document pages: 2,000, maximum 10,000.
- Segments: 4,096, maximum 100,000.
- Aggregate decompressed bytes: 256 MiB, maximum 2 GiB.
- Compression ratio: 500, maximum 10,000.
- Parsing duration and worker memory use M4.B enforcement.

Limits are checked before or during parser allocation where lopdf exposes bounded APIs. Stream decompression uses `decompressed_content_with_limit`; page extraction uses lopdf's bounded chunk API. Malformed compressed streams, decompression limits and aggregate limits become resource or parser failures rather than silent truncation.

Compression-ratio enforcement is post-decompression but compares decompressed and raw stream lengths before text extraction. Document object traversal depth is not independently bounded by M4.D; lopdf's page-tree/page APIs and strict loading provide existing controls, but production use is still blocked until format-specific traversal validation is independently audited.

The parser first accounts decompressed streams, then conservatively reserves the remaining aggregate decompression budget for page extraction. Page extraction uses a bounded lopdf page-content limit and never bypasses the parent or IPC resource cap.

## Worker integration

PDF parsing uses the existing trusted registry and subprocess. Normal PDF requests require protocol 2 and receive PDF object/stream/decompression limits as native worker arguments. Parent validation independently checks PDF metadata, page locations and segment/statistics consistency.

## Security limitations

lopdf and Job Objects provide parser/resource containment, not filesystem or network sandboxing. PDF JavaScript and external actions are not executed, but PDFs remain untrusted parser input. Production use requires persistent-storage approval, executable trust, dependency vulnerability review and a full parser process sandbox.

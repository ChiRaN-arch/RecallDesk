# Semantic search architecture (M6.A)

**Status: M6.B.3.E selects the pinned quantized MiniLM artifact for an initial
English semantic-search prototype only. Production inference, persistence and
model bundling remain inactive and unapproved.**
This document records the M6 architecture, verification contracts and
milestone evidence. The independent `recalldesk-inference` crate retains
bounded contracts and the deterministic synthetic backend; the acquired model
is used only through the contained debug/test-hook path. No production model
artifact, database migration, personal indexing, production activation, or
additional external dependency is authorized by this prototype selection.

M6.C.1 defines the architecture-only
[chunking contracts](SEMANTIC_CHUNKING.md), including the 128-token
special-inclusive ceiling, extraction provenance, revision compatibility,
historical tokenizer mismatch evidence and implementation gates.

## M6.B.1 runtime foundation

The independent crate validates a versioned model identity, trusted-manifest
metadata, artifact names/sizes/SHA-256 fields, tokenizer revision and token cap,
pooling/normalization/runtime versions, and output dimension. The manifest is
metadata only: `ArtifactVerifier` is the future trusted byte-verification
boundary; no artifact is read, hashed or loaded by this crate. A caller must
authenticate the manifest source and implement exact-size/SHA-256 verification
before a real loader can be added. Model license and notices remain subject to
the pinned-artifact redistribution review.

Requests are limited to eight nonempty sequences of at most 256 nonzero token
IDs within the declared vocabulary size. Embedding results must match model identity, batch size and dimension,
contain only finite values, and have a nonzero approximately unit L2 norm.
The synthetic backend produces deterministic unit vectors for contract tests;
it is not a semantic model or a relevance benchmark. Cooperative cancellation
is checked before load, during each synthetic batch item and before return.
`Unloaded`/`Ready`/`Busy` lifecycle states and structured errors cover invalid
transitions. `ResourceAdmission` accepts a lease from the future shared
aggregate ledger; `infer_admitted` reserves token and output payload bytes
before inference and holds the lease until synchronous completion. Model
weights, runtime memory, native worker lifetime and cleanup reservations must
be owned by the future app/worker integration. This estimate is not an RSS cap.

No Tauri command, frontend path, database migration, file read, independent
resource ledger or native worker was added. Existing database authorization,
single SQLite owner, worker containment and synthetic-fixture isolation remain
the integration boundaries for later milestones.

## M6.B.2.A offline ONNX foundation

`recalldesk-inference` now pins `ort = 2.0.0-rc.15` as an **optional** binding
with `default-features = false` and only `std`, `load-dynamic`, and `api-31`.
This selects the ONNX Runtime 1.31 API while leaving the feature disabled in
ordinary builds. `ort-sys` is pinned transitively to the matching rc.15.
`download-binaries`, `fetch-models`, `copy-dylibs`, TLS, tracing, ndarray,
training, GPU and other execution-provider features are not enabled. The
feature was compiled with strict Clippy; at this foundation milestone no runtime
DLL had been acquired or loaded. M6.B.2.B.3.A subsequently acquired and pinned
the 1.31.0 CPU package for developer verification only. The runtime has not
been loaded. The [binding release notes](https://github.com/pykeio/ort/releases/tag/v2.0.0-rc.15)
report memory-safety fixes in rc.15; the [crate manifest](https://docs.rs/crate/ort/2.0.0-rc.15/source/Cargo.toml)
documents its default download feature and optional feature switches.

`sha2 = 0.11.3` provides streaming SHA-256. The offline verifier accepts only
streams from a caller-owned `OfflineArtifactSource`, matches the requested
manifest name exactly, reserves the declared byte total through the shared
`ResourceAdmission` interface, enforces exact length and SHA-256 in bounded
read chunks, and drops all staged bytes on any failure or cancellation.
`VerifiedPackage` and `VerifiedRuntime` retain their reservation leases while
their verified bytes are accessible. `PackagePolicy` must compare the complete
manifest against a trusted pinned copy; its self-reported digest alone is
insufficient. `RuntimePolicy` approves a pinned DLL digest independently. The runtime spec
allows only `onnxruntime.dll` at version 1.31.0 and a bounded digest/size.
These policies are contracts; no filesystem source, model loader, DLL loader,
UI command, or worker integration has been added.

M6.B.2.B.1 adds an inference-only protocol module with protocol version 1,
bounded 40 KiB payload framing, typed synthetic requests/responses, one pending
request guard, deadline and model identity checks, and parent-side vector
validation against the requested batch count. Error codes are allowlisted and
stopped/unsolicited responses fail closed. Tests cover framing corruption,
oversize/truncation/version errors, forged IDs/model identities, invalid token
IDs/batches, response count, cancellation, deadlines and lifecycle. This is a
pure contract/test backend; it does not launch a process or change extraction
IPC/worker behavior. As of this protocol acceptance run, all 14 inference
tests pass with all features; strict Clippy, formatting and diff checks pass.

## M6.B.2.B.2.4 synthetic inference worker integration

The protocol now runs in the dedicated `recalldesk-inference-worker` debug
executable. The parent resolves only that exact Cargo debug output through
`VerifiedWorker::inference_debug` and uses shared `OwnedWorker` supervision.
On Windows it receives the existing AppContainer token checks, explicit
stdin/stdout/NUL handle allowlist, Job Object process and memory limits,
controlled environment, deadline/cancellation handling, and confirmed cleanup
before returning embeddings. Trust, containment, protocol or cleanup failures
fail closed. There is no in-process fallback, inference-specific launcher, or
separate supervisor. Extractor IPC v5 and its executable resolver are unchanged.

Protocol v1 has a strict bounded binary codec and frame adapter. It accepts at
most 8 token sequences, 256 tokens per sequence, 40 KiB request/response
payloads, and 8 output vectors of at most 1024 dimensions each. The synthetic
manifest produces 4-dimensional deterministic fixture vectors; the worker
memory limit is 256 MiB. The parent independently binds results to the request
ID, deadline, model identity and batch count, then validates dimensions,
finite values and normalization. Actual subprocess regressions pass for valid
synthetic output, malformed/oversized frames, forged request/model identity,
cancellation, deadline expiry, process crash and cleanup-failure propagation.
The cleanup-failure fixture verifies error propagation after a real termination
and reap attempt; it does not simulate a kernel process that cannot be reaped.
Release launch denial is covered by the standalone optimized tests.

On Windows 11 x64, the affected worker/extractor/inference suites passed 394
tests with zero failures and two ignored helpers under process-local
low-memory Cargo settings. All nine inference subprocess regressions passed;
standalone release suites passed 14 worker tests (one ignored) and 16 inference
library tests. Strict all-feature/all-target Clippy, Rustfmt, Prettier and diff
checks passed.

This milestone authorizes only debug synthetic inference. No model artifact,
ONNX session, personal data, app command, indexing, persistence or semantic
search activation is present. The developer-only runtime package is not bundled
with the application. Production model authenticity, managed resource admission
across worker lifetime, and protected release worker trust remain future gates.

## M6.B.2.B.3.A official ONNX Runtime artifact acquisition

The optional `ort = 2.0.0-rc.15` / `ort-sys = 2.0.0-rc.15` feature set remains
`std`, `load-dynamic`, and `api-31`; ONNX Runtime 1.31.0 is the compatible CPU
candidate. On 2026-12-06, an explicitly authorized developer-only download
was made from the official [NuGet flat-container endpoint](https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/1.31.0/microsoft.ml.onnxruntime.1.31.0.nupkg).
Before extraction, the archive was checked against the independently retrieved
[official NuGet catalog record](https://api.nuget.org/v3/catalog0/data/2026.10.09.04.46.40/microsoft.ml.onnxruntime.1.31.0.json):
159,626,085 bytes and SHA-512
`J7arTn+7nrWdZ+PF2Sl9aNW1/Ba5DCt1ywZ3r5l3LKqzj3w8oC7Cl/uagG3Xp1ivuYJYQAMSuew0ef/74f7XCw==`.
The catalog identifies Microsoft as author and source commit
`402979ac1bef89dcd55add41eaa7277c407599eb` on `rel-1.31.0`.

Only these archive members were extracted after the archive hash and exact
member lengths were verified: `onnxruntime.dll` (17,253,176 bytes,
SHA-256 `0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c`)
and the package's `onnxruntime_providers_shared.dll` helper (21,816 bytes,
SHA-256 `e45d471ea2a842b268c51291b96d53568b0dae10807f43d1fb7dc0eb84e83723`),
plus `LICENSE` and `ThirdPartyNotices.txt`. Both DLLs are AMD64 PE32+ and
report file/product version `1.31.0.20261008.6.402979a`; their Authenticode
signatures verified with the Microsoft Corporation signer, thumbprint
`AB172913A2960A224809EE8A0C371CD47A079B72`. The two `.lib` import libraries
were not extracted. No GPU execution-provider DLL is in the selected x64
inventory. The detailed artifact hashes, imports, dependency classification,
license hashes, and all 70 notice-section names are pinned in
[onnxruntime-1.31.0-win-x64-cpu.json](onnxruntime-1.31.0-win-x64-cpu.json).

The core DLL imports Windows system/API-set modules, the Microsoft VC++
redistributable (`MSVCP140`, `MSVCP140_1`, `VCRUNTIME140`, and
`VCRUNTIME140_1`), and delay-loads `SHELL32.dll`. Its import table has no
direct package-DLL dependency; the packaged shared-provider helper is a
separate module referenced by a wide-string name in the core DLL. Windows and
VC runtime dependencies were present and Authenticode-valid on the inspection
host; the VC runtime is not included in the NuGet package. This host observation
does not guarantee availability on another Windows installation. The package
archive contains a NuGet `.signature.p7s` member, but the NuGet signature was
not separately verified; archive SHA-512 and both DLL Authenticode signatures
were verified.

The extracted `LICENSE` is the ONNX Runtime MIT license (1,094 bytes; SHA-256
`c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674`).
`ThirdPartyNotices.txt` is 344,457 bytes (SHA-256
`c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622`) and
contains 70 package-wide sections. Reviewed entries include Intel MKL and its
Intel Simplified Software License, protobuf, zlib, ONNX, Eigen, oneDNN,
Microsoft GSL, and other components; the notice text includes BSD, zlib,
Apache-2.0, MIT, MPL-2.0, Boost, and other component terms. These notices span
optional and non-Windows components and do not map every license to this
specific Windows DLL. Preserve the complete notice file for any redistribution
and complete component-applicability/license review before packaging.

### Reproducible developer acquisition

This is a manual developer operation only; it is not called by RecallDesk,
Cargo, tests, or application startup. `target/` is ignored by Git. To repeat,
download the exact official flat-container URL above to
`target/onnxruntime-acquisition/microsoft.ml.onnxruntime.1.31.0.nupkg`, then
require size `159626085` and SHA-512 hex
`27b6ab4e7fbb9eb59d67e3c5d9297d68d5b5fc16b90c2b75cb0677af99772caab38f7c3ca02ec297fb9a806dd7a758afb98258400312b9ec3479fffbe1fed70b`
before opening the archive. Extract only the four exact paths and lengths
listed in the manifest, rejecting duplicate names, traversal, links, or
length mismatches. Recalculate extracted SHA-256 values and confirm the PE
architecture/version and Authenticode signer against the manifest. Do not
copy the archive or DLLs into tracked source.

Artifact acquisition does not enable native loading. No DLL was loaded, no
model executed, no GPU provider activated, and no application download,
release path, extraction IPC v5, or inference protocol change was added.
Filesystem-handle/path trust, dependency resolution hardening, and isolated
worker loading/timeout/cleanup acceptance remain separate gates.

For a future Windows package, provision the CPU DLL offline in app-owned
storage, pin its exact SHA-256 and size in a trusted release manifest, and
ship the matching [ONNX Runtime MIT license](https://github.com/microsoft/onnxruntime/blob/main/LICENSE)
and [third-party notices](https://github.com/microsoft/onnxruntime/blob/main/ThirdPartyNotices.txt)
for the selected binary, plus Rust crate license notices. The resolved active
Rust dependency tree is `ort`, `ort-sys`, `libloading`, `windows-link`,
`smallvec`, `sha2`, `cfg-if`, `cpufeatures`, `digest`, `block-buffer`,
`hybrid-array`, `typenum`, `const-oid`, and `crypto-common`. Cargo metadata
reports MIT or Apache-2.0 for all except `libloading` (ISC). These are
metadata findings, not a complete audit of the native binary's linked code.

The source broker must reject reparse points, hard-link/path substitution,
untrusted roots and writable DLL locations, open a stable handle, and copy
verified bytes into an immutable app-owned staging location. A future native
loader must use an absolute trusted path, prevent environment-variable and
Windows DLL search-order substitution, verify the staged file immediately
before load, enforce the worker Job Object cap, and retain reservations through
confirmed worker and I/O cleanup. The current byte verifier cannot establish
handle identity, Authenticode publisher identity, DLL dependency trust, or
safe loading on its own. The 1.31.0 developer artifact's package/DLL hashes,
Authenticode evidence, dependency imports, and license/notice hashes are now
recorded in the [pinned manifest](onnxruntime-1.31.0-win-x64-cpu.json); those
files remain under ignored `target/` and are not application contents. Native
containment and load/reverify race tests, pinned model graph/operator
inspection, and production trust remain release blockers.

## M6.B.2.B.3.B debug native loader

`NativeRuntimeWorker::initialize` is a separate debug-only probe. The parent
checks every artifact ancestor for reparse points, locks the directories and
both DLL files against write/rename sharing, checks exact size, SHA-256, AMD64
PE format and the two-file directory inventory, then launches only the fixed
inference worker through `VerifiedWorker` and `OwnedWorker`. The parent holds
those handles through confirmed process and pipe cleanup. The AppContainer
worker independently reopens and rehashes both locked files, checks file IDs
and hard-link counts, restricts default DLL search to System32 plus the single
verified package directory, and loads the helper and core by absolute path.
It rejects preloaded package DLLs, validates loaded package module identities,
allows system modules only from System32, and checks the four VC++ modules there
with offline `WinVerifyTrust`. The loaded runtime must report exactly 1.31.0
and supply API 31. One ORT environment is created and released; no model,
session, inference request or GPU provider is run.

The fixed native request uses an internal bounded worker exchange; synthetic
inference protocol v1 and extraction IPC v5 are unchanged. A 256 MiB Job Object
limit, AppContainer restrictions, deadline, cancellation and confirmed cleanup
remain required. Release worker resolution and native loading are denied.
The actual Windows debug probe initialized ORT 1.31.0 in the contained worker
and returned after confirmed cleanup on 2026-12-06.

On this development machine, the ignored `target/onnxruntime-acquisition/
extracted/win-x64` directory and its two DLLs needed read/execute ACLs for
`ALL APPLICATION PACKAGES` (`S-1-15-2-1`) before the AppContainer could open
them. This is a local developer prerequisite, not application provisioning or
an installer change. Missing artifacts or access fail closed.

Remaining native trust limits: a same-user process with an existing writable
mapping could alter bytes despite new share locks; the debug output and
artifact tree are user writable; Windows may run executable imports before
`main` and the module audit; a dynamically loaded DLL can run its entry point
before the post-load audit. System32 trust relies on its protected location;
VC++ signature validation uses offline chain policy without revocation lookup
or a pinned redistributable digest. These prevent production activation.

## M6.B.2.B.3.C independent native-loader security acceptance

The independent review against the pinned two-DLL manifest confirmed the
pre-load and post-load inventory, identity, size, SHA-256, PE architecture,
AppContainer/Job Object, cancellation/deadline and cleanup path. The loader
now rejects reparse points in file opens with `FILE_FLAG_OPEN_REPARSE_POINT`,
verifies package-DLL Authenticode before and after loading, and removes
`LOAD_LIBRARY_SEARCH_USER_DIRS` so default DLL resolution is restricted to
System32; absolute package loads use the DLL-load-directory/System32 policy.
The package DLL directory remains user-writable in this debug prototype, so
the same-user replacement race documented for B.3.B remains a residual risk.
An existing writable mapping opened before verification is not defeated by
share locks or post-load module checks.

Targeted B.3.C coverage includes actual contained initialization, missing
and tampered artifact fixtures, unsafe paths, dependency-substitution origins,
incompatible ORT/API versions, in-flight cancellation and short deadlines.
The loader creates and releases only an ORT environment; no session or model
graph is loaded.

Verified guarantees are limited to exact debug artifacts and host-observed
System32/VC++ dependencies. Authenticode and module-origin checks occur during
the current process, but they cannot certify the bytes executed by imports,
entry points or dynamic providers before a post-load audit. Post-load auditing
does not prove pre-audit code was absent.

Production remains denied: the worker and runtime need release-signed or
digest-authenticated, protected installation; stale/host-specific VC++ and
System32 bytes need a pinned/approved dependency policy; AppContainer profile
cleanup and broader filesystem/network isolation need separate acceptance;
and dynamic execution-provider loading remains disabled. The permitted next
boundary is synthetic ONNX model execution only inside the same debug
`VerifiedWorker`/`OwnedWorker` probe after model artifact authenticity,
operator/graph limits and a separate activation decision. It must not change
extraction IPC, add a frontend native-loader path or enable personal data or
production persistence.

## M6.B.2.B.4.A synthetic ONNX model gate

The generated, Apache-2.0 synthetic fixture is `synthetic-add-v1.onnx` (154
bytes; SHA-256
`06a53038b9fc5776de947b21b216773d70411e66bfd9bebc5fe04f570c9135bc`).
Its pinned manifest has SHA-256
`7e81aef01c35fa4db13224e955cde1a93a668a1ee225c26c09f4bdeb3d18d54a`.
The fixture generator uses only Python's standard library. No model package,
runtime dependency or download is added. The legacy synthetic-token worker is
separate; this ONNX graph takes direct `FLOAT` tensors, not token IDs.

The approved graph has IR version 9 and standard-domain opset 13. It has one
`Add` node named `synthetic_add`, input `input: FLOAT[1,4]`, embedded initializer
`bias: FLOAT[4] = [1,2,3,4]`, and output `output: FLOAT[1,4]`. For input
`[1,2,3,4]`, the expected output is `[2,4,6,8]`. There are no other nodes,
operators, attributes, domains, initializers, inputs or outputs. The parser
accepts only this exact bounded graph structure, not general ONNX. It consumes
every field, rejecting external tensor data, custom domains, unknown fields,
symbolic or unbounded dimensions, other types/opsets/operators and changed
weights. Model bytes are capped at 512 and tensor bytes at 64; lengths and
allocation arithmetic are checked. Existing artifact verification binds the
embedded bytes to pinned size and SHA-256 before graph validation.

The parent and contained worker validate independently. The new worker probe
retains the debug-only `VerifiedWorker`/`OwnedWorker` route, pinned CPU runtime
loader, deadline, cancellation and 256 MiB Job Object limit. Release rejects
the probe. This milestone creates no ONNX session and executes no model.

For B.4.B, session creation must consume the validated model token inside the
same isolated worker after runtime and graph checks. Accept exactly one input
tensor of four finite `f32` values shaped `[1,4]` (16 bytes) and one output
tensor of the same shape and type; reserve input/output bytes with checked
arithmetic before allocation. Reject extra tensors, dynamic shapes, nonfinite
values, mismatched names/types/sizes and outputs outside a documented numerical
tolerance. Compare the known result above in a contained CPU-only regression.
Use only the pinned CPU provider, existing deadline/cancellation and confirmed
cleanup. No session API or execution is authorized by B.4.A.

## M6.B.2.B.4.B contained tensor execution

The debug-only inference worker now creates an ONNX Runtime session from the
validated embedded bytes after the pinned native-loader checks. It explicitly
selects CPU, disables graph optimization, limits intra-op threads to one,
disables parallel execution and memory patterns, and registers no custom
operators or optional providers. The only request is one finite `FLOAT[1,4]`
tensor. The worker checks the session input/output names, types and shapes,
then checks the actual output shape, finite values and Add result within
`1e-6`. The parent independently checks the bounded response's request ID,
tensor metadata, finite values and expected result. The session, tensors,
environment and validated model token are scoped to one worker request; the
supervisor confirms shutdown before returning. A post-execution module audit
checks for unexpected loaded modules.

The fixture is not an embedding model and is not connected to personal files,
indexing or the UI. Release builds still reject the native worker. Existing
debug DLL installation and trust limitations in [worker trust](WORKER_TRUST.md)
remain; this probe does not approve production activation.

## M6.B.2.B.4.C independent synthetic ONNX acceptance

The independent acceptance review verifies that the parent and contained worker
independently pin the same 154-byte embedded graph by SHA-256 and exact size,
then the worker commits only those verified bytes to an ONNX session. Session
inputs and outputs are restricted to one finite `FLOAT[1,4]` tensor, and the
implementation allows only CPU, disables graph optimization, parallel execution
and memory patterns, and uses one intra-op thread. The parent repeats response
shape/type/value and request-ID validation independently from the worker.

Native positive regressions cover `[1,2,3,4]`, zero and negative inputs.
Forged output, shape and request-ID responses are rejected. NaN, infinity,
wrong shape and f32 overflow are rejected. Cancellation, deadline, cleanup
failure, missing/tampered runtime DLL and release-denial regressions remain
fail-closed. Native artifact tampering is serialized within the integration-test
binary; repeated concurrent calls use separate isolated worker processes.

Verified guarantees are limited to the synthetic Add graph and its isolated
debug-worker process. Post-execution auditing can detect unexpected modules
after execution but does not prove pre-audit code execution was absent. The
existing ONNX Runtime, protected-installation, VC++/System32, AppContainer,
filesystem/network and package-production trust blockers prevent activation.

## M6.B.2.C.1 shared resource ledger

The M4.G aggregate ledger implementation is now workload-independent inside
`recalldesk-worker::resources`. Extraction retains its existing `resources`
module API as a compatibility re-export, so its limits, reservations, snapshots,
RAII transitions and cleanup quarantine behavior are unchanged. Inference can
use the same ledger and model/runtime/tensor/IPC/retained-result categories.

Admission remains an atomic category and managed-total check. Reservation
tokens own their accounting until dropped or atomically replaced, and inference
native requests retain their token through process exchange, confirmed shutdown
and parent result validation. Failed replacements preserve the prior charge.
The public native helper accepts an application-owned ledger; synthetic inference
without an explicit ledger uses an isolated default ledger.

M6 is the V0.2 roadmap work for local embeddings and hybrid retrieval. It must
reuse the existing extraction segments, database authorization boundary, SQLite
owner, and aggregate resource controls. The current M5 full-text prototype
remains synthetic-only and in-memory; permanent production content storage and
indexing still require their existing approvals and security prerequisites.
See [the roadmap](ROADMAP.md), [full-text search design](FULL_TEXT_SEARCH.md),
[extraction resource contract](EXTRACTION_RESOURCES.md),
[storage security design](STORAGE_SECURITY.md), and
[worker isolation status](WORKER_ISOLATION.md).

## Recommended direction

| Area                          | M6 recommendation                                                                                                                                                                                     | Reason and boundary                                                                                                                                                                                                                                                                                                      |
| ----------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| English model candidate       | Historical M6.A research recommendation: benchmark `BAAI/bge-small-en-v1.5` first, then compare `intfloat/e5-small-v2` and MiniLM before selecting a shipped default. M6.B.3.E supersedes that order only for the initial prototype. | BGE-small is a compact retrieval-oriented candidate with 384-dimensional vectors. MiniLM has the smallest verified weight file and an existing quantized ONNX variant. E5 is retrieval-trained but requires explicit `query:` / `passage:` prefixes. No upstream leaderboard is a substitute for local acceptance tests; no production default is selected. |
| Multilingual candidate        | Keep `intfloat/multilingual-e5-small` as the first multilingual benchmark candidate; compare with multilingual MiniLM. Treat `BAAI/bge-m3` as a quality/feature reference, not a small-model default. | Multilingual E5 documents 100 languages and the same 384 dimensions as English E5-small. BGE-M3 documents 100+ languages, 1024 dimensions, and up to 8192 tokens, but that broader capability is not justified for the CPU-first baseline without measured demand.                                                       |
| Inference                     | Evaluate ONNX Runtime CPU first, in a dedicated native worker. Keep Candle and tract as alternatives if ONNX export/operator coverage, packaging, or license review fails.                            | ONNX Runtime documents cross-platform execution, graph optimization, and optional hardware-specific execution providers. Its upstream documentation warns that valid ONNX models can still consume excessive compute or memory.                                                                                          |
| Vector retrieval              | Start with exact cosine/dot-product scanning of normalized vectors, after authorization filtering, with deterministic tie-breaking.                                                                   | At the proposed 20,000-vector ceiling and 384 dimensions, float32 vectors require about 29.3 MiB before database/index overhead. Exact search avoids approximate-recall, filter-ordering, and index-consistency risks at this scale.                                                                                     |
| SQLite vector extension / ANN | Do not adopt a vector extension or HNSW in the first implementation. Reconsider only when measured exact-search latency exceeds the gate below.                                                       | `sqlite-vec` currently describes itself as pre-v1 and supports float, int8, and binary vectors. HNSW reduces scan work but adds an approximate index, native implementation, rebuild/lifecycle work, memory, and authorization-filtering risks.                                                                          |
| Hybrid ranking                | Merge authorized FTS5 and dense rankings using Reciprocal Rank Fusion (RRF), then stable file/segment tie-breaks. Calibrate weights only against the synthetic qrels; retain lexical-only fallback.   | Avoids comparing differently scaled BM25 and cosine scores. FTS remains useful for exact names, identifiers, and rare tokens; dense retrieval addresses paraphrases.                                                                                                                                                     |

These are architectural defaults for M6.B evaluation, not permission to select
or download an artifact. If the synthetic benchmark does not show a measurable
paraphrase benefit while preserving lexical retrieval, keep FTS-only search.

## Model, quality, and redistribution review

Facts below were checked against current upstream model cards or model-repository
metadata on 2026-12-06. Repository metadata is not an independent license audit;
all referenced metrics are upstream-reported, not RecallDesk results.

| Candidate                                                                                                                                                                                                                           | Upstream facts relevant to this project                                                                                                                                                                                                                              | Fit and trade-offs                                                                                                                                                                                         |
| ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [all-MiniLM-L6-v2](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2) ([files](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/tree/main))                                                                | The card reports 384 dimensions and truncation after 256 word pieces. The current `model.safetensors` file is 90,868,376 bytes; its repository includes ONNX variants, including qint8 variants. Hub metadata labels it Apache-2.0.                                  | Smallest verified float32 weight artifact here; general sentence/paragraph encoder and a useful CPU/quantization baseline. The 256-piece input limit requires chunking.                                    |
| [bge-small-en-v1.5](https://huggingface.co/BAAI/bge-small-en-v1.5) ([files](https://huggingface.co/BAAI/bge-small-en-v1.5/tree/main))                                                                                               | The card identifies it as English and lists a retrieval query instruction; the v1.5 release notes also discuss retrieval without an instruction. Its current safetensors file is 133,466,304 bytes. Hub metadata labels it MIT.                                      | Strong retrieval-focused candidate, 384-dimensional. Freeze and test the exact input prefix/pooling recipe from the pinned revision; do not infer quality from the model name or reported MTEB values.     |
| [e5-small-v2](https://huggingface.co/intfloat/e5-small-v2) ([files](https://huggingface.co/intfloat/e5-small-v2/tree/main))                                                                                                         | The card reports 12 layers, 384 dimensions, 33.4M parameters, and a 512-token maximum. It explicitly requires `query:` and `passage:` prefixes for retrieval and states English-only. Its current safetensors file is 133,466,304 bytes. Hub metadata labels it MIT. | Retrieval-oriented English alternative with a mandatory asymmetric query/document input convention. Prefix and pooling versions must be part of the cache key.                                             |
| [multilingual-e5-small](https://huggingface.co/intfloat/multilingual-e5-small) ([files](https://huggingface.co/intfloat/multilingual-e5-small/tree/main))                                                                           | The card reports 12 layers, 384 dimensions, `query:` / `passage:` prefixes, and support for 100 languages, with weaker performance possible for low-resource languages. Hub metadata labels it MIT.                                                                  | Preferred multilingual evaluation candidate. Exact packaged weight/tokenizer size and RecallDesk CPU/RAM cost were not verified in this review; measure before setting an optional download size.          |
| [paraphrase-multilingual-MiniLM-L12-v2](https://huggingface.co/sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2) ([files](https://huggingface.co/sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2/tree/main)) | The card reports 384-dimensional output, 128-token input, and approximately 0.1B parameters.                                                                                                                                                                         | Multilingual paraphrase/similarity comparator with a larger parameter count than the English small models. Exact package size, retrieval quality, and license for the pinned files were not verified here. |
| [bge-m3](https://huggingface.co/BAAI/bge-m3) ([files](https://huggingface.co/BAAI/bge-m3/tree/main))                                                                                                                                | The card reports 1024 dimensions, up to 8192 tokens, 100+ languages, and dense, sparse, and multi-vector retrieval modes.                                                                                                                                            | Useful multilingual/long-context comparison point, not the low-RAM default. Exact packaged size, CPU latency, RAM, and pinned-artifact licensing were not verified here.                                   |

### Size, runtime, and licensing caveats

- The quoted model file sizes are current repository file sizes, not a promise
  about the shipped package. Tokenizer/configuration files, runtime libraries,
  quantization metadata, and notices add size. The multilingual model's exact
  package size is not established above.
- Float32 weight files are about 91 MB for MiniLM and 133 MB for BGE-small/E5-small.
  An int8 weight-only lower bound is approximately one byte per parameter, but
  actual quantized ONNX size, activation memory, accuracy loss, and CPU speed
  are unverified. MiniLM's upstream repository has quantized ONNX files; that
  does not verify their behavior or suitability in RecallDesk.
- Model-card license metadata currently reports Apache-2.0 for MiniLM and MIT
  for BGE-small, English E5-small, and multilingual E5-small. Verify the exact
  pinned revision's license files, tokenizer and code licenses, training-data
  terms, notices, and redistribution conditions before bundling any model.
  The multilingual MiniLM and BGE-M3 license status was not verified here.
- Candle and tract upstream repositories declare dual MIT/Apache-2.0 licensing.
  `sqlite-vec` declares MIT/Apache-2.0 and currently warns that it is pre-v1.
  `hnswlib` declares Apache-2.0. The ONNX Runtime repository declares MIT;
  the exact selected Windows CPU binary's third-party notices and dependency
  inventory still need package-level verification before redistribution.
- Licenses describe software/model terms, not safety, authenticity, or
  suitability. Do not copy model-card leaderboard claims into product promises.
  Upstream evaluation results are reported by model publishers and may not be
  comparable across model cards, datasets, or revisions.

No RecallDesk CPU latency, peak memory, cold-load time, multilingual quality,
quantization loss, or model disk footprint has yet been measured. All targets
below are proposed gates, not observed measurements.

## Runtime and index alternatives

### Inference runtime

| Option       | Verified upstream properties                                                                                                                                                                                                                                                                      | M6 assessment                                                                                                                                                                            |
| ------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| ONNX Runtime | Cross-platform inference, graph optimization, and partitioning across execution providers are documented. CPU remains the required provider; GPU acceleration is an optional provider path. Upstream explicitly warns that malformed or untrusted models can consume excessive memory or compute. | Preferred evaluation target if a pinned release, Rust boundary, Windows packaging, native DLL trust, and license/notices pass review. Keep GPU providers out of the acceptance baseline. |
| Candle       | Rust-native ML framework; upstream repository has MIT and Apache-2.0 license files and model/transformer components.                                                                                                                                                                              | Candidate if a supported architecture can be implemented with less native packaging burden. Model/tokenizer implementation and CPU performance are not verified for these candidates.    |
| tract        | Upstream describes a self-contained TensorFlow/ONNX inference engine; upstream declares MIT or Apache-2.0.                                                                                                                                                                                        | Candidate if model opset/operator support, speed, and memory work without an unacceptable conversion or maintenance burden. These have not been tested with RecallDesk models.           |

Do not make model loading part of the Tauri command layer. The app service
submits bounded work to the native inference worker and receives typed vectors
or structured errors. The query path must remain usable in FTS-only mode if the
model is absent, unavailable, rejected, or cancelled.

### Vector index

| Strategy                | Advantages                                                                                                                                                        | Risks / gate                                                                                                                                                                                                                                                                             |
| ----------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Exact scan              | Exact top-k, deterministic behavior, simple deletion/invalidation, no added index format or dependency. CPU work is proportional to `N * dimensions`.             | Chosen for at most 20,000 active chunks and 384 dimensions initially. Benchmark the authorized SQLite read, vector decode, scoring, and ordering together.                                                                                                                               |
| SQLite vector extension | Keeps vector storage/query close to SQLite and can support KNN-style virtual tables. `sqlite-vec` documents float/int8/binary storage and is dual MIT/Apache-2.0. | It is pre-v1, adds native code and extension lifecycle/redistribution surface. SQLite documents runtime extension loading as disabled by default for security; if ever used, prefer reviewed static integration, never frontend-controlled extension loading.                            |
| HNSW                    | Approximate nearest-neighbor search can lower query work as corpora grow; `hnswlib` is an Apache-2.0 implementation example.                                      | Approximate recall, filter behavior, graph memory, updates/deletes/rebuilds, and consistency must be tested. Authorization must be applied before ranking results are returned; post-filtering only the ANN top-k can omit eligible rows. Not justified by current corpus-size evidence. |

Reconsider ANN only if exact scoring at 20,000 vectors exceeds the proposed
100 ms p95 gate after profiling, and a candidate achieves at least 0.98 Recall@10
against exact search while improving p95 by at least 30%. Compare the SQLite
extension and a separately managed graph against that same gate; do not adopt
both.

## Data flow, provenance, and safety contract

1. Reuse extractor output already validated by the database-owned authorization
   flow. Do not add a frontend file-reading command, second raw-file read, or
   direct frontend path-registration API.
2. The database service binds every segment/chunk to the existing source,
   observation/claim, file identity, enabled-root membership, parser/version,
   and typed `SourceLocation`. Keep native path identity in the database; do
   not put paths or root names in vectors or model inputs.
3. Chunk only within one validated `content_segment`; never join text across
   files, sources, segments, or provenance claims. Use deterministic tokenizer
   boundaries, a proposed maximum of 256 model tokens per chunk and 32 tokens
   of overlap. Reject over-limit or malformed tokenizer output explicitly;
   never silently truncate while reporting a complete result.
4. Persist the chunk's segment ID and internal offsets, but cite the original
   segment's typed location. Do not invent a page/line/paragraph coordinate
   from embedding offsets. Preserve existing `LastObserved`, extraction
   `Partial`/`Limited`, and cancellation semantics.
5. Before dense or hybrid ranking, filter to sources whose captured root
   membership is currently enabled and whose stored observation/claim remains
   current. Apply authorization before top-k/candidate limits. Recheck
   generation and authorization at publication and immediately before returning
   results. Search never infers current file existence.
6. Normalize vectors once and use deterministic cosine/dot-product scoring
   with finite-value/dimension checks. Stable ties use file identity and
   segment/chunk ordinal. RRF merges only the authorized FTS and dense result
   sets; it does not hide an incomplete/limited retrieval status.

### Embedding cache and invalidation

The proposed cache key includes all inputs that can change vector meaning:

- content source/claim and observation generation, segment ID, and a digest of
  the exact validated segment text;
- chunker algorithm/version, token offsets, tokenizer files/version, maximum
  token count, overlap, and passage prefix;
- model repository plus immutable revision, signed asset-manifest digest,
  model/graph digest, pooling and normalization recipe, output dimension/dtype,
  and quantization/runtime compatibility version.

Invalidate or hide cache rows on changed content/observation, root disable or
removal, membership change, parser or segment change, tokenizer/chunker/model
revision change, or incompatible vector encoding. A stale/unauthorized
observation must not remain searchable while asynchronous cleanup runs.
Cancellation or failed inference publishes no partial cache generation.
Reusing identical segment text is allowed only after the current source
authorization has independently succeeded; content equality is not provenance.

If implemented, add a new SQLite migration (proposed version 5 after the
existing content/claim migrations); never edit historical migrations. Keep
SQLite as the sole owner of embedding rows and join them back to authoritative
source/claim/segment rows on every query. Do not duplicate extracted text in
the vector table. Persistent content mutation, managed storage provisioning,
sidecar security, retention, recovery, and deletion guarantees remain separately
gated; until authorized, run only with in-memory SQLite and synthetic fixtures.

### Model authenticity and isolation

- Pin an immutable upstream revision and a locally trusted manifest containing
  every artifact path, exact size, SHA-256, license/notice, model configuration,
  tokenizer configuration, and expected input/output schema. A hash verifies
  bytes against the trusted manifest; it does not authenticate the publisher.
- For optional downloads, require explicit opt-in, a fixed HTTPS origin and
  immutable revision, bounded download size, verified manifest/signature and
  hash before use, atomic staging in app-owned storage, and offline operation
  after installation. No arbitrary URL/repository IDs from the UI, telemetry,
  auto-download, cloud inference, account, or subscription.
- Reject pickle-based model formats. Prefer reviewed ONNX graphs with embedded
  tensors or non-executable tensor formats; reject custom operators,
  unexpected external-data paths, path traversal, oversized tensors, invalid
  dimensions, unsupported opsets, NaN/Inf outputs, and configs outside explicit
  bounds. Validate model and tokenizer assets before allocation.
- Run inference in the existing native worker containment model. Keep a
  fail-closed trust decision, restricted handles/capabilities, process/job
  limits, DLL/runtime authenticity checks, cooperative cancellation, and
  confirmed worker cleanup before releasing reservations. AppContainer profile
  cleanup, production package/runtime authenticity, and source-broker lifecycle
  are documented blockers, not solved by this design.
- CPU inference must be supported without a GPU or network. A GPU execution
  provider is opt-in and must pass a separate compatibility, privacy,
  packaging/license, memory, cancellation, and CPU-fallback review.

## Resource accounting and scheduling

Reuse `recalldesk-app`'s single database worker, bounded queue, and generation
guards. Before adding embedding allocations, wire them and extraction through
one shared aggregate reservation ledger and scheduler; do not create a separate
embedding ledger or infer a whole-process RAM limit from a reservation. The current
extraction contract allows two workers with 256 MiB configured worker limits
each; the aggregate resource document records a 512 MiB worker reservation
category and a 768 MiB managed-total ceiling. OS worker limits are not parent or
application RSS limits.

Proposed initial semantic caps, subject to M6.B/G measurement:

| Resource                                             |                                                                                                                                       Proposed bound |
| ---------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------: |
| English model package                                |                                                                       160 MiB including weights, tokenizer, config, and notices; no default download |
| Per-worker committed memory                          |                                                    No more than the existing 256 MiB worker limit; reject a model/runtime that cannot stay within it |
| Active inference workers / queued inference requests |                                                                                        1 / 1; requests wait or return an explicit busy/limited state |
| Inference batch                                      |                                                                                                            At most 8 chunks and 256 tokens per chunk |
| Active indexed chunks                                |                                                                                                                                       At most 20,000 |
| Float32 vector payload                               | 29.3 MiB at 20,000 x 384 dimensions; use a 32 MiB logical cap including row/header allowance, and account separately for SQLite pages/index overhead |
| Tokenizer/query input                                |                                                                          At most 256 tokens; reject over-limit input rather than silently truncating |

The existing database page cap is 32,768 pages (128 MiB at the configured 4 KiB
page size) and temporary SQLite work is memory-only in the prototype. Those are
existing constraints, not guaranteed free space for embeddings. The 32 MiB
vector cap is within, not additive to, the database page cap. A multilingual
model needs its own measured package and worker-memory budget before it can be
offered.

Reserve model weights/runtime, batch tensors, output vectors, database staging,
and retained cache bytes against the same aggregate budget before dispatch.
Count the full worker lifetime through confirmed process reaping and I/O cleanup.
Use one CPU worker, bounded intra-op threads, and adaptive dispatch that yields
to extraction and UI work under pressure. Load the model lazily on the first
authorized semantic request; unload after an idle timeout or memory-pressure
signal only after active work is complete. Cancellation checks occur before
model load, between batches, during exact-scan blocks, before publication, and
before result return. A running native inference call may not be interruptible;
its batch duration and process-termination cleanup must have explicit bounds.

Report worker-memory admission separately from process working set/commit/RSS,
which are observations rather than reservation guarantees. Never increase the
current app-wide cap just to fit a candidate; benchmark smaller/quantized models
or return visible FTS-only/limited behavior instead.

## Bounded synthetic benchmark and acceptance gates

Generate fixtures deterministically with a recorded seed; use synthetic facts,
invented names, and generated paraphrases only. Do not use personal files,
selected-folder data, cloud APIs, or an unlicensed public corpus.

| Dataset                 | Bounded shape                                                                                                                                                                                       | Purpose                                                                                                                               |
| ----------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| English relevance       | 600 synthetic passages across 6 domains; 240 labeled queries split evenly among paraphrase, exact/rare-token, and hard-negative/lexical-overlap groups. Each query has 1-3 known relevant passages. | Compare FTS-only, dense-only, and hybrid ranking; expose keyword-overlap false positives.                                             |
| Multilingual relevance  | 500 synthetic passages and 125 queries across English, Spanish, French, German, and Japanese; include same-language and cross-language pairs with explicit qrels.                                   | Compare multilingual E5, multilingual MiniLM, and the English fallback without asserting broad language quality from a small fixture. |
| Scale and authorization | 1,000 / 10,000 / 20,000 synthetic chunks, with enabled, disabled, removed, overlapping-root, stale-observation, and duplicate-source cases.                                                         | Measure exact scoring and verify all authorization and limit ordering at bounded scale.                                               |

Proposed gates (M6.G must report the actual values, host, model/runtime revision,
quantization, and test seed):

- English paraphrase subset: dense `nDCG@10 >= 0.70` and at least `+0.10`
  absolute over FTS-only `nDCG@10`.
- English exact/rare-token subset: hybrid `nDCG@10` no more than `0.02` below
  FTS-only and `Recall@10 >= 0.95`.
- Multilingual set: mean `nDCG@10 >= 0.65`, mean `Recall@10 >= 0.80`, and no
  tested language below `0.50 nDCG@10`. These are a synthetic smoke gate, not a
  multilingual quality claim.
- Authorization/provenance: zero disabled-root, removed-root, stale-claim, or
  stale-generation results; 100% of returned citations resolve to the original
  typed source segment and matching observation. No cross-file or cross-claim
  chunks.
- Quantization: candidate loses no more than `0.02 nDCG@10` against its same
  model's float32 baseline while meeting the memory and latency gates.
- CPU-only reference run on the documented Windows 11 i5-1335U / 16.8 GB host,
  with GPU disabled: cold model load p95 `<= 5 s`; warm query embedding p95
  `<= 250 ms` for <=128-token queries; exact authorized vector scan p95
  `<= 100 ms` at 20,000 vectors; end-to-end hybrid query p95 `<= 500 ms`.
  Record at least 3 warmups and 30 timed runs; disclose thermal/power conditions.
- Peak worker committed memory stays within the configured 256 MiB worker
  limit; the shared ledger rejects work that cannot reserve safely. Cancellation
  stops publication, returns a visible `Cancelled`/`Limited` state, and releases
  reservations only after the worker and I/O cleanup are confirmed.
- FTS-only operation remains correct when the model is absent or rejected.
  Synthetic fixture cleanup touches only owned fixture paths.

The quality thresholds are proposed product gates, not measured results.
Synthetic qrels cannot establish performance on private documents, formats,
languages, or user search behavior. A missed threshold means revise the model,
chunking, or ranking contract and rerun; do not weaken authorization or hide
limited status to make a score pass.

## M6.B-G implementation contracts

| Milestone                            | Bounded contract and exit evidence                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| ------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| M6.B - model/runtime bake-off        | Pin candidate model revisions and runtime versions; benchmark the three English candidates and at least one multilingual candidate on the synthetic suite. Verify license files/notices and Windows redistribution; inspect graph/tokenizer inputs; produce CPU-only latency, cold/warm memory, package-size, quantization, and quality measurements. No automatic download or production indexing.                                                                                                                                                              |
| M6.C - provenance-bound chunks       | Implement deterministic tokenizer-aware chunking only from validated segments, with bounded overlap, token/byte checks, cancellation, typed source preservation, and property tests for invalid UTF-8 boundaries, empty segments, oversized segments, and one-to-one provenance. No file reads in the frontend.                                                                                                                                                                                                                                                  |
| M6.D - cache/schema                  | Add a new historical-safe SQLite migration for chunk/embedding cache metadata and vectors, keyed by source claim/observation and all model/chunker/tokenizer/pooling revisions. Test atomic publication, rollback, invalidation, root disable/removal, stale generation, and in-memory synthetic-mode isolation. Do not activate permanent storage before managed-storage approval.                                                                                                                                                                              |
| M6.E - exact/hybrid retrieval        | Add authorized exact vector scoring and bounded RRF with FTS5. Enforce root and observation membership before candidate limits/top-k. Test ties, hard negatives, duplicates, disabled roots, partial sources, cancellation, and explicit limited/LastObserved states. Defer ANN unless the exact-vs-HNSW gate is met.                                                                                                                                                                                                                                            |
| M6.F - app integration               | Orchestrate bounded inference/search through the Tauri-independent app service. Keep SQLite access on the sole database worker and model execution in the isolated native inference worker; coordinate both through one aggregate ledger, queue, generation/request guards, adaptive scheduling, lazy loading, CPU fallback, and structured errors. If exposed in UI, extend the existing search view only; no new screen or automatic production indexing without explicit approval. Test mocked frontend behavior separately from backend/desktop integration. |
| M6.G - verification and release gate | Run the synthetic relevance/scale/authorization suite, native worker/model authenticity and AppContainer stability checks, cancellation/cleanup/resource tests, license/notice packaging review, and desktop smoke. Report test counts, host/runtime/model hashes, latency and memory evidence, limitations, and blockers. Production activation and persistent personal indexing require separate approval and storage/security acceptance.                                                                                                                     |

## M6.B.2.C.2 inference resource lifecycle

The debug synthetic and contained native inference adapters now reserve on the
shared `recalldesk-worker` ledger before request encoding, runtime/model
preparation, or worker launch. Charges cover conservative model/runtime and
worker memory, tensors, bounded request/response staging, and retained results.
Admission failure returns `ResourceExhausted` before spawning. Confirmed worker
and I/O cleanup precedes parent response validation and the atomic transition
to a result-only charge. A caller-owned result keeps that charge until dropped.
Cancellation, deadline, crash, and forged responses release the charge after
confirmed cleanup. Unconfirmed launch or shutdown cleanup quarantines the full
reservation and returns `CleanupUnconfirmed`. These are accounting limits, not
measured allocation or RSS bounds. `JobManager::with_shared_ledger` permits
extraction and inference to use the same accounting instance.

The historical extractor count change from 259 to 236 is the 23 resource tests
that moved to `recalldesk-worker`. Source declaration comparison found all 23
there, plus one mixed extraction/inference test; the now-uncompiled duplicate
extractor test file was removed. Standalone optimized worker tests verified the
shared suite: 38 passed, one expected helper ignored. With process-local
single-job, non-incremental, no-debug-info builds, affected locked all-feature
tests passed 422 with two expected helpers ignored; optimized inference passed 30. Strict workspace all-feature/all-target Clippy with warnings denied passed.
No real model, permanent storage, or production launch was enabled.

## M6.B.2.C.3 independent shared-resource acceptance

A Windows-only debug acceptance test runs the actual synthetic extractor worker
and pinned synthetic ONNX Runtime inference worker on one application-supplied
ledger. It holds both processes during pressure tests, confirms category and
managed-total rejection without a third worker, then completes four successful
extraction/inference pairs after the pressure clears. It checks retained-result
ownership across a cloned extraction result, final zero balance, and no double
release. Shared-ledger crash, timeout, cancellation and forged-response paths
release after confirmed cleanup. The injected native cleanup-failure report
quarantines its full charge and rejects another native admission. Existing
extractor compatibility and release-denial suites remain separate checks.

The local debug run completed **8 successful operations in 3,954 ms** (2.02
operations/s); pair completion latency was 995 ms at p50 and 999 ms at p95
across four pairs. The ledger reported a **678,519,843-byte aggregate peak** and
**402,653,184-byte worker-memory peak**, within the 700 MiB aggregate ceiling.
An OS ToolHelp sampler observed **two concurrent direct worker processes** over
622 samples at roughly 10 ms intervals. Sampled parent working set peaked at
24,891,392 bytes; the simultaneous direct-child working-set sum peaked at
44,777,472 bytes. The latter can undercount if opening a child process for
sampling fails. These working-set samples are observed RAM, while ledger values
are deliberately conservative reservations; they are not interchangeable.
Process enumeration and sampling are coarse and may miss short peaks. The run
uses tiny synthetic data, a debug build, a pinned addition graph and one local
Windows host; it does not establish real embedding-model throughput, quality,
packaged runtime memory, or production capacity. Production launch remains
denied. No personal files or real model were used.

Verification used process-local single-job, non-incremental, no-debug-info
Cargo settings and locked dependencies. Workspace all-feature/all-target tests
passed **552** with **8 expected ignored**; workspace build and strict Clippy
passed. Standalone optimized worker tests passed **38** with one ignored helper;
optimized inference passed **30**, including release denial. Frontend typecheck,
lint, build, formatting and **21 tests** passed. Rust formatting and diff checks
passed. Remaining production blockers are worker/package authenticity, managed
private storage, real-model license and redistribution review, and measured
performance and quality on representative workloads.

## M6.B.3.A embedding candidate research and selection

### Recommendation

Benchmark **all-MiniLM-L6-v2** and **e5-small-v2** as the two initial English
candidates, with **multilingual-e5-small** as the multilingual candidate.
MiniLM establishes the smallest-package/CPU baseline and has CPU-targeted
quantized ONNX choices. E5-small-v2 is the quality-led English candidate: its
published English MTEB Retrieval average is 49.9 versus 41.7 for MiniLM (MTEB
English v2 paper; benchmark tasks and version differ from RecallDesk). Keep
BGE-small-en-v1.5 as a documented reserve candidate: its reported BGE MTEB
Retrieval score is 51.68, but its official ONNX weight file is 133 MB before
tokenizer/runtime and currently has no upstream quantized export. That leaves
little headroom under the proposed 160 MiB package cap. Include BGE if a
verified compact conversion meets that cap and passes quality comparison.
Select multilingual E5 for breadth rather than claiming it is small: 94-language
support is published, but its 470 MB FP32 graph fails the English package cap;
even its 118 MB quantized graph is only AVX512-VNNI-targeted and tokenizer files
are comparatively large. Any ship decision waits for RecallDesk measurements.

### Candidate comparison

| Candidate (official repository)                                                   | License, provenance and tokenizer                                                                                                                                                                                                                                                                                                                          | Official ONNX artifact sizes                                                                                                                                                                                                                                                                                   | Embedding contract and published evidence                                                                                                                                                                                                                                                                                                          |
| --------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [all-MiniLM-L6-v2](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2) | Apache-2.0 in model repository; fine-tuned from `nreimers/MiniLM-L6-H384-uncased` on 1B sentence pairs. WordPiece tokenizer files are in the same repo; tokenizer/model terms and notices still need artifact-level review.                                                                                                                                | ONNX directory lists FP32 90.4 MB, O4 45.2 MB, qint8 AVX2/AVX512/AVX512-VNNI/ARM64 and quint8 AVX2 each about 23 MB. The optimized exports have CPU ISA targets; choose runtime dispatch/fallback explicitly.                                                                                                  | 384 dimensions; Sentence Transformers mean pooling, no model-specific retrieval prefix, L2 normalization can be requested at encode time. Card states 256 wordpiece truncation in library config and training sequence 128. MTEB English v2 Retrieval 41.7. Card reports 22.7M parameters; no comparable official CPU latency or RAM figure found. |
| [e5-small-v2](https://huggingface.co/intfloat/e5-small-v2)                        | MIT model card; E5 weakly supervised contrastive pretraining and supervised retrieval fine-tuning provenance described in [E5 paper](https://arxiv.org/abs/2212.03533). WordPiece tokenizer/config in repo. Review tokenizer package license and upstream/data notices independently.                                                                      | Official ONNX directory has O4 66.6 MB and qint8 AVX512-VNNI 34.1 MB; root FP32 `model.onnx` is 133,093,468 bytes. No official quantized export in this pinned repo is established as portable or AVX2-compatible, so use FP32 pending graph inspection and CPU testing.                                       | 384 dimensions, 512 token maximum, attention-mask mean pooling, L2 normalize. Retrieval requires `query: ` and `passage: ` prefixes; omitting them degrades performance per card. Published MTEB English v2 Retrieval 49.9. No official comparable local CPU/RAM figure found.                                                                     |
| [multilingual-e5-small](https://huggingface.co/intfloat/multilingual-e5-small)    | MIT; initialized from `microsoft/Multilingual-MiniLM-L12-H384`, trained on published multilingual and supervised datasets (including mC4, NLLB, Wikipedia, MS MARCO, MIRACL and Mr. TyDi); card warns low-resource language quality may degrade. XLM-R SentencePiece/BPE tokenizer files include a 17.1 MB tokenizer JSON and 5.07 MB SentencePiece model. | Official ONNX FP32 470 MB (SHA-256 `ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665`), O4 235 MB, qint8 AVX512-VNNI 118 MB (SHA-256 `dd476dd0c2514e9b9be83aeb3853fac0763e0bdf4a71645407587d77c48a2d88`). Quantized variant is not a general CPU artifact.                                     | 384 dimensions, 512 tokens, attention-mask mean pooling and L2 normalization. Both query and passage prefixes required, in all languages. Card reports 94 languages and Mr. TyDi average MRR@10 64.4. The large tokenizer and model package violate current English package target; require measured separate multilingual budget.                 |
| [bge-small-en-v1.5](https://huggingface.co/BAAI/bge-small-en-v1.5)                | MIT model repository. Model and tokenizer artifacts are published together; tokenizer is BERT WordPiece. Model-card data provenance and component license inventory need review before redistribution.                                                                                                                                                     | Official ONNX `onnx/model.onnx` 133 MB (SHA-256 `828e1496d7fabb79cfa4dcd84fa38625c0d3d21da474a00f08db0f559940cf35`); official ONNX folder currently shows only this FP32 graph. Unofficial quantized conversions are not accepted as candidate evidence without independent reproducibility and parity checks. | 384 dimensions, 512 tokens, attention-mask mean pooling, normalized sentence embeddings. Add `Represent this sentence for searching relevant passages: ` to queries; no instruction to passages. BGE card reports MTEB Retrieval 51.68. No official comparable local CPU/RAM figure found.                                                         |

Published sizes are repository file sizes, not installed package totals, peak
working set, committed memory, or application RSS. ONNX graphs return token
embeddings: pooling, masking and normalization may need to be implemented in
RecallDesk; Sentence Transformers explicitly documents this for raw ONNX use.
ONNX Runtime supports released opsets subject to the pinned runtime and operator
kernel availability. Exact graph opset/operators, external tensor data and
quantization metadata must be inspected and run on the selected CPU-only ORT
build before admission. A model card or repository's ONNX badge is not proof of
compatibility with RecallDesk's pinned ORT version.

The OS dynamic loader does not execute model tensor data as code, but graph
operators can invoke complex native kernels and hostile graph shapes can consume
resources. Treat every model, config and tokenizer as untrusted input. Reject
external tensor references unless each sidecar is explicitly inventoried,
path-confined and hash/length verified; reject custom operators and unexpected
domains, graph IO, dimensions, initializers, sequence lengths and tokenizer
features. Do not deserialize `.bin`/pickle weights. Parse JSON/tokenizer assets
with size/depth/duplicate-key limits in a contained worker. Review tokenizer
normalizer/pre-tokenizer settings and fuzz malformed UTF-8, huge tokens, deeply
nested JSON and pathological input before use.

### Pinned sources and acquisition gates

Use immutable Hugging Face commit revisions and per-file SHA-256 manifests;
`main` is never an acquisition pin. Pins are
`sentence-transformers/all-MiniLM-L6-v2@1110a243fdf4706b3f48f1d95db1a4f5529b4d41`
and `intfloat/e5-small-v2@ffb93f3bd4047442299a41ebb6fa998a38507c52`. Select
MiniLM `onnx/model_quint8_avx2.onnx` (23,046,789 bytes; upstream LFS SHA-256
`b941bf19f1f1283680f449fa6a7336bb5600bdcd5f84d10ddc5cd72218a0fd21`) and E5
root `model.onnx` (133,093,468 bytes; upstream LFS SHA-256
`4b8205be2a3c5fc53c6534d76a2012064f7309c162b806f2889c6ec8ec4fdcba`). Those
are official immutable file URLs. E5's official quantized export is named
`onnx/model_qint8_avx512_vnni.onnx` (34,118,638 bytes; upstream SHA-256
`ac5f66639a9975db4cbf37f0bc9322eb1459920cc3c8f854caef822a9a652997`), but
we do not select it: the filename signals an optimization target, not by itself
a minimum ISA contract, and the pinned graph has not been inspected to prove
AVX2 or baseline x64 execution. The FP32 E5 graph is the official portable
format candidate, pending CPU Execution Provider validation. MiniLM's AVX2
export is appropriate for the [i5-1335U](https://www.intel.com/content/www/us/en/products/sku/232153/intel-core-i51335u-processor-12m-cache-up-to-4-60-ghz/specifications.html),
whose Intel specification lists AVX2; it cannot be assumed on all Windows x64 CPUs. Check
CPUID before selecting that artifact, or use an independently verified
portable fallback. The Windows x64 baseline does not guarantee AVX2. Neither
name alone proves a graph's runtime requirements: inspect operators and test
the graph on the pinned CPU Execution Provider. MiniLM's `quint8` export is
selected in preference to AVX-512 variants; it is smaller than the original
FP32 graph while advertising AVX2 compatibility.

Hub repository metadata declares MiniLM Apache-2.0 and E5 MIT. The pinned
repository file listings do not expose a root `LICENSE` or `NOTICE`, so use
the [Apache-2.0 text](https://raw.githubusercontent.com/spdx/license-list-data/8a04f0303d95c4f932210b118588c662665bd383/text/Apache-2.0.txt)
and [MIT text](https://raw.githubusercontent.com/spdx/license-list-data/8a04f0303d95c4f932210b118588c662665bd383/text/MIT.txt)
from SPDX license-list-data commit `8a04f0303d95c4f932210b118588c662665bd383`, retain
the corresponding license attribution and model-card provenance, and check
the pinned repository history/file tree again for any model-specific NOTICE
before redistribution. The license identifiers and standard texts are resolved;
artifact-specific copyright/NOTICE review and approval remain a redistribution
gate. This is not independent legal advice or proof of training-data rights. Apache redistribution
requires a license copy and preservation of applicable notices; MIT requires
the copyright and permission notice in copies/substantial portions. Model-card
metadata names the licensor only by repository/author, so include repository,
revision and model-card attribution in a product notices file. Runtime/model
files are separately licensed. No independent signature is published; HTTPS,
immutable revisions, upstream LFS SHA-256 where available, and local manifest
hashing establish reproducibility/integrity, not publisher identity.

### M6.B.3.B MiniLM acquisition and preflight (verified)

The reusable, MiniLM-only acquisition script is
[`scripts/acquire-minilm.ps1`](../scripts/acquire-minilm.ps1). Invoke it by
repository-relative or absolute path; it resolves the repository root from
the script location. From the repository root:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/acquire-minilm.ps1
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/acquire-minilm.ps1 -VerifyOnly
```

The script pins the immutable Hub revision and each artifact's exact size and
Git object identity (the graph additionally has the upstream LFS SHA-256).
Before resuming legacy partials it compares their initial bytes with the same
pinned URL. It resumes only compatible `.part` files, uses bounded retries and
long timeouts, calculates the full SHA-256, verifies exact length and source
identity, then atomically promotes the asset. The generated
[`minilm-manifest.json`](./minilm-manifest.json) pins full SHA-256 values for
all ten artifacts. Assets remain in ignored `target/model-acquisition/`.
E5 remains deferred; its existing partial was not used or changed.

The complete MiniLM package is **23,766,939 bytes (22.6659 MiB)**, including
the graph, tokenizer, vocabulary, model configuration/card and Apache license
text. This is below the proposed 160 MiB English package cap and excludes the
separately packaged ONNX Runtime. The model graph is 23,046,789 bytes with
SHA-256
`b941bf19f1f1283680f449fa6a7336bb5600bdcd5f84d10ddc5cd72218a0fd21`.

Offline preflight used ONNX checker 1.19.0, without creating an inference
session or executing the model. The checked graph is ONNX IR 7, opset 14, with
975 nodes in the standard `ai.onnx` domain; it has no custom domains, nested
graphs or external tensor data. Inputs are dynamic-batch/dynamic-sequence
INT64 `input_ids`, `attention_mask` and `token_type_ids`; output is FLOAT
`last_hidden_state[batch, sequence, 384]`. Pooling and normalization are
outside the graph.

The tokenizer is BERT uncased WordPiece with 30,522 vocabulary entries and
matching `vocab.txt`; the config has 384 hidden dimensions and 512 model
positions. The pinned tokenizer JSON embeds fixed 128-token padding and
truncation, despite the larger positional limit. The strict candidate contract
therefore caps **128 tokens including special tokens**: a future caller must
disable embedded padding/truncation, count tokens, reject over-limit input,
then construct the attention mask explicitly. Local synthetic tokenization
confirmed the default silently truncates/pads, while disabling those settings
preserves lengths for validation. Pooling is attention-mask mean; apply L2
normalization outside the graph.

The selected quantized ONNX artifact is AVX2-targeted. Windows x64 alone does
not guarantee AVX2. The current i5-1335U host reports AVX2 through Rust's
runtime feature detector. A future loader must gate before model admission or
session creation and fail closed to model-unavailable behavior on unsupported
CPUs; no portable fallback is bundled. The pinned ONNX Runtime CPU Execution
Provider has not been run with this model, and no model execution was part of
this acquisition task.

The immutable Hub file tree contained 33 entries and no `LICENSE`, `NOTICE` or
`COPYING` file. Hub metadata and the pinned model card identify Apache-2.0;
the package includes that standard license text from SPDX commit
`8a04f0303d95c4f932210b118588c662665bd383` and the model card for attribution.
Preserve the license and repository/revision attribution when redistributing.
The card describes training on more than one billion sentence pairs and lists
multiple upstream datasets; the acquisition does not establish those datasets'
redistribution rights or resolve model-training provenance questions. Legal
review and any applicable third-party notices remain release blockers.

Acquisition and offline structural inspection are complete. Runtime CPU
compatibility, quality, latency, memory, tokenizer hard-limit enforcement in
the application, redistribution approval, production authenticity and
activation remain separate gates. E5, model execution, application downloads,
personal indexing and production activation remain out of scope.

### M6.B.3.C.1 pinned MiniLM provisioning and graph preflight

`recalldesk_inference::minilm::prepare` accepts only the pinned manifest
contract and an application-owned `OfflineArtifactSource`; it does not accept
an arbitrary manifest, path or network source. It checks runtime AVX2 support
before opening artifacts, verifies the checked-in manifest digest, then uses
the existing exact-length/SHA-256 verifier for all ten assets. The shared
resource ledger reserves the package under `ModelBytes` before artifact buffers
are allocated. A failed verification or graph check drops the lease; a returned
`VerifiedMiniLm` retains it while package bytes are held. No tokenizer is run
and no ORT session or native runtime is created.

The ONNX preflight reuses the same bounded protobuf wire reader as the
synthetic ONNX gate, with checked lengths, varints,
tensor ranks/elements, node and per-node I/O/attribute counts, and UTF-8 string
limits. It requires IR 7, opset 14, the pinned 975-node graph, standard ONNX
domain, three rank-2 INT64 inputs with symbolic `[batch_size, sequence_length]`
and one rank-3 FLOAT output `[batch_size, sequence_length, 384]`. The symbol
names bind to the existing batch cap of 8 and the pinned tokenizer's 128-token
cap; the graph cannot silently substitute static or differently named
dimensions. Its allowlist is restricted to the 25 operators observed in
the pinned graph: `Add`, `Cast`, `Concat`, `Constant`, `ConstantOfShape`,
`DequantizeLinear`, `Div`, `DynamicQuantizeLinear`, `Equal`, `Erf`, `Expand`,
`Gather`, `MatMulInteger`, `Mul`, `Pow`, `ReduceMean`, `Reshape`, `Shape`,
`Slice`, `Softmax`, `Sqrt`, `Sub`, `Transpose`, `Unsqueeze`, and `Where`. It
parses embedded tensor attributes and tensor data contracts; external tensor
data, sparse tensors, custom domains, nested graph attributes, unknown
protobuf fields and unsupported operators fail closed. This preflight validates
graph metadata and shape contracts only; ORT CPU Execution Provider
compatibility and numerical behavior still require a later isolated test.

Focused tests cover the pinned contract/hash, shared-ledger category and
release, AVX2 denial before source access, model-byte admission denial,
source failure release, valid synthetic contract graph, unsupported operator,
wrong opset/shape/missing inputs, tensor attributes, external data, nested
graphs, malformed lengths and oversized input. `scripts/acquire-minilm.ps1
-VerifyOnly` passes against the developer-acquired ignored package. The
explicitly invoked ignored package regression also verifies all ten artifact
hashes, the real graph contract, the 23,766,939-byte package reservation and
release without creating a session. No inference activation is authorized by
this preflight.

### M6.B.3.C.2 verified MiniLM tokenizer integration

The pinned MiniLM package now has a small, in-crate Rust WordPiece tokenizer.
No tokenizer runtime, remote code, or implicit asset lookup is used. The
implementation consumes only a `VerifiedMiniLm` package returned by C.1;
`tokenizer.json`, configuration, special-token metadata, and `vocab.txt` are
therefore already covered by the immutable revision, exact size, and SHA-256
checks. The direct `unicode-normalization` 0.1.26 dependency is MIT/Apache-2.0
and is used only for the pinned BERT lower-case/accents normalization path;
this avoids pulling in a large general tokenizer runtime.

Vocabulary construction reserves `RuntimeMemory` before allocating the map and
retains that lease for the tokenizer lifetime. Inputs are bounded to 1 MiB,
checked for cancellation, normalized with BERT clean-text/Chinese-character
handling and punctuation splitting, and greedily WordPiece-tokenized with the
pinned 100-character word bound. `[CLS]` and `[SEP]` count toward the hard
128-token limit; over-limit inputs are rejected, never truncated. Batch encoding
reserves `TensorBytes` before allocation and returns exactly 128-wide
`input_ids`, `attention_mask`, and zero `token_type_ids`, with explicit right
padding. Encoding retains its lease until dropped; conversion to the existing
synthetic `TokenBatch` removes padding so the release-denial and synthetic
worker contracts remain unchanged.

The ignored acquired-package regression compares ASCII, Unicode accents,
punctuation, unknown/emoji, Chinese, and empty-input outputs with the pinned
Hugging Face `tokenizers` reference (including special IDs and padding). Unit
tests cover normalization, WordPiece failure atomicity, oversized words,
batch shape/padding, cancellation, admission denial, and lease release.
Tokenizer correctness is now verified for these reference cases; full model
execution, ONNX numerical behavior, CPU-provider compatibility, and production
activation remain later gates.

### M6.B.3.C.3 contained MiniLM ONNX execution

The debug worker has a bounded `--minilm-run` contract for one fixed
`[1,128]` token batch and validates the model's internal `[1,128,384]` FLOAT
output before C.4 pooling.
Parent and worker independently enforce the pinned identity, AVX2 gate, model
SHA-256/size, graph contract, three INT64 inputs (`input_ids`,
`attention_mask`, `token_type_ids`), one FLOAT output (`last_hidden_state`),
finite values, and exact dimensions. CPU Execution Provider, one intra-op
thread, disabled parallel execution, and disabled graph optimization are used
inside the existing AppContainer worker. Model/runtime/tensor/IPC/retained
reservations are acquired before launch/allocation and retained through
confirmed cleanup or result ownership; release and quarantine behavior remains
shared with the synthetic path.

The shared bounded frame cap remains 256 KiB for the bounded internal tensor.
The acquired model executes in the contained worker using a
narrowly scoped read-only ACL on the exact staged `model.onnx` file for the
freshly created worker-specific AppContainer SID. No directory, sibling
artifact, write, or inherited non-stdio handle is granted. The worker
independently rehashes and graph-validates that file; the SID ACE is revoked
before staging cleanup, and revocation/cleanup failure is quarantined. The
worker accepts only a validated package-name argument and no caller path or
handle identifier over IPC.

Three contained runs (Unicode/repeated input, repeated input, and a 120-word
near-maximum input) passed. Measured inference latencies were 1.91 s, 1.91 s,
and 1.92 s including worker startup/session creation. Sampled worker peak
working sets were 85.3, 84.8, and 87.5 MiB. Reservation high-water was
584,842,822 bytes total, including the configured 256 MiB worker reservation
and 199,680 bytes of tensor reservations; these are accounting ceilings, not
RAM measurements. The existing 256 MiB worker limit remains unchanged.

### M6.B.3.C.4 MiniLM pooling and normalization

The contained worker now applies attention-mask mean pooling over the validated
`last_hidden_state`, excluding right-padding rows, then performs f64-accumulated
L2 normalization before converting the final 384 values to FLOAT32. It rejects
non-contiguous/invalid masks, empty masks, non-finite values, zero norms, wrong
dimensions, and non-normalized parent responses. The parent independently
checks model identity, 384-dimensional shape, finiteness, and unit norm. IPC
now carries only the 384-float embedding (1,558 bytes including metadata), and
retained-result accounting is reduced to 1,536 bytes.

Focused tests cover padding exclusion, large-value numerical stability,
non-finite/zero-norm rejection, repeated-input consistency, and actual
contained MiniLM embeddings. The pooling helper is compared with an
independent f64 reference calculation. The runtime DLL's existing broad `ALL
APPLICATION PACKAGES` debug ACL remains a separate pending protected-
installation review item; it is not used for the staged model file.

### M6.B.3.C.5 independent security and correctness acceptance

Implementation uses worker-specific model staging: each request uses a
unique request-scoped directory and fresh AppContainer SID, grants read-only
access only to `model.onnx`, passes only the validated package name, and
attempts to revoke the SID ACE before removal. The intended worker successfully
read the staged model in the acquired-model probe. C.5.1.A now additionally
verifies unrelated-AppContainer denial on this exact staged model (see below).
C.5.1.C verifies forced worker-crash cleanup and simulated cleanup-failure
quarantine, with the parent alive (see below).
Parent and worker both enforce the pinned hash, graph bounds,
operator/domain/opset/type/shape contract, AVX2 gate, CPU provider and output
pooling/normalization contract. Cancellation, deadlines, crashes, malformed or
forged responses, cleanup failure and retained-result release continue to use
the shared ledger's confirmed-transition/quarantine rules.

The acquired three-run check passed with 1.91--1.92 s end-to-end latency,
84.8--87.5 MiB sampled worker peak working sets, and 584,842,822-byte
reservation high-water (accounting ceiling, not measured RAM). No resource
limit was increased. A worker crash is distinct from a parent process crash:
worker termination is supervised by the live parent, while parent-crash recovery
of staged files or their ACLs is not verified. The broad `ALL APPLICATION
PACKAGES` ORT DLL ACL is an explicit production blocker owned by M12 protected
installation; debug probes do not resolve it.

#### C.5.1.A exact-file AppContainer read probe (2026-12-07)

`acquired_minilm_unrelated_appcontainer_read_is_denied` passed on Windows
build 26200 (1 passed, 0 failed, 3.20 s in the final explicit probe run).
Actual responses were `control-ok:model-verified` for the intended SID and
`control-ok:access-denied:5` for the distinct unrelated SID. Targeted locked
inference regressions passed 42 unit tests and 23 integration tests (five
acquired-artifact tests ignored by default; this probe executed separately).
Strict affected Clippy, formatting and diff checks passed.
The debug + `test-hooks` worker mode uses the existing verified launcher,
AppContainer/Job Object, memory cap, fixed stdio handle set and bounded IPC.
It accepts only a numeric staging-package name and two fixed filenames, never
a caller-selected filesystem path. The parent stages the verified package and
grants the intended SID read access to `model.onnx`. Both freshly launched
containers read a known `read-control` file in that same directory, whose exact
file ACL grants both SIDs read access. The intended container then verifies the
model's pinned bytes; the other SID returns only Win32 `ACCESS_DENIED` (5) as
successful denial evidence. Missing files, control failures, other errors, or
unexpected model access fail the test. The parent independently verifies the
same staged model before either read. Both workers are reaped, the model SID
ACE is revoked, the owned staging tree is removed, and the ledger returns to
its pre-probe charge, then zero after releasing the verified package.

Execute after building the worker with matching features:

```powershell
cargo build --locked -p recalldesk-inference --features "onnx-runtime test-hooks" --bin recalldesk-inference-worker
cargo test --locked -p recalldesk-inference --features "onnx-runtime test-hooks" --test worker acquired_minilm_unrelated_appcontainer_read_is_denied -- --ignored --exact --nocapture
```

This developer-only acquired-artifact test is ignored by default. Its access
check does not load ORT. C.5.1.C separately verifies forced worker termination;
parent-crash recovery remains unverified. M12's ORT DLL ACL blocker remains.

#### C.5.1.B verified-read synchronization (2026-12-07)

`acquired_minilm_verified_read_barrier_is_live_and_supervised` passed on
Windows (1 passed, 0 failed; 10.95 s). It runs the actual `--minilm-run` path
with the debug + `test-hooks` flag `--test-minilm-sync`. Only after the worker
reads and independently verifies the staged model does it send and explicitly
flush a request-bound readiness frame. It then waits for a fixed continuation
frame over the existing stdin pipe before creating the session and executing.
The parent protocol validates readiness and exposes a bounded in-process
channel to the test harness. No additional OS handles or caller paths are sent.
The existing supervisor enforces cancellation/deadline and owns pipe threads,
AppContainer, Job Object and resource cleanup throughout the pause.

The test observed live worker PIDs 4916, 3008 and 17128 at readiness, with
the configured 256 MiB worker reservation held. Continuing produced a validated
384-value normalized embedding; cancelling returned `Cancelled`; withholding
continuation reached the five-second deadline and returned `WorkerTimedOut`.
Every case confirmed shutdown, removal of the staged directory, and restoration
of ledger charges; releasing the inputs/package returned the ledger to zero.
The initial implementation's buffered readiness write timed out; explicit
stdout flushing fixed that handshake defect before the successful run.

Build the worker as above, then execute:

```powershell
cargo test --locked -p recalldesk-inference --features "onnx-runtime test-hooks" --test worker acquired_minilm_verified_read_barrier_is_live_and_supervised -- --ignored --exact --nocapture
```

This is synchronization evidence. C.5.1.C separately verifies forced-crash
lifecycle. Parent-crash recovery remains unverified. Release launch denial and
M12's protected installation/ORT DLL ACL blocker remain unchanged.

#### C.5.1.C forced worker-crash lifecycle (2026-12-07)

`acquired_minilm_forced_crash_revokes_acl_and_releases_or_quarantines`
passed on Windows: 1 passed, 0 failed, 6.97 s in the explicit standalone run.
The test launches the actual contained `--minilm-run` worker twice and observes
C.5.1.B verified-read readiness. Before termination, it directly inspects the
model's Windows DACL using `GetNamedSecurityInfoW`/`GetAce`/`EqualSid`, confirms
the exact worker SID has mask `0x120089` (read, no write/delete/owner/DACL
permission), and confirms staging and the 584,842,822-byte active ledger charge.
These are conservative reservations, not measured RAM.

Parent PID 21704 remained alive while the test forcibly terminated workers
19956 and 14300 using `TerminateProcess` with exit code `0xC51C` (50460).
It sent no continuation or cancellation and did not wait for a deadline.
Both OS waits confirmed termination and the exact exit code; the supervisor
classified `WorkerCrashed` and confirmed process/I/O cleanup. The debug
handshake now stops its channel-waiting writer when the response reader ends,
so a dead worker cannot leave that thread waiting until the request deadline.

The real parent cleanup path revokes the model SID ACE and the developer-only
observer reads the actual DACL **before deletion**, requiring that ACE to be
absent while `model.onnx` still exists. In the normal case deletion then
succeeds: model/directory disappear, the public result is `WorkerFailed`, the
ledger returns to the 27,675,291-byte input/package baseline and finally zero.
In the fault case, a developer-only hook simulates unconfirmed deletion after
real shutdown and ACL revocation. It returns `CleanupUnconfirmed`, retains the
staged fixture and the complete 584,842,822-byte active charge, and keeps
557,167,531 bytes quarantined after the inputs/package are dropped. The test
directly rechecks the revoked ACL, then removes only that owned synthetic
fixture; the quarantined accounting charge deliberately remains. This is a
**simulated deletion failure**, not evidence of an actual OS cleanup failure.

Targeted locked regressions passed 42 unit tests and 23 regular integration
tests. All four acquired MiniLM integration tests were explicitly executed
and passed together, including C.5.1.A, C.5.1.B and this crash probe. Strict
affected Clippy passed with and without test hooks; formatting and diff checks
passed. The existing full-workspace acceptance baseline was reused.

Build the worker with matching features as above, then execute:

```powershell
cargo test --locked -p recalldesk-inference --features "onnx-runtime test-hooks" --test worker acquired_minilm_forced_crash_revokes_acl_and_releases_or_quarantines -- --ignored --exact --nocapture
```

Parent-crash recovery remains unimplemented/unverified. No persistence,
production activation or larger resource limits are enabled. The broad
`ALL APPLICATION PACKAGES` ORT DLL ACL remains an explicit production blocker
owned by M12 protected installation.

### M6.B.3.D.1 deterministic dataset and evaluation harness

The model-independent English fixture generator and scored-ranking evaluator
are in [`benchmarks/semantic`](../benchmarks/semantic/README.md). They use only
the Python standard library. Checked-in corpus/query templates and separately
assigned graded judgments expand to **600 passages, 240 queries and 520 positive
qrels**. Six domains cover office, university/science, OS documentation, source
code, archives and everyday material. There are 60 queries of each type
(paraphrase, exact identifier, hard negative and technical document); technical
queries rotate across the acceptance groups to retain 80 queries per group.
Each query has two or three relevant passages, with lexical-overlap, rejected,
obsolete, unanswered and wrong-scope distractors.

Version `rd-semantic-english-v1` uses seed `0x5244434D36334233`, NFC/LF text
and canonical UTF-8 JSONL. The checked-in expected manifest pins corpus, query,
qrel and specification fingerprints. Its dataset SHA-256 is
`89dbc39e305c06310777939113cc89f0702fdc211031721060833712069eaf6f`.
The evaluator accepts the scored JSON format in `run.schema.json` and produces
`report.schema.json`: Recall@1/5/10, MRR@10 and graded nDCG@10, macro-averaged
over every query, with per-query and per-domain/category/type/group/language
reporting. Missing query rankings score zero. Duplicate documents keep their
best score before ranking; equal scores sort by document ID. Malformed IDs,
judgments, scores, duplicate query entries and mismatched fingerprints fail.

Twelve targeted tests passed, covering known rankings, cutoff boundaries,
missing results, duplicates, ties, grouping, invalid inputs, reproducible
checksums, CLI export/evaluation and a judgment-oracle control. This milestone
does not run a retriever or model and establishes no relevance or performance
gate. Multilingual fixtures, candidate comparisons and measured latency,
memory and scale/authorization evidence remain later work. The template
judgments are not independent human assessments of real-document relevance.

### M6.B.3.D.2 actual contained MiniLM retrieval quality (2026-12-07)

The full English fixture ran through `NativeRuntimeWorker::infer_minilm`:
**600 passage embeddings and 240 query embeddings**, with zero initial cache
hits and no simulated vectors. The benchmark parent never loads ORT. Every
request retains the existing AppContainer, exact-model SID grant/revocation,
Job Object, 256 MiB limit and confirmed cleanup. The model is pinned
`all-MiniLM-L6-v2@1110a243fdf4706b3f48f1d95db1a4f5529b4d41`,
`model_quint8_avx2.onnx`, with the verified WordPiece tokenizer, mask-aware mean
pooling, L2 normalization and ORT 1.31.0 CPU/API 31. No limits were increased.

Host: Windows 11 build 26200, i5-1335U (10 cores/12 logical processors),
16,401,280 KiB visible memory, existing High performance power mode. Acquisition
took **1,700.73s (28m 20.73s)**, including sequential startup, staging,
verification, session creation and cleanup. Ranking/evaluation took **41.55s**;
combined measured time was **1,742.28s (29m 02.28s)**. These durations are not
the separately proposed warm-query latency measurements.

All 840 inputs passed preflight: **zero overlength documents/queries, zero
failed embeddings, zero missing document/query embeddings and zero omitted
query entries**. Maximum input length was 73 tokens including special tokens.
All vectors had 384 finite components; maximum absolute norm error was
`1.2965106432893947e-08`. A real resume run validated/reused all **840** cache
entries in **2.44s**, with zero invalid records and **zero** new inferences.
Keys include model/tokenizer/runtime manifests, worker/adapter binary digests,
corpus/query fingerprints and input kind/ID/exact UTF-8 identity. No truncation
or query exclusion occurred.

The lexical adapter calls the **existing `FullTextEngine` and database-owned
FTS5/BM25 service**, with one enabled synthetic root, one segment per document
and an in-memory database. All systems use the same 600-document universe and
all 240 queries. Input is passage body/query text, without titles, category
labels or qrels. Literal whitespace parts are escaped and ANDed under the
existing lexical policy; no stopword/OR tuning was added. Both branches use
depth **50**, honoring the existing full-text default cap. Benchmark-only RRF
fixes **k=60, weights 1:1**, with document-ID ties. Parameters were fixed before
quality evaluation; qrels enter only after retrieval, for evaluation and
failure inspection.

| System              | Recall@1 | Recall@5 | Recall@10 | MRR@10 | nDCG@10 |
| ------------------- | -------: | -------: | --------: | -----: | ------: |
| Existing FTS5/BM25  |   0.0000 |   0.0000 |    0.0000 | 0.0000 |  0.0000 |
| MiniLM exact cosine |   0.0507 |   0.3271 |    0.5111 | 0.2654 |  0.2850 |
| Fixed RRF hybrid    |   0.0507 |   0.3271 |    0.5111 | 0.2654 |  0.2850 |

Values are macro means over every query. Recall is the fraction of all relevant
passages, not hit rate. The literal-AND baseline produced **180 empty result
lists and 60 unanswered-ticket hits**, none relevant under the frozen qrels.
Those zeroes remain in evaluation. This weak natural-language AND baseline
does not establish how an OR/keyword adapter would perform. RRF changed
top-ten orders on 13 queries but had the same measured relevance metrics;
no result-driven ranking changes were made.

Query-type results below apply to dense and RRF; lexical metrics are zero in
every group. Each type contains 60 queries.

| Query type         | Recall@1 | Recall@5 | Recall@10 | MRR@10 | nDCG@10 |
| ------------------ | -------: | -------: | --------: | -----: | ------: |
| Paraphrase         |   0.0000 |   0.5833 |    0.8750 | 0.2850 |  0.3909 |
| Exact identifier   |   0.0833 |   0.1333 |    0.1667 | 0.1900 |  0.1278 |
| Hard negative      |   0.0000 |   0.0917 |    0.2667 | 0.0821 |  0.0876 |
| Technical document |   0.1194 |   0.5000 |    0.7361 | 0.5046 |  0.5336 |

Presentation-category nDCG@10 for dense/RRF was 0.2867 for general documents
(120 queries), 0.2489 for university material (40), 0.3204 for technical
documentation (40) and 0.2804 for source code (40). Complete metrics by domain,
presentation category, type, acceptance group and language, model/tokenizer/
runtime hashes, host evidence and failure examples are in the
[machine-readable measured report](../benchmarks/semantic/results/minilm-d2-20261207.json).
Scored runs, per-query reports, vectors and logs remain in the ignored
`target/semantic-minilm-d2-20261207/` benchmark directory.

Representative observed failures:

- `q-0009da4e55c22c92c399` asks for the approved internal-mail procedure.
  Dense/RRF rank unanswered tickets for the requested and another entity,
  then an unrelated rejected purchase rule. Both approved answers are missing
  at ten. Lexical returns no results.
- `q-063b6d9f446dc57f4a20` names queue record `RD-23E03B1FD31E`.
  Dense/RRF rank a checksum example for another entity and obsolete citation
  records, missing both relevant passages at ten.
- `q-064ae991267bf3b41f4e` asks how to avoid a narrow intermediate sum.
  Dense/RRF rank unanswered tickets and the expressly rejected narrow-sum
  procedure; the approved widen-before-addition answers are absent at ten.

**The proposed English quality gates are not met.** On acceptance groups
(80 queries each, distinct from the 60-query types above), paraphrase dense
nDCG@10 is **0.3865**, below 0.70, although its gain over this lexical baseline
exceeds 0.10. Exact/rare-token hybrid Recall@10 is **0.34375**, below 0.95.
No gate, fixture, judgment or RRF parameter was weakened in response.

Targeted verification passed **22 Python tests**, **42 inference unit tests**
(three acquired-artifact tests ignored) and **11 existing full-text tests**.
Tests cover cache identity/corruption/dimensions/finiteness/norms, atomic resume,
known cosine angles/ties, fixed RRF/depth, actual tokenizer overlength rejection
and actual FTS5 synthetic membership/literal query handling. Strict affected
Clippy, formatting and diff checks passed. See the
[benchmark README](../benchmarks/semantic/README.md) for reproduction.

D.2 execution is complete; model selection and production acceptance remain
open. Template data and the literal-AND baseline limit generalization. Warm/cold
latency, commit/peak memory, quantization loss versus same-model FP32,
multilingual and scale/authorization evidence remain later work. The broad
ORT DLL ACL remains an explicit **M12 protected-installation production
blocker**. No E5 acquisition, personal data or production activation occurred.

### M6.B.3.D.3.C frozen V2.1 acceptance comparator verification

The frozen V2.1 protocol specifies **D.2 literal-AND FTS5/BM25** as its lexical
comparator. D.3.B used that comparator through the existing native
`FullTextEngine`; it did not use D.1's improved OR configuration. On acceptance,
the D.2 query produced no results for all 60 queries, so its paraphrase and
exact-identifier lexical nDCG@10 were both **0.0000**. Each query requires every
whitespace-delimited part to match; these natural-language prompts have no
passage satisfying the full conjunction. The zeroes are therefore genuine
empty-result scores, not missing evaluations.

D.3.C separately replayed the unchanged `improved_fts5_or_v1` D.1
configuration: NFKC tokenization, fixed English stopwords, up to 32 unique
meaningful terms joined with OR, exact-identifier literal gating, BM25 plus
term-coverage and phrase boosts. It used the already fingerprinted D.3.B
semantic ranking without modification. This is a supplemental comparison only:
V2.1 continues to require D.2 literal-AND, and all official D.3.B gates remain
unchanged and passing.

| D.1 improved FTS on acceptance | Queries | Recall@1 | Recall@5 | Recall@10 | MRR@10 | nDCG@10 |
| ------------------------------ | ------: | -------: | -------: | --------: | -----: | ------: |
| Overall                        |      60 |   0.4944 |   0.6611 |    0.7778 | 0.7660 |  0.7024 |
| Paraphrase                     |      11 |   0.2273 |   0.4394 |    0.5303 | 0.4864 |  0.4196 |
| Exact identifier               |      12 |   0.9583 |   1.0000 |    1.0000 | 1.0000 |  1.0000 |

With the same thresholds, the supplemental paraphrase gates pass
(semantic nDCG@10 **0.7383**, advantage over D.1 **0.3187**); exact-identifier
Recall@10 passes (**1.0000**), while the exact lexical-minus-semantic nDCG@10
difference is **0.2113**, above the **0.02** maximum. That supplemental gate
fails, but it does not change the official D.2 verdict or justify tuning.
The frozen D.3.A fallback is semantic-only; no hybrid was selected or
computed.

The benchmark-only Rust adapter change accepts both the 600-passage,
22-character-ID historical V1 fixture and the 156-passage V2.1 acceptance
fixture. A full historical V1 replay matched the stored audit: 180 empty
queries (60 each for exact-identifier, hard-negative and technical-document),
60 nonempty paraphrase results, zero relevant hits, and zero aggregate lexical
metrics. The D.1 supplemental retriever is an in-memory SQLite FTS5 replay,
not the native `FullTextEngine`; its results are not directly interchangeable
with the official comparator.

The separate [D.3.C comparison artifacts](../benchmarks/semantic/results/lexical-d22d3c-acceptance-supplemental/)
include the acceptance ranking fingerprint, full evaluator output, comparative
gate verdicts and historical V1 compatibility evidence. The preserved
[D.3.B acceptance results](../benchmarks/semantic/results/minilm-d22d3b-acceptance/)
remain the official record.

### M6.B.3.D.3 contained MiniLM performance characterization

The separate [D.3 performance report](../benchmarks/semantic/results/minilm-perf-m6b3d3/)
uses only deterministic synthetic repeated-word inputs (8, 64 and 128 tokenizer
tokens) and the existing benchmark adapter/contained `NativeRuntimeWorker`.
Each profile has three warmups and 30 measured sequential batch-size-one
requests. The existing pinned model, tokenizer, CPU ONNX Runtime and AppContainer
worker are fingerprinted before measurement; no model is acquired and no
retrieval ranking or quality evaluation is run.

The performance cache is separate and identity-bound. Timed requests always run
actual inference; a later cache-only validation pass reports its own hit count
and duration. Process-tree RSS/CPU and staging metadata are sampled every 20 ms.
Per-worker working-set samples and all shared-ledger reservation categories
come from the existing inference implementation and ignored acquired-artifact
integration probes. The cancellation probe uses the existing synchronization
hook and asserts confirmed shutdown, ACL revocation before staging deletion,
and ledger restoration.

Every inference creates a fresh worker and ORT session. Consequently, the
report gives adapter startup and full fresh-worker request latency but cannot
isolate model-session creation from staging, launch, IPC, inference and cleanup;
the documented warm persistent-session latency budget is therefore not directly
measured. RSS samples do not establish committed memory, and 1k/10k/100k chunk
costs are explicitly linear extrapolations, not measured indexing runs.

The fingerprinted [performance summary](../benchmarks/semantic/results/minilm-perf-m6b3d3/summary.json),
[raw request measurements](../benchmarks/semantic/results/minilm-perf-m6b3d3/measurements.jsonl)
and [artifact checksums](../benchmarks/semantic/results/minilm-perf-m6b3d3/checksums.json)
record 90 timed inferences (30/profile), 9 warmups and a separate 90-entry
cache-only validation. Result fingerprint:
`861ee4454adf35d1b76a82868b01bdd093d326e68d54ca8c69b105cc7b9cee44`.

| Input profile | Tokens | Mean ms | p50 ms | p95 ms | Requests/s |
| ------------- | -----: | ------: | -----: | -----: | ---------: |
| Short         |      8 | 1,961.5 | 1,936.1 | 2,202.6 |      0.510 |
| Medium        |     64 | 2,021.8 | 2,008.5 | 2,168.9 |      0.495 |
| Near limit    |    128 | 1,952.5 | 1,945.5 | 2,050.9 |      0.512 |

Adapter startup to ready was **523.7 ms**; the first fresh-worker request was
**3,935.6 ms**. Overall measured throughput was **0.503 requests/s**. The first
request is one post-tokenizer-preflight proxy, not a cold-start p95 or an
isolated model-load measurement. The later cache-only pass hit all 90 entries,
performed zero inferences and took **0.663 s**.

At 20 ms sampling, peak RSS was **51,662,848 B** for the adapter,
**93,921,280 B** for the worker process and **141,189,120 B** for the combined
process tree; the contained worker's own peak working-set sample was
**94,523,392 B**. Peak staged package size was **46,813,728 B**. All 99 staging
directories were observed and removed; median observed residency was
**1,597 ms** (1,430–3,610 ms). This is residency, not an isolated copy or
deletion duration. The sampler captured 5,875 samples and reported three
process-sampling errors. Sampled process-tree CPU utilization was **93.15%**.

The resource-ledger probe observed a **584,842,822 B** reservation high-water
mark, including 268,435,456 B worker memory and 268,147,968 B runtime memory;
the final ledger total was zero. Cancellation returned in **35.682 ms**, with
confirmed cleanup at **35.722 ms**. The probe verified worker shutdown, ACL
revocation before staging deletion, staging removal and reservation recovery.
Reservations are accounting ceilings, not RAM measurements.

The English package budget passed at **23,766,939 / 167,772,160 B**. The
first-request cold-start proxy passed **5 s** at 3,935.6 ms; this is not a
statistical cold-start verdict. The worker sampled working set passed the
**256 MiB** cap at 94,523,392 B, and the one-active-worker limit passed. The
documented **250 ms warm-query budget is not directly measurable** with the
current fresh-worker-per-request adapter. The conservative fresh-worker p95
comparison failed that threshold: worst profile p95 was **2,202.6 ms**.

Fresh-worker embedding-only extrapolations (one worker/session per chunk) are:

| Chunks | Estimated wall time | Estimated CPU time |
| -----: | ------------------: | -----------------: |
|  1,000 | 0.542–0.562 h        | 0.510–0.530 CPU-h |
| 10,000 | 5.42–5.62 h          | 5.10–5.30 CPU-h |
| 100,000 | 54.2–56.2 h         | 51.0–53.0 CPU-h |

These are linear extrapolations from synthetic repeated-word inputs, not
complete indexing estimates: they exclude file access, extraction, chunking,
metadata writes, batching and persistent-session amortization. Similar latency
across 8–128 tokens points to worker/session startup and staging, rather than
token count, as the measured bottleneck. A warm persistent worker is a possible
future performance investigation, not part of this benchmark or an approved
production change.

The D.3.B worker hash was
`bf52430253f322b85b198145c23a00323f483e1d814ad4d23603dce2c00982f7`; the
locally rebuilt debug/test-hooks worker used here was
`6982e302062de41e5954ccf69cdd8b646e71aa82858c7b61d590f505edc436ec`. Model,
runtime and adapter hashes still matched D.3.B. The measured result is
therefore attributed only to the fingerprinted local worker build, not the
historical D.3.B executable. Historical acceptance fixtures, rankings and
results were not changed.

### M6.B.3.D.4.B.1 secure inference lifecycle amortization analysis

This is an architecture analysis only. It does not change the fresh-worker
runtime path, enable persistent workers, rerun retrieval, or acquire artifacts.
The [D.4.A.2 phase summary](../benchmarks/semantic/results/minilm-phase-profile-m6b3d4a2/summary.json),
[raw measurements](../benchmarks/semantic/results/minilm-phase-profile-m6b3d4a2/raw_measurements.jsonl),
[fingerprint](../benchmarks/semantic/results/minilm-phase-profile-m6b3d4a2/fingerprint.json)
and [checksums](../benchmarks/semantic/results/minilm-phase-profile-m6b3d4a2/checksums.json)
are the evidence of record (summary fingerprint
`21330c2e553227a47f39c6d2882182449570c8a03d884a2d68ca003705d8c75b`).
The Windows-only diagnostic used 3 warmups and 15 instrumented measurements
(five per fixed 8/64/128-active-token profile). It reports means, medians and
nearest-rank p95; at five samples/profile, p95 is the observed maximum and is
not a reliable tail estimate. A matched uninstrumented comparison has only one
observation/profile. The one-sample matched instrumentation deltas were
5.8–7.4%; they are descriptive and have not been used to adjust the phase
results. The rebuilt test-hooks worker differs from the historical D.3.B
worker, so these results describe only the fingerprinted D.4.A.2 build.

| Instrumented phase (15 samples) | Mean ms | Median ms | Observed p95 ms* |
| ------------------------------- | ------: | --------: | ---------------: |
| Parent runtime preparation      | 472.563 |   443.700 |          583.766 |
| Worker runtime initialization   | 519.246 |   530.404 |          632.103 |
| Worker model verification       | 436.228 |   416.012 |          581.123 |
| Worker model read               |   9.429 |     8.680 |           16.426 |
| ORT environment creation        |  39.453 |    39.033 |           49.373 |
| ONNX session creation           | 128.251 |   122.343 |          162.310 |
| ONNX session run                |  41.434 |    39.406 |           57.643 |

*Nearest-rank p95 equals the maximum for this five-sample/profile distribution.
Parent IPC averaged 1,557.865 ms and encloses the 1,174.556 ms sum of measured
worker phases; their mean difference is **383.309 ms**. Total end-to-end mean
was 2,172.095 ms. This arithmetic residual is not an independently measured
phase and must not be added to worker timings or assigned to a guessed cause.

#### Implementation trace and security lifecycle

The measured [parent runtime preparation](../crates/recalldesk-inference/src/native_loader.rs)
is `prepare_parent`: checks cancellation/profile and fixed paths; rejects
reparse components; opens directory handles and locks them against write/
rename sharing; checks the exact two-file runtime inventory; opens locked DLL
handles; validates file type, link count, size and file identity; reads and
SHA-256 hashes the 17,253,176-byte ORT DLL and 21,816-byte helper; checks
identity again and reopens by path; reads PE headers to require x64; and calls
cache-only `WinVerifyTrustEx` on both files. It repeats directory/inventory
checks around verification and returns the open handles in `PreparedRuntime`.
This is required because the parent authorizes only the pinned runtime and
must keep the exact checked files stable through worker launch and cleanup.
Today the handle lifetime ends with the request, so every fresh request repeats
the work. The exact hash/size/architecture and signature decision belongs at
least once per verified runtime-artifact lifetime; stable directory and file
identity locks must remain held for that lifetime. Cancellation and every
failed check must abort before launch and release only resources whose cleanup
is confirmed.

The measured [worker runtime initialization](../crates/recalldesk-inference/src/native_loader.rs)
is `initialize`, run once in each currently one-request worker. It repeats
inventory, file-open/identity/size/hash and PE checks, verifies both
Authenticode signatures, audits already-loaded module origins, sets the
worker-local DLL search policy, adds the pinned runtime directory, rechecks
inventory and identities, loads the helper and ORT DLL by absolute path,
checks the loaded module identity and origins, validates ORT 1.31.0/API 31,
creates/releases an ORT environment, then audits modules again. The two
packaged signatures are therefore checked again during initialization, in
addition to the later module audits. This independent in-container check is
required before untrusted model bytes reach ORT; it is per worker start, not
per inference when a worker is reusable. The environment and loaded runtime
must remain owned by that worker if sessions are retained. The module audit
also verifies Authenticode for selected System32 VC++ modules; keep that at
least per worker and invalidate on file-identity change or OS servicing. Do
not cache it across workers until its OS-trust lifetime is reviewed.

The [model read and verification](../crates/recalldesk-inference/src/worker.rs)
are separate phases. The worker reads `model.onnx` into memory (mean 9.429 ms),
then `verify_staged_model` in [minilm.rs](../crates/recalldesk-inference/src/minilm.rs)
checks exact length (23,046,789 bytes), SHA-256 against the pinned model
manifest, and parses/validates the bounded ONNX graph contract (including the
expected node/input/output counts). The hash protects the bytes actually
consumed; graph validation rejects a correctly sized but structurally
incompatible or malformed artifact. The parent-side per-request
`ParentModelVerification` phase is fixed-input validation plus an in-memory
pinned-manifest equality check (mean 0.004 ms), not this 436 ms worker
verification. Package bytes were
already verified and retained under a ledger reservation by
[`verify_package`](../crates/recalldesk-inference/src/provisioning.rs); the
parent stages the package and grants read access to the new worker SID for
each request. Under reuse, model hash/graph verification can be once per
worker-session artifact lifetime only if the worker retains the verified
immutable bytes/session and the staging ACL, identity and cleanup lease remain
bound to that worker. It cannot be a process-global cache keyed only by a path
or manifest string.

The phase timing boundary omits an operation that matters to amortization:
after `execute_profiled` returns, `worker.rs` calls
`audit_after_execution` before response serialization. That path rechecks the
runtime inventory, hashes both DLLs again, checks loaded module identities and
runs Authenticode checks for packaged modules (and signatures for selected
VC++ modules in System32). This occurs inside Parent IPC but outside the
worker phase records. Other work inside that wall interval includes process
startup/readiness, request/response pipe I/O and framing, I/O-thread/channel
setup, scheduling/polling, and response writes; `OwnedWorker::exchange` in
[supervisor.rs](../crates/recalldesk-worker/src/supervisor.rs) runs dedicated
reader/writer threads and polls cancellation, deadline and completion. The
current records cannot apportion the 383.309 ms among these operations.
Instrument those boundaries separately in a future test-only diagnostic before
claiming which one dominates. Preserve the post-load/first-execution module
audit invariant in any prototype; do not simply remove it to improve latency.

For all three costs, the present per-request frequency is an artifact of the
fresh-worker design, not proof that the full check must repeat per query:

| Operation | Required invariant / trust boundary | Safe reuse scope and invalidation |
| --------- | ----------------------------------- | --------------------------------- |
| Parent runtime path, directory, file identity, hash and signature checks | Parent authorizes the exact pinned DLL pair and holds files stable across launch/cleanup. | Once per verified artifact lifetime if non-write/delete handles and directory identity remain held. Invalidate on file ID/size/hash/signature/version/path, ACL/owner or protected-root change; fail closed and restart verification. |
| Worker DLL verification, loading and ORT API/environment setup | Contained worker independently establishes the bytes and modules it loads before ORT use. | Once per worker; keep runtime/environment and verified handles alive with the worker. Recheck module origins after load and first execution to catch lazy dependencies. Do not trust a parent-only cache or caller-provided DLL path. |
| Model read, hash and graph validation | Worker proves the exact bytes passed to session creation are the pinned model and expected bounded graph. | Once per worker session only after reading into worker-owned memory, verifying the bytes, and keeping their verified identity/lifetime stable. Recreate on worker/session restart or any manifest, model, stage identity or ACL change. |
| ORT environment and session creation | Runtime and model contracts were accepted; session input/output shape and CPU provider contract are checked. | Once per contained worker/session. Destroy on recycle; revalidate version/provider and rebuild on any artifact or configuration change. |
| Per-request tensor/frame/output checks, cancellation/deadline and admission | Request data is untrusted; IDs, shape, length, finite normalized output, and resource bounds remain request-scoped. | Every request. No cache may bypass validation, authorization, deadlines or resource admission. |

The key TOCTOU distinction is between validating a *name* and retaining the
verified object. A path-only cache is unsafe: replacement, a reparse point,
changed parent directory, writable debug target, or update race can make the
name resolve to different bytes. Reuse must bind a manifest digest and size to
open file identities, retain appropriate non-write/delete handles through the
worker lifetime, verify the loaded module's origin/identity, and serialize
updates so the old worker is reaped before its artifact lease is released.
Current development artifacts live under a writable debug/acquisition tree;
the existing trust document still denies production launch and documents
startup/image-mapping races. This analysis does not promote that debug policy
to production trust. Current Authenticode checks are cache-only and Windows
System32 redistributable identity is not pinned to a digest; trust freshness
and OS servicing remain unresolved for any cross-session cache.

#### Lifecycle alternatives and recommendation

| Option | Security/performance consequence | Decision |
| ------ | ------------------------------- | -------- |
| Fresh worker and session for every request (current) | Strong request teardown and simple ownership; repeats parent preparation, worker initialization, model verification, staging, environment and session creation. | Keep as the baseline/fallback. |
| Bounded reusable contained worker | Amortizes worker start, trust setup and request-independent initialization while retaining AppContainer/Job Object isolation. A hung, cancelled, crashed or protocol-invalid worker can be terminated and discarded. | Recommended prototype boundary, test-only. One serial worker per model/runtime identity; never a thread in the parent. |
| Reusable ONNX session | Session creation is process/runtime-bound; an in-process parent session would move native runtime/model execution out of the established containment boundary. | Use only as a worker-owned session inside the bounded contained worker; not as a separate parent-side cache. |
| Secure artifact-lifetime verification | Can amortize full file reads, hashing and signature validation only while verified file identities and directory/ACL state are held stable. | Required enabling mechanism, not a bypass. Reverify on worker creation and artifact identity/policy invalidation; retain locks until worker exit. |

Recommended lifecycle: a supervisor owns one AppContainer/Job Object worker,
its ORT environment/session, verified runtime lease, staged model lease, pipes
and resource reservations. Initialize the fixed CPU-only runtime, verify model
bytes and graph, create/check one session, then serve a bounded serial request
protocol. Keep at most one active worker and one queued request; reject or
backpressure rather than growing the queue. Proposed prototype bounds are
32 requests or 10 minutes per worker (whichever comes first), 60 seconds idle
expiry, a 5-second startup deadline, and a 1-second per-request deadline.
Keep the existing 128-token fixed tensor contract, maximum frame size, one
active inference worker, 256 MiB Job Object worker-memory cap and 252 MiB
runtime-memory ledger reservation for the persistent runtime. These are
prototype bounds, not production settings; reservations are not RSS
measurements, and the existing 60-second benchmark deadline is a harness
limit, not a suitable persistent-service deadline.

Cancellation of an in-flight request invalidates the worker: cancel I/O,
terminate the Job Object, close pipes, confirm the worker/process tree has
exited within the existing 250 ms cleanup bound, revoke that worker SID's
model-read ACE, and only then remove the owned staging directory and release
its lease. Do not reuse a worker after cancellation, deadline, malformed or
misbound response, crash, failed health check, or any cleanup uncertainty.
Return a structured failure; if shutdown/ACL removal/deletion cannot be
confirmed, report cleanup-unconfirmed and retain the corresponding resource
reservation/ownership record rather than claiming success. A worker restart
always performs fresh trust checks. The current Windows Job Object configures
kill-on-close, a one-process limit and 256 MiB process/job memory limits; the
prototype must still test parent-process termination and confirm worker exit.
Orphan staging cleanup may touch only the exact application-owned session
directory after process death and ACL state are confirmed, never a
selected folder or unknown path.

The ledger must reserve persistent model/runtime/worker resources for the
whole worker lifetime, request tensor/IPC resources while a request is in
flight, and retained-result bytes until their consumer releases them. A single
global admission decision must cover the worker plus requests; per-request
cleanup cannot release the worker's standing reservation. Recycle before
limits can be exceeded, and preserve the existing fail-closed behavior when
cleanup cannot be proven. Sampled RSS/commit are measurements, not ledger
reservations.

#### Expected benefit and D.4.B.2 acceptance criteria

The three named mean phases total **1,428.037 ms per fresh request**. Amortizing
them across a 32-request worker would arithmetically reduce their share to
44.626 ms/request on average over that worker lifetime; this is a scenario
calculation, not a latency measurement or guaranteed saving. Environment and
session creation add another measured 167.704 ms/request in the current
one-request worker and should also become once-per-worker. The 383.309 ms IPC
residual, staging/ACL costs, per-request execution, checks and output handling
are not included in that arithmetic. A future result must measure actual
warm-request latency and resource use; do not infer a 1.43-second end-to-end
improvement from these phase means.

Explicit gates for M6.B.3.D.4.B.2:

1. Keep the prototype behind test-only configuration; production dispatch,
release trust policy, retrieval behavior, model acquisition and user data
handling remain unchanged. Bind every run to exact source, worker, model,
tokenizer, ORT and manifest fingerprints.
2. Compare the existing fresh-worker path and the prototype on the same host,
build and fixed synthetic 8/64/128-token inputs. Collect at least 100 measured
warm requests per profile over three runs after three warmups; report startup
separately, p50/p95, request throughput, staging/cleanup, IPC residual,
sampled RSS/commit and complete instrumentation boundaries. Do not rerun
retrieval-quality benchmarks.
3. Meet the existing <=250 ms warm-query p95 target for <=128 tokens, and keep
the cold startup proxy <=5 seconds. Report a miss as a failed gate, not a
redefined budget; attribute the remaining IPC residual before asserting a
cause.
4. Prove one active worker, one in-flight request, bounded queue, max-32-request
and 10-minute lifetime recycle, 60-second idle expiry, fixed frame/token caps,
5-second startup and 1-second request deadlines, and the existing 256 MiB
worker limit. Include a ledger high-water/accounting proof that standing,
in-flight and retained-result reservations balance after normal operation.
5. Exercise cancellation/deadline at startup, model verification, session
creation, request I/O and execution; assert confirmed process-tree exit within
250 ms, ACL revocation before owned-stage deletion, and ledger restoration.
Inject worker crash, malformed/duplicate request IDs, truncated/oversized
frames, stale responses, artifact replacement/reparse changes, and module
origin changes. Each must fail closed, discard the worker, and prevent reuse;
unconfirmed cleanup must retain its lease and surface an error.
6. Verify artifact-lifetime invalidation using exact file IDs, size/hash,
signature, manifest, directory/ACL identity and runtime/model version. Updates
must drain the old worker before replacing/releasing files. Keep release and
writable-debug-root trust limitations explicit; do not weaken signatures,
containment, filesystem/network policy or cleanup ordering to meet latency.

Historical retrieval, acceptance and D.3 performance artifacts remain
untouched. No new measurements were run for this analysis; the recorded
D.4.A.2 instrumentation and source trace are the evidence, and the 383.309 ms
residual remains an unresolved measurement target.

### M6.B.3.D.4.B.2.B contained reusable-session smoke (2026-12-07)

The debug + `onnx-runtime test-hooks` prototype uses v2 IPC through the
existing verified `OwnedWorker` AppContainer/Job Object launcher. One global
slot owns a serial worker, parent runtime file/directory locks, the verified
package borrow, a staged model and directory read lock, the worker-SID model
ACE, and standing ledger reservations. The worker independently verifies the
pinned ORT pair and staged MiniLM bytes/graph, then creates one retained
CPU-only environment/session. Request tensors are local to one execution;
the model buffer stays with the session. The loaded-module audit still runs
after session creation and every request. Production v1 dispatch is unchanged.

The pinned 23,046,789-byte `onnx/model_quint8_avx2.onnx` SHA-256 was
`b941bf19f1f1283680f449fa6a7336bb5600bdcd5f84d10ddc5cd72218a0fd21`.
The complete 10-artifact package, tokenizer and graph passed the existing
offline validation. Manifest, `tokenizer.json`, and `vocab.txt` SHA-256 were
`812d371a280b8461ef7aec7a57e8da7f93179ab1e77f82abb4492145fa25aa7c`,
`be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037`,
and `07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3`.
The pinned ORT core/helper hashes were
`0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c`
and `e45d471ea2a842b268c51291b96d53568b0dae10807f43d1fb7dc0eb84e83723`.
The tested debug worker SHA-256 was
`95fd6965f896d94622fc5252b04a582d025571fa3a54ae3a687f28e63673f983`,
read by the test immediately before launch.
The local source/lock fingerprint was
`8e135ade791d46988aba2564767f8a5702bebfe2e50a24d1486cd97e144ec793`:
SHA-256 over UTF-8 relative path, NUL, and file bytes for `Cargo.lock`,
the changed Rust files, existing `worker.rs`, and `tests/worker.rs` in
lexicographic order. It identifies an uncommitted local build context.

The final fixed-input smoke used one PID (`13264`) and session marker
(`56968446214145`) for queued 8/64-token requests and a 128-token request.
Every output had 384 finite approximately unit-normalized values. The maximum
absolute difference from separately launched v1 fresh-worker outputs was
0.00000000 for each input (tolerance `1e-5`). Cold launch through session
readiness was **2,659.890 ms**. Warm parent exchange through validated result
reservation was **418.400, 412.715 and 423.926 ms** for 8, 64 and 128
tokens. This is one smoke run, not a p95 or benchmark. All three observed
warm times exceed the existing 250 ms target; D.4.B.2.C must investigate
and report that miss without changing the budget.

Contained synthetic v2 tests passed two serial exchanges and the 32-request
recycle in one PID, plus cancellation, deadline, crash and malformed-frame
cleanup. Actual MiniLM cancellation and one-second deadline tests passed with
a fixed two-second execution delay. A real 60-second idle expiry confirmed
worker exit, ACE revocation, owned-stage deletion and zero final ledger.
An injected stage-deletion failure kept the worker charge and owned stage
quarantined after confirmed exit and ACE removal; confirmed retry released
them. The normal smoke confirmed worker exit, stage removal and zero final
ledger after result/package release. No acquisition, retrieval benchmark,
production reuse or cross-worker verification cache was added.

Remaining D.4.B.2 acceptance work includes multi-run p50/p95 and throughput,
IPC residual and commit/RSS instrumentation, real 10-minute lifetime evidence,
startup/model/session fault injection, artifact replacement and update
invalidation, and parent-crash recovery. The debug-root and release blockers
in `WORKER_TRUST.md` remain. D.4.B.2.C can build on this test-only path;
production activation is still denied.

### M6.B.3.D.4.B.2.C.1.A reusable request timing hook

`ReusableMiniLmWorker::launch_profiled` opts into bounded diagnostics on the
debug/test-hook reusable v2 path. The ordinary `launch` path keeps its original
v2 frames, and production v1 is unchanged. Each result carries a request-ID
bound `ReusableTimingProfile` with four parent spans and ten worker spans.
The parent measures queue delay from submission to dispatch, pipe write,
pipe read, and response validation. The worker measures request decoding,
tensor construction, the complete `Session::run` call, pooling/normalization,
response serialization, and loaded-module audit. The audit reports module
enumeration/path resolution, file identity checks, DLL hashing, and
Authenticode verification separately. Response serialization ends when the
typed response frame is encoded; the diagnostic trailer and pipe flush follow.
These use monotonic `Instant` boundaries;
repeated module checks of one kind are summed into one bounded record.

Spans are not additive. Parent pipe read includes worker decoding, inference,
audit and response work. The second request's queue delay overlaps the first
request's exchange and validation. The module-audit span encloses its four
subspans and inventory/path checks. Parent and worker clocks are independent,
so their timestamps cannot be aligned. `TensorInference` measures the whole
ORT `Session::run` call, not kernel-only compute. Worker timings are untrusted
diagnostic claims: they never govern trust, timeouts, admission or cleanup.
Malformed, mismatched or oversized timing trailers invalidate the reusable
session and follow the existing supervised shutdown, ACL revocation and owned
stage cleanup path. No worker diagnostic can authorize a response.

Startup and retained-session creation are outside these per-request records.
The contained three-request profiled MiniLM smoke passed with one PID/session
marker and exact fresh-worker embedding parity for 8, 64 and 128 tokens
(maximum absolute difference `0.00000000`, tolerance `1e-5`). All three
profiles validated. The 64-token queued request reported about 456 ms of
queue delay; parent pipe reads were about 451, 427 and 423 ms. Worker audit
claimed about 409, 366 and 380 ms, including about 366, 329 and 343 ms of DLL
hashing. These are one-run diagnostics, not benchmark results. The test also
confirmed worker exit, successful cleanup including ACL revocation, stage
removal and zero final ledger.

### M6.B.3.D.4.B.2.C.1.B reusable-session profiling benchmark

The benchmark runner is
[`minilm_reuse_profile_d4b2c1b.py`](../benchmarks/semantic/minilm_reuse_profile_d4b2c1b.py);
focused regression tests are
[`test_minilm_reuse_profile_d4b2c1b.py`](../benchmarks/semantic/test_minilm_reuse_profile_d4b2c1b.py).
The ignored Windows integration workload
[`acquired_minilm_reusable_session_profile_benchmark`](../crates/recalldesk-inference/tests/worker.rs)
uses the ordinary `ReusableMiniLmWorker::launch` path for the matched baseline
and `launch_profiled` for diagnostics, with the same test-hook executable,
verified package and ordered synthetic inputs. Each session has three warmups
and fifteen measured serial requests (five each at 8, 64 and 128 active
tokens). This is 30 measured requests across both matched sessions. The runner
builds the worker and test target with `--locked`, verifies the pinned model
and ORT artifact hashes, runs fresh-worker parity controls, and refuses an
existing output directory or pre-existing owned staging directory.

Run the focused checks and benchmark on the prepared Windows development host:

```powershell
python -B -m unittest discover -s benchmarks/semantic -p test_minilm_reuse_profile_d4b2c1b.py -v
python -B benchmarks/semantic/minilm_reuse_profile_d4b2c1b.py
```

The [fingerprinted result bundle](../benchmarks/semantic/results/minilm-reuse-profile-m6b3d4b2c1b/)
contains [raw measurements](../benchmarks/semantic/results/minilm-reuse-profile-m6b3d4b2c1b/raw_measurements.jsonl),
[summary](../benchmarks/semantic/results/minilm-reuse-profile-m6b3d4b2c1b/summary.json),
[fingerprint](../benchmarks/semantic/results/minilm-reuse-profile-m6b3d4b2c1b/fingerprint.json),
and [checksums](../benchmarks/semantic/results/minilm-reuse-profile-m6b3d4b2c1b/checksums.json).
The fingerprint SHA-256 is
`adbac902ad10e4e75d5e1565d0c039526e1f83a7a2f198e6fe4be40b5e955619`;
the summary SHA-256 is
`de10cfabb848da58a3289ac3c0550ef5b7521de30464df0b25ac4c24a674928a`.

The measured launch-to-ready cold starts were **2,797.860 ms** uninstrumented
and **1,980.750 ms** instrumented (one observation each; not percentile
estimates). Warm latency medians / nearest-rank p95s, in milliseconds, were:

| Active tokens | Uninstrumented p50 / p95 | Instrumented p50 / p95 |
| --- | ---: | ---: |
| 8 | 439.043 / 632.604 | 369.342 / 415.375 |
| 64 | 465.123 / 738.057 | 390.064 / 451.205 |
| 128 | 403.302 / 586.706 | 398.044 / 418.771 |

Measured instrumented throughput was **2.643**, **2.543**, and **2.541 requests/s**
for 8, 64, and 128 tokens, respectively. The instrumented module-audit span
averaged **342.412 ms** (median **335.536 ms**, p95 **412.634 ms**); its
subphase means were **305.177 ms** hashing, **35.719 ms** Authenticode,
**0.700 ms** identity checks, and **0.133 ms** enumeration. The audit span
contains those subphases. Parent IPC-read averaged **385.954 ms**, enclosing
the worker execution. The end-to-end attribution adds the four non-overlapping
parent spans once; worker timings and audit subphases are decompositions inside
IPC read, not additional latency.

The matched sessions produced identical embedding digests across all requests.
Fresh-worker checks for 8, 64, and 128 tokens each had maximum absolute
difference **0.00000000** (tolerance `1e-5`). Both sessions kept one worker PID
and session marker through their requests, then confirmed process exit, ACL /
owned staging cleanup, restoration of the ledger to its pre-session baseline,
and zero ledger after package release. No trust checks or lifecycle limits
were bypassed.

Each per-profile p95 is based on five samples and equals its observed maximum;
tail estimates are highly uncertain. Cold startup has one sample per mode.
The instrumented/uninstrumented deltas are descriptive, not a causal
instrumentation-overhead estimate. Synthetic token IDs and fixed 128-position
padding are not retrieval or personal-document evidence.

### M6.B.3.D.4.B.2.C.2 reusable artifact lifetime and recovery

The test-only reusable worker now retains non-write/non-delete shared handles
for the staged model and stage directory, captures their Windows file
identities, and checks both the retained handles and names before each reuse.
The authorization-state file is also handle-locked and checked. Write,
replacement and rename attempts against the live model/stage are denied;
reparse points and identity uncertainty invalidate the session before dispatch.
The worker's loaded-module/runtime audits and staged-model verification remain
unchanged and are not cached or amortized.

A single exclusive lock file under the controlled debug output root prevents
cross-process session overlap. Each stage records its exact stage name,
AppContainer SID/profile name, worker PID and process creation time before the
model-read ACE is granted. After a parent crash, the next owner only considers
exact synthetic stage names; it confirms the recorded process identity has
exited, revokes and inspects AppContainer allow ACEs, deletes the abandoned
profile, then deletes the stage. Missing, malformed, active or otherwise
uncertain state fails closed. Failed cleanup retains the standing leases and
root lock; the live-session cleanup path still requires confirmed worker/I/O
exit before revocation, profile removal and deletion.

Disposable-staging regressions deny mutation/replacement/rename and reject a
reparse substitute. A separate test process creates an authorized synthetic
stage and exits abruptly; its successor confirms exit, removes the ACE and
deletes that stage. Acquired-artifact integration probes force-terminate the
contained worker, invalidate a session on inconsistent retained identity, and
verify distinct AppContainer scopes cannot share a session. The real 10-minute
worker-lifetime probe passed in 605.68 seconds with successful requests during
the lifetime, followed by worker exit, stage cleanup and resource release.
Existing cleanup-failure coverage verifies quarantine and retained resource
charges.

This remains test-only; production v1 is unchanged. The debug output root and
recovery metadata are not a protected installation boundary, and this work
does not resolve the worker image-mapping race or certify production artifact
authenticity. No trust verification or module audit was optimized.

### M6.B.3.D.4.B.2.C.3 secure reusable audit optimization

C.1.B attributed 305.177 ms of its 342.412 ms mean module audit to SHA-256
hashing, followed by 35.719 ms in Authenticode. C.2 retained stage handles and
identities, but these do not rule out a writable image mapping created before
the locks, nor hostile same-user interference. Skipping per-request DLL hashing
or signatures on the strength of those handles would weaken detection. This
change therefore keeps a full per-request audit and uses Windows CNG SHA-256
only for the reusable test-hook audit. Parent preparation and worker startup
still verify independently with the original SHA-256 path. Production v1 and
fresh-worker auditing are unchanged. Every reusable request still checks DLL
inventory, exact file bytes and identities, loaded module origins, and required
Authenticode signatures. Any failed check terminates the reusable worker through
the existing supervised cleanup path; no trust result is cached across sessions
or workers.

The matched C.2 before and C.3 after runs used the C.1.B workload: three
warmups then fifteen measured serial requests per ordinary/profiled session,
five each at 8, 64 and 128 active tokens. Warm p50 / nearest-rank p95 in ms:

| Tokens | Before ordinary | After ordinary | Before profiled | After profiled |
| --- | ---: | ---: | ---: | ---: |
| 8 | 653.164 / 717.542 | 76.708 / 85.558 | 442.538 / 538.554 | 75.806 / 77.691 |
| 64 | 626.207 / 707.535 | 79.677 / 87.473 | 506.849 / 522.278 | 74.919 / 77.643 |
| 128 | 681.138 / 757.290 | 75.606 / 84.183 | 521.716 / 555.415 | 75.058 / 78.585 |

Mean profiled audit subphases before / after in ms: complete audit 406.698 /
41.677; hashing 358.387 / 11.165; Authenticode 46.236 / 29.278; identity
0.919 / 0.537; enumeration 0.192 / 0.108. The complete audit and its
subphases are nested timings, not additive to end-to-end latency. The paired
ordinary p50 improvement was 88.3%, 87.3% and 88.9% for 8, 64 and 128 tokens.
All after p50s meet the 250 ms target on this host. C.1.B's earlier profiled
p50s were 369.342 / 390.064 / 398.044 ms; host variation between runs means
only the matched comparison is used for the improvement percentages.

Both matched runs had exact embedding digests across ordinary and profiled
sessions; fresh-worker parity had maximum absolute difference 0 at each token
count (tolerance `1e-5`). Each session retained one worker PID, confirmed
process exit and stage/ACL cleanup, restored ledger charges, and left zero
final package charge. Adversarial tests check same-size byte tampering, hardlink
identity changes, denied writes while locked, and an unexpected loaded DLL.
The [before bundle](../benchmarks/semantic/results/minilm-reuse-profile-m6b3d4b2c3-before-v2/)
has fingerprint SHA-256
`dc114a1f4a3497492b2051161f93a87edf7bb78231a9facff9f5e614e759a977`;
the [after bundle](../benchmarks/semantic/results/minilm-reuse-profile-m6b3d4b2c3-after/)
has fingerprint SHA-256
`19e7ed55ffc4871b3d6ae31bb6161028ec3b6f6c72ee7eec9f81f51e4f66f972`.
Both bundles include raw rows, summaries, build logs and checksums. Five samples
per token count make p95 a weak tail estimate. Writable debug roots, the
worker image-mapping race, and protected-install authenticity remain unresolved
production blockers.

### M6.B.3.D.4.B.3 full reusable inference validation

The final C.3 Windows CNG audit implementation was measured without introducing
another optimization. The validator ran 9 warmups and 90 measured requests in
each of the ordinary and instrumented modes, 30 measured requests per mode at
each 8/64/128-token profile. The existing 32-request worker limit was
preserved: each mode used four distinct workers with request counts 32/32/32/3,
therefore three recorded recycles. The full acquired model package was exactly
23,766,939 bytes; manifest-pinned model/runtime files passed exact byte-length
and SHA-256 verification before the run.

Warm-only end-to-end request p50 / nearest-rank p95 / max and request-rate
figures (30 observations per profile) were:

| Mode | Active tokens | p50 ms | p95 ms | Max ms | Requests/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ordinary | 8 | 99.320 | 163.168 | 174.696 | 9.007 |
| Ordinary | 64 | 103.975 | 180.188 | 182.363 | 8.670 |
| Ordinary | 128 | 106.559 | 175.430 | 185.553 | 8.461 |
| Instrumented | 8 | 101.766 | 170.948 | 174.050 | 8.237 |
| Instrumented | 64 | 105.577 | 170.061 | 179.321 | 8.075 |
| Instrumented | 128 | 104.989 | 165.583 | 170.455 | 8.211 |

The warm-only aggregate rates were 8.707 requests/s ordinary and 8.174
requests/s instrumented. Warm-only latency removes the cleanup time that is
automatically included in each 32nd request; call-latency values including
that cleanup are retained separately in the summary. Amortized latency includes
all 9 warmups, all 8 session startups, and confirmed cleanup, divided by the 90
measured requests: **214.831 ms/request ordinary** (4.655 measured requests/s)
and **207.997 ms/request instrumented** (4.808 measured requests/s).

Launch-to-ready startup p50 / max was 1,643.361 / 2,981.890 ms ordinary and
1,643.668 / 1,731.567 ms instrumented. Stage-copy time averaged 37.374 ms
(149.497 ms total) ordinary and 39.995 ms (159.979 ms total) instrumented.
Confirmed cleanup averaged 55.684 ms (222.737 ms total) and 45.805 ms
(183.221 ms total), respectively. These startup samples include test-only
parent preparation and staging and are not OS-cold model-load measurements.

| Resource observation | Ordinary | Instrumented |
| --- | ---: | ---: |
| Host CPU busy during serial mode | 20.18% | 16.53% |
| Parent peak working set / private bytes | 37,490,688 / 27,529,216 | 38,277,120 / 27,566,080 |
| Worker peak working set / private bytes | 87,748,608 / 70,799,360 | 88,629,248 / 71,598,080 |
| Ledger reservation high-water total | 580,934,470 bytes | 580,934,470 bytes |
| Ledger after each session (package baseline) | 23,766,939 bytes | 23,766,939 bytes |
| Ledger after package release | 0 bytes | 0 bytes |

Host CPU is a system-wide sample and includes unrelated activity. Parent/worker
memory is sampled at request boundaries, so transient peaks may be missed.
Worker private-byte samples were below the 268,435,456-byte (256 MiB) limit;
the Job Object limit remains independently enforced. The ledger high-water is
below its 805,306,368-byte (768 MiB) cap and is reservation accounting, not an
RSS/commit measurement.

**Budget verdicts:** model package <=160 MiB **PASS** (23,766,939 bytes);
warm <=128-token p95 <=250 ms **PASS** (worst profile/mode 180.188 ms);
5-second cold-start budget **PASS_PROXY** (worst launch-to-ready 2,981.890 ms,
not an OS-cold or isolated model-load p95); worker 256 MiB private-memory
observation **PASS_SAMPLED** (max 71,598,080 bytes, with sampling limitation);
768 MiB managed reservation **PASS** (580,934,470 bytes). No existing
host-CPU or throughput threshold is defined, so those remain descriptive.
The separate exact-vector-scan p95 <=100 ms at 20,000 vectors and hybrid-query
p95 <=500 ms gates are **NOT MEASURED** here; rerunning retrieval benchmarks was
explicitly out of scope. The <=0.02 nDCG@10 quantization-loss gate is a quality
comparison and is likewise **NOT MEASURED** by this inference-only run.

Matched ordinary/instrumented embedding digests were identical. Fresh-worker
parity for all three profiles had maximum absolute difference **0.0** and
matching vector hashes. CNG SHA-256 equivalence to the original `sha2` result
passed for empty, one-byte, 65,535/65,536/65,537-byte boundary, and 2,000,003
byte multi-buffer inputs; a read-error case failed closed. Artifact tampering,
file-identity invalidation, unexpected-module rejection, worker scope
isolation, cancellation, deadline, forced crash, malformed timing, and
quarantine/cleanup regressions passed. All eight measured sessions confirmed
worker exit, ACL revocation before stage deletion, stage cleanup, and
per-session ledger restoration. The final package ledger returned to zero.

The inference crate suite passed (63 unit tests and 23 integration tests; 9 and
10 other tests respectively remained ignored), and four additional
acquired-model tests passed for session-scope isolation, identity invalidation,
actual contained-worker crash cleanup, and cancellation/deadline. Three
acquired-model worker tests also passed for cleanup quarantine, forced-crash
ACL/ledger handling, and malformed-timing cleanup. Strict Clippy and Rust
format checks passed. These checks do not change production v1; the CNG path
and reusable worker remain debug/test-hook-only. No production enablement or
persistence was added. Writable debug roots, the worker image-mapping race,
and protected-install authenticity remain unresolved security blockers.

The final [fingerprinted result bundle](../benchmarks/semantic/results/minilm-reuse-validation-m6b3d4b3-final/)
contains [raw measurements](../benchmarks/semantic/results/minilm-reuse-validation-m6b3d4b3-final/raw_measurements.jsonl),
[summary and budget verdicts](../benchmarks/semantic/results/minilm-reuse-validation-m6b3d4b3-final/summary.json),
[fingerprint](../benchmarks/semantic/results/minilm-reuse-validation-m6b3d4b3-final/fingerprint.json),
[checksums](../benchmarks/semantic/results/minilm-reuse-validation-m6b3d4b3-final/checksums.json)
and [security regression execution log](../benchmarks/semantic/results/minilm-reuse-validation-m6b3d4b3-final/security-regressions.log).
Fingerprint SHA-256:
`1f477e1e609786c7089638c42259d4e9af99da0f3e5063b3928bf20a772ba0a0`;
summary SHA-256:
`1dfa9ae935a926864976ba008181e8e7f6ca2a92764d3d3746fb009ba54ceff0`.

### M6.B.3.D.4.C reusable inference architecture decision

Retain the contained reusable MiniLM worker with Windows CNG SHA-256 for its
full per-request module audit, without verification caching. This is an
accepted test-only architecture decision, not production enablement; production
v1 remains unchanged and all release blockers remain. The decision, lifecycle
and trust contracts, measured-versus-unmeasured budget dispositions, production
gates, and M6.C/M6.D integration contracts are recorded in
[Architecture decisions](DECISIONS.md#m6b3d4c-reusable-inference-architecture-decision).
The D.4.B.3 measurements above are synthetic/debug evidence and do not establish
retrieval quality or production acceptance. The fingerprinted bundle is ready
for D.5 prototype benchmark-acceptance review, subject to the unmeasured gates
and security blockers documented in the decision record. D.5 subsequently
completed the original sampling requirement; see the final acceptance report
below.

### M6.B.3.D.5 final inference benchmark acceptance

The original D.4.B.1 acceptance protocol requires at least 100 measured warm
requests **per profile over at least three runs**, after at least three
warmups, on the same host/build and fixed synthetic inputs. D.4.B.3's
fingerprinted final bundle qualified as run one: its complete source hashes,
worker and test executable hashes, pinned artifact hashes, host and workload
matched the three sequential D.5 runs. The shared D.4.B.3 run fingerprint is
`1f477e1e609786c7089638c42259d4e9af99da0f3e5063b3928bf20a772ba0a0`.
No retrieval benchmark was rerun or tuned.

Each of the four runs preserved 9 warmups and 90 measured requests per mode,
30 per 8/64/128-token profile, four sessions per mode, and the 32-request
recycle limit (32/32/32/3 requests, three recycles per mode per run). This
produced **120 measured observations per profile per mode across four runs**
(360 measured requests per mode), 16 sessions and 12 recycles per mode. The
[fingerprinted D.5 bundle](../benchmarks/semantic/results/minilm-reuse-acceptance-m6b3d5-final-verified/)
contains [raw measurements](../benchmarks/semantic/results/minilm-reuse-acceptance-m6b3d5-final-verified/raw_measurements.jsonl),
[per-run and aggregate summary](../benchmarks/semantic/results/minilm-reuse-acceptance-m6b3d5-final-verified/summary.json),
[fingerprint](../benchmarks/semantic/results/minilm-reuse-acceptance-m6b3d5-final-verified/fingerprint.json)
and [checksums](../benchmarks/semantic/results/minilm-reuse-acceptance-m6b3d5-final-verified/checksums.json).
The summary SHA-256 is
`206da92c77a57afb7e2d22c4cc632e62b4f050fc9e47a5ff2a20d20eb444d8ec`;
fingerprint SHA-256 is
`fedb7d8e969955f9da99aad3f7258fa6a4c91c0d8c97c898726a92a2e5c43596`.
The machine-readable summary retains full per-run p50/p95/maximum/throughput,
amortized latency, startup, staging/cleanup and resource observations.

Aggregate warm-only p50 / nearest-rank p95 / maximum / per-profile throughput:

| Mode | Tokens | p50 ms | p95 ms | Max ms | Requests/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ordinary | 8 | 91.948 | 128.096 | 174.696 | 10.433 |
| Ordinary | 64 | 92.421 | 128.348 | 182.363 | 10.292 |
| Ordinary | 128 | 93.558 | 131.982 | 185.553 | 10.212 |
| Instrumented | 8 | 92.940 | 157.876 | 174.050 | 9.904 |
| Instrumented | 64 | 92.390 | 162.487 | 179.321 | 10.014 |
| Instrumented | 128 | 96.589 | 155.989 | 170.454 | 9.835 |

Across profiles, warm-only throughput was **10.312 req/s ordinary** and
**9.917 req/s instrumented**. Amortized latency, including all warmups,
session startups/recycles and confirmed cleanup, was **181.234 ms/request
(5.518 req/s)** and **180.382 ms/request (5.544 req/s)** respectively. The
worst per-run/profile p95 was **180.188 ms**, below the unchanged 250 ms budget.
All eight per-run/mode summaries and their per-profile values are in the linked
summary; the initial D.4.B.3 run remains separately preserved.

| Mode | Startup p50 / p95 / max ms | Mean stage copy / cleanup ms | Parent max private bytes | Worker max private bytes | Mean host CPU busy |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ordinary | 1,551.130 / 2,981.890 / 2,981.890 | 32.708 / 40.741 | 27,545,600 | 71,380,992 | 16.36% |
| Instrumented | 1,535.645 / 1,731.567 / 1,731.567 | 33.188 / 35.327 | 27,594,752 | 71,667,712 | 15.75% |

Parent and worker memory are sampled at request boundaries. Maximum sampled
working sets were 38,277,120 B parent and 88,686,592 B worker. The ledger
high-water was **580,934,470 B** in both modes/runs; each session restored the
ledger to the retained-package baseline of **23,766,939 B**, then package
release left a zero ledger. Reservations are not RSS or committed-memory
measurements.

#### Consolidated acceptance decisions

| Acceptance item | Verdict and evidence |
| --- | --- |
| Frozen V2.1 semantic retrieval | **PASS.** Frozen semantic-only selection, 60 queries; overall nDCG@10 0.8309. Paraphrase nDCG@10 0.7383 meets 0.70 and the +0.10 margin; exact-identifier Recall@10 is 1.0000. Official comparator remains frozen D.2 literal-AND FTS5/BM25 (zero-result lexical nDCG); no hybrid was selected. |
| Supplemental improved lexical comparator | **Supplemental exact-identifier gate FAILS; official result unchanged.** Improved OR FTS exact-identifier nDCG@10 is 1.000000 versus semantic 0.788681, a lexical advantage of 0.211319, above the 0.02 allowance. No thresholds, rankings or model were tuned. |
| Tokenizer parity | **PASS on frozen inputs:** 840 compared with tokenizers 0.22.2, zero mismatches. Three mismatches remain in six out-of-baseline probes; they were not altered or used to tune acceptance. |
| Independent reference embedding parity | **PASS on 24 predeclared inputs:** minimum cosine 0.9999999999999916, maximum component error 4.5833e-8, no ranking-order changes. D.4.B.3 fresh-worker/reusable embeddings also matched exactly at 8/64/128 tokens. This is not an FP32 quantization comparison. |
| Model package <=160 MiB | **PASS:** exact package size 23,766,939 B (limit 167,772,160 B). |
| Warm inference p95 <=250 ms | **PASS:** worst aggregate profile p95 162.487 ms; worst per-run profile p95 180.188 ms. |
| Cold-start <=5 s | **PASS_PROXY:** maximum launch-to-ready 2,981.890 ms. Repeated launch-to-ready is not an OS-cold or isolated model-load p95. |
| Worker <=256 MiB private bytes | **PASS_SAMPLED:** maximum 71,667,712 B; Job Object cap remains independently enforced. |
| Managed reservations <=768 MiB | **PASS:** maximum 580,934,470 B; each mode returned to package baseline and final package release returned zero. |
| Containment and failure recovery | **PASS for recorded prototype evidence:** all 32 sessions confirmed worker exit, ACL revocation before owned-stage deletion, staging cleanup and ledger restoration. The D.4.B.3 regression log records the 63-unit/23-integration suite and seven acquired-model scope, identity, crash, cancellation/deadline and quarantine regressions passing. |
| Exact vector scan p95 <=100 ms at 20,000 vectors | **NOT_MEASURED.** |
| End-to-end hybrid query p95 <=500 ms | **NOT_MEASURED.** |
| Quantization loss <=0.02 nDCG@10 versus same-model FP32 | **NOT_MEASURED.** No FP32 artifact was acquired or compared. |

D.5 acceptance is synthetic/debug evidence, not personal-document quality,
production authorization, or an OS-cold measurement. Writable debug roots,
worker image-mapping/startup trust races, protected-install authenticity,
runtime dependency ACL/isolation and redistribution gates remain as described
in the [architecture decision](DECISIONS.md#m6b3d4c-reusable-inference-architecture-decision).
The results support the M6.B.3.E prototype model decision documented below.
The exact-identifier lexical result and unmeasured gates remain explicit
limitations; neither D.5 acceptance nor model selection authorizes production
enablement.

### M6.B.3.E initial embedding model selection

**Decision:** Select the existing pinned quantized
`sentence-transformers/all-MiniLM-L6-v2` as the initial **English semantic
search prototype** model. M6.B closes within prototype scope; M6.C may implement
its typed chunking/inference integration against this immutable identity. This
is not production model approval, production enablement, or a claim of
universal multilingual or personal-document quality. Production v1 remains
unchanged.

#### Pinned model and embedding contract

| Property | Selected value |
| --- | --- |
| Repository / immutable model revision | `sentence-transformers/all-MiniLM-L6-v2` / `1110a243fdf4706b3f48f1d95db1a4f5529b4d41` |
| ONNX graph | `onnx/model_quint8_avx2.onnx` |
| Graph SHA-256 / exact size | `b941bf19f1f1283680f449fa6a7336bb5600bdcd5f84d10ddc5cd72218a0fd21` / 23,046,789 bytes |
| Complete pinned ten-file package | 23,766,939 bytes (22.6659 MiB) |
| Model/tokenizer manifest SHA-256 | `812d371a280b8461ef7aec7a57e8da7f93179ab1e77f82abb4492145fa25aa7c` |
| Tokenizer assets | WordPiece `tokenizer.json` and matching `vocab.txt` from the same immutable revision; tokenizer JSON SHA-256 `be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037` |
| Input limit | Reject above 128 active tokens **including special tokens**; no silent truncation. Pad to fixed 128 and construct the attention mask explicitly. |
| ONNX tensors | Int64 `input_ids`, `attention_mask`, and zero `token_type_ids`, each `[1,128]`; graph hidden state `[1,128,384]`. |
| Pooling and output | Attention-mask mean pooling over active positions (including active special tokens), then application-layer L2 normalization. Return a finite, nonzero, approximately unit-norm 384-dimensional vector. |
| Text/query policy | Frozen V2.1 NFC/LF-normalized body/query text, unchanged UTF-8 at inference, no model-specific prefixes. |

The manifest is [pinned here](minilm-manifest.json). Its `max_input_tokens`
contract is 128 even though the model configuration permits more positions;
the prototype must enforce the stricter artifact contract. The independent
parity audit used Hugging Face `tokenizers` 0.22.2 as a reference tool, not an
application dependency. This evidence does not establish universal tokenizer
parity: all 840 frozen inputs matched IDs, masks and type IDs, while three of
six out-of-baseline probes differed (`[MASK]`, `«hello»`, and `a` + U+200B +
`b`). This sentence records the historical audit result. Subsequent tokenizer
regressions and the M6.C.2 read-only rerun pass all three edge cases, as well
as all 840 frozen inputs; this does not establish universal language parity.

#### Runtime, licensing, and selection rationale

The selected graph requires x86-64 **AVX2** and ONNX Runtime 1.31.0's CPU
Execution Provider on the Windows x64 prototype. The pinned Rust binding is
`ort`/`ort-sys` 2.0.0-rc.15 with API 31, `std`, and dynamic loading. No GPU
provider or non-AVX2 fallback artifact is selected; feature detection must
fail closed before loading on unsupported CPUs. The runtime manifest pins
`onnxruntime.dll` (17,253,176 bytes,
`0c42dc4e278f0968fdf9ebf1b1e54a74c657a9942e70803e453c91993451cf4c`) and
`onnxruntime_providers_shared.dll` (21,816 bytes,
`e45d471ea2a842b268c51291b96d53568b0dae10807f43d1fb7dc0eb84e83723`);
the [runtime manifest](onnxruntime-1.31.0-win-x64-cpu.json) is SHA-256
`01ce513a307cca50a9637b5c442b8abf8d004cf85353bc4ca869cda08f538213`.
The 256 MiB worker Job Object limit, serial contained worker, request/recycle
guards and per-request full CNG module audit remain the
[D.4.C prototype architecture](DECISIONS.md#m6b3d4c-reusable-inference-architecture-decision).
No audit-result caching is introduced.

The model manifest identifies Apache-2.0 and pins a 10,280-byte license text
hash (`074e6e32c86a4c0ef8b3ed25b721ca23aca83df277cd88106ef7177c354615ff`)
from license-list revision `8a04f0303d95c4f932210b118588c662665bd383`,
separate from the model revision. The pinned repository inventory had no model
NOTICE; its manifest requires the upstream README attribution when
redistributing. This is evidence of the declared license and pinned license
text, not a complete redistribution or training-data-rights opinion. The
license text is not present in the current local acquisition directory, so
this E review verified the manifest and its recorded hash rather than
re-hashing a local license file.

ONNX Runtime's acquired package records its MIT license and a 70-section
ThirdPartyNotices file. Applicability of all package-wide optional-component
notices to the selected Windows DLLs is unresolved; the NuGet signature member
was not cryptographically verified, and the imported VC++ runtime is not in
the NuGet package. Protected dependency provisioning, complete notice
preservation and a component-specific redistribution review are still required
before packaging. The runtime/model manifests and corresponding pinned
artifacts are not themselves release authorization.

MiniLM is retained because this is the existing immutable, verified candidate
with complete reusable-worker, parity, retrieval and multi-run performance
evidence. Its exact package is well within the existing size budget, its
reference embeddings passed, and the frozen V2.1 synthetic semantic-only
candidate passed its official gates. E5 and BGE remain research alternatives,
not rejected models: they lack an equally acquired/pinned package and
comparable frozen acceptance and inference evidence in this milestone.
Deferring them avoids new acquisition and incomparable claims; it does not
assert MiniLM is universally better.

#### Retrieval and inference evidence

The immutable V2.1 evidence uses 60 frozen queries over 156 acceptance
passages. The official selected semantic-only system **passed** with overall
nDCG@10 **0.8308635**, paraphrase nDCG@10 **0.7382865**, Recall@10
**0.9305556**, and MRR@10 **0.8609722**. Exact-identifier Recall@10 was
**1.0000000** and nDCG@10 **0.7886814**. This synthetic acceptance result is
not evidence of personal-document relevance.
The benchmark record also discloses that acceptance provenance was exposed
during earlier exploration/adjudication; preserve the frozen result as
prototype evidence, not as a blind generalization test.

The separately named supplemental improved OR-FTS lexical comparator achieved
exact-identifier nDCG@10 **1.0000000**, a **0.2113186** advantage over
semantic-only, exceeding its **0.02** limit: the supplemental exact-identifier
gate **FAILS**. The official frozen V2.1 verdict remains unchanged because its
specified comparator was literal-AND FTS5/BM25. Preserve this failure as an
explicit product limitation; do not tune the model, acceptance data or
thresholds against it. Hybrid retrieval was not selected or measured.

The canonical [D.5 final-verified bundle](../benchmarks/semantic/results/minilm-reuse-acceptance-m6b3d5-final-verified/)
records four fingerprint-compatible runs and 120 warm observations per
8/64/128-token profile per mode. Its fingerprint, summary, and raw measurement
SHA-256 values are respectively
`fedb7d8e969955f9da99aad3f7258fa6a4c91c0d8c97c898726a92a2e5c43596`,
`206da92c77a57afb7e2d22c4cc632e62b4f050fc9e47a5ff2a20d20eb444d8ec`, and
`761d93db2f7d035e44591ba7abd292d9c356f190a51670d5ab371dc2d4ae4d94`.
The saved [checksums](../benchmarks/semantic/results/minilm-reuse-acceptance-m6b3d5-final-verified/checksums.json)
and consolidated input fingerprints were verified for this decision.

| Mode | Warm p50 ms (8/64/128) | Warm p95 ms (8/64/128) | Max ms (8/64/128) | Per-profile req/s (8/64/128) |
| --- | --- | --- | --- | --- |
| Ordinary | 91.948 / 92.421 / 93.558 | 128.096 / 128.348 / 131.982 | 174.696 / 182.363 / 185.553 | 10.433 / 10.292 / 10.212 |
| Instrumented | 92.940 / 92.390 / 96.589 | 157.876 / 162.487 / 155.989 | 174.050 / 179.321 / 170.454 | 9.904 / 10.014 / 9.835 |

Warm aggregate throughput was **10.312 req/s ordinary** and **9.917 req/s
instrumented**. Amortized latency including warmups, all session startups and
recycles, and cleanup was **181.234 ms/request (5.518 req/s)** and
**180.382 ms/request (5.544 req/s)** respectively. Worst aggregate profile
p95 **162.487 ms** and worst per-run profile p95 **180.188 ms** pass the
250 ms warm budget. Maximum launch-to-ready was **2,981.890 ms** (**PASS_PROXY**,
not OS-cold); exact package size **23,766,939 bytes** (**PASS**); sampled
worker private bytes **71,667,712** (**PASS_SAMPLED**); and managed reservation
high-water **580,934,470 bytes** (**PASS**, below 805,306,368 bytes). Resource
reservations are not RSS or committed memory.

Independent reference parity passed on 24 predeclared inputs (minimum cosine
0.9999999999999916, maximum component error 4.5833e-8, no ranking-order
changes); D.4.B.3 fresh-worker/reusable embeddings matched exactly. Neither
result compares the quantized artifact with the same model's FP32 graph.
Quantization-quality loss **remains NOT_MEASURED**. Exact vector-scan latency
and end-to-end hybrid latency are also **NOT_MEASURED**.

#### Versioning, M6.C/M6.D contracts, and release boundary

Treat every embedding as belonging to an immutable compatibility identity:
repository/revision, graph SHA-256 and quantization variant; tokenizer and
vocabulary hashes plus tokenizer contract/implementation revision; input text
normalization; pooling and normalization implementation revisions; output
dimension; and chunker revision. Record this identity with each vector. Do not
mix, relabel, compare, or silently reuse vectors across different model,
tokenizer, pooling, normalization, or chunker identities. A change requires
versioned re-embedding and atomic publication/invalidation; a failed or
cancelled re-embedding must not publish a partial new vector set.

M6.C must accept validated typed extraction segments, create deterministic
tokenizer-aware chunks bounded to 128 tokens including special tokens,
preserve bounded overlap and ordered source-span provenance, and propagate
cancellation.
It must not read document files in the frontend. The inference boundary
receives bounded chunk text/token inputs and returns validated finite,
normalized 384-dimensional vectors; it does not authorize paths or publish
vectors. The [semantic chunking](SEMANTIC_CHUNKING.md) document defines the
architecture and M6.C.2 acceptance criteria.

M6.D must use a new historical-safe SQLite migration and include source
claim/observation plus the full model, tokenizer, chunker, pooling and
normalization identity in vector cache keys. Publish updates atomically;
invalidate vectors for changed, disabled or removed roots and stale
generations. Demo/selected-folder data remains in-memory and isolated until
private managed-storage provisioning and explicit production approval.

Production remains blocked on writable debug roots and recovery metadata,
worker image-mapping/pre-main DLL trust races, protected installation and
release-artifact authenticity, narrow ONNX Runtime/VC++ dependency
authorization, the database-owned source/root authorization boundary,
complete filesystem/network isolation, and model/runtime redistribution
review. Persistent production data additionally requires authorized private
managed storage. No model acquisition, runtime change,
production activation or Git mutation is part of this decision.

### Reproducible synthetic retrieval benchmark

Use a checked-in generator specification (not generated model files), fixed
seed `0x5244434D36334233`, explicit generator version, and generated synthetic
facts/invented identifiers only. Store qrels separately. English corpus: 600
passages across software, OS, office, archives, science and everyday topics;
240 queries split into paraphrase, exact identifier, technical-document and
hard-negative slices, with lexical-overlap negatives and 1–3 graded relevant
passages per query. Multilingual corpus: 500 passages and 125 queries across
English, Spanish, French, German and Japanese, balanced by language with both
same-language and cross-language qrels. Keep generation templates, seed,
normalization and corpus checksum in the report. Compare BM25/FTS, dense, and
hybrid on identical authorized candidates.

Report Recall@1/5/10, MRR@10 and nDCG@10 overall and per slice/language. Measure
indexing throughput (passages/s and tokens/s), warm and cold query latency
(p50/p95, batch size 1 and 8), model load time, CPU utilization and sampled
worker/parent working-set and commit. Use the documented Windows host where
available; three warmups and at least 30 timed runs per latency case. Record OS,
CPU, memory, power mode, ORT revision, ISA path, model/tokenizer commits and
hashes. Run a separate 1k/10k/20k exact-scan scale pass. Reservations are
accounting ceilings, never RAM measurements; sample memory at a documented
interval and report missed-process/sample limitations. No synthetic score is
evidence of personal-document quality. Keep existing proposed caps: package
<=160 MiB for English, worker <=256 MiB, one active inference worker, query
<=250 ms p95 warm for <=128 tokens, exact scan <=100 ms p95 at 20k vectors,
hybrid <=500 ms p95, and quantized loss <=0.02 nDCG@10 versus same-model FP32.
The candidate gate is whichever model meets the product metrics, not a published
leaderboard rank.

## Verified sources and unresolved claims

Model research sources checked 2026-12-06; D.5 evidence checksums reverified
for M6.B.3.E on 2026-12-08:

- Model cards and current repository metadata: [MiniLM](https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2),
  [BGE-small](https://huggingface.co/BAAI/bge-small-en-v1.5),
  [E5-small-v2](https://huggingface.co/intfloat/e5-small-v2),
  [multilingual E5-small](https://huggingface.co/intfloat/multilingual-e5-small),
  [multilingual MiniLM](https://huggingface.co/sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2),
  and [BGE-M3](https://huggingface.co/BAAI/bge-m3).
- Runtime: [ONNX Runtime documentation](https://onnxruntime.ai/docs/),
  [Candle repository and license files](https://github.com/huggingface/candle),
  and [tract repository and license](https://github.com/sonos/tract).
- Index choices: [`sqlite-vec` README and license files](https://github.com/asg017/sqlite-vec),
  [HNSWlib README and license](https://github.com/nmslib/hnswlib), and
  [SQLite loadable-extension security/usage](https://www.sqlite.org/loadext.html).

The D.5 frozen synthetic retrieval, CPU inference, package-size, sampled-memory
and startup-proxy evidence is now available for prototype selection; it does
not establish personal-document relevance, OS-cold startup, instantaneous peak
memory or multilingual quality. Still unmeasured are exact vector-scan and
end-to-end hybrid latency and same-model FP32 quantization loss. Still required
before shipping are model/tokenizer/training-data rights and attribution
review, component-specific ONNX Runtime/VC++ redistribution and dependency
provisioning, protected installation and package authenticity, worker
image-mapping/startup race remediation, complete OS isolation, and private
managed storage with explicit production approval. GPU packaging is not part
of this CPU-only prototype selection.

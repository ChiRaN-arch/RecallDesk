# Worker executable and DLL trust (M4.G.4)

## Threat model and launch audit

Hostile document bytes enter a synthetic worker only after Windows Job Object
assignment. They cannot choose its executable, arguments, working directory or
environment. Malicious same-user software may modify a writable development
build output or race replacement; administrator compromise is outside this policy.
Accidental path or packaging mistakes must fail closed. This is a native Rust
boundary; Tauri has no extraction command.

Before G.4 the launcher accepted any absolute regular non-reparse file with the
expected basename. It inherited all environment variables and the parent working
directory. That allowed an accidentally selected worker outside the build tree,
credential-bearing environment inheritance and current-directory/PATH DLL search
exposure. G.4's standard-library launcher used `Command::new` without a shell,
piped only standard input/output, nulled stderr and assigned a restrictive Job
Object before sending bytes. G.5.2.C superseded that Windows launch path with
native `CreateProcessW` and `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`: dispatch
explicitly inherits only stdin, stdout and a write-only NUL stderr handle. The
parent pipe ends are not inheritable. The allowlist is verified in the Windows
isolation probes; continued review of process startup and handle ownership is a
release gate.

## Implemented development policy

The only accepted worker under Cargo's exact `debug` profile with debug
assertions enabled is the exact native path to
`target/debug/recalldesk-extractor-worker.exe` (without `.exe` on other hosts)
under the compile-time workspace's local Cargo build output. The root is resolved
at runtime. Relative paths, PATH discovery, alternate directories, filename
aliases, dot components, directories, and symlinks/reparse points in the path
are rejected. Every ancestor is checked. A file handle remains open through
launch. Windows volume serial and file index, plus length and modified time, are
checked using handles before spawn and after Job Object assignment. A changed identity
causes containment cleanup and launch failure. These checks reduce accidental
substitution; they do not authenticate unsigned debug binaries. In particular,
same-user writes to the same file, rapid replacement between checks and process
image mapping, and manipulated metadata remain possible. Canonicalization alone
is not an authenticity proof. Custom `CARGO_TARGET_DIR` is unsupported by this
narrow implicit policy and fails closed.

The launch policy clears inherited environment and supplies `SystemRoot` and
`WINDIR` from the Windows directory API for system loader/runtime compatibility.
The native AppContainer launcher additionally creates a clean user environment
block and selectively supplies `SystemDrive`, `USERPROFILE` and `LOCALAPPDATA`
for profile/runtime support. It does not pass PATH, TEMP, TMP, application
settings or credentials. Its working directory is the verified debug worker
directory, independent of document paths. Standard input/output are pipes and
stderr is null. Command arguments are native arguments, never shell text. The
existing Job Object assignment, memory/process limits, deadline, cancellation
and cleanup accounting remain.

The worker calls `SetDefaultDllDirectories` at the start of `main` with application
and System32 directories. This restricts subsequent default DLL resolution, but
cannot affect imports loaded before `main`. At process startup the Windows loader
can still search the executable directory and other applicable Windows locations.
The cleared PATH and controlled current directory narrow that exposure. No DLL
search policy is changed in the desktop parent or system-wide. A writable
installation directory or replaceable adjacent DLL would defeat this policy.

## Production and packaging gate

Release and other non-debug Cargo profiles reject worker resolution and therefore
cannot launch extraction. The profile is recorded by the shared worker build script;
enabling debug assertions in a release build does not open the development path.
The current Tauri `bundle` configuration contains icons but no worker sidecar or
runtime-library declaration. It does not establish a protected installation root,
release identity evidence, DLL inventory or update integrity. There is no
production signature or digest check, so a basename, version string or worker
self-report is never accepted as proof. A future release must install the worker
and reviewed DLLs in a directory ordinary users cannot write, bind their identity
to a verified release artifact or supported signing policy, validate that policy
before launch, and handle updates atomically with rollback/fail-closed behavior.
The trust check must account for the launch race, not merely canonicalize paths.
No installer, updater, persistence or personal-document extraction is enabled.

G.5 still needs filesystem and network isolation, a stronger startup/handle
inheritance boundary, dependency and runtime-library review, and personal-source
authorization/lifecycle controls. Job Objects provide resource/process-tree
containment, not filesystem or network isolation.

## M6.B.2.B.3 ONNX Runtime loading gate

The inference worker currently performs synthetic protocol work only. Its
optional `ort` binding is not loaded, `ORT_DYLIB_PATH` is not read, and the
worker has no runtime-path argument or fallback loader. The official
Microsoft.ML.OnnxRuntime 1.31.0 CPU NuGet package was downloaded once by an
explicit developer action into the ignored `target/onnxruntime-acquisition/`
directory and verified against the official catalog's size and SHA-512. The
extracted x64 artifacts, DLL hashes, PE imports, Authenticode evidence, and
license/notices hashes are recorded in the [pinned artifact manifest](onnxruntime-1.31.0-win-x64-cpu.json).
The DLLs have not been loaded. The package's VC++ runtime imports are external
to the NuGet archive; they were present in System32 on the inspection host.

M6.B.2.B.3.B adds a debug-only native initialization probe through the same
`VerifiedWorker`/`OwnedWorker` AppContainer and Job Object path. The pinned
two-file package is locked and verified by the parent and reverified by the
worker before absolute-path loading. The worker checks loaded module origins,
VC++ signatures, ORT version 1.31.0 and API 31, then creates and releases one
environment. It does not create a session or execute a model. The contained
probe passed on Windows 11 x64 after the ignored local DLL directory and both
files received read/execute access for `ALL APPLICATION PACKAGES`. MiniLM's
debug-only model staging instead uses a fresh worker-specific AppContainer SID,
an exact-file read-only ACE, a request-scoped staging directory, and explicit
ACE revocation before cleanup; no directory-wide, writable, or inherited model
ACL is granted. The broad runtime ACL remains a protected-installation review
item and is not a model-file permission.

This development-only gate does not solve writable debug roots, a writable
mapping opened before verification, startup DLL execution before `main`, or a
dynamic DLL entry point running before the post-load module audit. System32
location and offline VC++ signature checks do not pin all OS/redistributable
bytes. Release remains denied until protected installation and these loading
trust limits are resolved.

Do not pass a caller-selected DLL path or trust `ORT_DYLIB_PATH`. Any future
debug-only load must remain inside the verified inference worker and its
existing AppContainer/Job Object supervision. Before loading, verify an exact
trusted artifact digest and size through an open stable file handle; reject
relative/dot-segment paths, path aliases, symlinks/reparse points, writable or
untrusted roots, and file identity changes. Restrict Windows DLL resolution to
the verified runtime directory and System32, and separately authenticate each
non-System32 dependency. Use the existing worker deadline, 256 MiB memory cap,
and confirmed process/I/O cleanup; a timed-out in-process initialization is not
acceptable. Artifact acquisition does not implement or enable this loading
policy; release denial is unchanged, and extraction IPC v5 is untouched.

## M6.B.2.B.4.A model preflight boundary

An embedded 154-byte synthetic ONNX Add graph now has a fixed manifest,
SHA-256, shape/operator checks and a debug-only contained validation probe.
The parent verifies it before launch; the worker rechecks it after the existing
pinned CPU runtime initialization. The probe does not create a session or run
inference. Only the fixed embedded model is reachable; there is no path or model
payload argument. The B.3 release denial and writable-debug-root/DLL caveats
above remain in force. See [the model graph and B.4.B tensor contract](SEMANTIC_SEARCH.md#m6b2b4a-synthetic-onnx-model-gate).

## M6.B.2.B.4.B contained execution

The same debug worker now creates a CPU-only session from the exact validated
embedded graph, runs one bounded four-float request and independently checks
its response in the parent. It disables graph optimization and optional
providers, and re-audits loaded module origins after execution. The worker is
stopped and reaped before the parent returns. Runtime assets remain locked by
the parent during the request. Release denial and the B.3 installation and DLL
trust limitations above remain unchanged.

### M6.B.3.D.4.B.1 lifecycle analysis (not implemented)

The fresh-worker MiniLM measurements and proposed artifact-lifetime verification
boundary are documented in
[SEMANTIC_SEARCH.md](SEMANTIC_SEARCH.md#m6b3d4b1-secure-inference-lifecycle-amortization-analysis).
Amortization is acceptable only while the exact runtime/model identities and
their authorization remain bound to retained handles and worker-session
lifetimes. It does not permit path-only verification caches, skipping the
worker's initial validation, removing the loaded-module audit, or weakening
AppContainer/Job Object supervision. This note changes no runtime behavior;
the writable debug-root and release trust gates above still apply.

### M6.B.3.D.4.B.2.B test-only reusable worker

The debug + `onnx-runtime test-hooks` path now retains one contained worker,
its exact parent runtime handles, staged model/directory read locks, worker-SID
model ACE, ORT session and ledger reservation across bounded serial requests.
It uses v2 IPC; v1 production dispatch and the fresh-worker reference stay
unchanged. Parent and worker independently validate pinned artifacts on worker
creation, and the worker repeats the loaded-module audit after every execution.
Confirmed process/I/O exit precedes ACE revocation; the stage locks are then
released for deletion. Unconfirmed cleanup quarantines ownership and charges.
The stage is a new exact application-owned synthetic directory; no
user-selected root is eligible. See the
[contained smoke evidence](SEMANTIC_SEARCH.md#m6b3d4b2b-contained-reusable-session-smoke-2026-12-07).
This prototype does not authenticate writable debug build roots, resolve the
startup/image-mapping race, or satisfy protected-installation release policy.

### M6.B.3.D.4.B.2.C.2 reusable artifact lifetime and recovery

The test-only reusable session now holds and repeatedly checks the staged
directory, model-file, and authorization-state handles and their Windows file
identities. The handles deny write/delete sharing; path checks reject reparse
substitution. Any failed identity/scope check invalidates the session, and no
new request can be dispatched. A root lease serializes reusable parents across
processes. The stage records its AppContainer SID/profile name and worker
PID/creation time before granting model read access. Restart recovery checks
that process identity is exited, removes and verifies the AppContainer allow
ACE, deletes the abandoned profile, then deletes only an exact synthetic
stage. Missing or malformed state, a live worker, failed ACL inspection,
profile removal, or deletion is fail-closed and retains the resource
charge/lease. Normal cleanup confirms process and I/O exit before ACL
revocation, profile removal and staging deletion.

The real 10-minute worker lifetime is enforced by the existing monotonic
worker timer and exercised by the full-duration Windows test documented in
[SEMANTIC_SEARCH.md](SEMANTIC_SEARCH.md#m6b3d4b2c2-reusable-artifact-lifetime-and-recovery).
Per-request module audits and runtime/model verification are unchanged; no
checks are cached or amortized. These guarantees apply only to the debug,
test-hook prototype. The writable debug root and its recovery metadata are not
a production trust boundary; protected installation and the worker
image-mapping race remain blockers.

### M6.B.3.D.4.B.2.C.3 reusable audit hashing

The debug/test-hook reusable worker now computes its per-request DLL SHA-256
with Windows CNG. It still reads and checks the complete pinned DLL bytes on
every request, opens and compares exact file identities, enumerates all loaded
modules, rejects unexpected origins, and runs the same required Authenticode
checks. Parent preparation, worker initialization and production v1 retain
their independent original verification paths. No session-scoped or cross-worker
trust cache was introduced: C.2's retained handles cannot establish that no
writable image mapping predates them. Failure remains fail-closed through
session invalidation, supervised exit and the existing ACL, quarantine and
resource-accounting cleanup. The [matched C.3 results](SEMANTIC_SEARCH.md#m6b3d4b2c3-secure-reusable-audit-optimization)
meet the warm 250 ms target on the measured host. The image-mapping race,
writable debug root and protected-install authenticity remain release blockers.

## Windows verification (2026-12-05)

The G.3 baseline was 325 extractor tests passing with one ignored and 427
workspace tests passing with six ignored. G.4 adds eight focused tests: path and
identity checks, environment isolation, a production gate assertion, failed
launch reaping, managed reservation release after worker failure, and an actual
contained subprocess probe. The latter checks that PATH is absent and the worker
starts in its executable directory. The existing contained Office, PDF and
synthetic worker regressions continue to pass. The final extractor run passed
333 tests with zero failed and one ignored; the workspace run passed 435
with zero failed and six ignored. The release-profile unit test
passed, and the optimized extractor build passed. This verifies the configured
gate and native test paths; it does not certify release artifact authenticity.

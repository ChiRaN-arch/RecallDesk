# Shared native worker architecture

**Status: Steps 1–5 complete; inference integration remains planned.** The
independent `recalldesk-worker` crate owns debug executable trust, controlled
environment, Windows Job Object and AppContainer launch, process/pipe ownership,
bounded supervision and cleanup. Extractor retains workload IPC v5, response
validation, scheduling, resource accounting and a narrow adapter. The
production trust gate remains closed.
The goal is an independent `recalldesk-worker` crate that owns reusable
security-critical process infrastructure while each workload owns its wire
protocol, request validation and result semantics.

## Current boundaries

The current and planned ownership boundaries are:

| Current module                                | Responsibility                                                                                                                                  | Proposed owner                                                                               |
| --------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| `recalldesk-worker::trust`                    | Debug-profile executable resolution, path/reparse checks, open file identity and pre/post launch identity check, controlled environment         | Shared worker crate (complete)                                                               |
| extractor `worker_trust.rs`                   | Selects the exact shared extractor debug identity and maps worker errors to extraction IPC errors                                               | Extractor adapter (complete)                                                                 |
| `recalldesk-worker::windows::appcontainer`    | AppContainer profile/token/capabilities, explicit inherited handle list, native process launch, resume, owned process handles and setup cleanup | Shared worker crate (Step 4.A complete)                                                      |
| `recalldesk-worker::windows::job`             | One-process Job Object, memory limits, kill-on-close, assignment and termination                                                                | Shared worker crate (complete)                                                               |
| `recalldesk-worker::supervisor::OwnedWorker`  | Owned process, pipes, transport threads, deadlines, cancellation, crash detection, termination and confirmed cleanup                            | Shared supervisor (complete)                                                                 |
| extractor `worker/supervisor_adapter.rs`      | IPC v5 framing adapter, domain error mapping and cleanup result mapping                                                                         | Extractor adapter (complete)                                                                 |
| `ipc.rs`                                      | Extraction v5 envelope and extraction frame codec                                                                                               | Remains in extractor; inference protocol v1 remains in inference                             |
| `isolation.rs` and `appcontainer_probe.rs`    | Existing isolation probes and test evidence                                                                                                     | Production reusable primitives move; probes stay with extractor or become worker crate tests |
| `resources.rs` / database resource accounting | Aggregate reservations and retained-result ownership                                                                                            | Remains the owner; worker receives opaque admission/lease types through interfaces           |

The extraction binary entry point and all parsers, package validators, source
authorization, IPC v5 DTOs and response validation remain in extractor. The
inference DTOs, model contract, synthetic backend and independent parent-side
response checks remain in `recalldesk-inference`. The shared crate must not
depend on either workload crate, database crate, Tauri, parsing libraries or
ONNX.

## Dependency direction and minimal interfaces

```text
recalldesk-extractor ─┐
                      ├──> recalldesk-worker ──> std + Windows API bindings
recalldesk-inference ─┘
recalldesk-database ─────────────── opaque reservation adapter (caller side)
```

Use existing workspace `windows-sys` versions/features when moved; do not add a
second Windows binding or process-launch dependency. `recalldesk-worker` uses
standard library I/O/process primitives on non-Windows test hosts and the
existing native Windows APIs on Windows. It must not own JSON/serde protocol
types or know workload-specific status enums.

Proposed narrow API (names illustrative):

```rust
pub struct WorkerPolicy { /* private, validated */ }
pub struct DebugWorkerIdentity { /* private fields, crate-created only */ }
pub struct WorkerSpec { /* executable identity + fixed args + limits */ }
pub struct OwnedWorker { /* process, job, pipes, launch identity */ }
pub struct WorkerRequest<'a> { pub bytes: &'a [u8], pub deadline: Instant }
pub struct WorkerOutcome { pub bytes: Vec<u8>, pub exit: ExitEvidence }
pub trait ReservationLease: Send { /* ownership only; no caller release */ }
pub fn launch_debug(identity: DebugWorkerIdentity, spec: WorkerSpec,
    limits: WorkerLimits, inherited: HandleSet) -> Result<OwnedWorker, LaunchError>;
impl OwnedWorker {
    pub fn transact(&mut self, request: WorkerRequest<'_>, cancel: &CancelSignal)
        -> Result<WorkerOutcome, SupervisionError>;
    pub fn terminate_and_reap(&mut self) -> CleanupEvidence;
}
```

The production constructor remains unavailable until its documented trust
gate is implemented. No public `Command`, executable `Path`, arbitrary
environment, AppContainer capability list, handle list, or “skip trust” bool
may cross the public API. `DebugWorkerIdentity` is created only by the shared
exact Cargo debug-output resolver and retains an open handle plus file identity.
Workload callers supply a protocol-bounded byte slice and receive bytes only;
their own codecs validate request and response payloads. The launcher fixes
stdin/stdout and null stderr, clears inherited environment, applies the exact
handle allowlist, verifies restricted/AppContainer token state, assigns the
Job Object before resume or writing request bytes, and does not retry with an
unrestricted process API.

`OwnedWorker` is the sole owner of process, pipes, job and cleanup evidence.
Cancellation/deadline expiry closes or terminates through the owned job and
waits for confirmed process exit and I/O completion. An unconfirmed cleanup
must retain/quarantine the caller's opaque lease. The shared crate reports
cleanup evidence; the caller remains responsible for the domain resource
ledger and publication gate. It must never return a successful partial frame.

## Migration sequence

- **1. Inventory and freeze contracts (complete):** preserve current extractor
  launch, worker identity, IPC v5 behavior, Job Object budgets, deadlines, and
  cleanup transitions as baseline regressions. Add no inference process use yet.
- **2. Extract trust primitives (complete):** move executable trust into the
  shared crate with behavior-preserving tests. Keep extraction's crate-private
  adapter; release remains closed.
- **3. Extract Windows Job Object ownership (complete):** move the reusable
  `windows_job.rs` implementation and policy/lifecycle regressions into
  `recalldesk-worker::windows::job`. Keep AppContainer launch, process
  ownership, diagnostic probes, workload IPC and supervision in extractor.
  The suspended process is assigned before identity/token checks and resume;
  failed assignment remains fail-closed and existing setup cleanup must still
  confirm process exit.
- **4.A. Migrate the shared AppContainer launcher (complete):** extractor's
  production worker and denial probes use `recalldesk-worker` trust, Job
  Object, error and owned-process contracts. Suspended creation, token
  verification, explicit handle allowlist, restricted environment, assignment
  before resume, setup cleanup and release denial remain enforced. The
  duplicate extractor launcher was removed.
- **4.B. Excluded-handle probe investigation (complete):** distinguish numeric
  collisions from object signaling, require an allowlisted positive control
  and an omitted-event negative control. Error 50 remains inconclusive; no
  Windows error root cause is claimed.
- **4.C. Shared AppContainer launcher acceptance (complete):** review confirmed
  suspended creation, trust/token/handle allowlist checks, Job Object assignment
  before resume, setup cleanup and release denial.
- **5. Shared supervision and extractor migration (complete):** `OwnedWorker`
  owns process, pipes and I/O threads in `recalldesk-worker`. Its bounded
  exchange accepts a workload protocol adapter for framing and returns bytes;
  extraction validation, JobManager scheduling and resource accounting remain
  in extractor. IPC v5 is unchanged. Cleanup failure maps to the existing
  failure path so reservations remain quarantined.
- **6. Add inference adapter:** use the same trusted debug resolver and owned
  supervisor for inference protocol v1. Validate parent-side response against
  the request/model before publication; enforce inference token/batch/frame,
  deadline and worker memory ceilings. Use synthetic fixtures only.
- **7. Generalize later workloads:** OCR, media and AI add separate protocol
  crates/modules and bounded policies. They do not add launch pathways or
  caller-selected capabilities to the shared security boundary.

## Required regressions and gates

- Existing extractor unit, integration and actual Windows worker tests pass
  without changed semantics; protocol v5 compatibility fixtures stay stable.
- Exact debug path/profile gate; release/custom-target-dir rejection; file
  replacement and ancestor reparse-point checks; stable identity across launch.
- Restricted token/AppContainer identity, explicit handle inheritance,
  environment clearing, working directory and denied filesystem/network probes.
- Job Object active-process, memory, kill-on-close, no-breakaway behavior and
  assignment-before-resume/request ordering.
- Partial launch failure, crash, malformed/oversized/truncated response,
  stalled pipe, deadline, cancellation, failed termination and confirmed reap;
  opaque reservations release only after confirmed cleanup and remain
  quarantined otherwise.
- Inference-specific valid round trip plus forged request/model IDs, invalid
  dimensions/non-finite vectors, over-limit input/output and stale response
  rejection before publication.
- No unrestricted fallback under any launch, token, containment or IPC error.
  No personal source, persistence, ONNX, GPU or production activation in this
  migration.

## Step 1 verification (Windows 11 x64)

With process-local `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`,
`CARGO_PROFILE_{TEST,DEV}_DEBUG=0`, and
`CARGO_PROFILE_{TEST,DEV}_CODEGEN_UNITS=1`:

| Check                                                                                                                  | Result                                                                                          |
| ---------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------- |
| `cargo test -p recalldesk-worker -p recalldesk-extractor -p recalldesk-inference --all-features --locked -j 1 --quiet` | 376 passed, 0 failed, 1 ignored (worker 3; extractor 359, including one doc test; inference 14) |
| `cargo clippy --workspace --all-features --all-targets --locked -j 1 -- -D warnings`                                   | Passed                                                                                          |
| `cargo fmt --all --check` and `git diff --check`                                                                       | Passed                                                                                          |

Regression coverage includes all `WorkerError` to `IpcError` variants,
unconfirmed cleanup mapping, open-handle identity changes, exact-child path
rejection, and the existing Windows native launch, AppContainer, Job Object,
IPC, cancellation, crash and reservation-cleanup suites. This is Step 1
evidence only; migration steps 2–7 and production trust remain open.

## Step 2 verification (Windows 11 x64)

Using the same process-local low-memory test settings as Step 1, the worker,
extractor and inference all-feature suites passed **379 tests**, with zero
failures and one ignored test (worker 9; extractor 356 including one doc test;
inference 14). `cargo test -p recalldesk-worker --release --locked -j 1 --quiet`
passed 9 tests, including release denial of the debug resolver. Strict
workspace all-feature/all-target Clippy with `-D warnings`, Rustfmt and
`git diff --check` passed.

The moved regressions cover exact-child and native path forms, raw dot-component
rejection, regular-file and link checks, zero-length and partial native ID
rejection, changed open-handle identity including same-length metadata changes,
the debug profile gate, and the controlled
environment allowlist. Extractor's actual Windows AppContainer and Job Object
launch, cancellation, IPC and cleanup tests passed without moving process
ownership. The shared resolver exposes only the fixed extractor debug worker;
the extractor adapter accepts only its native or canonical exact path.

## Step 3 verification (Windows 11 x64)

The shared worker crate now owns the RAII Job Object handle and its fixed
one-process policy: kill-on-close, per-process and aggregate memory ceilings,
and no breakaway flags. Extractor assigns the suspended AppContainer process
through this shared owner before resuming it; launch failure does not fall back
to an unrestricted path, and existing bounded process cleanup/quarantine
behavior is unchanged. AppContainer launch, IPC and process supervision remain
in extractor.

Focused worker/extractor/inference tests cover queried policy flags and limits,
assignment failure, kill-on-close handle ownership, explicit job termination
and the existing postcreation cleanup and end-to-end worker paths.

Verification on Windows 11 x64, using process-local low-memory Cargo settings:

| Check                                                                                                                                         | Result                                                                                          |
| --------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------- |
| `cargo test -p recalldesk-worker -p recalldesk-extractor -p recalldesk-inference --all-features --locked -j 1 --quiet` (also rerun per crate) | 381 passed, 0 failed, 2 ignored (worker 13; extractor 354 including one doc test; inference 14) |
| `cargo test -p recalldesk-worker --release --locked -j 1 --quiet`                                                                             | 13 passed, 0 failed, 1 ignored                                                                  |
| `cargo clippy --workspace --all-features --all-targets --locked -j 1 -- -D warnings`                                                          | Passed                                                                                          |
| `cargo fmt --all --check` and `git diff --check`                                                                                              | Passed                                                                                          |

## Risks and blockers

The current executable trust is only a development-build identity check, not
authenticity. AppContainer/Job Objects
are not a complete filesystem/network sandbox, and loader dependencies may be
resolved before worker `main`. Production signing, protected installation,
runtime DLL provenance, inference worker packaging, and source-broker lifecycle
remain existing release blockers. Linux/non-Windows child-process tests cannot
prove Windows token, handle, AppContainer or Job Object behavior; those gates
require actual Windows execution evidence.

## Step 4.C independent shared AppContainer launcher acceptance

Compared with the pre-migration extractor launcher in
`a2d7e87^:crates/recalldesk-extractor/src/isolation/appcontainer.rs`, Step 4.A
moved the implementation into the shared worker crate and reused its shared
executable trust and Job Object owners. Acceptance review found the security
ordering preserved: the fixed debug executable and controlled environment are
validated before `CreateProcessW`; creation is suspended with a zero-capability
AppContainer token and explicit handle allowlist; the Job Object is assigned,
executable identity is rechecked, and `TokenIsAppContainer` is verified before
`ResumeThread`. The prior suspend count must be exactly one. Every postcreation
setup error terminates and waits for the child; unconfirmed cleanup stays an
explicit error which the extractor maps to cleanup failure and reservation
quarantine.

Windows dispatch has one native AppContainer launch path. Launch, trust, token
or assignment errors propagate; they do not retry with `Command::spawn`.
`VerifiedWorker::extractor_debug` denies release builds, verified by the
standalone release worker suite. `NativeProcess` owns process/thread handles,
Job Object and AppContainer profile; profile deletion remains best effort.
The subsequent Step 5 migration moved supervision into the shared crate.

The Step 4.B probe's `ERROR_NOT_SUPPORTED` result is inconclusive because it
provides no object-specific signal evidence. Step 4.C makes that attempt fail
as inconclusive and permits only a bounded retry; a definitive negative result
is still required. An explicitly allowlisted event supplies a native positive
control, while the omitted-event probe is the negative control. The exact
error-50 cause remains unknown. Twenty repeated bounded excluded-handle test
invocations passed: each had a successful positive control, a definitive
error-6 negative result and confirmed cleanup for both launches; none had an
inconclusive error-50 attempt.

Verification on Windows 11 x64 used process-local `CARGO_BUILD_JOBS=1` and
`CARGO_INCREMENTAL=0`:

| Check                                                      | Result                                                |
| ---------------------------------------------------------- | ----------------------------------------------------- |
| Five native AppContainer probes, serial                    | 5 passed, 0 failed                                    |
| Worker, extractor and inference all-feature suites, serial | 383 passed, 0 failed, 2 ignored                       |
| Standalone worker release tests                            | 13 passed, 0 failed, 1 ignored; release launch denied |
| Strict workspace all-target Clippy (`-D warnings`)         | Passed                                                |
| Rustfmt, repository-wide Prettier and `git diff --check`   | Passed                                                |

The reported 381-to-367 test-count reduction was not reproduced. The Step 4.A
launcher migration diff removes no test declarations; the current suite has two
additional deterministic error-classification regressions versus the recorded
381 passing baseline. The source and evidence for the separate 367 count remain
unknown.

Remaining limits include best-effort AppContainer profile deletion, development
identity without production authenticity, loader activity before worker `main`,
and incomplete filesystem/network sandbox coverage. No root cause is claimed
for error 50.

## Step 5 shared process supervision and extractor acceptance

`recalldesk-worker::supervisor::OwnedWorker` now owns the verified process,
stdio pipes and transport threads. Its API accepts only a shared
`VerifiedWorker`, arguments, and memory limit; Windows launch uses the shared
AppContainer path with no unrestricted fallback. `WorkerProtocol` is limited to
bounded read/write adaptation, leaving extraction framing, response validation,
job scheduling and resource accounting in extractor. IPC v5 framing and
message types are unchanged.

Exchange enforces request/response wire bounds, cancellation and deadlines,
detects clean exit versus crash after pipe disconnect, and returns raw response
bytes. The extractor adapter always requests cleanup after exchange; `Drop` is
a final cleanup backstop. The existing bounded cleanup result maps to the
extractor cleanup failure path, where unconfirmed worker cleanup retains the
reservation in quarantine. A Windows regression fills a blocked pipe, verifies
deadline expiry, and confirms pipe-thread cancellation and process reaping.
Existing worker timeout, cancellation, crash, malformed frame, Job Object,
reservation and shutdown tests continue to exercise the migrated path.

Using process-local low-memory Cargo settings on Windows 11 x64:

| Check                                                        | Result                                                                   |
| ------------------------------------------------------------ | ------------------------------------------------------------------------ |
| Five isolation probes, serial                                | 5 passed, 0 failed; excluded-event positive and negative controls passed |
| Worker, extractor and inference suites, all features, serial | 382 passed, 0 failed, 2 ignored                                          |
| Standalone worker release suite                              | 13 passed, 0 failed, 1 ignored; release launch remains denied            |
| Strict workspace all-target Clippy                           | Passed with `-D warnings`                                                |
| Rustfmt, repository-wide Prettier and `git diff --check`     | Passed                                                                   |

The extractor-local controlled-environment helper test was removed when that
helper became exclusively shared; the shared worker trust suite retains its
sentinel-environment regression. One blocked-pipe lifecycle regression was
added. The current aggregate is one passing test below the previously recorded
383; no isolation, cleanup or reservation test was intentionally removed. The
earlier 381-to-367 report remains unreproduced and its exact counting source is
unknown.

Remaining limits are unchanged: AppContainer profile deletion is best effort,
debug identity is not production authenticity, loader work can precede worker
`main`, and the tested isolation probes do not establish a complete
filesystem/network sandbox. The excluded-handle `ERROR_NOT_SUPPORTED` cause is
unverified. Inference has not been integrated with the supervisor, and release
worker activation remains denied.

## Step 6 independent shared worker security acceptance (2026-12-06)

**Verdict: accepted for the shared infrastructure migration Steps 1–5 and the
current Windows 11 x64 synthetic extraction scope.** This acceptance does not
implement Step 6 inference integration and does not authorize production
activation.

Compared with the pre-migration extractor implementation at `511c47e^`, the
migration preserves the extractor-owned IPC v5 DTOs/framing, response
validation, resource reservations, cancellation semantics and workload
dispatch boundary. Steps 2–5 move executable identity, Job Object/AppContainer
launch and process/pipe/thread supervision into `recalldesk-worker`; extractor
keeps only the protocol adapter and domain mapping. The shared crate has no
dependency on extractor, inference, database, Tauri, parser libraries or ONNX.
There is one Windows native launcher and one shared supervisor; no unrestricted
retry path exists.

Acceptance review found one public-boundary defect: the Windows AppContainer
launcher accepted a caller-selected inherited-handle list. Production code used
the fixed supervisor-owned stdin/stdout/NUL set, but a downstream crate could
call the lower-level public function directly. The launch function is now
crate-private. The cross-crate native probe entry is available only under the
explicit `test-hooks` feature and is used by the test harness; production
dispatch continues through `OwnedWorker`.

The shared public launch surface accepts only `VerifiedWorker`, whose private
construction path resolves the exact Cargo debug worker and pins an open-file
identity. Release/custom-profile construction fails closed. On Windows the
supervisor always invokes the sole shared AppContainer launcher: zero
capabilities, cleared/allowlisted environment, fixed working directory, an
explicit three-handle stdio allowlist, suspended creation, Job Object
assignment, identity recheck, AppContainer token verification and then resume.
The Job Object is one-process, memory-limited, kill-on-close and has no
breakaway flags. Setup failures terminate and wait; unconfirmed cleanup is
reported to the extractor cleanup path, which preserves reservation
quarantine. Exchange uses bounded protocol callbacks, request/response caps,
deadlines, cancellation, crash detection and owned pipe threads; shutdown
terminates, closes endpoints, cancels blocked Windows I/O and confirms reaping
within its bound. IPC v5 compatibility fixtures and actual worker regressions
remain unchanged.

### Step 6 verification

All checks ran serially on Windows 11 x64 with process-local
`CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, test/dev debug info disabled and
one codegen unit. The five independent AppContainer probes passed (IPC,
excluded handle, filesystem, network and child process). The excluded-handle
test includes a positive allowlisted-event control and up to 20 bounded
negative attempts; one run observed an inconclusive error 50 and then accepted
only the definitive non-event transcript. Twenty additional serial invocations
of that bounded control passed. Network evidence is limited to the tested
loopback TCP/UDP operations; no broader network denial claim is made.

| Check                                                            | Result                                                |
| ---------------------------------------------------------------- | ----------------------------------------------------- |
| Locked workspace tests, all features and targets                 | 511 passed, 0 failed, 8 ignored                       |
| Locked workspace build, all features and targets                 | Passed                                                |
| Strict workspace Clippy, all features and targets, `-D warnings` | Passed                                                |
| Standalone optimized worker tests                                | 13 passed, 0 failed, 1 ignored; release launch denied |
| Frontend TypeScript, Vitest and ESLint                           | Passed; 21 frontend tests                             |
| Rustfmt, Prettier and `git diff --check`                         | Passed                                                |

### Remaining production limitations and inference boundary

These guarantees are development identity and Windows resource/process
containment only. There is no signed or digest-verified release identity,
protected worker/DLL installation or packaging policy; Windows loader work can
precede the worker's DLL policy; AppContainer profile deletion is best effort;
and probes do not establish comprehensive filesystem or network isolation.
The loopback tests, Job Object limits and synthetic trust probes do not certify
hostile personal-document processing. Release launch remains denied, and no
personal extraction, inference execution, ONNX runtime, GPU path, persistence
activation or frontend extraction command is enabled.

The approved future inference boundary is the independent
`recalldesk-inference` protocol adapter calling the same public
`VerifiedWorker`/`OwnedWorker` API. It must retain protocol v1, perform
independent parent-side response checks bound to request and model identity,
and apply inference-specific input/output/frame, batch/token, memory and
deadline limits before publication. It must use only synthetic fixtures until
a separate activation decision. The inference crate must not add another
launcher, choose capabilities/handles/environment, execute ONNX inside the
desktop process, or bypass the shared release trust gate. Steps 1–5 acceptance
does not approve that integration or close the production gates above.

## M6.B.2.B.2.4 synthetic inference worker integration

This implementation explicitly authorizes debug-only synthetic inference in
the dedicated `recalldesk-inference-worker` executable. The inference crate
depends on `recalldesk-worker`; dependency direction remains one-way, and the
shared worker crate has no workload dependency. `VerifiedWorker::inference_debug`
resolves only the fixed Cargo debug executable and uses the same open-handle
identity/recheck and release-profile denial as extraction. The inference
adapter accepts no executable path, arguments, environment or handle list.
It launches through `OwnedWorker`, which passes the verified identity to the
sole Windows AppContainer launcher and retains the established token, fixed
stdio allowlist, Job Object, deadlines, cancellation, termination, I/O joins
and confirmed-reap checks. Extraction continues to resolve its own exact
executable and IPC v5 is unchanged.

Protocol v1 now has a strict bounded binary codec and framed pipe adapter.
Requests are prevalidated at no more than 8 sequences, 256 tokens per sequence
and 40 KiB payload; responses are limited to 8 vectors, 1024 dimensions per
vector and 40 KiB payload. The synthetic manifest sets a 4-dimensional output
and the shared worker memory limit is 256 MiB. Parent-side `ParentGuard` binds
the response to the request ID, deadline, model identity and expected batch;
the adapter separately validates vector count, dimension, finiteness and
normalization before returning. A worker is used for one inference request and
must be confirmed reaped before any result is published. Trust, containment,
protocol, deadline, cancellation, crash or cleanup errors return structured
failure; there is no in-process fallback.

Actual subprocess regressions cover successful synthetic inference, malformed
and oversized frames, forged request/model identities, cancellation, deadline,
crash, cleanup-failure propagation and release denial. The cleanup failure
case exercises the shared supervisor's test-only unconfirmed-cleanup report
after its actual termination/reap attempt. It verifies propagation, not an OS
failure to terminate a process.

Verification on Windows 11 x64 used process-local low-memory Cargo settings
(`CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, test/dev debug info disabled and
one codegen unit). The affected worker, extractor and inference suites passed
394 tests with zero failures and two ignored helpers. All nine inference
subprocess cases passed. Standalone optimized worker tests passed 14 with one
ignored helper; inference release-library tests passed 16, including explicit
debug-launch denial. Strict affected-crate all-feature/all-target Clippy with
`-D warnings`, Rustfmt, Prettier and `git diff --check` passed.

This remains a contract/integration fixture only. No ONNX Runtime session,
model artifact, personal data, app/UI command, indexing, persistence or
production worker trust has been activated. Release launch remains denied.

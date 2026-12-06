# M4.G.5.1 Windows worker isolation prototype

## Shared Job Object ownership (migration Step 3)

The reusable Windows Job Object owner now lives in
`recalldesk-worker::windows::job`; extractor no longer contains a duplicate
containment implementation. It retains the existing single-process ceiling,
per-process and aggregate memory limits, kill-on-close behavior, and disabled
breakaway flags. The AppContainer launcher still creates the process suspended
and assigns it to the job before identity/token checks and resume. Assignment
failure remains fail-closed; setup cleanup must confirm process exit, otherwise
the existing cleanup error and reservation quarantine path is preserved.

`WorkerJob` owns its native handle through `OwnedHandle`. Closing that owner
kills assigned workers; explicit termination is followed by the existing
bounded wait before cleanup is considered confirmed. Shared worker tests query
the configured policy and exercise assignment failure, owner-drop termination,
and explicit job-wide termination. AppContainer launch, workload IPC and
supervision are unchanged.

## G.5.2.C isolated synthetic dispatch

Windows SpawnedWorker now requires the native AppContainer backend. Setup
failure returns an error without retrying through Child. Release trust remains
disabled by VerifiedWorker::development; this does not activate production.
The shared launcher uses the existing WorkerJob policy (one process, per-process
and aggregate job memory limits, kill on close). Trust rechecking, token checks
and job assignment precede resume and request bytes. Budget arguments continue
through the existing IPC v5 worker and result validator.

Dispatch inherits exactly stdin, stdout and a write-only NUL stderr handle.
Parent pipe ends are not inheritable; local child ends close after launch.
Standalone probes retain their two-handle transcript setup. Supplying canonical
application and working-directory paths in the same form fixes the native
path-prefix mismatch observed by the existing trust regression.

Partially failed creation terminates and confirms process signaling before
returning. An unconfirmed cleanup maps to IpcError::CleanupUnconfirmed, which
JobManager maps to WorkerCleanupFailed and quarantines the owned reservation.
Confirmed setup failures and completed/cancelled jobs follow the existing
reservation release/retention transitions. The added injected postcreation
failure test exercises termination before job assignment or resume. Existing
managed failure, concurrent cancellation and cleanup-quarantine regressions
remain enabled; the quarantine test simulates OS cleanup failure rather than
inducing an actual unkillable process.

Remaining limits: network evidence covers owned IPv4 loopback TCP and UDP
endpoints; other transports and host policies remain unverified. Loader access
depends on the installation layout; DLL hardening in main cannot constrain
imports resolved before main. Profile deletion remains best effort. Production
packaging authenticity, runtime dependency trust and source broker lifecycle
remain prerequisites. Profile provisioning and OS scheduling can consume a
job's existing deadline; no deadline increase is introduced.

Verification: extractor 345 passed, zero failed, one ignored (344 preserved
plus the partial-launch regression); workspace 447 passed, zero failed, six
ignored with `cargo test --workspace --locked -j1 -- --test-threads=1`.
Workspace build and strict all-target Clippy, Rustfmt, npm format and diff checks
pass. Existing end-to-end text, PDF, DOCX, XLSX and PPTX tests run through native
dispatch, as do mixed-format JobManager and concurrent cancellation tests.
The 100 ms crash-result fragility was caused by using the whole-job deadline
while asserting parser outcomes; AppContainer provisioning consumes that same
budget. The test now keeps the 100 ms timeout check and uses the normal budget
for crash, partial-result and cancellation assertions. Production deadlines
remain unchanged.

## M4.G.5.3 independent isolation acceptance

The public `JobManager` constructors reject a missing worker outside unit-test
builds, and non-test dispatch has no in-process parser branch. In-process
dispatch remains available only to the crate's unit tests. Integration tests
exercise the worker path or assert that an absent worker fails closed.

The excluded-handle probe does not treat `DuplicateHandle` success alone as a
leak: Windows may reuse the numeric parent handle value for an unrelated child
handle. If the duplicate is signalable, the parent checks whether its actual
event became signaled; the probe fails only if the inherited object was
reachable. This avoids conflating a handle-number collision with inheritance.

Network acceptance now checks both TCP connection and UDP datagram delivery
against test-owned IPv4 loopback listeners. Positive parent controls before and
after the isolated attempt verify both endpoints are reachable; the test fails
if either receives worker traffic. No external endpoint or host network policy
is used.

Remaining release blockers include best-effort AppContainer profile deletion,
DLL loader activity before worker `main`, and absent production executable and
runtime dependency authenticity. The debug-only trust gate remains in force;
production extraction is still disabled.

Verification: extractor tests passed 346/346 with one ignored, and workspace
tests passed 448/448 with six ignored. Both used normal Rust test-thread
parallelism; Cargo build concurrency was capped at `-j 1` after an unconstrained
extractor compile hit Windows paging-file exhaustion. The workspace build,
strict all-target Clippy, Rust formatting, Prettier and diff checks pass.

The resumed AppContainer probes confirmed: TCP connect to the test-owned
loopback listener timed out at 300 ms; UDP `send_to` returned 14 bytes, but the
listener received no worker datagram. Parent TCP and UDP controls succeeded
before and after. The excluded event handle could not be duplicated (error 6),
filesystem read/write/create each failed with access denied (error 5), child
creation failed with access denied (error 5), and IPC v5 round-tripped the
synthetic request. Every probe exited normally and cleanup was confirmed.

## Step 4.B excluded-handle probe investigation

The recurring failure was reproduced in 20 serial, bounded launches before
the fix: runs 6, 8 and 10 failed because the child `DuplicateHandle` call
returned Win32 error 50 (`ERROR_NOT_SUPPORTED`), then exited with diagnostic
code 28. All three processes were reaped and cleanup was confirmed. The other
17 runs passed. This is evidence of an over-specific probe assertion; it does
not establish why the child handle value maps to an operation that returns 50.

Step 4.B initially recognized error 50 as a separate kernel-rejected result,
but counted that attempt as a passing negative. Step 4.C corrects this: error
50 is inconclusive because no object-specific signal was observed, and that
attempt cannot count as confirmed isolation. The test retries only this
inconclusive outcome up to 20 times, logs each retry and requires a definitive
negative result; all other unexpected errors fail immediately. When duplication succeeds, the child calls
`SetEvent` on the duplicate and the parent observes its own excluded event:
`ERROR_INVALID_HANDLE` from `SetEvent`, or a signaled different event with the
parent event still unsignaled, identifies a numeric alias. If the parent event
itself becomes signaled, the probe fails as unauthorized inheritance. A
positive control explicitly includes the same event in the launch handle list;
the child duplicates and signals it, and the parent must observe it signaled.
The negative probe omits it and requires the parent event to remain unsignaled.
Classifier regressions cover unavailable, kernel-rejected, non-event alias,
different-event alias, true signal and unexpected-error cases.

The Step 4.B 20-run series passed under its then-current classification. In
Step 4.C, 20 repeated bounded test invocations passed with zero inconclusive
attempts; every invocation passed its positive control, obtained the
`DuplicateHandle` error-6 negative result, and confirmed cleanup for both
launches. An inconclusive attempt cannot satisfy the test. No error-50 root
cause is claimed, and this probe does not prove handle behavior on other
Windows builds.

The test-count audit needs a correction in the historical record. The Step 4.A
launcher migration commit (`a2d7e87`) removes no `#[test]` declarations and
does not relocate tests; its launcher source move preserves the test modules.
Thus the reported decrease from 381 to 367 cannot be attributed to a removed,
relocated, consolidated or skipped test in that commit. On the current Windows
11 x64 checkout, rerunning the three affected packages with all features
produced 383 passed, zero failed and two ignored, including the two new
deterministic handle-classifier regressions. The 367 figure was not reproduced;
its origin remains unresolved until the environment and exact counting command
for that report are available.

Step 4.B verification used process-local `CARGO_BUILD_JOBS=1` and
`CARGO_INCREMENTAL=0`. The release worker suite passed 13 tests with one ignored;
strict workspace all-target Clippy, Rust formatting, and `git diff --check`
passed.

The sections below preserve earlier milestone evidence and historical state;
their statements about unchanged dispatch are superseded by G.5.2.C/G.5.3.

## Current G.5.2 standalone verification

G.5.2.B adds a private native backend to WorkerProcess, enabled for Windows
tests pending G.5.2.C dispatch review. Its process and primary thread are
OwnedHandle values; the native owner also retains the Job Object and unique
AppContainer profile. IPC endpoints are owned Read/Write + Send objects, so
neither backend exposes its process representation to the protocol code.
The native test entry point uses standard-library anonymous pipes, marks only
the child ends inheritable, and closes those local child ends after creation.
Both backends retain the existing supervisor deadline, I/O cancellation and
confirmed-cleanup checks. JobManager reservation/quarantine code is unchanged.

All five standalone probes and the native backend use the shared launcher in
`recalldesk-worker::windows::appcontainer`. It verifies trust before creation, supplies the
controlled environment, creates suspended with a two-handle allowlist and zero
capabilities, assigns the memory-limited one-process job, rechecks executable
identity and TokenIsAppContainer, then requires suspend count one on resume.
Every postcreation setup error terminates and waits; an unconfirmed wait is
reported explicitly. Windows dispatch selects the native backend; other
platforms retain the Child backend.

Native tests exercise IPC v5 through actual pipes, process status, cancellation,
endpoint closure, repeat cleanup and rejection of an untrusted executable.
Remaining limits include broader network transports, loader access on other
install layouts, profile deletion errors (currently best effort), and production
packaging authenticity. The worker's existing DLL policy executes at startup;
it does not harden loader work performed before main. Production activation
and reservation ownership under native dispatch remain G.5.2.C work.

The combined ignored diagnostic has been replaced by five independently
selectable, normally enabled tests under `isolation::appcontainer_probe`:
`appcontainer_ipc`, `appcontainer_excluded_handle`, `appcontainer_network`,
`appcontainer_child`, and `appcontainer_filesystem`. Each creates its own
zero-capability AppContainer profile, trusted debug executable launch, explicit
two-handle allowlist (read-only input and write-only output), suspended startup,
one-process/memory-limited kill-on-close Job Object, token check and resume.
The parent requires exit zero and the exact per-probe flushed transcript, then
terminates if needed and confirms process signaling with a bounded wait.
Abnormal exits, including STATUS_INVALID_HANDLE, never count as success.
Output reads are capped at 8192 bytes. No dispatch path uses this harness.

Actual independent Windows results:

| Probe           | Required and observed evidence                                                                                                                                                                                                                                                                                                                            |
| --------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| IPC             | Existing IPC v5 encoder/decoder and frame routines exchange a complete synthetic request, capped at 1024 payload bytes; byte-exact round trip, normal exit. File-backed standard handles hold the request before resume.                                                                                                                                  |
| Excluded handle | An inheritable synthetic event is omitted from the allowlist. DuplicateHandle in the child returns ERROR_INVALID_HANDLE (6), followed by a done marker and normal exit. Parent also verifies the event remains unsignaled.                                                                                                                                |
| Filesystem      | Opening the owned secret for reading/writing and creating a new owned path each returns ERROR_ACCESS_DENIED (5). Parent confirms no new file was created.                                                                                                                                                                                                 |
| Network         | A test-owned loopback TCP listener positively accepts unrestricted control connections before and after the isolated attempt. The isolated connect times out at 300 ms and no connection is accepted. This demonstrates loopback unreachability in the tested configuration; it does not fabricate WSAEACCES or prove every network transport is blocked. |
| Child           | Spawning the same trusted synthetic executable returns ERROR_ACCESS_DENIED (5) under the one-process Job Object; child probe exits normally.                                                                                                                                                                                                              |

The previous exit-101 assertion cannot be identified precisely from its lost
transcript. Earlier reports calling it fixed were too strong: replacing asserts
with numeric exits only changed diagnostics. The new independent IPC and child
probes pass; their assertions can no longer be confused with the excluded-handle
exception. SetEvent/GetHandleInformation on the excluded value previously caused
STATUS_INVALID_HANDLE. DuplicateHandle supplies an ordinary error, allowing the
supervisor to reject every unrelated crash. Rust stdout flushing was required
to observe markers promptly.

The debug probe now runs the existing DLL initialization policy before entering
its mode. G.4 executable trust, native paths and controlled working directory
remain; environment additions stay local to the test harness. No ACL, loopback
exemption, firewall or global policy change is used. G.5.1's capability API,
production gate, JobManager accounting and quarantine remain unchanged.
Packaging authenticity, broader network coverage, profile cleanup reliability
and brokered source lifecycle remain production blockers. Windows
`SpawnedWorker` now uses `WorkerProcess::native_command` and the shared
AppContainer launcher. `ProcessBackend::Native` owns the native process, thread,
job and profile alongside the IPC pipes; the supervisor's deadline, cancellation,
reaping and reservation-quarantine paths operate on that owner. The earlier
concern that the launcher was not wired into dispatch is superseded. The
standalone denial probes below test the launch policy; they do not establish
production packaging authenticity or block every network transport.

Verification: all five focused tests were invoked independently and passed,
then passed concurrently. The extractor suite has 341 passed, zero failed and
one ignored synthetic helper: all 336 existing passing tests plus these five.
The obsolete combined ignored diagnostic was replaced, not counted as a pass.
Strict extractor all-target Clippy, Rustfmt, npm formatting and diff checks pass.
Local regression output is in `.desktop-review/g52-independent-tests.log`.

The following sections retain the earlier investigation history; statements
about the failing combined diagnostic describe that historical state.

## Original G.5.1 verdict (superseded)

The selected mechanism is a Windows restricted primary token created with
`OpenProcessToken`, `CreateRestrictedToken(DISABLE_MAX_PRIVILEGE | LUA_TOKEN)`
and `DuplicateTokenEx(TokenPrimary)`. Future process creation must also use
`PROC_THREAD_ATTRIBUTE_HANDLE_LIST` in a `STARTUPINFOEXW` attribute list. The
original prototype exposed this as an explicit, fail-closed capability plan in
`recalldesk_extractor::isolation`. That snapshot predates the native AppContainer
launcher and current Windows `SpawnedWorker` integration described above.

The original G.5.1 AppContainer assessment was incorrect: package identity and
signing are not prerequisites for launching an unpackaged Win32 AppContainer.
Microsoft documents `CreateProcessW` with `STARTUPINFOEXW` and
`PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`; no manually created AppContainer
token is required. Restricted tokens alone establish neither filesystem nor
network isolation.

## G.5.2 actual launch diagnostic

The installed windows-sys 0.61.2 bindings contain `SECURITY_CAPABILITIES`,
`PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` and explicit handle-list APIs.
Only the existing dependency's `Win32_Security_Isolation` feature was added.
The standalone test-only diagnostic creates a test-owned AppContainer profile
with zero optional capabilities and an inheritable synthetic event allowlist.
It calls CreateProcessW with CREATE_SUSPENDED, EXTENDED_STARTUPINFO_PRESENT,
CREATE_UNICODE_ENVIRONMENT and CREATE_NO_WINDOW, using the G.4 verified native
executable and controlled working directory/environment. Its postcreation path
assigns a kill-on-close one-process memory-limited job, rechecks image identity,
queries TokenIsAppContainer, then terminates and waits for confirmed cleanup.
It deliberately never resumes this initial diagnostic.

Actual Windows evidence: the initial derived-SID-only attempt returned error 2
(ERROR_FILE_NOT_FOUND). Creating the test-owned profile succeeded, but launch
returned error 203 (ERROR_ENVVAR_NOT_FOUND), including with SystemRoot/WINDIR
supplied by the G.4 policy. The exact required environment or other failing
launch prerequisite remains unresolved. No child was created. Profile cleanup
is attempted on scope exit; no global policy or loopback exemption is changed.

The diagnostic is explicitly ignored in normal suites because it records this
unresolved platform launch failure. Reproduce with:

```text
cargo test -p recalldesk-extractor --lib actual_suspended_appcontainer --locked -j 1 -- --ignored --nocapture
```

Filesystem/network/handle/child denial, bounded isolated IPC, resumed execution
and token verification have **not** been demonstrated. The diagnostic must
succeed and those independent probes must pass before any dispatch integration.
No unrestricted launch fallback is used. G.5.1 remains intact.

References: [Microsoft AppContainer launch](https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer)
and [process attributes](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute).

## Implemented prototype

### Resumed-worker investigation: three attempts

The input is a prewritten eight-byte synthetic frame, supplied through an
explicitly inherited read-only file handle. Output/error share a test-owned
write handle. These are files, not pipes: no pipe EOF or writer ownership wait
is involved, and request bytes exist before resume. STARTF_USESTDHANDLES points
only to handles in the allowlist. Stage bytes originally used buffered Rust
stdout; their absence did not demonstrate a loader failure.

Attempt 1 flushed each stage. ResumeThread returned previous suspend count 1;
both process and primary thread were STILL_ACTIVE (0x103) at the deadline.
The SF transcript proves entry into main and PermissionDenied on synthetic
file read, write and create. Thus the executable and startup dependencies were
accessible without any installation ACL change. Execution stalled at SetEvent
on the excluded inheritable event handle.

Attempt 2 used GetHandleInformation instead; the child exited with
STATUS_INVALID_HANDLE (0xC0000008). Attempt 3 moved this deliberate invalid-handle
operation after network/child/IPC checks; the child exited 101 (Rust panic).
The exact assertion remains unresolved. No fourth launch was attempted.
The standalone diagnostic remains explicitly ignored and fails when invoked;
network, child denial and complete IPC are not accepted as verified. No timeout
increase was used in this investigation. Process termination and reaping were
confirmed on all three paths. Dispatch remains unchanged.

Restored the missing failed_launch_reaps_owned_synthetic_child regression in
worker.rs, which launches only the existing ignored synthetic helper and checks
that kill_failed_spawn confirms reaping. No existing tests were disabled.

### Error 203 follow-up: three diagnostic attempts

The Unicode block was inspected: sorted Command environment entries, NUL after
each entry, final extra NUL, and CREATE_UNICODE_ENVIRONMENT were already present.
The executable and working directory passed G.4 validation. The profile was
successfully created before launch.

1. Added only SystemDrive, USERPROFILE and LOCALAPPDATA from the documented
   CreateEnvironmentBlock API with bInherit=FALSE and the current user's query
   token. Existing SystemRoot/WINDIR remain supplied by G.4. Suspended launch,
   TokenIsAppContainer verification, Job Object assignment and confirmed
   termination all passed. This identifies the allowlist group that resolves
   error 203 on this machine, not which single variable is indispensable.
2. Resumed a debug-only synthetic probe with explicitly inherited input/output
   file handles, an excluded inheritable event, a local loopback listener and
   test-owned secret/create targets. The process reached the three-second
   deadline; cleanup was confirmed.
3. Added fixed stage bytes before and between denial operations and used a
   five-second deadline. No stage bytes arrived before timeout. Startup or
   standard-I/O initialization remains unresolved; there is no evidence of
   successful filesystem/network/handle/child denial or completed IPC.

Investigation stopped at the requested three attempts. The diagnostic remains
explicitly ignored and fails when invoked, with no existing tests disabled.
Dispatch and G.4 environment policy are unchanged. The new environment values
are not logged and unrelated parent variables are never copied to the child.

The previously reported 336 extractor count was incorrect: the checkpoint
e756235 has no failed_launch_reaps_owned_synthetic_child test in worker.rs,
although that test was present in the earlier session's 333-test report.
G.5.1 added three tests to the actual 332-test checkpoint, yielding 335.
The new explicitly ignored diagnostic adds one ignored entry, not a passing test.

[CreateEnvironmentBlock contract](https://learn.microsoft.com/en-us/windows/win32/api/userenv/nf-userenv-createenvironmentblock).

`IsolationPlan::restricted_token` rejects an empty inherited-handle list and,
on Windows, creates and closes a real restricted primary token. Failure returns
`TokenCreationFailed`; there is no unrestricted fallback. On non-Windows it
returns `UnsupportedPlatform`. The planned handle list is explicit and counted;
the current worker launch remains unchanged so G.5.1 cannot alter IPC v5,
resource accounting, Job Objects or parser behavior.

The process-creation integration must be performed in G.5.2 with
`STARTUPINFOEXW`, `InitializeProcThreadAttributeList`,
`UpdateProcThreadAttribute(PROC_THREAD_ATTRIBUTE_HANDLE_LIST)` and
`CreateProcessW`/`CreateProcessAsUserW` using the restricted primary token.
Only the three IPC pipe handles may be inherited, and the attribute-list call
must fail closed. Job Object assignment must still happen before request bytes.

## Evidence and limits

The focused tests prove empty allowlists fail closed and that non-Windows builds
do not claim isolation. Windows runs additionally invoke the actual token APIs
and verify the explicit mechanism and handle count. Filesystem, network and
child-process denial cannot honestly be claimed by this standalone capability
probe: no isolated process is launched yet. Job Objects continue to provide
process-tree/resource containment only. No external endpoint, user file, global
ACL, firewall rule or system security setting is touched.

G.5.2 must launch a synthetic probe under the token and handle list, then verify:

- reads, writes and creates in test-owned denied directories fail;
- the worker cannot use an unlisted inherited handle;
- a loopback/listen or connect operation is denied by the chosen policy;
- child-process creation is denied by token/job policy;
- bounded IPC completes and confirmed cleanup releases the reservation.

Those checks require test-owned ACLs and a documented network policy. Until that
work lands, production extraction remains disabled and this prototype is not a
sandbox claim.

## Step 5 shared worker supervision

Process ownership and bounded pipe supervision now live in
`recalldesk-worker::supervisor::OwnedWorker`. Windows launch continues through
the verified suspended AppContainer launcher, explicit inherited-handle list,
token checks and Job Object assignment before resume. The shared API exposes
bounded bytes and a protocol adapter; extraction framing, response validation,
scheduling and resource accounting remain outside it. IPC v5 is unchanged.

The owner terminates the worker, closes owned pipe ends, cancels blocked
synchronous I/O on Windows, joins transport threads and waits within the
existing cleanup bound. Confirmed process reaping and I/O completion return a
reaped outcome. If cleanup cannot be confirmed, the extractor's existing
cleanup-failure path preserves reservation quarantine. `Drop` attempts cleanup
as a final backstop; callers still explicitly collect cleanup evidence.

On Windows 11 x64, the five isolation probes passed serially, including the
allowlisted event positive control and omitted-event negative control. The
excluded-handle attempt observed `DuplicateHandle` error 6 (`CandidateUnavailable`)
with the parent event unsignaled. This records that the event was not accessed
in that run; it does not identify why the excluded numeric value was
unavailable. Error 50 remains inconclusive, is never accepted as a confirmed
negative, and its Windows cause remains unverified. No broader handle or
filesystem/network sandbox claim follows from this probe.

A bounded blocked-pipe lifecycle regression also passed: the shared exchange
timed out, cleanup canceled I/O, and the process was reaped. Existing actual
worker crash, timeout, cancellation, malformed IPC, Job Object and reservation
quarantine tests passed after migration. Standalone release tests continue to
deny release worker construction. Inference integration and production
activation remain out of scope.

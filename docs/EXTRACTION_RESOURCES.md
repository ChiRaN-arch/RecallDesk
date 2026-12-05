# Aggregate extraction resource reservations

The M4.G.1 foundation implemented a standalone, thread-safe reservation ledger in
`recalldesk-extractor::resources`. M4.G.2 now connects the ledger to JobManager admission,
queue dispatch, worker lifecycle and shared result ownership. The G.1 audit and
acceptance below are historical context; the following section describes current
behavior. IPC remains version 5 and all extraction remains synthetic-only.

## M4.G.3 adaptive worker dispatch

The default remains **Fixed** for compatibility and predictable synthetic tests.
Fixed honors ResourceBudget.max_concurrent_jobs and aggregate admission without
querying system signals. Native callers opt into Adaptive with
JobManager::with_scheduling, passing SchedulingConfig, an ObservationProvider and
a SchedulingClock. Existing constructors delegate to Fixed. Injected providers
and clocks are trusted native interfaces, must return promptly without panicking
or reentering scheduling, and have no frontend, persistence or telemetry surface.

Observation<T> distinguishes Known, Unavailable and Failed for available/total
physical bytes, CPU percent, available logical processors, AC/battery source and
battery saver. SystemObservationProvider uses existing windows-sys APIs:
GlobalMemoryStatusEx, GetSystemTimes deltas and GetSystemPowerStatus, plus Rust's
available_parallelism. Only two existing Windows feature flags were enabled;
no dependency or lockfile change was needed.

- [Physical-memory API](https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/ns-sysinfoapi-memorystatusex)
  reports system-wide physical capacity/availability, not process memory.
- [CPU times](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-getsystemtimes)
  include idle within kernel time: utilization is (delta kernel + delta user -
  delta idle) / (delta kernel + delta user). The first or zero-delta sample is
  Unavailable; failed calls reset the baseline. Multi-processor-group machines
  report CPU Unavailable, rather than mislabel a group-local sample system-wide.
- [Power status](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-system_power_status)
  distinguishes unknown AC values and uses SystemStatusFlag for battery saver.
  No battery percentage estimate or modern energy-saver equivalence is inferred.
- On other platforms only logical processor availability is implemented; memory,
  CPU and power remain Unavailable. No values are fabricated. Rust processor
  availability is a useful concurrency hint, not a topology/affinity guarantee.

The explicit configurable default policy is:

| Signal                                          | Dispatch cap        | Recovery requirement                        |
| ----------------------------------------------- | ------------------- | ------------------------------------------- |
| Available physical memory below 512 MiB         | Zero                | At least 2 GiB                              |
| Available memory below 1 GiB                    | One                 | At least 2 GiB                              |
| CPU at least 98 percent                         | Zero                | At most 65 percent                          |
| CPU at least 85 percent                         | One                 | At most 65 percent                          |
| Battery source or active battery saver          | One                 | Known AC and saver off                      |
| Missing, failed or invalid required observation | At most one         | All required observations valid and healthy |
| Available logical processors                    | At most that number | Always bounded by configured maximum        |

Adaptive starts at one. Observations are cached for one second by default.
Downward adjustments apply immediately when sampled; upward adjustments require
10 uninterrupted healthy seconds, increase only one slot per interval, and reset
on marginal/unavailable observations. Recovery thresholds provide hysteresis;
CPU 75 percent or memory between 1 and 2 GiB cannot trigger upward recovery.
A paused zero target remains paused until healthy recovery, including when
observations become unavailable. Durations and thresholds are validated:
observation interval 100 ms to 60 s, recovery interval at least the observation
interval and at most 300 s, strictly ordered memory/CPU thresholds, CPU at most
100 percent. A monotonic clock supplies time; deterministic tests inject one.
No worker is terminated merely because a target falls below active count.

The target is a permission ceiling, not a promised worker count. Every dispatch
still requires atomic ledger replacement; per-job limits, containment, result
ownership and cleanup quarantine are unchanged. At configured defaults, the
actual formula is Q + 3R + 24 staging bytes and 3R + S*sizeof(TextSegment) + 4096
output bytes. With Q=4 MiB and R=32 MiB, one active job reserves 100 MiB+24 staging
and over 96 MiB output. **Two default jobs cannot fit either the 160 MiB staging
cap or 128 MiB output cap**, even though the worker category allows two 256 MiB
workers. The controlled test observes exactly one active and one queued with a
healthy adaptive target of two. No aggregate defaults were increased.

With configured Q=R=1 MiB and S=128, staging is 4 MiB+24 and output is roughly
3 MiB plus segment storage, so two jobs can fit. A gated synthetic parser test
observes two active jobs, then lowers target to zero while both finish normally.
WorkerAllowance is zero in that in-process fixture; separate existing subprocess
suites still verify contained execution and lifecycle behavior.

Sampling runs outside the manager state lock, serialized under the scheduler's
own mutex. Manager state then linearizes active-count checks and ledger admission.
No provider callback runs under state, handles or ledger locks. Diagnostics sample
before locking state and are bounded point-in-time observations, not a joint
transaction across OS samples, policy and ledger. Lock ordering remains state to
handles/ledger; scheduler sampling never acquires state. Trusted injectable
providers must not reenter the scheduler while holding its sampling mutex.

The existing bounded dispatcher/job threads recheck pressure using the condition
variable's 100 ms fallback; actual observations remain capped at once per sample
interval. There is no additional monitor thread. Recovery therefore resumes queued
work without requiring new submissions. Queued cancellation and shutdown notify
the same waiters; empty queues exit rather than retain idle monitor threads.
Permanently impossible plans still fail before acceptance. New submissions now
respect a nonempty FIFO queue instead of bypassing it. This improves ordering but
does not promise fairness among concurrent submitters, a maximum queue latency,
or progress while pressure or caller-held results remain indefinitely restrictive.

scheduling_snapshot() reports configured maximum, current policy target, active
count, mode, typed restriction and bounded observation availability. Aggregate
restriction and shutdown can override the policy reason. A snapshot may briefly
lag a subsequent admission or sample. No job IDs, filenames, paths or extracted
content are present. System physical/CPU observations, conservative managed
reservation amounts and process-memory observations are distinct. G.3 did not
collect process memory; G.6 adds a bounded Windows worker sample below. No hard
RAM ceiling is claimed.

Seventeen new regressions cover fixed compatibility, healthy ramp/max enforcement,
low/critical memory and CPU, pause/recovery, unavailable/failed/invalid signals,
power, sample throttling, hysteresis, invalid configuration, non-destructive Windows
observation, actual contained-worker adaptive recovery, paused queue recovery/accounting, paused cancel/shutdown, default
ledger precedence, smaller-job concurrency and target reduction with active jobs.
No synthetic pressure is generated on the real machine. Tests use injected
observations, a manual clock, controlled gates and completion notifications.

Remaining production gates include parent allocation amplification, explicit
cleanup recovery (process-lifetime quarantine remains unchanged), service-wide
boundaries across managers, release executable trust, filesystem/network isolation,
fuzzing and personal-source/privacy/storage provisioning. This milestone does not
implement those separate projects or enable personal extraction, automatic
indexing, frontend settings, persistence, M5, GPU or inference scheduling.

## M4.G.2 manager integration

`JobManager::new` uses the unchanged G.1 defaults.
`with_resource_limits(budget, registry, worker_executable, limits)` validates an
explicit configuration. Each manager owns one ledger; manager clones share it.
Separately constructed managers have independent boundaries, not a whole-app
ceiling. `resource_snapshot()` exposes bounded native diagnostics.
`submit()` now returns typed `AdmissionError::Resource(ResourceError)` or
`AdmissionError::Invalid(&'static str)`.

Admission counts the incoming Vec byte capacity plus optional filename String
capacity, using checked arithmetic. Caller allocations already made before
submission are outside direct manager allocation control. Before preflight
serialization, reserve that input in QueuedInput, 1,024 bytes for terminal output,
and the maximum configured request frame (payload plus eight bytes) in IpcStaging.
Do not shrink incoming vectors: charge their observable capacity. Drop preflight
staging after bounded borrowed serialization. No accepted job or worker exists on
rejection. Count limits continue to apply.

Let Q be the configured IPC request payload cap, R the response cap, S the segment
cap, and T the native TextSegment representation size. The active vector uses:

- ActiveInput: observed input/name capacities.
- WorkerMemory: configured worker commit allowance when subprocesses are used;
  zero for trusted in-process parsers.
- IpcStaging: Q + 3R + 24 bytes, covering request/response/validation-frame
  overlap plus an R-sized decoding/validation scratch estimate.
- RetainedResults: 3R + S*T + 4,096 bytes, reserved before execution for decoded
  output and nested allocations. This is a conservative policy estimate, not a
  proven allocator upper bound for arbitrary malformed JSON or native libraries.

All operations are checked. Plans individually exceeding a category or total
ceiling are rejected before job acceptance. Temporary capacity pressure leaves
the request and queued reservation intact without spawning a worker. Dispatch
atomically replaces that reservation with the active vector. Result capacity is
reserved before extraction, avoiding a worker waiting for publication capacity.
A bounded dispatcher waits on a condition variable when only caller-held outputs
prevent progress; it does not require another submission to resume. Notifications
accompany result release, cancellation, submission and shutdown. A 100 ms fallback
wait handles notifications racing the predicate check, without a busy spin.
Existing worker/thread count bounds and FIFO queue order remain.

The defaults permit the existing representative contained TXT/source, PDF, DOCX,
XLSX and PPTX tests. At R=32 MiB and Q=4 MiB the staging estimate is 100 MiB plus
24 bytes; output is 96 MiB plus segment storage and 4 KiB, below the 128 MiB cap.
The 512 MiB worker category covers two default worker allowances, but other
category/total limits can reduce effective concurrency. Custom per-job ceilings
can require explicit larger aggregate configuration; defaults are unchanged.

After validation, retained sizing checks actual Vec capacities times native
item sizes, every text/name/identity/warning/error String capacity, metadata,
associations and nested ancestry Vec capacities, plus the fixed result owner and
shared-owner overhead allowance. Oversized output is discarded and replaced with
a content-free ResourceLimitExceeded result. Input is dropped before releasing
its charge; confirmed worker/frame cleanup precedes their removal. The retained
charge is reduced to the observed representation estimate (minimum 1,024 bytes).
All allocator rounding, fragmentation and shared control costs remain estimates.

`status().result` and `take_result()` now expose `Arc<ManagedResult>`.
`ManagedResult` provides immutable Deref access to ExtractionResult, compatible
with ValidatedContent. Status clones only shared ownership, not document text.
This preserves content-bearing status compatibility rather than introducing a
separate metadata-only status DTO. Removing a record releases its logical slot,
while the shared reservation survives in every live returned/status handle. There
is no mutable accessor or ownership-unwrapping API. Explicit caller clones of the
borrowed ExtractionResult or copied text are outside managed accounting.
The result payload is destroyed before the last handle releases its token.

Lock nesting is manager state, then thread handles where needed, then ledger for
short accounting operations; preflight ledger calls release their mutex before
acquiring manager state. No ledger lock spans serialization, parsing, process
operations, joins or condition-variable waits. Result destruction uses the ledger
and notification only, never the state mutex. Condition waits release state.

Queued cancellation/shutdown drops input before reducing its reservation to a
terminal record. Active cancellation only signals the token. Active reservations
survive until execution and cleanup return. Startup/assignment failure checks
whether its child was reaped; unconfirmed cleanup is distinguished by native
IpcError::CleanupUnconfirmed. Normal failed startup with no surviving child releases
worker charges at publication. Worker panics conservatively trigger fail-closed
cleanup handling. WorkerCleanupFailed stops dispatch/admission, cancels queued
work and deliberately forgets the entire active reservation. This quarantines
charges indefinitely, including after manager destruction; it does not claim
resource reclamation or implement a retry/recovery owner. A future lifecycle milestone should replace this
conservative process-lifetime quarantine with an explicitly supervised recovery
owner before production use. OS failure is not reproducible deterministically;
the regression injects the cleanup-failure outcome using a synthetic parser.

New tests exercise exact capacity admission, preflight rejection, impossible
plans, temporary pressure and resumption, idle-dispatch progress, queued/active
cancellation, concurrent submitters, caller-held shared results, repeated cycles,
startup failure, oversized spare result capacity and cleanup quarantine. Existing
actual contained-worker suites continue to exercise all five families, IPC,
cancellation, deadlines, crash and malformed-response paths. They do not prove
that the scratch multiplier bounds every allocator path.

Remaining production reviews include parent decoding/validation amplification, in-process parser
allocation behavior, global service ownership across separately created managers,
status DTO design, cleanup recovery, starvation/fairness under sustained
submission, and release hardening. This work supplies managed reservation
admission, not a hard RAM ceiling, hardware adaptation, executable trust or a
filesystem/network sandbox. Production/personal extraction, frontend APIs,
automatic indexing and persistence remain disabled.

Reservation counters are conservative policy amounts supplied by native Rust
callers. They are not allocator measurements, resident memory measurements, a
hard process-wide RAM ceiling, telemetry or a frontend API. Multiple independent
ledgers do not create one application-wide boundary: G.2 must share one ledger
across all managed extraction ownership, including concurrent submitters.

## Existing ownership paths inspected

| Source and operation                                 | Ownership begins, moves and ends                                                                                                                                                                                                             | Existing bound and remaining gap                                                                                                                                                                                                                                       |
| ---------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `recalldesk-database/src/resource_budget.rs`         | `ResourceBudget` is configuration, with no allocated-memory owner or aggregate counters.                                                                                                                                                     | Validates per-job input/output, IPC, parser-work, queue/concurrency/retention counts, deadline and worker commit limits. Individual limits are not an application-wide memory ceiling.                                                                                 |
| `authorized_read.rs::Database::read_authorized_file` | Authorized read-only file bytes grow in a `Vec`; the returned bytes belong to the caller. This is not connected to extraction.                                                                                                               | Existing database-owned authorization, size and cancellation checks remain authoritative. Reserving only after this future read would miss its allocation lifetime.                                                                                                    |
| `job.rs::JobManager::submit`                         | Takes an already allocated request by value, serializes a borrowed request into a temporary frame before locking manager state, drops the frame, trims byte/name capacity, assigns an ID and moves the request to the queue or a job thread. | Input and actual serialized expansion checks precede count admission. Concurrent submissions allocate preflight frames outside the bounded queue/concurrency state. `shrink_to_fit` is an allocator request, not proof that capacity equals length.                    |
| `JobState` admission and queue                       | One state mutex guards job records, queue, active cancellation tokens, ID assignment and shutdown. Every accepted job reserves a logical terminal slot.                                                                                      | Queue defaults to 16, concurrency to 2, outstanding records to 32. Moved queued bytes are not cloned; aggregate byte admission is absent. Thread-spawn failure removes its job/token; a still-stopping thread can temporarily reject admission.                        |
| `run_jobs` dispatch                                  | The thread owns its current request while the manager owns its cancellation token. It reuses the thread for a queued request under the state lock.                                                                                           | Request survives extraction and parent validation; replacement with the next request or thread exit drops it. The next job cannot inherit an unrelated request. Panics are caught around execution, but trusted uncooperative callbacks can outlive shutdown.          |
| `worker.rs::SpawnedWorker`                           | Owns child/process containment, stdin/stdout, then two I/O thread handles. A writer thread owns the request frame; a reader owns a response frame, then moves it through a one-slot channel to the supervisor.                               | One worker per job. Cancellation/deadline is supervised outside blocked I/O. The worker reservation must cover process startup through confirmed process reaping and I/O completion.                                                                                   |
| `ipc.rs` serialization and decoding                  | Borrowed envelopes avoid payload cloning. A capped writer owns a growing frame. A checked header precedes response allocation. Parent Serde decoding allocates owned strings/vectors while the raw frame still exists.                       | Payload caps exclude the 8-byte frame header. JSON expansion, decoded capacities and allocator overhead differ from logical text length. The capped writer bounds requested logical buffer growth; the allocator can round actual capacity.                            |
| Parent `validate_result` and format validators       | Supervisor owns the decoded result, temporary validation trees/strings and a fresh response serialization buffer. `run_jobs` validates again before publication. `ValidatedContent::validate` can repeat validation later.                   | Frame, segment/text and format-specific representation/work bounds remain, but validation scratch and decoded heap size have no precise aggregate memory accounting.                                                                                                   |
| Result publication and retention                     | Under the state lock the active token is removed and the result moves into `JobRecord.status.result`. Input remains on the job thread until its next request assignment/exit.                                                                | Slot count bounds records, not decoded result bytes. Failed/cancelled results also occupy slots. Publication must cover input/result overlap.                                                                                                                          |
| `status` and `take_result`                           | `status()` clones the entire status/result into caller ownership. `take_result()` moves the terminal result out, removes the record and releases its logical slot.                                                                           | Both can leave live caller-owned results. `take_result` does not free the moved result's memory. Repeated caller clones are outside the manager's current count limit.                                                                                                 |
| Queued and active cancellation                       | Queued cancellation removes/drops input and installs a terminal cancellation result. Active cancellation sets a flag; execution still owns resources until cleanup/publication.                                                              | Requesting cancellation is not worker cleanup. The manager serializes cancellation/publication under the state lock.                                                                                                                                                   |
| Worker cleanup                                       | `send_request` always calls bounded shutdown: terminate owned job/child, poll reaping, cancel Windows synchronous pipe I/O and join finished I/O threads for up to 250 ms. `Drop` retries bounded cleanup.                                   | `WorkerCleanupFailed` stops manager admission/dispatch and cancels work. A bounded wait can end without proof of process/thread reclamation; dropped unfinished handles detach. A future reservation cannot be released merely because the worker wrapper was dropped. |
| Manager shutdown/last owner drop                     | Closes admission, drains queued inputs into cancellation results, requests active cancellation and joins only finished job threads for up to one second. Active threads retain internal state.                                               | Retained results and uncooperative active state can survive shutdown. No safe forced termination of arbitrary Rust callbacks is assumed.                                                                                                                               |

The supported synthetic extraction families remain TXT/source, PDF, DOCX, XLSX
and PPTX. No personal-source extraction or automatic indexing is enabled.

## Contracts, categories and units

All quantities use `ResourceBytes(u64)`; one MiB is 1,048,576 bytes.
`ResourceAmounts` is a fixed five-category vector, constructed with `ZERO.with`
and read with `get`. `total()` checks its sum; callers cannot supply an
inconsistent sixth total counter. `AggregateResourceLimits` holds the category
ceilings and a separate, simultaneously enforced managed-total ceiling.

| Category          | Intended G.2 managed ownership                                                                          | Default |
| ----------------- | ------------------------------------------------------------------------------------------------------- | ------: |
| `QueuedInput`     | Parent request bytes/name capacity while queued                                                         |  64 MiB |
| `ActiveInput`     | Parent request bytes/name capacity from dispatch through final request drop                             | 128 MiB |
| `WorkerMemory`    | Conservative reservation of each live worker's configured committed-memory allowance                    | 512 MiB |
| `IpcStaging`      | Parent preflight/request/response frames and explicitly budgeted decoding/validation scratch            | 160 MiB |
| `RetainedResults` | Parent decoded output, beginning before publication, retained under the chosen result accounting policy | 128 MiB |
| Managed total     | Checked sum of all five current category reservations                                                   | 768 MiB |

Each ceiling is independently configurable. Limits must be nonzero, every
category must fit within the total, the sum of category ceilings must fit `u64`,
and the total cannot exceed that sum. These rules reject contradictory or
unrepresentable configurations before creating a ledger. Zero-sized individual
reservations are allowed. Smaller total caps intentionally prevent simultaneous
category peaks; callers are not promised that every category can reach its cap
at once. Category availability and total availability are separate constraints.
There is no hardware detection, platform-memory query or adaptive scheduling.

The defaults are fixed policy choices for ordinary Windows laptops, rather than
an assertion of available RAM. They reduce the eventual retained-output policy
from a potential 32 response frames of 32 MiB each to a smaller 128 MiB category.
The worker allowance covers two default 256 MiB workers; active input covers two
default 64 MiB input allowances. Queue bytes are limited independently of the
16-slot count. IPC has room for two jobs' 4 MiB request, 32 MiB response and
32 MiB validation serialization buffers (136 MiB plus headers), with 24 MiB of
policy headroom. That headroom is not a proven bound on Serde/validator scratch.
The 768 MiB total is deliberately tighter than the 992 MiB sum of category caps;
backpressure can occur before configured concurrency is reached. Two jobs at
every conservative per-job maximum need not fit simultaneously.

These amounts are not preallocations. No physical memory is acquired by making
a reservation. Conversely an allocation without a reservation is not stopped by
this ledger. G.1 does not certify a safe decoded-result multiplier or activate
these limits in production. More permissive existing `ResourceBudget` values do
not automatically resize them; G.2 must validate its concrete per-job reservation
plan against the chosen aggregate caps and reject jobs that cannot fit.

The existing database `ResourceBudget` remains the sole per-job parser/IPC/OS
contract. This module does not reproduce parser limits, change that shared
contract or alter its validation. G.2 should derive worker and frame allowances
from that validated budget, including `ipc::FRAME_HEADER_BYTES`, with checked
conversion, multiplication and addition rather than hard-coded per-job values.

## Reservation API and lifecycle

- `ResourceLedger::new(limits)` validates configuration; clones share one ledger.
- `reserve(amounts)` atomically admits all categories and the managed sum, returning
  a unique `ResourceReservation`, or a typed `ResourceError` without any charge.
- `ResourceReservation::replace(next)` atomically subtracts this token's old
  vector and adds its replacement. It supports growth, shrinkage and category
  transfers, including exact-total-cap queued-to-active movement. Failure leaves
  the token, current counters and high-water marks unchanged.
- Move the token with the resource owner to transfer ownership without changing
  accounting. The token is not cloneable and has no manual release operation.
  `Drop` releases its latest amounts once; replacing with zero then dropping is
  safe. Other outstanding owners' charges remain intact.
- `snapshot()` returns a fixed-size, content-free `ResourceSnapshot` with limits,
  current/available category and total amounts, category/total high-water marks,
  a saturating rejected-operation count, the last typed error and unavailable flag.

For example, native Rust callers can reserve synthetic accounting amounts:

```rust
use recalldesk_extractor::resources::{
    AggregateResourceLimits, ResourceAmounts, ResourceBytes, ResourceCategory,
    ResourceLedger,
};

let ledger = ResourceLedger::new(AggregateResourceLimits::default())?;
let mut reservation = ledger.reserve(
    ResourceAmounts::ZERO.with(ResourceCategory::QueuedInput, ResourceBytes(1024)),
)?;
reservation.replace(
    ResourceAmounts::ZERO.with(ResourceCategory::ActiveInput, ResourceBytes(1024)),
)?;
// Move `reservation` alongside the input. Drop only after ownership ends.
drop(reservation);
Ok::<(), recalldesk_extractor::resources::ResourceError>(())
```

Replacement changes accounting, not the actual allocation or OS process. To
allocate a result while input/frame/worker resources still exist, reserve the
overlapping vector first. Only remove old categories after the relevant owners
have relinquished them. A failed transition preserves the old valid reservation;
the caller must preserve or clean up those resources and handle rejection.
Reserving too little or releasing early is a caller integration error that this
standalone token cannot discover.

## Concurrency, failure and cancellation

One mutex linearizes admission, replacement, release and snapshots. Candidate
arithmetic and every category/total check finish before current counters change.
There are no per-category atomic updates with intermediate observable charges,
callbacks under the lock, waits for capacity, scheduler changes or fairness
guarantees. Work is bounded by five categories; no rejection history grows.
High-water values change only on successful admission/transition. Independent
category peaks need not have occurred together and must not be summed as a
measured peak. Rejected operations include failed transitions and arithmetic or
unavailable errors; only this diagnostic count saturates, never resource amounts.

All amount sums/subtractions use checked arithmetic. Private invariant failure
fails closed, preserving existing charges instead of wrapping or clearing other
owners' counters. Poisoned mutex recovery permanently marks accounting
unavailable: new admission/transitions fail, snapshots can report the condition,
and valid existing tokens can still release. Destruction does not panic during
unwinding. Safe ownership prevents double destruction; deliberately leaking a
token retains its charge conservatively. Process abort cannot run RAII cleanup.

Normal return, early error and panic unwinding release owned tokens. Cancellation
flags have no implicit effect on reservations. **Worker/process/I/O charges must
survive cancellation requests, deadlines and bounded cleanup failure until the
relevant ownership or confirmed cleanup condition is satisfied.** This requires
G.2 ownership changes, not simply a local variable around `send_request`.

## Managed boundary and allocations not precisely accounted today

Only amounts represented by live tokens in the same ledger are covered by the
accounting guarantee. G.1 creates no tokens in the extraction pipeline. Even
after integration, the guarantee will be logical/conservative reservation
admission; it is not a measured parent or whole-application memory ceiling.

Known gaps include allocator size classes, fragmentation and retained arenas;
`Vec`/`String` spare capacity; Serde decoded representation and malformed-envelope
transients; Office tree nodes, normalized strings and validation scratch;
parser/library internal allocations, decompressed intermediate data and native
allocations; thread stacks, channel/control structures, registry and ledger/token
overhead; pipes/kernel buffers, handles, executable/shared pages and OS scheduling.
Caller-supplied inputs already exist before `submit`; concurrent preflight frames
are not count-admitted. Repeated validation and arbitrary trusted in-process
callbacks also allocate. The ledger cannot precisely bound those automatically.

Logical text statistics, format-specific structural allowances, serialized-frame
length and decoded owned heap size are different quantities. A 32 MiB response
cap is not a 32 MiB result allocation cap. A caller retaining a `take_result`
return, cloning a result or collecting borrowed content owns further memory.
`ValidatedContent` borrows its original result, but initial validation allocates.
The result's original owner must keep its reservation while the borrow is used.

Windows Job Objects separately enforce each worker's configured process/job
committed-memory limit, kill-on-close and process count. These are OS limits on
the worker job, not parent RSS limits or a single Job Object across all workers.
`WorkerMemory` reserves that allowance without claiming the worker committed it.
No new filesystem/network sandbox, cross-platform containment or OS settings
change is introduced.

## Concrete M4.G.2 integration plan

1. Give the extraction service/manager one shared ledger and validate its fixed
   aggregate configuration alongside the existing `ResourceBudget`. Derive a
   conservative per-job vector using that budget. Establish explicit parent
   allocation/representation bounds before claiming the reservation covers them.
2. Account preflight staging before `submit` serialization, including concurrent
   callers, and define caller-owned input scope. Future authorized reads need
   native service reservation before buffer growth through the database-owned
   authorization boundary; never add a frontend path/byte-read command.
3. Pair each queued request with its unique token. At dispatch, under the existing
   state ordering, atomically transfer queued input to active input and reserve
   worker/staging/output overlap before spawn/allocation. Failure leaves the
   queued request/reservation intact. Define bounded rejection/backpressure
   behavior in the existing dispatcher; do not add a replacement scheduler.
4. Carry reservations into the actual worker and I/O ownership paths: writer
   frame, response reader/channel, supervisor decode and validation. Include the
   raw frame plus decoded result plus validation serialization while they overlap;
   avoid double charging the same bytes when merely moving an owner. Separate
   phase tokens can be reserved atomically as one initial vector and their
   ownership design must keep subsequent transitions atomic.
5. Provision retained-output capacity before decoding/publication using a reviewed
   capacity/representation policy; output text statistics alone are insufficient.
   After confirmed process reaping AND I/O completion, remove worker charges;
   release input/frame charges only at their actual drops. Preserve output charges
   through publication and failed/cancelled terminal records.
6. Change result retrieval ownership deliberately: either return a result owner
   carrying its reservation through caller lifetime or explicitly end the managed
   boundary at transfer and report that boundary. Prefer the former for future
   aggregate ownership guarantees. Review `status()` cloning at the same time;
   metadata-only status or separately charged clones need an explicit API choice.
7. On queued cancellation/shutdown, drop queued-input charges after input drop
   while retaining a charged terminal record. On active cancellation/panic/spawn
   or IPC failure, clean up the actual owners first. If cleanup is unresolved,
   retain charges in a service-owned cleanup quarantine beyond manager shutdown;
   fail admission closed and do not let `SpawnedWorker::Drop` or detached handles
   silently release them. An uncooperative callback keeps its token until exit.
8. Add actual manager/worker integration tests for all those paths, including
   races, caller-owned results, preflight, spawn failure and unresolved cleanup.
   Keep the existing synthetic fixtures and actual backend checks distinct from
   any future mocked frontend tests. G.1 simulated ownership tests do not prove
   those unwired integration properties.

No transfer/split framework, scheduler or result wrapper is introduced in G.1;
moving one token and atomically replacing its vector cover its tested scope.
G.2 must resolve concrete split ownership where worker and decoded result
lifetimes diverge rather than releasing the whole aggregate job token early.

## Verification and production blockers

The actual clean baseline on `feature/extraction-resource-controls` was verified
with `cargo test --workspace --locked -j 1`: 375 passed, 0 failed, 6 ignored,
including extractor 273 passed, 0 failed, 1 ignored (272 runtime tests and one
compiled usage test). Five supported families and IPC version 5 were confirmed
in source. Ignored entries are the existing fixture helpers/opt-in benchmarks.

The new resource module adds 23 focused test functions: configuration/defaults,
every category and total boundary, request/configuration/accumulation overflow,
atomic rollback, overlap and exact-cap transfers, failed replacement preservation,
RAII/move ownership, cancellation without release, early error/panic cleanup,
1,000 repeated cycles, snapshots/peaks, poisoned mutex and underflow fail-closed
behavior, diagnostic saturation, concurrent admission and competing transitions.
Barrier synchronization holds all concurrent reservations until observation;
tests use tiny synthetic resources or numeric-only large counters, never memory
exhaustion or personal files. They test the real ledger, not JobManager wiring.

Final Windows verification (2026-12-05): **M4.G.1 implemented and verified within
its standalone accounting scope**. The extractor now has 296 passed, 0 failed,
1 ignored: 295 runtime tests and one compiled usage test. Workspace total is
398 passed, 0 failed, 6 ignored: 397 runtime tests and one compiled usage test.
The 23 new runtime tests account for the entire increase over baseline.

| Command                                                               | Result                                            |
| --------------------------------------------------------------------- | ------------------------------------------------- |
| `cargo test -p recalldesk-extractor --locked -j 1`                    | 296 passed, 0 failed, 1 ignored                   |
| `cargo build -p recalldesk-extractor --locked -j 1`                   | Passed                                            |
| `cargo test --workspace --locked -j 1`                                | 398 passed, 0 failed, 6 ignored                   |
| `cargo fmt --all --check`                                             | Passed                                            |
| `cargo clippy --workspace --all-targets --locked -j 1 -- -D warnings` | Passed                                            |
| `npm run format`                                                      | Passed after formatting the new document's tables |
| `git diff --check`                                                    | Passed                                            |

No verification was skipped for resource limitations. No OS/global build
configuration changes or unrelated process termination were needed. Local logs
are ignored review artifacts in `.desktop-review/m4g1-*.log`. The shared
database resource contract, manifests, dependencies and lockfiles were unchanged.

Changed files:

| File                                                 | Change                                                                                     |
| ---------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| `crates/recalldesk-extractor/src/resources.rs`       | Typed contracts, validated defaults, shared ledger, atomic transitions, RAII and snapshots |
| `crates/recalldesk-extractor/src/resources/tests.rs` | 23 focused regression tests                                                                |
| `crates/recalldesk-extractor/src/lib.rs`             | Export the native Rust module                                                              |
| `docs/EXTRACTION_RESOURCES.md`                       | Ownership audit, contract, boundaries, verification and G.2 plan                           |
| `docs/EXTRACTION_ENGINE.md`                          | Current G.1 status and accounting boundary                                                 |
| `docs/EXTRACTION_SECURITY.md`                        | Reservation/OS distinction and lifecycle risks                                             |
| `docs/STRUCTURED_OUTPUT.md`                          | G.2 result/validation ownership requirements                                               |
| `docs/ARCHITECTURE.md`                               | Standalone ledger architecture reference                                                   |

Remaining production blockers include aggregate integration and conservative
parent decode/validation/result sizing; caller-clone ownership; unresolved-cleanup
retention; executable packaging/trust; filesystem/network isolation; dependency
audit/fuzzing; personal-source authorization/lifecycle; privacy/log/dump policy;
and private managed storage provisioning before persistence. No personal
extraction, automatic indexing, frontend APIs, persistence, M5, new dependencies
or IPC changes are enabled here.

Stopped after M4.G.1. No commit, push, merge or publication was performed.

## M4.G.2 verification (2026-12-05)

Implemented native manager admission and ownership accounting. The session's G.1
baseline was 296 extractor tests and 398 workspace tests passing (one and six
ignored respectively). All existing uncommitted G.1 changes were preserved.
The final extractor run passed 308 tests, zero failed, one ignored; the workspace
passed 410 tests, zero failed, six ignored. Both include one compiled usage test.
The 12 additional runtime tests are in job.rs.

All required checks passed: extractor tests/build, workspace tests/build (all
locked, jobs=1), cargo fmt --all --check, workspace all-target Clippy with warnings
denied, npm run format, and git diff --check. Logs are local ignored review
artifacts under .desktop-review/g2-*.log. No resource exceptions, OS changes or
unrelated process termination were needed. During implementation, compiler errors
from borrowed metadata access and a newly exhaustive IPC error match were fixed
before the final passing runs.

G.2 changes: src/job.rs (admission, dispatcher, result ownership, sizing and 12
tests); src/ipc.rs and src/worker.rs (native cleanup-confirmation error); tests/pdf.rs
and tests/text.rs (borrow metadata from shared handles); this document and
EXTRACTION_ENGINE.md, EXTRACTION_SECURITY.md, STRUCTURED_OUTPUT.md and
ARCHITECTURE.md. G.1 resources.rs, resources/tests.rs and the lib.rs module export
remain preserved. Manifests and lockfiles remain unchanged. Native error handling
adds no wire fields and leaves IPC version 5 unchanged.

Remaining limitations are explicit: scratch multipliers are policy estimates;
in-process callbacks can allocate beyond them; separate managers are separate
accounting boundaries; caller-created copies are outside accounting; status
still exposes shared content handles; quarantine retains charges for process
lifetime and has no recovery; sustained-load fairness is not guaranteed. Existing
filesystem/network sandbox, executable trust, personal-source lifecycle, privacy
and managed-storage production gates remain open. No personal extraction,
automatic indexing, frontend API, persistence or M5 work was enabled.
Stopped after G.2; no commit, push or merge was performed.

## M4.G.3 verification (2026-12-05)

Implemented and verified for native synthetic extraction. Baseline was verified
by cargo test --workspace --locked -j 1: 410 passed, zero failed, six ignored,
including 308 extractor tests and its one ignored helper. Final tests pass 325
extractor tests (324 runtime plus one compiled usage example), zero failed, one
ignored; workspace passes 427 (426 runtime plus that example), zero failed, six
ignored. Seventeen new tests account for the increase: twelve policy/observation,
four controlled manager tests and one actual contained-worker recovery test.

| Required command                                                    | Result                               |
| ------------------------------------------------------------------- | ------------------------------------ |
| cargo test -p recalldesk-extractor --locked -j 1                    | 325 passed, zero failed, one ignored |
| cargo build -p recalldesk-extractor --locked -j 1                   | Passed                               |
| cargo test --workspace --locked -j 1                                | 427 passed, zero failed, six ignored |
| cargo build --workspace --locked -j 1                               | Passed                               |
| cargo fmt --all --check                                             | Passed                               |
| cargo clippy --workspace --all-targets --locked -j 1 -- -D warnings | Passed                               |
| npm run format                                                      | Passed                               |
| git diff --check                                                    | Passed                               |

Changes specific to G.3: src/scheduling.rs, src/scheduling/tests.rs, src/job.rs,
src/lib.rs, tests/extractor.rs, the two windows-sys feature flags in Cargo.toml,
and EXTRACTION_RESOURCES.md, EXTRACTION_ENGINE.md and ARCHITECTURE.md.
All uncommitted G.1/G.2 changes were preserved. No dependencies, lockfiles or IPC
v5 fields changed. Logs are local ignored .desktop-review/g3-*.log artifacts.
A transient check ran before its test module file was written; final checks all
passed. Windows feature unification caused a broader Tauri rebuild, with no
resource exceptions or system/global configuration changes. No intentionally
high-memory/CPU workload, unrelated process termination, frontend/persistence
activation, commit, push, merge or publication occurred. Stopped after M4.G.3.

## M4.G.6 resource and concurrency stress (2026-12-05)

The stress fixtures are synthetic and bounded. Six DOCX/XLSX/PPTX jobs each
contain approximately 40 KiB of XML text, below the existing 64 KiB XML-token
limit. They use two concurrent slots, four queue slots and 2 MiB/4 MiB IPC
request/response limits. A separate saturation phase caps worker reservations
to one worker and the queue to two. Another test submits three crash, three
cancel and three deadline-expired jobs, checking that every retained result is
dropped and the ledger returns to zero. The mixed-job phase retains all six
results together, verifies the retained-results reservation remains charged,
then drops the handles and verifies complete release.

Adaptive recovery uses injected memory observations and a manual clock: one job
is queued while memory is critically low, starts after the healthy recovery
interval, and a second job submitted after the target reaches two exercises the
second contained slot. Only one job is pre-queued, so this does not measure
parallel draining of a multi-job backlog. This does not synthesize pressure on
the host. The Windows-only lifecycle test holds three synthetic workers open
for 2.5 seconds, then performs eight additional create/request/reap cycles.

One recorded Windows x64 run:

| Measurement                                   |                                    Observation |
| --------------------------------------------- | ---------------------------------------------: |
| Mixed jobs completed                          |                             6 (two per format) |
| Peak active / queued jobs                     |                                          2 / 4 |
| Aggregate reservation high-water              |                              594,478,070 bytes |
| Worker-memory reservation high-water          |                    536,870,912 bytes (512 MiB) |
| Mixed-job elapsed / throughput                |                         1,975 ms / 3.04 jobs/s |
| Mixed-job latency p50 / p95                   |                            1,833 ms / 1,945 ms |
| Worker lifecycle                              | 11 profiles/workers created; 8 repeated cycles |
| Lifecycle throughput / latency p50 / p95      |                 10.87 cycles/s / 86 ms / 96 ms |
| Sampled peak worker count                     |                                              3 |
| Sampled aggregate working set / private bytes |                   13,619,200 / 2,428,928 bytes |

Reservation high-water values are conservative ledger estimates; the worker
memory category is not measured allocation or an OS-enforced RAM limit. Process
memory values are separate instantaneous `Get-Process` working-set and
`PrivateMemorySize64` samples of named worker processes, summed at each 25 ms
poll. They cover the held-worker lifecycle phase only, are not a guaranteed
peak, and do not measure parent or whole-application memory.

Reproduce the Rust measurements with:

```powershell
$env:CARGO_INCREMENTAL = '0'
cargo test -p recalldesk-extractor --test office_integration g6_isolated_mixed_format_stress_measures_reservations_and_backpressure --locked -j 1 -- --nocapture
cargo test -p recalldesk-extractor --test office_integration g6_worker_creation_cleanup_stress_holds_workers_for_memory_sampling --locked -j 1 -- --nocapture
cargo test -p recalldesk-extractor --test extractor adaptive_pressure_stress_dispatches_two_contained_workers --locked -j 1 -- --nocapture
cargo test -p recalldesk-extractor --test extractor repeated_isolated_crash_timeout_and_cancel_release_reservations --locked -j 1 -- --nocapture
```

For the memory observation, start this PowerShell sampler in one terminal and
run the lifecycle command above in another. It samples only the synthetic worker
executable; the test prints its held PIDs and leaves them alive for 2.5 seconds.

```powershell
$peakWorkers = 0
$peakWorking = [int64]0
$peakPrivate = [int64]0
$until = (Get-Date).AddSeconds(90)
while ((Get-Date) -lt $until) {
    $workers = @(Get-Process -Name 'recalldesk-extractor-worker' -ErrorAction SilentlyContinue)
    if ($workers.Count -gt 0) {
        $peakWorkers = [Math]::Max($peakWorkers, $workers.Count)
        $peakWorking = [Math]::Max($peakWorking, [int64](($workers | Measure-Object WorkingSet64 -Sum).Sum))
        $peakPrivate = [Math]::Max($peakPrivate, [int64](($workers | Measure-Object PrivateMemorySize64 -Sum).Sum))
    }
    Start-Sleep -Milliseconds 25
}
"peak_workers=$peakWorkers aggregate_working_set_bytes=$peakWorking aggregate_private_bytes=$peakPrivate"
```

The observed performance is a single local run, not a benchmark guarantee.
Memory samples and timings vary by host and build state. No production
extraction or persistence was activated, no dependency or production deadline
changed, and no user-selected files or roots were accessed.

Verification used normal Rust test-thread parallelism. Process-local low-memory
settings were applied to Cargo commands: `CARGO_INCREMENTAL=0`,
`CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_PROFILE_DEV_DEBUG=0`, and
`CARGO_PROFILE_{TEST,DEV}_CODEGEN_UNITS=1`; no repository or global build
configuration was changed.

| Validation                                                                                 | Result                          |
| ------------------------------------------------------------------------------------------ | ------------------------------- |
| `cargo test -p recalldesk-extractor --locked -j 1`                                         | 349 passed, 0 failed, 1 ignored |
| `cargo test --workspace --exclude recalldesk --locked -j 1`                                | 451 passed, 0 failed, 6 ignored |
| `cargo build -p recalldesk-extractor --locked -j 1`                                        | Passed                          |
| `cargo build --workspace --exclude recalldesk --locked -j 1`                               | Passed                          |
| `cargo clippy --workspace --exclude recalldesk --all-targets --locked -j 1 -- -D warnings` | Passed                          |
| `cargo fmt --all -- --check`                                                               | Passed                          |
| `npm run format`                                                                           | Passed                          |
| `git diff --check`                                                                         | Passed                          |

Full `cargo test --workspace`, `cargo build --workspace` and strict
`cargo clippy --workspace --all-targets` were attempted with the same
process-local low-memory settings but stopped before reaching project tests or
linting: rustc could not allocate memory while compiling the desktop
`windows`/`windows-sys` dependencies. No global memory, paging-file or policy
settings were changed. The non-desktop workspace members and extractor package
completed their tests, builds and strict Clippy checks.

## M4.G.7 final resource-control acceptance (2026-12-05)

### Review and confirmed fixes

The G.1-G.6 review confirms the implemented contracts within their documented
scope:

- The shared manager ledger uses checked aggregate/category accounting and
  unique RAII reservation ownership. Queued-to-active transitions are atomic;
  retained results keep their charge through shared handles. Active cancellation
  does not release charges, and unresolved worker cleanup keeps its reservation
  quarantined for process lifetime.
- Adaptive observations only set a concurrency ceiling. The bounded FIFO queue,
  active worker limit, aggregate reservations and retained-result backpressure
  remain authoritative; target reductions do not terminate active jobs.
- Windows synthetic dispatch uses the native AppContainer launcher, a zero-
  capability token, explicit standard-handle allowlist, Job Object assignment
  and trust recheck before resume or document bytes. Setup errors fail closed;
  there is no unrestricted launch fallback. The debug-only executable trust
  policy still blocks release extraction.
- Worker deadlines and cancellation are supervised outside blocking IPC. The
  supervisor terminates workers, cancels blocked I/O and waits for confirmed
  cleanup before releasing charges. Cleanup uncertainty fails closed and
  quarantines the charge. The quarantine has no recovery mechanism.
- G.6 measurements distinguish conservative reservation estimates from sampled
  worker working set/private bytes. The sample is instantaneous, covers only
  named synthetic workers in the lifecycle phase, and is not a parent or
  application memory ceiling or benchmark guarantee.

One confirmed defect was fixed: when cleanup was unresolved and ledger
accounting had independently become unavailable, `run_jobs` leaked the owned
reservation as intended but attempted to reserve a zero-sized replacement
before publishing the terminal failure. That admission correctly failed closed,
but left the job permanently Running without a result. The worker now publishes
the cleanup failure while retaining the leaked reservation and keeping future
admission closed. A poison-injection regression verifies both terminal
publication and charge retention.

Added adaptive backlog coverage starts two jobs under a recovered target of two,
queues four more in FIFO order, rejects work beyond the configured bound, and
verifies that all six jobs complete and all result reservations release. This
fills G.6's prior gap: the existing stress test measured four queued jobs, but
adaptive recovery only exercised a single pre-queued job.

The G.4 trust prose was updated to reflect G.5.2.C: Windows dispatch now uses
`PROC_THREAD_ATTRIBUTE_HANDLE_LIST` for its three standard handles and adds
only the documented user-profile environment variables to the clean launch
environment.

### Final verification and verdict

With normal Rust test-thread parallelism and the process-local low-memory
overrides recorded above:

| Validation                                                        |                          Result |
| ----------------------------------------------------------------- | ------------------------------: |
| `cargo test -p recalldesk-extractor --locked -j 1`                | 351 passed, 0 failed, 1 ignored |
| `cargo test --workspace --exclude recalldesk --locked -j 1`       | 453 passed, 0 failed, 6 ignored |
| Extractor build and non-desktop workspace build (`--locked -j 1`) |                          Passed |
| Strict non-desktop workspace Clippy, all targets, warnings denied |                          Passed |
| `cargo fmt --all -- --check`                                      |                          Passed |
| `npm run format`                                                  |                          Passed |
| `git diff --check`                                                |                          Passed |

**Verdict: accepted for extractor and non-desktop synthetic resource-control
scope.** Full desktop-workspace tests, build and strict Clippy remain unverified
locally because prior attempts failed during Windows dependency compilation
from memory exhaustion, before project checks. CI must pass those desktop checks
before the overall workspace can be considered accepted.

### Remaining production blockers

Acceptance is not production authorization. Release extraction remains disabled
until worker packaging, protected installation, release identity/signature
verification, runtime DLL inventory and atomic update/rollback are implemented.
Additional gates are AppContainer profile cleanup reliability, loader activity
before worker `main`, full process startup/handle audit, dependency review and
fuzzing, broader isolation verification, and authorized personal-source
broker/lifecycle controls. Reservations are logical estimates, not a hard
whole-application memory ceiling; in-process callbacks and caller-owned copies
remain outside the guarantee. Cleanup quarantine is process-lifetime only.
Personal extraction, automatic indexing, permanent persistence and new
dependencies remain disabled; private managed-storage provisioning is required
before persistence.

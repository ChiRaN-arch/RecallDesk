# M4.G.5.1 Windows worker isolation prototype

## Verdict

The selected mechanism is a Windows restricted primary token created with
`OpenProcessToken`, `CreateRestrictedToken(DISABLE_MAX_PRIVILEGE | LUA_TOKEN)`
and `DuplicateTokenEx(TokenPrimary)`. Future process creation must also use
`PROC_THREAD_ATTRIBUTE_HANDLE_LIST` in a `STARTUPINFOEXW` attribute list. The
prototype exposes this as an explicit, fail-closed capability plan in
`recalldesk_extractor::isolation`; it is not wired into `SpawnedWorker` or
`JobManager`.

AppContainer was evaluated and deferred. An unpackaged unsigned Cargo worker has
no package identity, capability manifest or brokered resource setup. Creating an
AppContainer SID alone would not establish the filesystem and loopback policy
required here. A restricted token is the strongest mechanism that can be
probed with the dependencies and development packaging currently present.

## Implemented prototype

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

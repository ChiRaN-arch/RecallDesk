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

# Coverage-aware reconciliation follow-up

## Current decision

M2 does not reconcile absence or automatically delete metadata. M1 emits files, skipped entries, errors and aggregate progress, but it has no per-directory completion ledger, directory identities, policy versions or stable snapshot. A completed scan is not proof that an unobserved file was physically deleted. Retain existing memberships after all scans, including completed ones.

`files` contains the latest metadata observed for an exact native path, potentially during an incomplete session. `memberships.last_session_id` identifies the session that last observed a path under a particular root; it does not assert current existence. `availability='observed'` is historical, not a live filesystem check. Interrupted-session `files_written` is the number committed transactionally; the other scan counters may remain unfinished. File timestamps are not observation times and cannot establish freshness.

M3 search results join an enabled, authorized root membership and report `LastObserved` historical/possibly stale metadata. Disabled roots and orphan rows cannot become ordinary search results merely because `get_file` can retrieve them. The low-level lookup API intentionally permits retained historical records; it is not an authorization-filtered search API. A separate explicit metadata removal plus orphan purge is available. A future open action must revalidate authorization and presence, without opening file contents just to validate metadata. Search itself performs no presence probe. Do not label an old record currently present or physically deleted without new evidence.

## Implementation steps

1. Extend scanner events with a scan generation and per-directory begin/end outcomes. An end event must distinguish normal enumeration exhaustion from cancellation, enumeration/metadata errors, depth limits, exclusions, offline placeholders, unsupported objects and suppressed overlap. Include directory identity where reliably available and root authorization/policy revisions.
2. Persist a coverage ledger in the same bounded ingestion transactions as observations. Mark a directory eligible only after its children and corresponding metadata batches are committed. A session-level success flag alone is insufficient. Uncommitted or interrupted coverage remains ineligible.
3. Treat each root independently, or explicitly associate shared traversal evidence with every authorized root and its policy. Do not infer coverage for a nested root suppressed by M1's overlap handling. Changing policy or authorization invalidates earlier coverage assumptions.
4. Compare prior direct-child memberships only against eligible directory coverage. Errors, exclusions, depth-limited branches, offline roots, cancellation, interruption and write failures preserve previous records. A completed child does not prove a failed parent's coverage.
5. Record absence as `not_observed_in_covered_scan`, not deletion. Where appropriate, perform an authorized metadata-only recheck of candidates and store its timestamp/outcome. NotFound, access denied, offline/unavailable and excluded are distinct evidence; none should trigger original-file deletion. Concurrent changes can invalidate observations immediately.
6. Commit candidate outcomes and coverage provenance atomically. Adopt an explicit retention policy before removing historical/orphan data. Keep reconciliation reversible and independent from any operation on original files.

## Required verification

Test cancellation and abrupt process termination at every coverage/batch/finalization boundary; inaccessible and disappearing directories; policy changes; depth caps; disconnected roots; placeholders; overlaps; root or directory replacement; invalidated file identity; write/commit failures; and changes after enumeration. Test case-sensitive Windows directories and native non-UTF-8/UTF-16 names. Ordinary filesystem traversal offers no snapshot or hostile-filesystem confinement; a handle-based containment design is a separate prerequisite for hostile inputs.

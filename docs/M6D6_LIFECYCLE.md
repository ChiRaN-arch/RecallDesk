# M6.D.6 semantic lifecycle foundation

This change adds private, synthetic-only lifecycle probes. It does not enable
semantic mutation or persistence in production.

## Invalidation and deletion

`semantic_lifecycle::invalidate` uses `BEGIN IMMEDIATE` through the same bounded
write guard as D.4. It checks that the file still exists, allocates or advances
the database-owned semantic generation, and optionally deletes all embedding
sets for the file in one transaction. The generation is advanced before row
deletion, so a current D.4 claim becomes stale and cannot republish afterward.
An overflow, cancellation, work limit, SQL error or injected failure rolls the
transaction back. A retry is safe and advances the generation again; repeated
logical deletion is idempotent with respect to stored semantic rows.

`invalidate_root` applies the same operation to the current bounded membership
set and removes its semantic publications. It rejects roots over 20,000 file
members, observes the existing 250 ms / 1,000,000 VM-step write limits, and
rolls back all earlier file changes if a later generation overflows. Callers
must invoke it before disabling or removing authorization and before any later
restoration. Existing D.5 eligibility joins independently reject disabled or
removed memberships in each read snapshot.

Deletion here is logical SQL deletion. It does not guarantee forensic erasure
of SQLite pages, journals, WAL contents, backups or storage-device remnants.

## Recovery evidence

The recovery probe checks current file metadata, generation, enabled root,
membership/session, content claim/source, compatibility, chunk count/ordinal
continuity and basic persisted vector/provenance shape. It bounds chunk checks
to 1,024 rows. It then rejects an otherwise structurally valid publication as
unverifiable instead of fabricating a D.4 receipt from digests.

Migration 5 has no durable document revision ID, deterministic chunk IDs,
expected chunk count, complete native identity snapshot or invalidation
watermark. Source and extraction digests do not establish extraction fidelity.
Consequently, safe reconstruction after close/reopen is not implementable from
the approved schema. Missing, incomplete, corrupt, incompatible or
unverifiable records must remain ineligible. A separate forward migration is
required before successful durable reconstruction can be implemented. It
should persist versioned publication and provenance evidence, an invalidation
watermark/claim state, and enough ordered chunk identity/count metadata to
revalidate a complete record against current authoritative database rows.

## Readiness

This is not ready for M6.D.7. Source observation changes, document revision
replacement, authorization disable/revoke/restore and compatibility changes
still need database-owned event wiring that invokes invalidation atomically
with those authoritative mutations. A production-quality concurrent
invalidation/publication/search matrix and restart reconstruction depend on
that wiring and the separately reviewed forward migration. D.4 publication,
D.5 search, discovery, extraction and FTS5 behavior remain unchanged.

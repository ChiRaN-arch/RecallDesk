# M6.D.6.F final semantic lifecycle acceptance

Date: 2026-12-12. Scope: private, bounded synthetic inline-text profile only.
Verdict: **PASS within that scope**, subject to independent acceptance review before M6.D.7.A. Historical migrations 1–6 were not edited.

## Baseline and Git completeness

The branch is `feature/semantic-search` at `f2d368966d7af0c56ddb7ee43693e8d6da02b3b3` (the D.6.E integration commit). The index had no staged changes. Nine tracked files were modified, and five untracked entries existed before this acceptance pass. `docs/ROADMAP.md` and both untracked benchmark result directories are unrelated and remain untouched.

HEAD tracks `semantic_publication/semantic_durable/tests.rs` but omits its required `semantic_durable.rs` parent, `semantic_durable/encoding.rs`, and `docs/M6D6_DURABLE_RECEIPTS.md`. The current working tree supplies all three. HEAD also lacks the `mod semantic_durable;` declaration, which is present in the existing unstaged `semantic_publication.rs` diff. Thus HEAD alone is incomplete at source level; a compile failure on HEAD is plausible, but was not separately attempted. The current tree compiles and tests. The private module remains under the crate's `#[cfg(test)]` publication module. The internal `115fbe4` checkpoint was inspected only by log; it was not restored or merged.

The `Cargo.toml` additions are **dev-dependencies** on existing workspace app, extractor and inference crates (the inference edge enables test hooks), plus existing locked serde, serde_json and SHA-256 packages. The `Cargo.lock` diff adds dependency edges to the existing database package only. No new package version, production dependency, model or unauthorized service was introduced.

## Acceptance matrix

| Criterion | Verdict | Evidence |
| --- | --- | --- |
| Authoritative mutation paths and atomic discovery/content/root/policy invalidation | PASS | `semantic_events` is called inside database owner transactions; discovery and content rollback tests cover metadata, claims, FTS5 and semantic authority together; root write failure rolls back its preceding barriers. |
| Global generation, deletion/recreation, restart and stale resurrection | PASS | High-water is retained after purge and disk reopen; old claims and receipts fail after invalidation and A→B→A policy reversal. Migration and overflow tests cover exhaustion and rollback. |
| Unchanged observations, overlapping roots, authorization restoration | PASS | Discovery preserves generation on unchanged same-session observation. Root tests preserve an independently owned enabled-root publication and reject restoration of an old disabled-root receipt. |
| Interrupted claims and durable reconstruction | PASS | Database owner reopen atomically abandons claimed work with interrupted sessions; a new authorized claim is required. The disposable SQLite close/reopen test reconstructs identical results without retained in-process receipt or policy objects. |
| Separate connections, WAL snapshots and transactional failures | PASS | Publication, revocation and search interleavings preserve one complete pinned old snapshot; later snapshots reject revoked results. Uncommitted rows remain invisible. Injected SQL/sidecar failures and cancellation roll back publication bytes. |
| Cancellation, resource and 20,000-file preflight bounds | PASS | Bounded decoder, planner, vector and SQL cancellation tests pass. Root and restart preflight reject 20,001 without partial authoritative writes; the same fixture verifies admission at exactly 20,000. |
| Missing, corrupt, legacy, oversized and rich-format evidence | PASS | Typed decode, framing, count, provenance, digest and vector rejection tests pass. Explicit PDF/document-part/worksheet/slide metadata is rejected from the inline profile. |
| Historical migrations 1–6, FTS5 and native identity | PASS | Historical migration fixture tests, FTS5 rollback and fulltext suites pass; no migration edits occurred. |

An SQLite reader that pinned a WAL snapshot before revocation may finish with old `LastObserved` hits. Before any later UI result delivery or source access, the caller must revalidate **current** root authorization; the old snapshot is not a current authorization grant. Search does not prove current file existence.

## Defects and changes

No lifecycle implementation defect was demonstrated in the final working tree. Strict Clippy initially failed on an unnecessary `clone()` in the new discovery rollback test (exit 101); it now passes a borrowed one-item slice. Formatting initially failed in that test and later in the boundary test; both were formatted. The new exact-boundary test initially failed twice because its synthetic fixture required membership removal before file deletion and used a deliberately invalid native path blob for an unrelated root decode. Those test setup defects were corrected; the focused test then passed. The earlier agent's complete validation failure (exit 101) has no recorded cause in the supplied request, so no cause is inferred here.

The only new acceptance coverage added here is exact 20,000-item restart recovery and root authorization change, using the existing 20,001-item rejection fixture. The other unstaged D.6.F tests were preserved. No production semantic path was enabled.

## Validation

All substantive Cargo commands use process-local PowerShell values `CARGO_BUILD_JOBS=1`, `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, and `CARGO_PROFILE_TEST_DEBUG=0`. Run each command sequentially and capture `$LASTEXITCODE` immediately:

```powershell
$env:CARGO_BUILD_JOBS='1'
$env:CARGO_INCREMENTAL='0'
$env:CARGO_PROFILE_DEV_DEBUG='0'
$env:CARGO_PROFILE_TEST_DEBUG='0'
cargo test --locked -j 1 -p recalldesk-database -p recalldesk-fulltext -- --test-threads=1
cargo test --locked -j 1 -p recalldesk-app --lib identity -- --test-threads=1
cargo clippy --locked -j 1 -p recalldesk-database -p recalldesk-fulltext --all-targets -- -D warnings
cargo fmt --all -- --check
git diff --check
git diff --cached --check
```

Final post-fix command results:

| Check | Exit | Passed | Failed | Ignored / filtered |
| --- | ---: | ---: | ---: | ---: |
| Database + fulltext complete tests | 0 | 166 | 0 | 4 ignored, 0 filtered |
| App identity tests | 0 | 15 | 0 | 0 ignored, 21 filtered |
| Strict Clippy | 0 | — | — | — |
| Formatting | 0 | — | — | — |
| Unstaged diff whitespace | 0 | — | — | — |
| Staged diff whitespace | 0 | — | — | — |

The focused exact-boundary test passed after the fixture corrections: exit 0; 1 passed, 0 failed, 0 ignored, 121 filtered out. Untracked Rust files are checked by Cargo formatting, Clippy and tests; the untracked report files require separate whitespace inspection because `git diff --check` excludes them.

## Commit contents and limits

Task-owned modified tracked files:

- `Cargo.lock`
- `crates/recalldesk-database/Cargo.toml`
- `crates/recalldesk-database/src/content.rs`
- `crates/recalldesk-database/src/database.rs`
- `crates/recalldesk-database/src/semantic_events.rs`
- `crates/recalldesk-database/src/semantic_publication.rs`
- `crates/recalldesk-database/src/semantic_publication/semantic_durable/tests.rs`
- `crates/recalldesk-database/src/semantic_publication/semantic_search.rs`

Task-owned untracked files required for a self-contained commit:

- `crates/recalldesk-database/src/semantic_publication/semantic_durable.rs` (historical D.6.D omission)
- `crates/recalldesk-database/src/semantic_publication/semantic_durable/encoding.rs` (historical D.6.D omission)
- `docs/M6D6_DURABLE_RECEIPTS.md` (historical D.6.D omission)
- `docs/M6D6_ACCEPTANCE.md` (this acceptance report)

These twelve files are the recommended commit contents, after independent review. Do not include the unrelated `docs/ROADMAP.md` edit or either untracked benchmark result directory. No files were staged or committed in this pass.

The adapter uses synthetic fixture policy and inline text, with no real model verification, actual inference, rich-format parsing, ANN or hybrid ranking, personal-document semantic persistence, model download, frontend command or production activation. Digest agreement establishes internal consistency, not extraction fidelity or hostile-database authenticity. M6.D.7.A remains blocked pending independent review of this final acceptance.

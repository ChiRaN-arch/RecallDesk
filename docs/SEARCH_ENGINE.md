# Filename and metadata search

M3.1 now integrates this unchanged search engine through a controlled, session-only [desktop prototype](DESKTOP_PROTOTYPE.md). The M3 architecture and historical review measurements below remain the backend reference; they are not measurements of desktop end-to-end latency.

M3 adds `recalldesk-search`, an independent Rust library over the existing metadata database. It does not scan directories, inspect original files, extract contents, start services or add desktop screens. The database remains the source of truth and retains M2's stale-record and storage-security limitations.

## Architecture and migration

The search crate owns parsing, matching, bounded edit distance, ranking and pagination. The database crate exposes a narrow typed `search_candidates` API and diagnostic `explain_candidates`; it does not expose its connection or accept arbitrary SQL. All candidate stages execute in one read transaction on the existing exclusively owned `Database`. Calls require mutable database access, so search and ingestion are serialized by the caller. No extra writer, connection pool, thread or result queue is created. The read snapshot ends when retrieval returns and the scoped SQLite progress handler is removed, including on errors.

Migration 2 adds `files_search_filename(search_filename,id)` and `files_display_filename(display_filename,id)` as B-tree indexes on authoritative columns. The historical M2 migration is unchanged. New databases apply migration 1 then 2; existing M2 databases migrate transactionally without deleting metadata. The migration record and user version advance together, and an index-creation failure rolls back both indexes and the version. A committed M2 schema excerpt is used by migration tests.

Exact, stem and prefix stages use the appropriate filename index. Prefix matching uses bound binary range endpoints, not interpolated LIKE patterns. Stem retrieval narrows to the indexed `text.` range and checks the actual stem. Literal substring and multi-token stages scan the existing filename index; path stages may scan the metadata table. Parent restrictions and path matching modes are applied before candidate limits. Metadata filters and selected sort keys are applied in SQL; metadata sorting bounds a narrow ID selection before fetching wide records. No total-count query runs by default.

The bundled SQLite was probed, not assumed: SQLite 3.54.1 supports FTS5 and the trigram tokenizer in this build. Production uses B-tree retrieval; the final review below reports an actual temporary trigram comparison, meaningful speed benefits and storage/update tradeoffs behind retaining the current design. FTS integration would need its own migration, authorization joins, short-query semantics and reliable synchronization. See SQLite's [query planner](https://www.sqlite.org/queryplanner.html) and [FTS5 documentation](https://www.sqlite.org/fts5.html).

The indexes update automatically with their authoritative columns during M2 upserts, deletes and transactions. There is no independent search table to drift. The existing `search_filename` representation is maintained by the database ingestion API; unsupported direct edits that change only one of the native/display/normalized fields can still corrupt logical metadata consistency. Root removal immediately removes eligibility through membership joins even when historical file rows remain.

## Public Rust API

- `SearchEngine::new`, `SearchEngine::parse`, `SearchEngine::search`, and `SearchEngine::candidate_request`.
- `SearchQuery`, `Term`, `MatchMode`, `SearchScope`, `SortMode`, `SearchLimits`, and `ParseContext`.
- `SearchPage`, `SearchResult`, `MatchCategory`, `SearchStatus`, `LimitReason`, `Freshness`, and `SearchError`.
- The existing thread-safe `CancellationToken` is reused.

`SearchResult.metadata` contains the internal file ID, native lossless path, display strings, native extension, size, optional creation/modification timestamps, hidden flag and an authorized root observation. An observation supplies the selected root ID/native path, last-observed membership session, its state and session times. Those times are not an exact per-file observation time. `freshness` is always `LastObserved`; there is no currently-verified flag.

```rust
use recalldesk_database::Database;
use recalldesk_search::{CancellationToken, ParseContext, SearchEngine};

fn example(db: &mut Database) -> Result<(), Box<dyn std::error::Error>> {
    let token = CancellationToken::default();
    let engine = SearchEngine::default();
    let query = engine.parse(
        "java ext:pdf",
        ParseContext {
            reference_unix_seconds: 1_700_000_000,
            utc_offset_seconds: 19_800,
        },
        &token,
    )?;
    let page = engine.search(db, &query, &token)?;
    // Inspect page.status and page.limits before treating retrieval as complete.
    let _ = page;
    Ok(())
}
```

The developer example accepts `--test-database ABSOLUTE_PATH QUERY [--show-paths]`. It requires an existing explicit test database, uses UTC for relative date parsing, and prints only counts/status by default. `--show-paths` explicitly opts into sensitive path output. Opening the example database performs normal database initialization, migration and recovery under M2's lock; it is not a generic read-only SQLite viewer. Never point it at an unapproved personal or live production database.

## Query grammar

Whitespace separates tokens. Unquoted terms are ANDed; `Java assignment` requires both terms in the filename. Quotes preserve a contiguous phrase: `"Java Assignment"`. Mixed terms and phrases are allowed. Backslash escapes a quote or another backslash; other backslashes remain literal for Windows paths. An unquoted colon introduces a filter. Quote text containing a literal colon. Empty quoted terms, unclosed quotes, malformed recognized filters and unknown operators are errors. Keys are case-insensitive; enum and boolean values below use lowercase.

| Syntax                                                                                    | Meaning                                                              |
| ----------------------------------------------------------------------------------------- | -------------------------------------------------------------------- |
| `assignment`, `assignment.pdf`                                                            | Ordinary filename matching                                           |
| `ext:pdf`, `ext:tar.gz`                                                                   | Case-insensitive extension suffix; requires known extension metadata |
| `path:university`                                                                         | Directory-parent substring restriction                               |
| `size:>10MB`, `size:<100KB`                                                               | Integer size bounds; also `=`, `>=`, `<=`                            |
| `modified:today`, `created:2023-11-15`                                                    | That calendar day in the supplied fixed UTC offset                   |
| `modified:>=2023-01-01`, `created:<2024-01-01`                                            | Inclusive lower/exclusive upper day boundaries                       |
| `root:1`, `hidden:true`                                                                   | Root ID and stored hidden-state filters                              |
| `mode:exact`, `mode:stem`, `mode:prefix`                                                  | Explicit matching mode                                               |
| `mode:substring`, `mode:tokens`, `mode:phrase`                                            | Explicit literal matching                                            |
| `fuzzy:1`, `fuzzy:2`, `mode:fuzzy`                                                        | Opt-in bounded typo matching; mode defaults to distance 1            |
| `scope:filename`, `scope:path`, `scope:both`                                              | Match filenames, directory parents or either                         |
| `case:sensitive`, `case:insensitive`                                                      | Explicit display-text comparison policy                              |
| `sort:name`, `sort:-size`, `sort:modified`, `sort:created`, `sort:path`, `sort:relevance` | Fixed sort mappings; minus reverses metadata order                   |
| `limit:25`, `offset:25`                                                                   | Bounded page of the retained candidate set                           |

KB/MB/GB use powers of 1000; KiB/MiB/GiB use powers of 1024. Only non-negative integer quantities are accepted. Overflow and empty ranges are errors. Repeated size/date bounds intersect; repeated extensions and roots are ORed within their filter; path restrictions are ANDed. Other repeated scalar options use the last value. All filter groups combine with AND. Compound extension filters match the filename suffix, while returned extension metadata remains the native final extension. Unavailable timestamps fail a date restriction rather than being fabricated.

Relative dates require an explicit reference Unix time and a fixed UTC offset. Days use inclusive midnight and exclusive next midnight in that offset. Named timezones and automatic daylight-saving rules are not implemented. Timestamps returned in results retain M2's signed Unix seconds plus nanoseconds and filesystem-dependent precision.

## Matching, ranking and typo limits

Default matching is case-insensitive filename search. Unicode lowercase mappings are used, but not canonical Unicode normalization, full case folding, accent removal or locale-specific rules. Case-sensitive mode compares display text exactly. Native path identity never depends on these search representations. Display strings for unpaired Windows UTF-16 units can be lossy; results still return the exact native path. Search policy is explicit rather than inferred from each Windows directory's case-sensitivity flag.

Relevance ranks by the following fixed scores, with file ID ascending as a stable tie-breaker:

| Category                           | Score                   |
| ---------------------------------- | ----------------------- |
| Exact filename                     | 800                     |
| Exact final-extension stem         | 700                     |
| Filename prefix                    | 600                     |
| Complete filename word             | 500                     |
| All filename tokens                | 400                     |
| Literal substring or quoted phrase | 300                     |
| Directory path                     | 200                     |
| Fuzzy                              | 100 minus edit distance |
| Metadata-only query                | 0                       |

Words are separated by non-alphanumeric characters, including spaces, underscores, hyphens and dots. Stem matching removes only the final extension; `archive.tar.gz` has stem `archive.tar`. Quoted phrases do not cross separators as though separators were spaces. Metadata sorting is independent of relevance, with unknown dates last in either direction. Recency does not override relevance.

Fuzzy matching requires one unquoted filename token, 3–64 Unicode scalar values, and edit distance 1 or 2. It uses bounded Levenshtein distance, not transposition-aware Damerau distance. Candidate generation keeps the first two query scalars fixed for tokens of at least five characters (one for shorter tokens), then uses an indexed prefix and a default 256-candidate cap. Errors in that fixed prefix and candidates outside the cap can be missed. Every fuzzy query is therefore explicitly `Limited` with `FuzzyHeuristic`, even when it returns an exact match. Exact and stem/prefix candidates are fetched first. Explicit fuzzy mode skips the full-table literal substring fallback to keep typo retrieval bounded; it is not exhaustive substring search with spelling correction. Path-only fuzzy search, path-only stem mode and incompatible explicit matching modes are rejected.

## Authorization and historical metadata

Authorization is enforced in every SQL candidate stage, before returning rows or applying result limits. A candidate must have an enabled root membership. Root filters narrow those memberships and never override enabled state. For overlaps, the smallest eligible root ID is selected deterministically, yielding one candidate per file and disclosing only that authorized observation. Disabled/removed-only memberships and orphan records never produce search results.

All stages use one SQLite read snapshot. Results are authorized relative to that snapshot; later root changes require a new query and authorization revalidation before any eventual open action. Searching does not probe the original file and does not assert existence or permission to open it. M2's reconciliation remains disabled; historical records may outlive originals. See [reconciliation](RECONCILIATION_PLAN.md) and [storage security](STORAGE_SECURITY.md). The latter's managed ACL provisioning is still a design, not a property provided by the search crate.

## Pagination, cancellation and resource bounds

The default page is 25 results, with a configurable default maximum of 100 (hard maximum 500). Defaults also cap query text at 4 KiB, tokens at 32, filters at 16, retained candidates at 2,048, estimated candidate memory at 8 MiB, offset at 1,024, SQLite work at approximately 5 million VM instructions, and fuzzy work at 200,000 DP cells. Hard bounds also apply to the typed query API. No unbounded Rust result collection, background thread or total-count query is used. SQLite and OS buffers, normalized temporary strings and allocator behavior are separate from the retained-byte estimate; this is not a hard RSS limit.

Candidate stages prioritize exact filename, exact stem and prefix before fallback results. Metadata sorting applies a fixed SQL order before bounding each stage; Rust then performs deterministic matching/ranking and page selection. The candidate set can be incomplete. Offset pagination is over that bounded set, not a promise of exhaustive deep database pagination. `has_more_in_candidates` describes retained matching candidates only. Query updates or changes to the database can shift pages; no cross-request snapshot cursor is provided.

`SearchStatus::Complete` means retrieval/matching was not curtailed for this metadata query, never that the filesystem is current. `Limited` includes explicit reasons for candidate count, memory, SQLite work, fuzzy candidates/work or heuristic scope. `Cancelled` is not exhaustive success and may carry partial results. A clipped result cannot be advertised as an exhaustive top-ranked set. Narrow the query or increase limits within hard bounds when appropriate.

The shared cancellation token is checked during parsing and candidate processing, each edit-distance row, and through a scoped SQLite progress handler approximately every 1,000 VM instructions. The handler is removed on normal return, errors and unwinding. SQLite preparation/execution work is budgeted, but blocking I/O, locks, a scalar-function call or OS scheduling can delay cancellation. The API uses the caller's serial database owner; future search-as-you-type callers can cancel superseded tokens and discard their partial pages without opening competing writer/recovery instances.

## Benchmarks and query plans

The opt-in release test is `cargo test --release --locked -p recalldesk-search --test benchmark -j 1 -- --ignored --nocapture`. It generates temporary metadata databases only, not thousands of real files. Check disk space first. `RECALLDESK_SEARCH_BENCH_SMALL=1` restricts it to 10,000 records. The million-record workload is not implemented or run.

The reference dataset contains 10,000 or 100,000 records: repeated assignment words, PDF/Java/text/compound extensions, Unicode names, long filenames and directory paths, and repeated sizes. Each case runs 20 measured searches; parsing is outside the timer. Median averages the two middle samples and P95 uses nearest rank. Cache and background activity are uncontrolled; neither cold nor warm cache is claimed. Hardware is Windows 11 x64, Intel i5-1335U, approximately 16.8 GB RAM.

The original `EXPLAIN QUERY PLAN` showed `SEARCH f USING INDEX files_search_filename (search_filename=?)` for exact lookup and indexed lower/upper range search for prefixes. Its substring fallback showed `SCAN f`, with membership/root/session lookup in indexed subqueries. The review below replaces that wide scan with the existing filename-index scan. Additional metadata-sort indexes and production FTS remain deferred.

Measurements on 2026-12-04, all latencies in milliseconds. Results/candidates are the final repetition; limited-runs counts are explicit API status, not skipped measurements. Query strings and fixture distribution are recorded in the benchmark source.

| Records | Case          | Min     | Median  | P95     | Max     | Results / candidates | Limited runs |
| ------- | ------------- | ------- | ------- | ------- | ------- | -------------------- | ------------ |
| 10,000  | exact         | 0.078   | 0.084   | 0.107   | 0.185   | 1 / 1                | 0/20         |
| 10,000  | prefix_rare   | 0.355   | 0.396   | 0.471   | 0.694   | 25 / 100             | 0/20         |
| 10,000  | prefix_common | 5.739   | 7.556   | 10.379  | 10.700  | 25 / 1000            | 0/20         |
| 10,000  | substring     | 11.998  | 13.400  | 19.113  | 20.330  | 25 / 2000            | 0/20         |
| 10,000  | multi_token   | 12.916  | 14.258  | 19.697  | 22.454  | 25 / 1000            | 0/20         |
| 10,000  | phrase        | 12.936  | 18.145  | 25.644  | 34.978  | 25 / 1000            | 0/20         |
| 10,000  | fuzzy         | 1.514   | 2.171   | 4.896   | 7.712   | 1 / 256              | 20/20        |
| 10,000  | path          | 11.426  | 17.913  | 28.294  | 28.418  | 25 / 1000            | 0/20         |
| 10,000  | filtered      | 13.561  | 15.174  | 22.537  | 24.560  | 25 / 899             | 0/20         |
| 10,000  | sorted        | 11.779  | 13.365  | 21.311  | 22.405  | 25 / 1000            | 0/20         |
| 10,000  | page          | 16.391  | 18.626  | 29.451  | 36.630  | 25 / 2000            | 0/20         |
| 10,000  | no_match      | 6.310   | 11.748  | 19.807  | 21.767  | 0 / 0                | 0/20         |
| 100,000 | exact         | 0.224   | 0.403   | 1.206   | 1.239   | 1 / 1                | 0/20         |
| 100,000 | prefix_rare   | 0.706   | 0.978   | 3.467   | 4.362   | 25 / 100             | 0/20         |
| 100,000 | prefix_common | 26.970  | 31.427  | 55.986  | 57.278  | 25 / 2048            | 20/20        |
| 100,000 | substring     | 23.585  | 29.237  | 46.051  | 53.489  | 25 / 2048            | 20/20        |
| 100,000 | multi_token   | 12.416  | 27.736  | 31.025  | 31.120  | 25 / 2048            | 20/20        |
| 100,000 | phrase        | 21.639  | 28.050  | 34.180  | 60.459  | 25 / 2048            | 20/20        |
| 100,000 | fuzzy         | 2.304   | 2.406   | 2.939   | 4.989   | 1 / 256              | 20/20        |
| 100,000 | path          | 25.048  | 26.222  | 52.864  | 53.030  | 25 / 2048            | 20/20        |
| 100,000 | filtered      | 22.433  | 32.266  | 38.686  | 39.701  | 25 / 2048            | 20/20        |
| 100,000 | sorted        | 167.385 | 276.027 | 336.572 | 340.305 | 25 / 2048            | 20/20        |
| 100,000 | page          | 26.368  | 33.340  | 45.800  | 46.967  | 25 / 2048            | 20/20        |
| 100,000 | no_match      | 76.687  | 118.184 | 169.611 | 184.400 | 0 / 0                | 0/20         |

The 10,000-record database occupied 11,948,032 bytes, versus 11,153,408 without the search indexes (794,624 bytes overhead). Opening and migrating the populated fixture took 24.430 ms. At 100,000 records, sizes were 119,566,336 versus 111,464,448 bytes (8,101,888 bytes overhead), with 373.934 ms for opening plus migration. This measures populated-index creation through the real migration, not just opening an already indexed database. Fixtures are automatically cleaned.

The under-100-ms target is met by the selected exact and prefix cases on this reference run; broad prefixes are candidate-limited. It is not a universal latency or exhaustive-result guarantee: the sorted and no-match cases exceed it, and fuzzy/broad retrieval must be reported as limited. No one-million-record fixture was generated.

## M3 final engineering review

The final review corrected parent-directory filtering before candidate limits (including exact/prefix/phrase path modes), used native platform path separators, prevented nonmatching dotted filenames from consuming a stem-query budget, and moved final cancellation status selection after bounded sorting. Query terms and path restrictions are normalized once per request; the stored normalized filename is reused. An out-of-range fixed-offset reference date returns a structured query error. Database decoding failures propagate as errors, and the scoped SQLite handler is reset before later database operations.

Exact and stem matches retain priority ahead of broad candidates for relevance sorting. Metadata sorting intentionally orders by the selected metadata key instead; a clipped pool is still explicitly limited. Every candidate strategy, root-specific filter, fuzzy fallback, sort and page is tested against enabled membership, mixed overlapping memberships and root removal. Only the selected eligible root observation is disclosed. No original-file probes were added.

Fuzzy coverage tests exercise first/middle/last substitutions, missing/extra characters and adjacent transpositions. First- and second-character errors in the fixed prefix remain missed; a transposition elsewhere can match at Levenshtein distance two. The prefix strategy is retained to preserve bounded work and the existing low storage cost, with `FuzzyHeuristic` always reported. These tests establish examples of coverage, not exhaustive typo tolerance.

Cancellation can arrive during a bounded standard-library sort; the returned state is checked after sorting, but sorting itself is not interruptible. Blocking filesystem/database I/O and individual scalar calls remain cancellation-delay boundaries. Failed searches return `Err(SearchError::Database(...))`, never a successful `Complete` page. The separate `Cancelled` parse error and cancelled search page reflect the stage at which cancellation was observed.

### Query-plan and timing investigation

The original fallback scanned the wide metadata table even when no filename matched. Filename substring predicates now scan the existing narrow filename index, avoiding wide-row reads for rejected names. Relevance fallback candidates are ordered by indexed filename then ID; this can change which lower-ranked rows enter a clipped pool, but exact/stem stages remain first and clipping remains disclosed.

For metadata sorting, a materialized, bounded SQL selection sorts only file/root IDs and the sort key before fetching wide native/display metadata. Authorization is applied before the inner limit and enabled membership is checked again during outer retrieval in the same read snapshot. The extension-only workload also scans the existing normalized filename index before fetching matching rows. `EXPLAIN QUERY PLAN` shows the existing filename-index scan, `MATERIALIZE selected`, and temporary B-trees for the inner selection and bounded outer order. No new index or schema version was added during review; migrations 1 and 2 are unchanged.

Ten additional retrieval-only samples per case attribute time to SQLite candidate retrieval without subtracting independently measured timings. At 100,000 records, sorted retrieval median was 86.357 ms with approximately 1,352,000 SQLite VM steps; no-match retrieval was 8.479 ms with approximately 600,000 steps. Full search medians were 85.152 and 10.301 ms respectively. Independent sample/cache variation explains a retrieval median slightly above the full-search median; this is targeted wall-time/VM-work profiling, not a CPU sampling profile. Both operations remain linear scans in the general case.

The following comparable release runs use the same fixture generator, queries, limits, hardware and 20 samples per case. The before column is a fresh pre-change run from this review, separate from the preserved historical table above. Cache/background activity were uncontrolled; differences are observations, not universal speed claims. Some 10,000-record workloads became slower. P95 is nearest rank; median averages the middle two samples. All times are milliseconds.

| Records | Case          | Before median | After min | After median | After P95 | After max | Results / candidates | Retrieval |
| ------- | ------------- | ------------- | --------- | ------------ | --------- | --------- | -------------------- | --------- |
| 10,000  | exact         | 0.092         | 0.086     | 0.089        | 0.120     | 0.213     | 1 / 1                | Complete  |
| 10,000  | prefix_rare   | 0.407         | 0.366     | 0.448        | 0.864     | 1.416     | 25 / 100             | Complete  |
| 10,000  | prefix_common | 6.864         | 6.769     | 8.996        | 10.183    | 10.687    | 25 / 1000            | Complete  |
| 10,000  | substring     | 12.800        | 14.691    | 17.930       | 22.821    | 24.327    | 25 / 2000            | Complete  |
| 10,000  | multi_token   | 13.817        | 8.500     | 11.971       | 15.974    | 18.764    | 25 / 1000            | Complete  |
| 10,000  | phrase        | 14.225        | 9.250     | 11.316       | 21.147    | 21.669    | 25 / 1000            | Complete  |
| 10,000  | fuzzy         | 1.535         | 1.457     | 1.879        | 2.940     | 5.268     | 1 / 256              | Limited   |
| 10,000  | path          | 12.308        | 14.037    | 17.715       | 26.178    | 27.669    | 25 / 1000            | Complete  |
| 10,000  | filtered      | 14.039        | 8.083     | 11.443       | 16.875    | 17.075    | 25 / 899             | Complete  |
| 10,000  | sorted        | 11.981        | 9.898     | 13.816       | 16.050    | 16.351    | 25 / 1000            | Complete  |
| 10,000  | page          | 17.525        | 15.106    | 18.389       | 22.623    | 23.541    | 25 / 2000            | Complete  |
| 10,000  | no_match      | 5.578         | 0.498     | 0.568        | 0.961     | 1.107     | 0 / 0                | Complete  |
| 100,000 | exact         | 0.196         | 0.082     | 0.092        | 0.208     | 0.221     | 1 / 1                | Complete  |
| 100,000 | prefix_rare   | 0.724         | 0.365     | 0.444        | 1.332     | 1.460     | 25 / 100             | Complete  |
| 100,000 | prefix_common | 29.175        | 12.563    | 16.807       | 19.270    | 20.515    | 25 / 2048            | Limited   |
| 100,000 | substring     | 30.627        | 14.598    | 17.743       | 20.738    | 21.756    | 25 / 2048            | Limited   |
| 100,000 | multi_token   | 19.331        | 13.736    | 18.990       | 25.058    | 40.316    | 25 / 2048            | Limited   |
| 100,000 | phrase        | 17.514        | 13.481    | 17.588       | 24.979    | 25.295    | 25 / 2048            | Limited   |
| 100,000 | fuzzy         | 2.054         | 1.524     | 1.865        | 2.873     | 3.205     | 1 / 256              | Limited   |
| 100,000 | path          | 37.758        | 29.024    | 39.392       | 42.029    | 43.119    | 25 / 2048            | Limited   |
| 100,000 | filtered      | 21.271        | 14.522    | 19.262       | 26.515    | 29.885    | 25 / 2048            | Limited   |
| 100,000 | sorted        | 153.038       | 76.659    | 85.152       | 104.154   | 105.412   | 25 / 2048            | Limited   |
| 100,000 | page          | 18.502        | 12.872    | 16.565       | 26.763    | 28.634    | 25 / 2048            | Limited   |
| 100,000 | no_match      | 79.989        | 7.797     | 10.300       | 12.284    | 12.438    | 0 / 0                | Complete  |

Reviewed database sizes remain 11,948,032 bytes (10,000 records) and 119,566,336 bytes (100,000), with existing search-index overhead of 794,624 and 8,101,888 bytes relative to the same vacuumed fixtures without migration 2. Opening plus populated migration took 22.747 and 259.964 ms in the reviewed run. There is no additional production index or ingestion overhead from this review. Hardware was Windows 11 Home x64, Intel Core i5-1335U, 10 cores/12 logical processors, 16,794,910,720 bytes RAM. Roughly 11.4 GB system-drive free space remained after the temporary runs. No million-record fixture was generated.

### FTS5 trigram experiment and decision

Run `cargo test --release --locked -p recalldesk-search --test trigram_experiment -j 1 -- --include-ignored --nocapture`. The opt-in comparison generates the same 10,000/100,000-record metadata distribution, uses temporary databases with automatic cleanup, and asserts identical bounded ID sequences for every strategy. A small ordinary test covers literal percent/underscore/quote characters and Unicode. Disabled-root filtering is exercised in the experiment as well as the independent production authorization matrix.

The experimental full-content FTS5 table stores normalized filename and parent path with `tokenize='trigram case_sensitive 1'` and full detail. Rust lowercasing supplies normalization. Literal MATCH phrases are bound and double quotes escaped; authoritative `instr` checks and enabled-root/session membership checks precede the limit. Terms shorter than three Unicode scalar values fall back to a table scan. SQLite documents the tokenizer's short-pattern and storage options in its [FTS5 reference](https://www.sqlite.org/fts5.html#the_trigram_tokenizer).

Each query measures narrow ID candidate retrieval, not end-to-end production ranking or native metadata decoding. The three strategies share ID order and a 2,049-row sentinel limit; at most 2,048 are retained and the displayed result count is the equivalent first page capped at 25. `Complete` refers to this single candidate predicate, not filesystem freshness or fuzzy coverage. Experimental B-tree ID ordering differs from production's filename ordering, so these latencies must not be substituted for the full-search table. Path B-tree rows use the same table fallback because no path index exists.

Initial experiments ordered FTS output by joined file ID, causing an avoidable temporary sort. The reported final comparison orders by the equivalent FTS row ID; plans show `SCAN t VIRTUAL TABLE INDEX 64:M2` without that sort. This improved common/path retrieval and is reflected below. Cache conditions remain uncontrolled.

| Records | Case            | Strategy           | Min    | Median | P95    | Max    | Results / candidates | Retrieval         |
| ------- | --------------- | ------------------ | ------ | ------ | ------ | ------ | -------------------- | ----------------- |
| 10,000  | common          | table              | 8.290  | 9.689  | 13.615 | 16.016 | 25 / 2000            | Complete          |
| 10,000  | common          | btree              | 2.084  | 2.294  | 3.445  | 6.319  | 25 / 2000            | Complete          |
| 10,000  | common          | trigram            | 5.596  | 7.538  | 9.458  | 9.978  | 25 / 2000            | Complete          |
| 10,000  | rare            | table              | 6.081  | 8.087  | 10.562 | 10.732 | 1 / 1                | Complete          |
| 10,000  | rare            | btree              | 0.477  | 0.498  | 0.619  | 1.238  | 1 / 1                | Complete          |
| 10,000  | rare            | trigram            | 0.608  | 0.722  | 1.353  | 1.492  | 1 / 1                | Complete          |
| 10,000  | no_match        | table              | 7.056  | 10.479 | 20.076 | 20.965 | 0 / 0                | Complete          |
| 10,000  | no_match        | btree              | 0.450  | 0.495  | 0.580  | 1.294  | 0 / 0                | Complete          |
| 10,000  | no_match        | trigram            | 0.043  | 0.044  | 0.095  | 0.194  | 0 / 0                | Complete          |
| 10,000  | path            | table              | 11.272 | 13.230 | 16.570 | 16.665 | 25 / 1000            | Complete          |
| 10,000  | path            | btree              | 9.145  | 12.527 | 20.517 | 22.028 | 25 / 1000            | Complete          |
| 10,000  | path            | trigram            | 5.739  | 7.184  | 12.100 | 12.281 | 25 / 1000            | Complete          |
| 10,000  | short           | table              | 3.146  | 4.429  | 6.132  | 7.683  | 25 / 2048            | Candidate-limited |
| 10,000  | short           | btree              | 3.868  | 4.531  | 6.994  | 8.111  | 25 / 2048            | Candidate-limited |
| 10,000  | short           | trigram (fallback) | 3.495  | 4.286  | 6.501  | 6.521  | 25 / 2048            | Candidate-limited |
| 10,000  | unicode_short   | table              | 7.155  | 8.841  | 11.034 | 13.228 | 25 / 1000            | Complete          |
| 10,000  | unicode_short   | btree              | 1.041  | 1.278  | 2.325  | 2.369  | 25 / 1000            | Complete          |
| 10,000  | unicode_short   | trigram (fallback) | 7.326  | 9.541  | 14.268 | 14.339 | 25 / 1000            | Complete          |
| 10,000  | unicode_trigram | table              | 8.005  | 10.075 | 13.604 | 13.794 | 25 / 1000            | Complete          |
| 10,000  | unicode_trigram | btree              | 1.054  | 1.613  | 2.333  | 3.311  | 25 / 1000            | Complete          |
| 10,000  | unicode_trigram | trigram            | 4.641  | 5.884  | 9.592  | 10.040 | 25 / 1000            | Complete          |
| 100,000 | common          | table              | 8.591  | 9.970  | 14.098 | 14.224 | 25 / 2048            | Candidate-limited |
| 100,000 | common          | btree              | 27.112 | 32.757 | 36.466 | 40.887 | 25 / 2048            | Candidate-limited |
| 100,000 | common          | trigram            | 5.986  | 7.515  | 11.397 | 14.238 | 25 / 2048            | Candidate-limited |
| 100,000 | rare            | table              | 59.846 | 69.043 | 83.214 | 86.196 | 1 / 1                | Complete          |
| 100,000 | rare            | btree              | 8.324  | 10.800 | 14.199 | 16.548 | 1 / 1                | Complete          |
| 100,000 | rare            | trigram            | 0.473  | 0.519  | 1.090  | 1.379  | 1 / 1                | Complete          |
| 100,000 | no_match        | table              | 61.319 | 69.197 | 82.283 | 84.193 | 0 / 0                | Complete          |
| 100,000 | no_match        | btree              | 7.575  | 10.936 | 14.556 | 16.045 | 0 / 0                | Complete          |
| 100,000 | no_match        | trigram            | 0.033  | 0.035  | 0.066  | 0.273  | 0 / 0                | Complete          |
| 100,000 | path            | table              | 20.704 | 27.670 | 32.987 | 33.091 | 25 / 2048            | Candidate-limited |
| 100,000 | path            | btree              | 21.355 | 26.908 | 41.657 | 49.705 | 25 / 2048            | Candidate-limited |
| 100,000 | path            | trigram            | 10.085 | 13.961 | 22.837 | 23.752 | 25 / 2048            | Candidate-limited |
| 100,000 | short           | table              | 3.442  | 4.127  | 5.207  | 5.964  | 25 / 2048            | Candidate-limited |
| 100,000 | short           | btree              | 47.836 | 56.148 | 63.925 | 67.035 | 25 / 2048            | Candidate-limited |
| 100,000 | short           | trigram (fallback) | 3.420  | 4.559  | 6.474  | 7.277  | 25 / 2048            | Candidate-limited |
| 100,000 | unicode_short   | table              | 13.540 | 19.311 | 22.293 | 29.022 | 25 / 2048            | Candidate-limited |
| 100,000 | unicode_short   | btree              | 16.753 | 21.833 | 24.972 | 30.623 | 25 / 2048            | Candidate-limited |
| 100,000 | unicode_short   | trigram (fallback) | 14.123 | 20.028 | 25.974 | 29.601 | 25 / 2048            | Candidate-limited |
| 100,000 | unicode_trigram | table              | 14.570 | 16.848 | 21.641 | 25.124 | 25 / 2048            | Candidate-limited |
| 100,000 | unicode_trigram | btree              | 17.066 | 20.871 | 29.661 | 30.357 | 25 / 2048            | Candidate-limited |
| 100,000 | unicode_trigram | trigram            | 7.842  | 10.303 | 14.596 | 16.750 | 25 / 2048            | Candidate-limited |

The full-content experiment increased the 10,000-record database from 12,267,520 to 20,258,816 bytes (+7,991,296); initial index creation/population took 188.393 ms. At 100,000 records it increased 123,052,032 to 188,493,824 bytes (+65,441,792, about 53.2%), taking 2,351.986 ms. These non-vacuumed experiment baselines differ from the production benchmark's vacuumed databases.

Five committed 1,000-record filename-update batches measured minimum / median / nearest-rank P95 / maximum milliseconds: 10,000 records without FTS 3.932 / 6.331 / 8.518 / 8.518; with explicit same-transaction FTS synchronization 24.970 / 40.674 / 51.235 / 51.235. At 100,000: without FTS 6.202 / 16.448 / 17.702 / 17.702; with synchronization 37.839 / 51.315 / 67.024 / 67.024. This measures update overhead, not full initial ingestion through the scanner. Restoration runs outside each timer. WAL checkpointing precedes size measurement.

Decision: **retain B-tree production retrieval for M3**. FTS5 demonstrates meaningful selective/no-match gains and faster bounded broad retrieval at 100,000 records; it is not dismissed as ineffective. This full-content variant's storage growth, update overhead and short-query fallback are not adopted for the current low-resource foundation. Experimental manual synchronization is not a production synchronization contract. External-content/contentless alternatives could reduce overhead and deserve a separate comparison before integration.

A concrete follow-up must choose the authoritative normalized filename/parent representation; use a new migration 3 without editing 1/2; atomically backfill and install insert/update/delete synchronization; ensure all writers register any required normalization functions; and test failed migration rollback, upserts, deletes/orphan purge, rollback, recovery, disabled/root-filtered queries, literal punctuation, Unicode and short-pattern fallback. An index-integrity/rebuild procedure and measured initial/incremental ingestion costs are required. No production FTS table, triggers or dependency was introduced.

### Prototype integration readiness and remaining limits

The API supports caller-debounced search, a new token per supersedable request, ranked results, typed metadata filters, bounded pagination, explicit limit reasons, last-observed indicators and structured Rust errors. A future Tauri adapter must own/serialize database access, cancel superseded jobs, discard stale request IDs, map errors to safe structured UI codes and serialize display metadata with opaque file IDs. Rust native paths remain backend identities; do not round-trip them through lossy JavaScript strings or expose arbitrary SQL/filesystem access. Parser errors have variants and static messages but no source-span diagnostics.

Offset pages are stable for an unchanged database and query. Concurrent metadata or authorization changes can shift pages; each request gets a new read snapshot. A cursor alone does not solve multi-stage relevance/limited-candidate stability without carrying query/authorization generation and a snapshot or retained result set. The bounded offset API is sufficient for the prototype; persistent cursors are deferred.

Private managed-storage provisioning remains a prerequisite before production metadata is automatically stored by the desktop. SQLite is unencrypted, retained rows may be stale, normalization is not full Unicode case folding, and search is not hostile-filesystem containment. The Unix-specific backslash-name assertion was compiled out on Windows; no Linux/macOS execution or case-sensitive Windows-directory filesystem scan is claimed.

Dependency metadata was checked with locked Cargo metadata: the new direct `time 0.3.55` and its existing transitive `time-core`, `time-macros`, `deranged`, `num-conv` and `powerfmt` report MIT OR Apache-2.0. Existing `rusqlite 0.43.0` and `libsqlite3-sys 0.40.0` report MIT; SQLite's [public-domain notice](https://www.sqlite.org/copyright.html) remains applicable. `tempfile 3.27.0` reports MIT OR Apache-2.0. M3 adds no new external locked package version; it promotes an existing `time` version to a direct dependency and enables rusqlite functions/hooks. No missing package license/license-file metadata was found in this locked workspace query; that does not verify the contents or completeness of redistribution notices. Retain applicable MIT texts, chosen Apache license/notices and existing workspace redistribution obligations. This is not a complete legal review.

### Final local verification

The complete requested suite passed on 2026-12-04: npm format, lint, typecheck, test and build; workspace Rust formatting, all-target Clippy with warnings denied, tests, workspace build, independent search build and `git diff --check`. Rust commands used `--locked` and single-job compilation as requested. The ordinary workspace run passed 80 Rust tests (36 database, 17 indexer, 27 search; 12 unit and 68 integration), with zero failures and five expected ignored entries: four opt-in measurements and the worker helper invoked by its parent recovery test. One frontend test passed. The search release benchmark passed separately; the FTS release invocation passed both its comparison and small correctness test. Database/indexer benchmarks were not rerun.

Windows junction and access-denied cases passed in the full suite. A focused `--nocapture` rerun confirmed the Windows symlink test executed without an unavailable-privilege message. Unix-only behavior and actual Windows case-sensitive-directory scans remain unexecuted. No current GitHub Actions run or desktop runtime launch is claimed by this review.

The active branch is `feature/filename-search`; the index is unstaged. Tracked/untracked nonignored files were inspected, generated database/WAL/SHM/lock/backup/log/model/build paths are ignored, and no generated database or credential artifact was found in the commit set. The Apache project license and npm lockfile are unchanged. All changes remain local; no commit, push, merge or pull request was created. The backend is suitable for an M3 commit and controlled M3.1 prototype work with the documented limits; private managed-storage provisioning remains required before automatic production persistence.

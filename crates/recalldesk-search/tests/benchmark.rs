mod support;
use recalldesk_search::*;
use std::time::Instant;
use support::Fixture;

#[test]
#[ignore = "opt-in synthetic filename-search benchmark"]
fn synthetic_search_benchmark() {
    let capabilities = recalldesk_database::sqlite_capabilities().unwrap();
    println!(
        "SQLite={} FTS5={} trigram={}",
        capabilities.version, capabilities.fts5, capabilities.trigram
    );
    for count in [10_000usize, 100_000] {
        if std::env::var_os("RECALLDESK_SEARCH_BENCH_SMALL").is_some() && count > 10_000 {
            continue;
        }
        let fixture = Fixture::empty();
        fixture.seed(support::benchmark_records(count));
        let conn = fixture.raw();
        conn.execute_batch("DROP INDEX files_search_filename; DROP INDEX files_display_filename; DELETE FROM schema_migrations WHERE version=2; PRAGMA user_version=1; VACUUM;").unwrap();
        drop(conn);
        let baseline = std::fs::metadata(&fixture.path).unwrap().len();
        let start = Instant::now();
        let mut db = fixture.open();
        let migration = start.elapsed();
        let engine = SearchEngine::default();
        let token = CancellationToken::default();
        let context = ParseContext {
            reference_unix_seconds: 1700000000,
            utc_offset_seconds: 0,
        };
        for (label, text) in [
            ("exact", "assignment-000000.pdf mode:exact"),
            ("prefix_rare", "assignment-000 mode:prefix"),
            ("prefix_common", "assignment mode:prefix"),
            ("substring", "ignment mode:substring"),
            ("multi_token", "Java Assignment"),
            ("phrase", "\"Java Assignment\""),
            ("fuzzy", "assigmnent-000000 fuzzy:2"),
            ("path", "university scope:path"),
            ("filtered", "assignment ext:pdf size:>1000B"),
            ("sorted", "ext:pdf sort:-size"),
            ("page", "assignment limit:25 offset:25"),
            ("no_match", "definitely-nonexistent mode:substring"),
        ] {
            let query = engine.parse(text, context, &token).unwrap();
            let request = engine.candidate_request(&query).unwrap().unwrap();
            if matches!(
                label,
                "exact" | "prefix_rare" | "substring" | "sorted" | "no_match"
            ) {
                println!(
                    "records={count} plan={label}: {:?}",
                    db.explain_candidates(&request).unwrap()
                );
            }
            let mut timings = Vec::new();
            let mut retrieval = Vec::new();
            let mut steps = 0;
            let (mut results, mut candidates, mut limited) = (0, 0, 0);
            for _ in 0..20 {
                let start = Instant::now();
                let page = engine.search(&mut db, &query, &token).unwrap();
                timings.push(start.elapsed().as_secs_f64() * 1000.0);
                results = page.results.len();
                candidates = page.candidates_examined;
                steps = page.vm_steps_estimate;
                if page.status == SearchStatus::Limited {
                    limited += 1;
                }
                assert_ne!(page.status, SearchStatus::Cancelled);
            }
            // Separate additional samples attribute retrieval versus Rust work;
            // do not subtract independently measured wall times.
            for _ in 0..10 {
                let start = Instant::now();
                let batch = db.search_candidates(&request, &token).unwrap();
                retrieval.push(start.elapsed().as_secs_f64() * 1000.0);
                std::hint::black_box(batch);
            }
            // Full search minus retrieval is intentionally not reported as a
            // precise ranking profile: use a sampling profiler for that.
            timings.sort_by(f64::total_cmp);
            let n = timings.len();
            let median = (timings[n / 2 - 1] + timings[n / 2]) / 2.0;
            let p95 = timings[(n * 95).div_ceil(100) - 1];
            println!(
                "records={count} case={label} ms min={:.4} median={median:.4} p95={p95:.4} max={:.4} results={results} candidates={candidates} limited_runs={limited}/20",
                timings[0],
                timings[n - 1]
            );
            retrieval.sort_by(f64::total_cmp);
            println!(
                "records={count} case={label} retrieval_median_ms={:.4} full_search_vm_steps_approx={steps}",
                (retrieval[4] + retrieval[5]) / 2.0
            );
        }
        drop(db);
        let size = std::fs::metadata(&fixture.path).unwrap().len();
        println!(
            "records={count} db_bytes={size} baseline_without_search_indexes={baseline} index_overhead_bytes={} open_and_migrate_ms={:.3} cache=uncontrolled",
            size.saturating_sub(baseline),
            migration.as_secs_f64() * 1000.0
        );
    }
}

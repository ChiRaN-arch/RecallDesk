mod support;

use recalldesk_database::{CancellationToken, Database};
use recalldesk_fulltext::{FullTextEngine, FullTextPage, FullTextStatus};
use std::time::Instant;
use support::{Fixture, TestDocument};

fn measure_query(
    database: &mut Database,
    engine: &FullTextEngine,
    cancel: &CancellationToken,
    text: &str,
    expected_page_len: usize,
    expected_has_more: bool,
) -> (FullTextPage, u128, u128) {
    let query = engine.parse(text, cancel).unwrap();
    let warmup = engine.search(database, &query, cancel).unwrap();
    assert_eq!(warmup.status, FullTextStatus::Complete);
    assert_eq!(warmup.results.len(), expected_page_len);
    assert_eq!(warmup.has_more, expected_has_more);

    let mut timings = Vec::with_capacity(20);
    for _ in 0..20 {
        let start = Instant::now();
        let page = engine.search(database, &query, cancel).unwrap();
        assert_eq!(page.status, FullTextStatus::Complete);
        assert_eq!(page.results.len(), expected_page_len);
        assert_eq!(page.has_more, expected_has_more);
        timings.push(start.elapsed().as_micros());
    }
    timings.sort_unstable();
    (
        warmup,
        timings[timings.len() / 2],
        timings[(timings.len() * 95).div_ceil(100) - 1],
    )
}

#[test]
fn bounded_synthetic_query_relevance_and_latency_measurement() {
    let documents: Vec<_> = (0..250)
        .map(|index| {
            let text = if index % 20 == 0 {
                format!("needle rarephrase filler-{index}")
            } else {
                format!("common filler-{index} {}", "background ".repeat(index % 5))
            };
            TestDocument::completed(&format!("measure-{index:03}.txt"), &[&text])
        })
        .collect();
    let mut fixture = Fixture::new(documents);
    let engine = FullTextEngine::default();
    let cancel = CancellationToken::default();
    let (selective, selective_median, selective_p95) = measure_query(
        &mut fixture.database,
        &engine,
        &cancel,
        "needle rarephrase",
        13,
        false,
    );
    assert!(
        selective
            .results
            .iter()
            .all(|result| !result.citations.is_empty())
    );
    assert_eq!(selective.results[0].display_filename, "measure-000.txt");
    let (_, broad_median, broad_p95) =
        measure_query(&mut fixture.database, &engine, &cancel, "common", 50, true);
    let (_, empty_median, empty_p95) = measure_query(
        &mut fixture.database,
        &engine,
        &cancel,
        "absentterm",
        0,
        false,
    );
    eprintln!(
        "M5.D synthetic FTS queries: corpus_sources=250 selective_hits={} selective_median_us={} selective_p95_us={} broad_page=50+ broad_median_us={} broad_p95_us={} no_match_median_us={} no_match_p95_us={} top_file={}",
        selective.results.len(),
        selective_median,
        selective_p95,
        broad_median,
        broad_p95,
        empty_median,
        empty_p95,
        selective.results[0].display_filename
    );
}

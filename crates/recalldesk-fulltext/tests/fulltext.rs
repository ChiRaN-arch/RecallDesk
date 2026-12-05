mod support;

use recalldesk_database::{
    CancellationToken, ContentState, RootOptions, SyntheticContentPublication,
};
use recalldesk_fulltext::{
    FullTextEngine, FullTextError, FullTextLimitReason, FullTextLimits, FullTextStatus,
};
use support::{Fixture, TestDocument};

fn engine() -> FullTextEngine {
    FullTextEngine::default()
}

fn query(engine: &FullTextEngine, text: &str) -> recalldesk_fulltext::FullTextQuery {
    engine.parse(text, &CancellationToken::default()).unwrap()
}

fn search(fixture: &mut Fixture, text: &str) -> recalldesk_fulltext::FullTextPage {
    let engine = engine();
    let parsed = query(&engine, text);
    engine
        .search(
            &mut fixture.database,
            &parsed,
            &CancellationToken::default(),
        )
        .unwrap()
}

#[test]
fn terms_are_anded_phrases_are_positional_and_bm25_is_ordered() {
    let mut fixture = Fixture::new(vec![
        TestDocument::completed("short.txt", &["needle rare"]),
        TestDocument::completed(
            "long.txt",
            &["needle rare filler filler filler filler filler filler filler filler"],
        ),
        TestDocument::completed("separate.txt", &["needle", "rare"]),
    ]);
    let phrase = search(&mut fixture, "\"needle rare\"");
    assert_eq!(phrase.status, FullTextStatus::Complete);
    assert_eq!(
        phrase
            .results
            .iter()
            .map(|source| source.display_filename.as_str())
            .collect::<Vec<_>>(),
        vec!["short.txt", "long.txt"]
    );
    assert!(phrase.results[0].rank < phrase.results[1].rank);

    let terms = search(&mut fixture, "needle rare");
    assert_eq!(terms.results.len(), 2);
    assert!(
        terms
            .results
            .iter()
            .all(|source| source.display_filename != "separate.txt")
    );
    assert!(
        terms
            .results
            .iter()
            .all(|source| !source.citations.is_empty())
    );
}

#[test]
fn file_results_collapse_segment_hits_and_keep_partial_citations() {
    let mut fixture = Fixture::new(vec![
        TestDocument::partial(
            "multi.txt",
            &["common first", "common second", "common third"],
        ),
        TestDocument::completed("single.txt", &["common fourth"]),
    ]);
    let page = search(&mut fixture, "common limit:1");
    assert_eq!(page.results.len(), 1);
    assert_eq!(page.results[0].display_filename, "multi.txt");
    assert_eq!(page.results[0].state, ContentState::Partial);
    assert_eq!(page.results[0].citations.len(), 3);
    assert!(page.has_more);
    assert_eq!(page.results[0].citations[0].ordinal, 0);
    assert!(
        page.results[0].citations[0].snippet.len() <= FullTextLimits::default().max_snippet_bytes
    );
}

#[test]
fn equal_bm25_scores_use_stable_file_id_tie_breaks() {
    let mut fixture = Fixture::new(vec![
        TestDocument::completed("a.txt", &["same term"]),
        TestDocument::completed("b.txt", &["same term"]),
        TestDocument::completed("c.txt", &["same term"]),
    ]);
    let first = search(&mut fixture, "same");
    let again = search(&mut fixture, "same");
    let ids: Vec<_> = first.results.iter().map(|source| source.file_id).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted);
    assert_eq!(
        ids,
        again
            .results
            .iter()
            .map(|source| source.file_id)
            .collect::<Vec<_>>()
    );
}

#[test]
fn source_cap_is_applied_after_segment_deduplication() {
    let segments = vec!["common repeated"; 40];
    let mut fixture = Fixture::new(vec![
        TestDocument::completed("many-segments.txt", &segments),
        TestDocument::completed("one-segment.txt", &["common repeated"]),
    ]);
    let constrained = FullTextEngine::new(FullTextLimits {
        max_sources: 1,
        ..FullTextLimits::default()
    })
    .unwrap();
    let parsed = constrained
        .parse("common", &CancellationToken::default())
        .unwrap();
    let page = constrained
        .search(
            &mut fixture.database,
            &parsed,
            &CancellationToken::default(),
        )
        .unwrap();

    assert_eq!(page.results.len(), 1);
    assert_eq!(page.status, FullTextStatus::Limited);
    assert!(page.limits.contains(&FullTextLimitReason::Sources));
    assert!(page.has_more);
}

#[test]
fn metadata_filters_apply_to_authorized_sources() {
    let mut fixture = Fixture::new(vec![
        TestDocument::completed("wanted.pdf", &["needle alpha"]),
        TestDocument::partial("other.txt", &["needle beta"]),
    ]);
    let root_id = fixture.root_id;
    assert_eq!(
        search(
            &mut fixture,
            &format!("needle root:{root_id} ext:pdf state:completed")
        )
        .results
        .len(),
        1
    );
    assert_eq!(
        search(&mut fixture, "needle state:partial").results.len(),
        1
    );
    assert_eq!(search(&mut fixture, "needle hidden:true").results.len(), 0);
    assert_eq!(search(&mut fixture, "needle size:>=1B").results.len(), 2);
    assert_eq!(search(&mut fixture, "needle root:999999").results.len(), 0);
}

#[test]
fn disabled_captured_root_is_not_authorized_by_an_overlapping_enabled_root() {
    let mut fixture = Fixture::new(vec![TestDocument::completed(
        "nested/secret.txt",
        &["needle private"],
    )]);
    let child_root = fixture
        .database
        .register_root(
            &fixture.root.join("nested"),
            RootOptions {
                enabled: true,
                ..RootOptions::default()
            },
        )
        .unwrap();
    fixture
        .database
        .scan_root(child_root, &CancellationToken::default())
        .unwrap();
    fixture
        .database
        .update_root(
            fixture.root_id,
            RootOptions {
                enabled: false,
                ..RootOptions::default()
            },
        )
        .unwrap();

    assert!(search(&mut fixture, "needle").results.is_empty());
    assert!(
        search(&mut fixture, &format!("needle root:{child_root}"))
            .results
            .is_empty()
    );
}

#[test]
fn newer_claim_hides_previous_observation_until_atomic_republication() {
    let mut fixture = Fixture::new(vec![TestDocument::completed(
        "claim.txt",
        &["oldtoken remains"],
    )]);
    let stored = fixture
        .database
        .get_file(&fixture.root.join("claim.txt"))
        .unwrap()
        .unwrap();
    let observation = fixture
        .database
        .claim_synthetic_content(stored.id, fixture.root_id)
        .unwrap();
    assert!(search(&mut fixture, "oldtoken").results.is_empty());

    let replacement = "newtoken published";
    fixture
        .database
        .publish_synthetic_content(
            SyntheticContentPublication {
                observation: &observation,
                state: ContentState::Partial,
                parser_identity: "synthetic/test-v2",
                warning_summary: "bounded partial fixture",
            },
            1,
            Default::default(),
            &CancellationToken::default(),
            |_| {
                Ok(recalldesk_database::BorrowedContentSegment {
                    text: replacement,
                    location_kind: recalldesk_database::LocationKind::Line,
                    location_data: vec![0, 0, 0, 0],
                })
            },
        )
        .unwrap();
    assert!(search(&mut fixture, "oldtoken").results.is_empty());
    let page = search(&mut fixture, "newtoken");
    assert_eq!(page.results.len(), 1);
    assert_eq!(page.results[0].state, ContentState::Partial);
}

#[test]
fn malformed_queries_and_fts_operator_injection_are_safe() {
    let mut fixture = Fixture::new(vec![
        TestDocument::completed("one.txt", &["needle safe content"]),
        TestDocument::completed("two.txt", &["or near not content"]),
    ]);
    let engine = engine();
    for bad in [
        "",
        "   ",
        "!!!",
        "root:1",
        "\"unterminated",
        "\"\"",
        "\"!!!\"",
        "unknown:value",
        "root:-1",
        "state:failed",
        "size:>0 size:<0",
        "limit:0",
        "offset:1001",
        "term\"tail",
        "nul\0byte",
    ] {
        assert!(
            matches!(
                engine.parse(bad, &CancellationToken::default()),
                Err(FullTextError::InvalidQuery(_))
            ),
            "{bad:?}"
        );
    }
    assert!(matches!(
        engine.parse(&"x".repeat(4097), &CancellationToken::default()),
        Err(FullTextError::InvalidQuery(_))
    ));
    let extended_query = FullTextEngine::new(FullTextLimits {
        max_query_bytes: 8192,
        ..FullTextLimits::default()
    })
    .unwrap();
    let parsed = extended_query
        .parse(&"x".repeat(5000), &CancellationToken::default())
        .unwrap();
    let page = extended_query
        .search(
            &mut fixture.database,
            &parsed,
            &CancellationToken::default(),
        )
        .unwrap();
    assert!(page.results.is_empty());

    let page = search(&mut fixture, "needle OR * NEAR");
    assert!(page.results.is_empty());
    assert!(
        search(&mut fixture, "needle ext:pdf'); DROP TABLE files;--")
            .results
            .is_empty()
    );
    assert_eq!(fixture.database.file_count().unwrap(), 2);
}

#[test]
fn unicode_terms_and_phrases_follow_unicode61_tokenization() {
    let mut fixture = Fixture::new(vec![
        TestDocument::completed("unicode.txt", &["Café 東京資料"]),
        TestDocument::completed("other.txt", &["cafe unrelated"]),
    ]);
    let accent = search(&mut fixture, "Café");
    assert_eq!(accent.results.len(), 2);
    let unicode = accent
        .results
        .iter()
        .find(|result| result.display_filename == "unicode.txt")
        .unwrap();
    assert_eq!(unicode.citations[0].snippet, "Café 東京資料");
    assert_eq!(
        unicode.citations[0].highlights,
        vec![recalldesk_database::ContentHighlight {
            start_char: 0,
            end_char: 4
        }]
    );
    assert_eq!(search(&mut fixture, "cafe").results.len(), 2);
    assert_eq!(search(&mut fixture, "\"東京資料\"").results.len(), 1);
}

#[test]
fn query_work_limit_and_cancellation_are_visible() {
    let mut fixture = Fixture::new(
        (0..100)
            .map(|index| {
                TestDocument::completed(
                    &format!("doc-{index:03}.txt"),
                    &["repeated bounded synthetic token"],
                )
            })
            .collect(),
    );
    let constrained = FullTextEngine::new(FullTextLimits {
        max_vm_steps: 1000,
        ..FullTextLimits::default()
    })
    .unwrap();
    let parsed = constrained
        .parse("repeated", &CancellationToken::default())
        .unwrap();
    let page = constrained
        .search(
            &mut fixture.database,
            &parsed,
            &CancellationToken::default(),
        )
        .unwrap();
    assert_eq!(page.status, FullTextStatus::Limited);
    assert!(page.limits.contains(&FullTextLimitReason::SqliteWork));
    assert!(page.results.is_empty());

    let cancel = CancellationToken::default();
    cancel.cancel();
    let page = engine()
        .search(
            &mut fixture.database,
            &query(&engine(), "repeated"),
            &cancel,
        )
        .unwrap();
    assert_eq!(page.status, FullTextStatus::Cancelled);
}

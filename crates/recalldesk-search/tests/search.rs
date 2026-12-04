mod support;
use recalldesk_database::{RootOptions, SessionState, encode_native_path};
use recalldesk_search::*;
use support::Fixture;

fn context() -> ParseContext {
    ParseContext {
        reference_unix_seconds: 1700000000,
        utc_offset_seconds: 19800,
    }
}
fn run(fixture: &Fixture, text: &str) -> SearchPage {
    let engine = SearchEngine::default();
    let cancel = CancellationToken::default();
    let query = engine.parse(text, context(), &cancel).unwrap();
    engine.search(&mut fixture.open(), &query, &cancel).unwrap()
}
fn names(page: &SearchPage) -> Vec<&str> {
    page.results
        .iter()
        .map(|r| r.metadata.display_filename.as_str())
        .collect()
}

#[test]
fn exact_stem_prefix_and_substring_ranking() {
    let fixture = Fixture::new(&[
        "assignment",
        "assignment.pdf",
        "assignment-notes.txt",
        "java_assignment.pdf",
        "myassignment.txt",
        "assigment.txt",
    ]);
    let page = run(&fixture, "assignment");
    assert_eq!(page.status, SearchStatus::Complete);
    assert_eq!(
        page.results.iter().map(|r| r.category).collect::<Vec<_>>(),
        vec![
            MatchCategory::ExactFilename,
            MatchCategory::ExactStem,
            MatchCategory::Prefix,
            MatchCategory::CompleteWord,
            MatchCategory::Substring
        ]
    );
    assert_eq!(
        names(&run(&fixture, "assignment mode:exact")),
        vec!["assignment"]
    );
    assert_eq!(
        names(&run(&fixture, "assignment mode:stem")),
        vec!["assignment", "assignment.pdf"]
    );
    assert_eq!(run(&fixture, "assignment mode:prefix").results.len(), 3);
    assert_eq!(run(&fixture, "assign mode:substring").results.len(), 5);
}

#[test]
fn stem_match_is_retrieved_before_a_broad_prefix_is_clipped() {
    let fixture = Fixture::empty();
    fixture.seed(
        (0..100)
            .map(|i| (format!("assignment-{i:03}.txt"), 1))
            .chain([("assignment.pdf".into(), 1), ("assignment".into(), 1)]),
    );
    let engine = SearchEngine::new(SearchLimits {
        max_candidates: 30,
        ..SearchLimits::default()
    })
    .unwrap();
    let token = CancellationToken::default();
    let query = engine.parse("assignment", context(), &token).unwrap();
    let page = engine.search(&mut fixture.open(), &query, &token).unwrap();
    assert_eq!(page.status, SearchStatus::Limited);
    assert_eq!(page.results[0].metadata.display_filename, "assignment");
    assert_eq!(page.results[0].category, MatchCategory::ExactFilename);
    assert_eq!(page.results[1].metadata.display_filename, "assignment.pdf");
    assert_eq!(page.results[1].category, MatchCategory::ExactStem);
}

#[test]
fn dotted_stem_is_not_displaced_by_nonmatching_exact_filenames() {
    let fixture = Fixture::empty();
    fixture.seed(
        (0..40)
            .map(|n| (format!("dir{n}/report.pdf"), 1))
            .chain(std::iter::once(("report.pdf.txt".into(), 1))),
    );
    let engine = SearchEngine::new(SearchLimits {
        max_candidates: 30,
        ..SearchLimits::default()
    })
    .unwrap();
    let token = CancellationToken::default();
    let query = engine
        .parse("report.pdf mode:stem", context(), &token)
        .unwrap();
    let page = engine.search(&mut fixture.open(), &query, &token).unwrap();
    assert_eq!(page.status, SearchStatus::Complete);
    assert_eq!(names(&page), vec!["report.pdf.txt"]);
}

#[test]
fn parent_filters_apply_before_candidate_limits_and_use_native_separators() {
    let fixture = Fixture::empty();
    fixture.seed(
        (0..40)
            .map(|n| (format!("needle-{n}.txt"), 1))
            .chain(std::iter::once(("needle-directory/wanted.txt".into(), 1))),
    );
    let engine = SearchEngine::new(SearchLimits {
        max_candidates: 30,
        ..SearchLimits::default()
    })
    .unwrap();
    let token = CancellationToken::default();
    for text in ["path:needle", "needle scope:path"] {
        let query = engine.parse(text, context(), &token).unwrap();
        let page = engine.search(&mut fixture.open(), &query, &token).unwrap();
        assert_eq!(page.status, SearchStatus::Complete);
        assert_eq!(names(&page), vec!["wanted.txt"]);
    }
    let root = fixture.root.to_string_lossy().replace('\\', "\\\\");
    assert_eq!(
        run(&fixture, &format!("\"{root}\" scope:path mode:exact"))
            .results
            .len(),
        25
    );
    #[cfg(unix)]
    {
        let fixture = Fixture::new(&["literal\\needle.txt"]);
        assert!(run(&fixture, "needle scope:path").results.is_empty());
    }
}

#[test]
fn fuzzy_typo_coverage_and_prefix_misses_are_explicit() {
    let fixture = Fixture::new(&["assignment.pdf"]);
    for (text, matched) in [
        ("xssignment", false),
        ("axsignment", false),
        ("assignxent", true),
        ("assignmenx", true),
        ("assigment", true),
        ("assignmment", true),
        ("assigmnent", true),
        ("sasignment", false),
    ] {
        let page = run(&fixture, &format!("{text} fuzzy:2"));
        assert_eq!(!page.results.is_empty(), matched, "{text}");
        assert_eq!(page.status, SearchStatus::Limited);
        assert!(page.limits.contains(&LimitReason::FuzzyHeuristic));
    }
}

#[test]
fn exact_and_phrase_path_modes_filter_before_candidate_limit() {
    let fixture = Fixture::empty();
    fixture.seed(
        (0..40)
            .map(|n| (format!("needle-{n}/entry.txt"), 1))
            .chain(std::iter::once(("needle/wanted.txt".into(), 1))),
    );
    let engine = SearchEngine::new(SearchLimits {
        max_candidates: 30,
        ..SearchLimits::default()
    })
    .unwrap();
    let token = CancellationToken::default();
    let path = fixture
        .root
        .join("needle")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let query = engine
        .parse(
            &format!("\"{path}\" scope:path mode:exact"),
            context(),
            &token,
        )
        .unwrap();
    let page = engine.search(&mut fixture.open(), &query, &token).unwrap();
    assert_eq!(page.status, SearchStatus::Complete);
    assert_eq!(names(&page), vec!["wanted.txt"]);
    let fixture = Fixture::empty();
    fixture.seed(
        (0..40)
            .map(|n| (format!("java-{n}-assignment/entry.txt"), 1))
            .chain(std::iter::once(("java assignment/wanted.txt".into(), 1))),
    );
    let query = engine
        .parse("java assignment scope:path mode:phrase", context(), &token)
        .unwrap();
    let page = engine.search(&mut fixture.open(), &query, &token).unwrap();
    assert_eq!(page.status, SearchStatus::Complete);
    assert_eq!(names(&page), vec!["wanted.txt"]);
}

#[test]
fn malformed_queries_and_extreme_date_contexts_return_structured_errors() {
    let engine = SearchEngine::default();
    let token = CancellationToken::default();
    for text in [
        "\"\"",
        "path:\"\"",
        "abc\0def",
        "size:==1",
        "size:1.5MB",
        "modified:<=2023-01-01",
        "ext:../pdf",
        "fuzzy:1 scope:path abc",
        "fuzzy:1 mode:prefix abc",
        "created:>=2024-01-02 created:<2024-01-01",
        "root:9223372036854775808",
    ] {
        assert!(
            matches!(
                engine.parse(text, context(), &token),
                Err(SearchError::InvalidQuery(_))
            ),
            "{text}"
        );
    }
    assert!(matches!(
        engine.parse(
            "modified:today",
            ParseContext {
                reference_unix_seconds: 253_402_300_799,
                utc_offset_seconds: 86_399
            },
            &token
        ),
        Err(SearchError::InvalidQuery(_))
    ));
    let query = engine
        .parse("\"C:\\\\synthetic\" \"100%_\"", context(), &token)
        .unwrap();
    assert_eq!(query.terms[0].text, "C:\\synthetic");
    assert_eq!(query.terms[1].text, "100%_");
}

#[test]
fn tokens_quotes_punctuation_and_unicode_case() {
    let fixture = Fixture::new(&[
        "Java Assignment.pdf",
        "Java_Final_Assignment.pdf",
        "ÉCOLE.txt",
        "資料まとめ.txt",
        "archive.tar.gz",
        "README",
        "100%_done.txt",
    ]);
    assert_eq!(run(&fixture, "Java assignment").results.len(), 2);
    assert_eq!(
        names(&run(&fixture, "\"Java Assignment\"")),
        vec!["Java Assignment.pdf"]
    );
    assert_eq!(names(&run(&fixture, "école")), vec!["ÉCOLE.txt"]);
    assert!(run(&fixture, "école case:sensitive").results.is_empty());
    assert_eq!(run(&fixture, "ÉCOLE case:sensitive").results.len(), 1);
    assert_eq!(run(&fixture, "資料").results.len(), 1);
    assert_eq!(run(&fixture, "ext:tar.gz").results.len(), 1);
    assert_eq!(run(&fixture, "README").results.len(), 1);
    assert_eq!(names(&run(&fixture, "\"%_\"")), vec!["100%_done.txt"]);
}

#[test]
fn extension_filter_does_not_invent_an_extension_for_dotfiles() {
    let fixture = Fixture::new(&[".pdf", "file.pdf", "zero"]);
    assert_eq!(names(&run(&fixture, "ext:pdf")), vec!["file.pdf"]);
    fixture
        .raw()
        .execute("UPDATE files SET size=0 WHERE display_filename='zero'", [])
        .unwrap();
    assert_eq!(names(&run(&fixture, "size:0B")), vec!["zero"]);
}

#[test]
fn filters_path_dates_and_null_metadata() {
    let fixture = Fixture::new(&[
        "university/Java Assignment.pdf",
        "elsewhere/Java Notes.java",
        "university/small.pdf",
    ]);
    assert_eq!(
        names(&run(
            &fixture,
            "Java ext:pdf path:university size:>=100B size:<200B"
        )),
        vec!["Java Assignment.pdf"]
    );
    assert_eq!(run(&fixture, "university scope:path").results.len(), 2);
    assert_eq!(run(&fixture, "modified:today").results.len(), 3);
    assert!(run(&fixture, "modified:2020-01-01").results.is_empty());
    fixture.raw().execute("UPDATE files SET modified_s=NULL,modified_ns=NULL,created_s=NULL,created_ns=NULL WHERE display_filename='small.pdf'",[]).unwrap();
    assert_eq!(run(&fixture, "modified:today").results.len(), 2);
    assert_eq!(run(&fixture, "created:today").results.len(), 2);
    fixture
        .raw()
        .execute(
            "UPDATE files SET hidden=1 WHERE display_filename='small.pdf'",
            [],
        )
        .unwrap();
    assert_eq!(names(&run(&fixture, "hidden:true")), vec!["small.pdf"]);
}

#[test]
fn parser_rejects_bad_filters_limits_and_quoting() {
    let engine = SearchEngine::default();
    let token = CancellationToken::default();
    for query in [
        "size:>oops",
        "size:<0B",
        "size:>18446744073709551615GB",
        "modified:nope",
        "created:2023-02-30",
        "ext:",
        "foo:bar",
        "\"unterminated",
        "root:-1",
        "fuzzy:3",
        "limit:999999",
        "offset:999999",
        "size:>20MB size:<10KB",
    ] {
        assert!(engine.parse(query, context(), &token).is_err(), "{query}");
    }
    assert!(engine.parse(&"x".repeat(4097), context(), &token).is_err());
    assert!(
        engine
            .parse(&vec!["x"; 33].join(" "), context(), &token)
            .is_err()
    );
    assert!(
        engine
            .parse(&vec!["ext:pdf"; 17].join(" "), context(), &token)
            .is_err()
    );
    assert_eq!(
        engine.parse("\"a\\\"b\"", context(), &token).unwrap().terms[0].text,
        "a\"b"
    );
    let today = engine.parse("modified:today", context(), &token).unwrap();
    assert_eq!(
        today.filters.modified_until.unwrap() - today.filters.modified_from.unwrap(),
        86400
    );
}

#[test]
fn sorting_pagination_empty_no_match_and_injection_text() {
    let fixture = Fixture::new(&[
        "file-b.txt",
        "file-a.txt",
        "file-c.txt",
        "file '); DROP TABLE files; --.txt",
    ]);
    let page = run(&fixture, "file sort:name limit:2");
    assert_eq!(page.results.len(), 2);
    assert!(page.has_more_in_candidates);
    let next = run(&fixture, "file sort:name limit:2 offset:2");
    assert_eq!(next.results.len(), 2);
    assert!(!next.has_more_in_candidates);
    assert!(
        page.results
            .iter()
            .all(|a| next.results.iter().all(|b| a.metadata.id != b.metadata.id))
    );
    let largest = run(&fixture, "file sort:-size limit:1");
    assert_eq!(largest.results[0].metadata.size, 400);
    assert!(run(&fixture, "").results.is_empty());
    assert!(run(&fixture, "nonexistent").results.is_empty());
    assert_eq!(
        run(&fixture, "\"'); DROP TABLE files; --\"").results.len(),
        1
    );
    assert_eq!(fixture.open().file_count().unwrap(), 4);
    assert_eq!(names(&run(&fixture, "file")), names(&run(&fixture, "file")));
}

#[test]
fn fuzzy_is_bounded_and_exact_match_outranks_typo() {
    let fixture = Fixture::new(&[
        "assignment.pdf",
        "assigment.pdf",
        "assessment.pdf",
        "xssignment.pdf",
    ]);
    let page = run(&fixture, "assignment fuzzy:1");
    assert_eq!(page.status, SearchStatus::Limited);
    assert!(page.limits.contains(&LimitReason::FuzzyHeuristic));
    assert_eq!(page.results[0].category, MatchCategory::ExactStem);
    assert!(
        page.results
            .iter()
            .any(|r| r.metadata.display_filename == "assigment.pdf"
                && r.category == MatchCategory::Fuzzy)
    );
    assert!(
        !page
            .results
            .iter()
            .any(|r| r.metadata.display_filename == "xssignment.pdf")
    );
}

#[test]
fn authorization_deduplicates_and_never_exposes_disabled_memberships() {
    let fixture = Fixture::new(&["nested/assignment.pdf"]);
    std::fs::create_dir(fixture.root.join("nested")).unwrap();
    let mut db = fixture.open();
    let child = db
        .register_root(&fixture.root.join("nested"), RootOptions::default())
        .unwrap();
    drop(db);
    let conn = fixture.raw();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    conn.execute(
        "INSERT INTO sessions(root_id,state,started_ms,ended_ms) VALUES(?1,'completed',1,2)",
        [child],
    )
    .unwrap();
    let session = conn.last_insert_rowid();
    conn.execute(
        "INSERT INTO memberships SELECT ?1,id,?2 FROM files",
        rusqlite::params![child, session],
    )
    .unwrap();
    drop(conn);
    assert_eq!(run(&fixture, "assignment").results.len(), 1);
    let mut db = fixture.open();
    db.update_root(
        fixture.root_id,
        RootOptions {
            enabled: false,
            ..RootOptions::default()
        },
    )
    .unwrap();
    drop(db);
    let page = run(&fixture, "assignment");
    assert_eq!(page.results.len(), 1);
    assert_eq!(page.results[0].metadata.observation.root_id, child);
    assert!(
        run(&fixture, &format!("assignment root:{}", fixture.root_id))
            .results
            .is_empty()
    );
    let mut db = fixture.open();
    db.remove_root(child).unwrap();
    drop(db);
    assert!(run(&fixture, "assignment").results.is_empty());
    assert_eq!(fixture.open().file_count().unwrap(), 1);
}

#[test]
fn every_candidate_strategy_sorts_and_pages_only_enabled_memberships() {
    let fixture = Fixture::new(&[
        "nested/assignment.pdf",
        "nested/assigment.pdf",
        "private/assignment-secret.pdf",
        "private/assigment-secret.pdf",
    ]);
    std::fs::create_dir(fixture.root.join("nested")).unwrap();
    let mut db = fixture.open();
    let child = db
        .register_root(&fixture.root.join("nested"), RootOptions::default())
        .unwrap();
    let child_path = db.root(child).unwrap().unwrap().path;
    drop(db);
    let conn = fixture.raw();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    conn.execute(
        "INSERT INTO sessions(root_id,state,started_ms,ended_ms) VALUES(?1,'completed',1,2)",
        [child],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO memberships SELECT ?1,id,?2 FROM files WHERE id IN (1,2)",
        rusqlite::params![child, conn.last_insert_rowid()],
    )
    .unwrap();
    drop(conn);
    let mut db = fixture.open();
    db.update_root(
        fixture.root_id,
        RootOptions {
            enabled: false,
            ..RootOptions::default()
        },
    )
    .unwrap();
    drop(db);
    for query in [
        "assignment.pdf mode:exact",
        "assignment mode:stem",
        "assi mode:prefix",
        "ignment mode:substring",
        "assignment fuzzy:1",
        "nested scope:path",
        "ext:pdf sort:-size",
        "ext:pdf sort:name limit:1 offset:1",
    ] {
        let page = run(&fixture, query);
        assert!(!page.results.is_empty(), "{query}");
        assert!(page.candidates_examined <= 2, "{query}");
        for result in page.results {
            assert!(result.metadata.id <= 2, "{query}");
            assert_eq!(result.metadata.observation.root_id, child);
            assert_eq!(result.metadata.observation.root_path, child_path);
            assert_eq!(result.freshness, Freshness::LastObserved);
        }
        assert!(
            run(&fixture, &format!("{query} root:{}", fixture.root_id))
                .results
                .is_empty()
        );
        assert!(
            !run(&fixture, &format!("{query} root:{child}"))
                .results
                .is_empty()
        );
    }
    let mut db = fixture.open();
    db.remove_root(child).unwrap();
    drop(db);
    for query in [
        "assignment",
        "assignment fuzzy:2",
        "ext:pdf sort:-size",
        "nested scope:path",
    ] {
        assert!(run(&fixture, query).results.is_empty(), "{query}");
    }
}

#[test]
fn last_observed_semantics_and_index_updates_survive_reopen() {
    let fixture = Fixture::new(&["assignment.pdf"]);
    let page = run(&fixture, "assignment");
    let first = &page.results[0];
    assert!(!first.metadata.path.exists());
    assert_eq!(first.freshness, Freshness::LastObserved);
    assert_eq!(first.metadata.observation.state, SessionState::Completed);
    assert_eq!(first.metadata.observation.ended_ms, Some(1700000000100));
    // Indexes are on authoritative rows: ordinary SQLite updates cannot leave a shadow table stale.
    let conn = fixture.raw();
    conn.execute("UPDATE files SET display_filename='renamed.pdf',search_filename='renamed.pdf' WHERE path=?1",[encode_native_path(&fixture.root.join("assignment.pdf"))]).unwrap();
    drop(conn);
    assert!(run(&fixture, "assignment").results.is_empty());
    assert_eq!(run(&fixture, "renamed").results.len(), 1);
    let db = fixture.open();
    assert!(db.contains_path(&first.metadata.path).unwrap());
}

#[test]
fn database_failure_is_an_error_and_does_not_leave_a_search_handler_installed() {
    let fixture = Fixture::new(&["assignment.pdf"]);
    fixture
        .raw()
        .execute("UPDATE files SET path=x'00'", [])
        .unwrap();
    let mut db = fixture.open();
    let token = CancellationToken::default();
    let engine = SearchEngine::default();
    let query = engine.parse("assignment", context(), &token).unwrap();
    assert!(matches!(
        engine.search(&mut db, &query, &token),
        Err(SearchError::Database(
            recalldesk_database::Error::InvalidPathEncoding
        ))
    ));
    assert_eq!(db.file_count().unwrap(), 1);
    token.cancel();
    assert_eq!(db.file_count().unwrap(), 1);
    drop(db);
    fixture
        .raw()
        .execute(
            "UPDATE files SET path=?1",
            [encode_native_path(&fixture.root.join("assignment.pdf"))],
        )
        .unwrap();
    assert_eq!(run(&fixture, "assignment").status, SearchStatus::Complete);
}

#[test]
fn cancellation_and_work_memory_candidate_limits_are_explicit() {
    let fixture = Fixture::empty();
    fixture.seed((0..500).map(|n| (format!("file{n:06}.txt"), 1)));
    let token = CancellationToken::default();
    token.cancel();
    let engine = SearchEngine::default();
    assert!(matches!(
        engine.parse("file", context(), &token),
        Err(SearchError::Cancelled)
    ));
    assert_eq!(
        engine
            .search(&mut fixture.open(), &SearchQuery::default(), &token)
            .unwrap()
            .status,
        SearchStatus::Cancelled
    );
    let engine = SearchEngine::new(SearchLimits {
        max_candidates: 30,
        ..SearchLimits::default()
    })
    .unwrap();
    let query = engine
        .parse("file", context(), &CancellationToken::default())
        .unwrap();
    let page = engine
        .search(&mut fixture.open(), &query, &CancellationToken::default())
        .unwrap();
    assert_eq!(page.status, SearchStatus::Limited);
    assert!(page.candidates_examined <= 30);
    let engine = SearchEngine::new(SearchLimits {
        max_vm_steps: 1000,
        ..SearchLimits::default()
    })
    .unwrap();
    let query = engine
        .parse(
            "nonexistent mode:substring",
            context(),
            &CancellationToken::default(),
        )
        .unwrap();
    let mut db = fixture.open();
    let page = engine
        .search(&mut db, &query, &CancellationToken::default())
        .unwrap();
    assert!(page.limits.contains(&LimitReason::SqliteWork));
    // The scoped progress handler must not poison subsequent database operations.
    assert_eq!(db.file_count().unwrap(), 500);
    drop(db);
    let engine = SearchEngine::new(SearchLimits {
        max_candidate_bytes: 1024,
        ..SearchLimits::default()
    })
    .unwrap();
    let query = engine
        .parse("file", context(), &CancellationToken::default())
        .unwrap();
    let page = engine
        .search(&mut fixture.open(), &query, &CancellationToken::default())
        .unwrap();
    assert!(page.limits.contains(&LimitReason::CandidateMemory));
}

#[test]
fn sqlite_capabilities_and_indexed_plans_are_actual() {
    let caps = recalldesk_database::sqlite_capabilities().unwrap();
    println!(
        "SQLite={} FTS5={} trigram={}",
        caps.version, caps.fts5, caps.trigram
    );
    let fixture = Fixture::new(&["assignment.pdf"]);
    let engine = SearchEngine::default();
    for text in ["assignment.pdf mode:exact", "assign mode:prefix"] {
        let query = engine
            .parse(text, context(), &CancellationToken::default())
            .unwrap();
        let request = engine.candidate_request(&query).unwrap().unwrap();
        let plans = fixture.open().explain_candidates(&request).unwrap();
        println!("plan={plans:?}");
        assert!(
            plans
                .iter()
                .any(|p| p.contains("SEARCH f USING INDEX files_search_filename"))
        );
    }
}

#[test]
fn scanner_upserts_keep_indexes_and_filters_current_without_touching_originals() {
    let fixture = tempfile::Builder::new()
        .prefix(".search-test-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    let root = fixture.path().join("files");
    std::fs::create_dir(&root).unwrap();
    let file = root.join("assignment.pdf");
    std::fs::write(&file, b"a").unwrap();
    let mut db = recalldesk_database::Database::open(
        &fixture.path().join("metadata.sqlite3"),
        recalldesk_database::DatabaseOptions::default(),
    )
    .unwrap();
    let root_id = db.register_root(&root, RootOptions::default()).unwrap();
    db.scan_root(root_id, &CancellationToken::default())
        .unwrap();
    let engine = SearchEngine::default();
    let query = engine
        .parse(
            "assignment.pdf mode:exact",
            context(),
            &CancellationToken::default(),
        )
        .unwrap();
    let first = engine
        .search(&mut db, &query, &CancellationToken::default())
        .unwrap();
    let id = first.results[0].metadata.id;
    assert_eq!(first.results[0].metadata.size, 1);
    std::fs::write(&file, b"updated").unwrap();
    db.scan_root(root_id, &CancellationToken::default())
        .unwrap();
    let updated = engine
        .search(&mut db, &query, &CancellationToken::default())
        .unwrap();
    assert_eq!(
        (
            updated.results[0].metadata.id,
            updated.results[0].metadata.size
        ),
        (id, 7)
    );
    db.remove_root(root_id).unwrap();
    assert!(
        engine
            .search(&mut db, &query, &CancellationToken::default())
            .unwrap()
            .results
            .is_empty()
    );
    assert_eq!(std::fs::read(file).unwrap(), b"updated");
}

#[test]
fn cancellation_during_path_scan_is_not_exhaustive_success() {
    let fixture = Fixture::empty();
    fixture.seed((0..50_000).map(|n| (format!("file{n:06}.txt"), 1)));
    let engine = SearchEngine::new(SearchLimits {
        max_vm_steps: 50_000_000,
        ..SearchLimits::default()
    })
    .unwrap();
    let token = CancellationToken::default();
    let query = engine
        .parse("nonexistent scope:path", context(), &token)
        .unwrap();
    let mut db = fixture.open();
    let signal = token.clone();
    let worker = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(2));
        signal.cancel();
    });
    let page = engine.search(&mut db, &query, &token).unwrap();
    worker.join().unwrap();
    assert_eq!(page.status, SearchStatus::Cancelled);
    assert_eq!(db.file_count().unwrap(), 50_000);
}

#[test]
fn bounded_fuzzy_work_and_candidates_are_reported() {
    let fixture = Fixture::new(&[
        "assignment.pdf",
        "assigment.pdf",
        "assessment.pdf",
        "argument.pdf",
    ]);
    let engine = SearchEngine::new(SearchLimits {
        max_fuzzy_candidates: 1,
        max_fuzzy_work: 1,
        ..SearchLimits::default()
    })
    .unwrap();
    let token = CancellationToken::default();
    let query = engine
        .parse("assigmnent fuzzy:2", context(), &token)
        .unwrap();
    let page = engine.search(&mut fixture.open(), &query, &token).unwrap();
    assert_eq!(page.status, SearchStatus::Limited);
    assert!(page.limits.contains(&LimitReason::FuzzyCandidates));
    assert!(page.limits.contains(&LimitReason::FuzzyWork));
}

#[test]
fn all_metadata_sort_fields_and_timezone_boundaries_are_deterministic() {
    let fixture = Fixture::new(&["b.txt", "a.txt", "c.txt"]);
    let conn = fixture.raw();
    conn.execute("UPDATE files SET modified_s=NULL,modified_ns=NULL,created_s=NULL,created_ns=NULL WHERE display_filename='b.txt'",[]).unwrap();
    conn.execute("UPDATE files SET modified_s=1699999999,created_s=1699999999 WHERE display_filename='c.txt'",[]).unwrap();
    drop(conn);
    for text in [
        "ext:txt sort:modified",
        "ext:txt sort:-modified",
        "ext:txt sort:created",
        "ext:txt sort:-created",
    ] {
        assert_eq!(names(&run(&fixture, text)).last(), Some(&"b.txt"));
    }
    assert_eq!(
        names(&run(&fixture, "ext:txt sort:name")),
        vec!["a.txt", "b.txt", "c.txt"]
    );
    assert_eq!(
        names(&run(&fixture, "ext:txt sort:path")),
        vec!["a.txt", "b.txt", "c.txt"]
    );
    let parsed = SearchEngine::default()
        .parse("modified:today", context(), &CancellationToken::default())
        .unwrap();
    assert_eq!(parsed.filters.modified_from, Some(1699986600));
    assert_eq!(parsed.filters.modified_until, Some(1700073000));
}

#[cfg(windows)]
#[test]
fn lossy_display_search_returns_lossless_native_identity() {
    use std::os::windows::ffi::OsStringExt;
    let fixture = Fixture::new(&["placeholder.txt"]);
    let name = std::ffi::OsString::from_wide(&[
        b'a' as u16,
        0xd800,
        b'.' as u16,
        b't' as u16,
        b'x' as u16,
        b't' as u16,
    ]);
    let path = fixture.root.join(&name);
    let display = name.to_string_lossy();
    fixture
        .raw()
        .execute(
            "UPDATE files SET path=?1,filename=?2,display_filename=?3,search_filename=?4",
            rusqlite::params![
                encode_native_path(&path),
                encode_native_path(std::path::Path::new(&name)),
                &display,
                display.to_lowercase()
            ],
        )
        .unwrap();
    let result = run(&fixture, "\"a�\"");
    assert_eq!(result.results.len(), 1);
    assert_eq!(result.results[0].metadata.path, path);
}

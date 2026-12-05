use recalldesk_app::*;
use std::{
    fs,
    time::{Duration, Instant},
};
fn call(service: &Service, request: Request) -> Result<Reply> {
    service
        .submit(request)?
        .blocking_recv()
        .map_err(|_| AppError::worker())?
}
fn status(service: &Service, request: Request) -> Snapshot {
    match call(service, request).unwrap() {
        Reply::Status(status) => status,
        _ => panic!("expected status"),
    }
}
fn input(service: &Service, id: u64, text: &str) -> SearchInput {
    SearchInput {
        request_id: id,
        generation: service.status().unwrap().generation,
        mode: SearchMode::Filename,
        text: text.into(),
        category: "all".into(),
        extension: String::new(),
        size: "any".into(),
        modified: String::new(),
        root_id: None,
        sort: "relevance".into(),
        limit: 25,
        offset: 0,
        fuzzy: false,
        utc_offset_seconds: 0,
    }
}
fn page(service: &Service, id: u64, text: &str) -> PageDto {
    match call(service, Request::Search(input(service, id, text))).unwrap() {
        Reply::Page(page) => page,
        _ => panic!("expected page"),
    }
}
#[test]
fn initialization_is_idempotent_and_shutdown_stops_future_requests() {
    let service = Service::new().unwrap();
    assert!(!service.status().unwrap().ready);
    let first = status(&service, Request::Initialize);
    let next = status(&service, Request::Initialize);
    assert_eq!(first.generation, next.generation);
    assert!(next.ready);
    assert_eq!(next.records, 0);
    service.shutdown().unwrap();
    assert!(!service.status().unwrap().ready);
    assert!(service.submit(Request::Initialize).is_err());
}
#[test]
fn demonstration_uses_real_discovery_search_filters_and_cleanup() {
    let service = Service::new().unwrap();
    status(&service, Request::Initialize);
    let start = Instant::now();
    let loaded = status(&service, Request::LoadDemo);
    let root_id = loaded.roots[0].id;
    assert_eq!(loaded.records, 96);
    assert!(loaded.demo_loaded);
    assert_eq!(loaded.scan.committed, 96);
    assert_eq!(loaded.scan.state, "completed");
    let first = page(&service, 1, "");
    assert_eq!(first.results.len(), 25);
    assert!(first.has_more);
    assert!(
        first
            .results
            .iter()
            .all(|r| !std::path::Path::new(&r.display_path).is_absolute())
    );
    assert!(
        first
            .results
            .iter()
            .all(|r| r.synthetic && r.freshness == "LastObserved")
    );
    let mut query = input(&service, 2, "");
    query.category = "images".into();
    query.sort = "name".into();
    let Reply::Page(images) = call(&service, Request::Search(query)).unwrap() else {
        panic!()
    };
    assert_eq!(images.results.len(), 12);
    assert!(
        images
            .results
            .iter()
            .all(|f| f.extension.as_deref() == Some("png"))
    );
    let unicode = page(&service, 3, "開発メモ");
    assert_eq!(unicode.results.len(), 12);
    let mut content_query = input(&service, 4, "research");
    content_query.mode = SearchMode::Content;
    let Reply::Page(content) = call(&service, Request::Search(content_query)).unwrap() else {
        panic!("expected full-text page");
    };
    assert_eq!(content.mode, SearchMode::Content);
    assert_eq!(content.results.len(), 12);
    let citation = &content.results[0].content.as_ref().unwrap().citations[0];
    assert!(citation.snippet.contains("Research brief"));
    assert_eq!(citation.location.summary, "Line 1");
    assert!(!citation.highlights.is_empty());
    let metadata = call(
        &service,
        Request::Metadata {
            id: content.results[0].id.clone(),
            generation: content.generation,
        },
    )
    .unwrap();
    assert!(matches!(metadata, Reply::Metadata(file) if file.content.is_some()));

    let mut image_content_query = input(&service, 5, "synthetic");
    image_content_query.mode = SearchMode::Content;
    image_content_query.category = "images".into();
    let Reply::Page(image_content) = call(&service, Request::Search(image_content_query)).unwrap()
    else {
        panic!("expected full-text page");
    };
    assert_eq!(image_content.results.len(), 12);
    assert!(
        image_content
            .results
            .iter()
            .all(|file| file.extension.as_deref() == Some("png"))
    );

    let mut full_content_page = input(&service, 6, "synthetic");
    full_content_page.mode = SearchMode::Content;
    full_content_page.limit = 100;
    let Reply::Page(full_content_page) =
        call(&service, Request::Search(full_content_page)).unwrap()
    else {
        panic!("expected full-text page");
    };
    assert_eq!(full_content_page.results.len(), 96);
    assert!(
        full_content_page
            .results
            .iter()
            .all(|file| file.display_path.len() <= 1024
                && file.content.as_ref().is_some_and(|content| {
                    content.citations.len() <= 1
                        && content.citations.iter().all(|citation| {
                            citation.snippet.len() <= 512 && citation.highlights.len() <= 32
                        })
                }))
    );

    let old_generation = service.status().unwrap().generation;
    status(&service, Request::Scan { id: root_id });
    let mut stale_after_scan = input(&service, 7, "research");
    stale_after_scan.mode = SearchMode::Content;
    stale_after_scan.generation = old_generation;
    match service.submit(Request::Search(stale_after_scan)) {
        Err(error) => assert_eq!(error.code, "stale_generation"),
        Ok(_) => panic!("search result from an old observation was accepted"),
    }

    let mut after_rescan = input(&service, 8, "research");
    after_rescan.mode = SearchMode::Content;
    let Reply::Page(after_rescan) = call(&service, Request::Search(after_rescan)).unwrap() else {
        panic!("expected full-text page after the new observation");
    };
    assert_eq!(after_rescan.results.len(), 12);

    let mut over_limit = input(&service, 9, "synthetic");
    over_limit.mode = SearchMode::Content;
    over_limit.offset = 513;
    match service.submit(Request::Search(over_limit)) {
        Err(error) => assert_eq!(error.code, "invalid_query"),
        Ok(_) => panic!("over-limit content request was accepted"),
    }

    let unloaded = status(&service, Request::UnloadDemo);
    assert_eq!(unloaded.records, 0);
    assert!(unloaded.roots.is_empty());
    assert!(!unloaded.demo_loaded);
    println!(
        "demo_lifecycle_ms={:.3} first_backend_ms={:.3} filtered_backend_ms={:.3}",
        start.elapsed().as_secs_f64() * 1000.0,
        first.backend_ms,
        images.backend_ms
    );
}
#[test]
fn selected_roots_require_manual_scan_and_original_contents_are_preserved() {
    let fixture = tempfile::Builder::new()
        .prefix(".desktop-test-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    let file = fixture.path().join("original.txt");
    fs::write(&file, b"original contents").unwrap();
    let service = Service::new().unwrap();
    status(&service, Request::Initialize);
    let registered = status(
        &service,
        Request::RegisterSelected(fixture.path().to_path_buf()),
    );
    assert_eq!(registered.records, 0);
    let duplicate = status(
        &service,
        Request::RegisterSelected(fixture.path().to_path_buf()),
    );
    assert_eq!(duplicate.roots.len(), 1);
    let root = registered.roots[0].id;
    let mut content_input = input(&service, 1, "original");
    content_input.mode = SearchMode::Content;
    assert_eq!(
        call(&service, Request::Search(content_input))
            .unwrap_err()
            .code,
        "content_unavailable"
    );
    let scanned = status(&service, Request::Scan { id: root });
    assert_eq!(scanned.records, 1);
    assert_eq!(scanned.scan.committed, 1);
    let found = page(&service, 1, "original");
    assert_eq!(found.results.len(), 1);
    let metadata = call(
        &service,
        Request::Metadata {
            id: found.results[0].id.clone(),
            generation: found.generation,
        },
    )
    .unwrap();
    assert!(matches!(metadata, Reply::Metadata(_)));
    assert_eq!(fs::read(&file).unwrap(), b"original contents");
    status(&service, Request::Remove { id: root });
    assert_eq!(fs::read(file).unwrap(), b"original contents");
}

#[test]
fn content_search_is_generation_guarded_and_root_authorized() {
    let service = Service::new().unwrap();
    status(&service, Request::Initialize);
    let loaded = status(&service, Request::LoadDemo);
    let mut query = input(&service, 1, "synthetic");
    query.mode = SearchMode::Content;
    let first = match call(&service, Request::Search(query.clone())).unwrap() {
        Reply::Page(page) => page,
        _ => panic!("expected page"),
    };
    assert_eq!(first.results.len(), 25);
    let root_id = loaded.roots[0].id;
    status(
        &service,
        Request::SetEnabled {
            id: root_id,
            enabled: false,
        },
    );
    query.request_id = 2;
    query.generation = service.status().unwrap().generation;
    let disabled = match call(&service, Request::Search(query.clone())).unwrap() {
        Reply::Page(page) => page,
        _ => panic!("expected page"),
    };
    assert!(disabled.results.is_empty());

    query.request_id = 3;
    query.generation = loaded.generation;
    match service.submit(Request::Search(query)) {
        Err(error) => assert_eq!(error.code, "stale_generation"),
        Ok(_) => panic!("stale content request was accepted"),
    }
}
#[test]
fn deauthorization_removal_reset_and_generations_reject_stale_metadata() {
    let service = Service::new().unwrap();
    status(&service, Request::Initialize);
    let loaded = status(&service, Request::LoadDemo);
    let first = page(&service, 1, "Project");
    let id = first.results[0].id.clone();
    let root = loaded.roots[0].id;
    status(
        &service,
        Request::SetEnabled {
            id: root,
            enabled: false,
        },
    );
    assert!(page(&service, 2, "Project").results.is_empty());
    assert_eq!(
        call(
            &service,
            Request::Metadata {
                id,
                generation: first.generation
            }
        )
        .unwrap_err()
        .code,
        "stale_generation"
    );
    status(
        &service,
        Request::SetEnabled {
            id: root,
            enabled: true,
        },
    );
    assert_eq!(page(&service, 3, "Project").results.len(), 12);
    status(&service, Request::Remove { id: root });
    assert!(page(&service, 4, "Project").results.is_empty());
    status(&service, Request::LoadDemo);
    let reset = status(&service, Request::Reset);
    assert_eq!(reset.records, 0);
    assert!(reset.roots.is_empty());
    assert!(reset.generation > loaded.generation);
    assert!(!reset.demo_loaded);
}
#[test]
fn invalid_inputs_and_unavailable_database_are_structured_errors() {
    let service = Service::new().unwrap();
    assert_eq!(
        call(&service, Request::LoadDemo).unwrap_err().code,
        "database_unavailable"
    );
    status(&service, Request::Initialize);
    for variant in 0..8 {
        let mut query = input(&service, variant + 1, "file");
        match variant {
            0 => query.text = "size:>oops".into(),
            1 => query.limit = 101,
            2 => query.offset = 1025,
            3 => query.category = "other".into(),
            4 => query.sort = "SQL".into(),
            5 => query.extension = "../key".into(),
            6 => query.root_id = Some(-1),
            _ => query.text = "x".repeat(4097),
        }
        assert_eq!(
            call(&service, Request::Search(query)).unwrap_err().code,
            "invalid_query"
        );
    }
    assert!(call(&service, Request::Scan { id: -1 }).is_err());
    assert!(
        call(
            &service,
            Request::Metadata {
                id: "1".into(),
                generation: service.status().unwrap().generation
            }
        )
        .is_err()
    );
}
#[test]
fn workers_do_not_survive_service_drop_and_sessions_do_not_persist() {
    {
        let service = Service::new().unwrap();
        status(&service, Request::Initialize);
        status(&service, Request::LoadDemo);
    }
    let service = Service::new().unwrap();
    let empty = status(&service, Request::Initialize);
    assert_eq!(empty.records, 0);
    assert!(empty.roots.is_empty());
    let start = Instant::now();
    service.shutdown().unwrap();
    println!(
        "worker_shutdown_ms={:.3}",
        start.elapsed().as_secs_f64() * 1000.0
    );
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn demonstration_is_isolated_from_selected_folders() {
    let fixture = tempfile::Builder::new()
        .prefix(".desktop-test-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    let service = Service::new().unwrap();
    status(&service, Request::Initialize);
    status(&service, Request::LoadDemo);
    assert_eq!(
        call(
            &service,
            Request::RegisterSelected(fixture.path().to_path_buf())
        )
        .unwrap_err()
        .code,
        "demo_active"
    );
    status(&service, Request::UnloadDemo);
    status(
        &service,
        Request::RegisterSelected(fixture.path().to_path_buf()),
    );
    assert_eq!(
        call(&service, Request::LoadDemo).unwrap_err().code,
        "folders_active"
    );
    assert_eq!(service.status().unwrap().records, 0);
}

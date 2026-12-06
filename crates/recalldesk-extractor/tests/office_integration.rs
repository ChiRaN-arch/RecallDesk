#[allow(dead_code)]
#[path = "support/office.rs"]
mod fixtures;

use recalldesk_extractor::{
    AuthorizedSourceIdentity, Cancellation, DocumentFormat, ExtractionFailure, ExtractionRequest,
    ExtractionState, JobId, JobManager, ParserRegistry, ResourceBudget, SpawnedWorker,
    resources::{AggregateResourceLimits, ResourceBytes, ResourceCategory},
};
use std::{
    collections::BTreeSet,
    path::Path,
    time::{Duration, Instant},
};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const S: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn request(format: DocumentFormat, bytes: Vec<u8>, id: u64) -> ExtractionRequest {
    ExtractionRequest {
        job_id: JobId(id),
        source: AuthorizedSourceIdentity {
            root_id: 1,
            file_id: id as i64,
            observation_id: id,
        },
        format_hint: format,
        filename_hint: Some("wrong-extension.bin".into()),
        bytes,
    }
}

fn docx() -> Vec<u8> {
    docx_with_text("docx integration")
}

fn docx_with_text(text: &str) -> Vec<u8> {
    let mut parts = fixtures::parts("docx");
    parts[2].1 = format!(
        "<w:document xmlns:w='{W}'><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"
    )
    .into_bytes();
    fixtures::stored(&parts)
}

fn xlsx() -> Vec<u8> {
    xlsx_with_text("xlsx integration")
}

fn xlsx_with_text(text: &str) -> Vec<u8> {
    let mut parts = fixtures::parts("xlsx");
    let sheet_type = "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
    let types = String::from_utf8(parts[0].1.clone()).unwrap().replace(
        "</Types>",
        &format!("<Override PartName='/xl/worksheets/s1.xml' ContentType='{sheet_type}'/></Types>"),
    );
    parts[0].1 = types.into_bytes();
    parts[2].1 = format!(
        "<s:workbook xmlns:s='{S}' xmlns:r='{R}'><s:sheets><s:sheet name='Data' sheetId='1' r:id='s1'/></s:sheets></s:workbook>"
    )
    .into_bytes();
    parts.push((
        "xl/_rels/workbook.xml.rels".into(),
        fixtures::rels(&[(
            "s1",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet",
            "worksheets/s1.xml",
        )]),
    ));
    parts.push((
        "xl/worksheets/s1.xml".into(),
        format!(
            "<s:worksheet xmlns:s='{S}'><s:sheetData><s:row r='1'><s:c r='A1' t='inlineStr'><s:is><s:t>{text}</s:t></s:is></s:c></s:row></s:sheetData></s:worksheet>"
        )
        .into_bytes(),
    ));
    fixtures::stored(&parts)
}

fn pptx() -> Vec<u8> {
    pptx_with_text("pptx integration")
}

fn pptx_with_text(text: &str) -> Vec<u8> {
    let mut parts = fixtures::parts("pptx");
    let slide_type = "application/vnd.openxmlformats-officedocument.presentationml.slide+xml";
    let types = String::from_utf8(parts[0].1.clone()).unwrap().replace(
        "</Types>",
        &format!("<Override PartName='/ppt/slides/s1.xml' ContentType='{slide_type}'/></Types>"),
    );
    parts[0].1 = types.into_bytes();
    parts[2].1 = format!(
        "<p:presentation xmlns:p='{P}' xmlns:r='{R}'><p:sldIdLst><p:sldId id='256' r:id='s1'/></p:sldIdLst></p:presentation>"
    )
    .into_bytes();
    parts.push((
        "ppt/_rels/presentation.xml.rels".into(),
        fixtures::rels(&[(
            "s1",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide",
            "slides/s1.xml",
        )]),
    ));
    parts.push((
        "ppt/slides/s1.xml".into(),
        format!(
            "<p:sld xmlns:p='{P}' xmlns:a='{A}'><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id='1' name='root'/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id='2' name='text'/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"
        )
        .into_bytes(),
    ));
    fixtures::stored(&parts)
}

fn worker_path() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_recalldesk-extractor-worker"))
}

fn index_pdf_fixture() -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{Document, Object, Stream};
    let mut doc = Document::with_version("1.7");
    doc.trailer.set(
        "ID",
        Object::Array(vec![
            Object::string_literal(b"0123456789abcdef"),
            Object::string_literal(b"fedcba9876543210"),
        ]),
    );
    let pages = doc.new_object_id();
    let font = doc
        .add_object(lopdf::dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
    let resources = doc.add_object(lopdf::dictionary! {"Font"=>lopdf::dictionary!{"F1"=>font}});
    let content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec![Object::Name(b"F1".to_vec()), 12.into()]),
            Operation::new("Td", vec![72.into(), 720.into()]),
            Operation::new("Tj", vec![Object::string_literal("pdf integration")]),
            Operation::new("ET", vec![]),
        ],
    };
    let stream = doc.add_object(Stream::new(
        lopdf::Dictionary::new(),
        content.encode().unwrap(),
    ));
    let page=doc.add_object(lopdf::dictionary!{"Type"=>"Page","Parent"=>pages,"Contents"=>stream,"MediaBox"=>vec![0.into(),0.into(),612.into(),792.into()],"Resources"=>resources});
    doc.objects.insert(
        pages,
        Object::Dictionary(
            lopdf::dictionary! {"Type"=>"Pages","Kids"=>vec![Object::Reference(page)],"Count"=>1},
        ),
    );
    let catalog = doc.add_object(lopdf::dictionary! {"Type"=>"Catalog","Pages"=>pages});
    doc.trailer.set("Root", catalog);
    doc.compress();
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
#[cfg(debug_assertions)]
fn synthetic_index_bridge_roundtrips_all_supported_formats() {
    use recalldesk_database::{
        CancellationToken, ContentLimits, Database, DatabaseOptions, RootOptions,
    };
    use recalldesk_extractor::{
        SyntheticIndexError, decode_index_location, submit_synthetic_index,
    };
    let fixture = tempfile::Builder::new()
        .prefix("m5c-synthetic-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    let cases = [
        (
            DocumentFormat::PlainText,
            "plain.txt",
            b"plain integration\n".to_vec(),
        ),
        (
            DocumentFormat::SourceCode,
            "source.rs",
            b"// source integration\n".to_vec(),
        ),
        (DocumentFormat::Pdf, "sample.pdf", index_pdf_fixture()),
        (DocumentFormat::Office, "sample.docx", docx()),
        (DocumentFormat::Spreadsheet, "sample.xlsx", xlsx()),
        (DocumentFormat::Presentation, "sample.pptx", pptx()),
    ];
    for (_, name, bytes) in &cases {
        std::fs::write(fixture.path().join(name), bytes).unwrap();
    }
    let mut db =
        Database::open_synthetic_content_in_memory_limited(DatabaseOptions::default(), 32_768)
            .unwrap();
    let root = db
        .register_root(fixture.path(), RootOptions::default())
        .unwrap();
    let scan = db.scan_root(root, &CancellationToken::default()).unwrap();
    assert_eq!(db.file_count().unwrap(), 6, "scan={scan:?}");
    let manager = JobManager::new(
        ResourceBudget::default(),
        ParserRegistry::with_document_parsers(),
        Some(worker_path().to_path_buf()),
    )
    .unwrap();
    for (format, name, _bytes) in cases {
        let path = std::fs::canonicalize(fixture.path().join(name)).unwrap();
        let file = db.get_file(&path).unwrap().unwrap();
        let mut ticket = submit_synthetic_index(
            &manager,
            &mut db,
            file.id,
            root,
            format,
            Some(name.into()),
            &CancellationToken::default(),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match ticket.try_publish(
                &mut db,
                ContentLimits::default(),
                &CancellationToken::default(),
            ) {
                Ok(()) => break,
                Err(SyntheticIndexError::Pending) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                result => panic!("{name}: {result:?}"),
            }
        }
        drop(ticket);
    }
    let (hits, limited) = db
        .search_synthetic_content(
            "integration",
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap();
    assert!(!limited);
    let ids: std::collections::BTreeSet<_> = hits.iter().map(|h| h.file_id).collect();
    assert_eq!(ids.len(), 6);
    for hit in hits {
        let decoded = decode_index_location(hit.location_kind, &hit.location_data).unwrap();
        assert!(!format!("{:?}", decoded.location).is_empty());
    }
    assert_eq!(manager.retained_job_count(), 0);
    let snapshot = manager.resource_snapshot().unwrap();
    assert_eq!(
        snapshot.current.get(ResourceCategory::RetainedResults),
        ResourceBytes(0)
    );
    assert_eq!(
        snapshot.current.get(ResourceCategory::IpcStaging),
        ResourceBytes(0)
    );
    manager.shutdown();
}

fn index_text_fixture(
    bytes: &[u8],
) -> (tempfile::TempDir, recalldesk_database::Database, i64, i64) {
    use recalldesk_database::{CancellationToken, Database, DatabaseOptions, RootOptions};
    let dir = tempfile::Builder::new()
        .prefix("m5c-text-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    let path = dir.path().join("fixture.txt");
    std::fs::write(&path, bytes).unwrap();
    let mut db =
        Database::open_synthetic_content_in_memory_limited(DatabaseOptions::default(), 32_768)
            .unwrap();
    let root = db
        .register_root(dir.path(), RootOptions::default())
        .unwrap();
    db.scan_root(root, &CancellationToken::default()).unwrap();
    let file = db
        .get_file(&std::fs::canonicalize(path).unwrap())
        .unwrap()
        .unwrap();
    (dir, db, root, file.id)
}
fn index_wait(manager: &JobManager, id: JobId) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while manager
        .status(id)
        .and_then(|status| status.result)
        .is_none()
    {
        assert!(Instant::now() < deadline, "index job did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[cfg(debug_assertions)]
fn synthetic_index_rejects_stale_disabled_changed_and_failed_replacement() {
    use recalldesk_database::{CancellationToken, ContentLimits, Error as DbError, RootOptions};
    use recalldesk_extractor::{SyntheticIndexError, submit_synthetic_index};
    let bytes = b"stable integration\n".to_vec();
    let (dir, mut db, root, file) = index_text_fixture(&bytes);
    let manager = JobManager::new(
        ResourceBudget::default(),
        ParserRegistry::with_document_parsers(),
        Some(worker_path().to_path_buf()),
    )
    .unwrap();
    let submit = |db: &mut recalldesk_database::Database| {
        submit_synthetic_index(
            &manager,
            db,
            file,
            root,
            DocumentFormat::PlainText,
            Some("fixture.txt".into()),
            &CancellationToken::default(),
        )
    };
    let mut old = submit(&mut db).unwrap();
    let mut newer = submit(&mut db).unwrap();
    index_wait(&manager, newer.job_id());
    newer
        .try_publish(
            &mut db,
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap();
    drop(newer);
    index_wait(&manager, old.job_id());
    assert!(matches!(
        old.try_publish(
            &mut db,
            ContentLimits::default(),
            &CancellationToken::default()
        ),
        Err(SyntheticIndexError::Database(DbError::UnauthorizedRoot))
    ));
    drop(old);
    assert_eq!(
        db.search_synthetic_content(
            "stable",
            ContentLimits::default(),
            &CancellationToken::default()
        )
        .unwrap()
        .0
        .len(),
        1
    );
    assert!(matches!(
        submit_synthetic_index(
            &manager,
            &mut db,
            file,
            root + 999,
            DocumentFormat::PlainText,
            None,
            &CancellationToken::default()
        ),
        Err(SyntheticIndexError::Database(DbError::UnauthorizedRoot))
    ));

    let mut parser_failed = submit_synthetic_index(
        &manager,
        &mut db,
        file,
        root,
        DocumentFormat::Pdf,
        Some("fixture.pdf".into()),
        &CancellationToken::default(),
    )
    .unwrap();
    index_wait(&manager, parser_failed.job_id());
    assert!(matches!(
        parser_failed.try_publish(
            &mut db,
            ContentLimits::default(),
            &CancellationToken::default()
        ),
        Err(SyntheticIndexError::NoContent(_))
    ));
    drop(parser_failed);
    assert_eq!(
        db.search_synthetic_content(
            "stable",
            ContentLimits::default(),
            &CancellationToken::default()
        )
        .unwrap()
        .0
        .len(),
        0
    );

    let mut cancelled = submit(&mut db).unwrap();
    index_wait(&manager, cancelled.job_id());
    let token = CancellationToken::default();
    token.cancel();
    assert!(matches!(
        cancelled.try_publish(&mut db, ContentLimits::default(), &token),
        Err(SyntheticIndexError::Database(DbError::Cancelled))
    ));
    drop(cancelled);
    let mut limited = submit(&mut db).unwrap();
    index_wait(&manager, limited.job_id());
    assert!(matches!(
        limited.try_publish(
            &mut db,
            ContentLimits {
                max_segment_bytes: 1,
                ..Default::default()
            },
            &CancellationToken::default()
        ),
        Err(SyntheticIndexError::Database(DbError::ResourceLimit(_)))
    ));
    drop(limited);
    assert_eq!(
        db.search_synthetic_content(
            "stable",
            ContentLimits::default(),
            &CancellationToken::default()
        )
        .unwrap()
        .0
        .len(),
        0
    );

    let mut disabled = submit(&mut db).unwrap();
    index_wait(&manager, disabled.job_id());
    db.update_root(
        root,
        RootOptions {
            enabled: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(matches!(
        disabled.try_publish(
            &mut db,
            ContentLimits::default(),
            &CancellationToken::default()
        ),
        Err(SyntheticIndexError::Database(DbError::UnauthorizedRoot))
    ));
    assert!(
        db.search_synthetic_content(
            "stable",
            ContentLimits::default(),
            &CancellationToken::default()
        )
        .unwrap()
        .0
        .is_empty()
    );
    drop(disabled);
    db.update_root(root, RootOptions::default()).unwrap();

    let mut changed = submit(&mut db).unwrap();
    index_wait(&manager, changed.job_id());
    std::fs::write(
        dir.path().join("fixture.txt"),
        b"changed integration payload\n",
    )
    .unwrap();
    db.scan_root(root, &CancellationToken::default()).unwrap();
    assert!(matches!(
        changed.try_publish(
            &mut db,
            ContentLimits::default(),
            &CancellationToken::default()
        ),
        Err(SyntheticIndexError::Database(DbError::UnauthorizedRoot))
    ));
    drop(changed);
    std::fs::write(
        dir.path().join("fixture.txt"),
        b"another length changed payload\n",
    )
    .unwrap();
    assert!(matches!(
        submit(&mut db),
        Err(SyntheticIndexError::SourceMismatch)
    ));
    assert!(
        db.search_synthetic_content(
            "stable",
            ContentLimits::default(),
            &CancellationToken::default()
        )
        .unwrap()
        .0
        .is_empty()
    );
    assert_eq!(manager.retained_job_count(), 0);
    let snapshot = manager.resource_snapshot().unwrap();
    assert_eq!(
        snapshot.current.get(ResourceCategory::RetainedResults),
        ResourceBytes(0)
    );
    assert_eq!(
        snapshot.current.get(ResourceCategory::IpcStaging),
        ResourceBytes(0)
    );
    manager.shutdown();
}

#[test]
#[cfg(debug_assertions)]
fn dropped_synthetic_ticket_cancels_and_releases_result_slot() {
    use recalldesk_database::CancellationToken;
    use recalldesk_extractor::submit_synthetic_index;
    let bytes = b"abandoned integration\n".to_vec();
    let (_dir, mut db, root, file) = index_text_fixture(&bytes);
    let manager = JobManager::new(
        ResourceBudget::default(),
        ParserRegistry::with_document_parsers(),
        Some(worker_path().to_path_buf()),
    )
    .unwrap();
    let ticket = submit_synthetic_index(
        &manager,
        &mut db,
        file,
        root,
        DocumentFormat::PlainText,
        None,
        &CancellationToken::default(),
    )
    .unwrap();
    drop(ticket);
    let deadline = Instant::now() + Duration::from_secs(10);
    while manager.retained_job_count() != 0 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        db.search_synthetic_content(
            "integration",
            Default::default(),
            &CancellationToken::default()
        )
        .unwrap()
        .0
        .is_empty()
    );
    let resources = manager.resource_snapshot().unwrap();
    assert_eq!(resources.current_total, ResourceBytes(0));
    assert_eq!(
        resources.current.get(ResourceCategory::RetainedResults),
        ResourceBytes(0)
    );
    manager.shutdown();
}

#[test]
#[cfg(debug_assertions)]
fn synthetic_partial_result_keeps_status_and_coordinate() {
    use recalldesk_database::{CancellationToken, ContentLimits, ContentState};
    use recalldesk_extractor::{
        SourceLocation, SyntheticIndexError, decode_index_location, submit_synthetic_index,
    };
    let bytes = b"firstmarker\nsecondmarker\n".to_vec();
    let (_dir, mut db, root, file) = index_text_fixture(&bytes);
    let mut budget = ResourceBudget::default();
    budget.limits.max_segments = 1;
    let manager = JobManager::new(
        budget,
        ParserRegistry::with_document_parsers(),
        Some(worker_path().to_path_buf()),
    )
    .unwrap();
    let mut ticket = submit_synthetic_index(
        &manager,
        &mut db,
        file,
        root,
        DocumentFormat::PlainText,
        Some("fixture.txt".into()),
        &CancellationToken::default(),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match ticket.try_publish(
            &mut db,
            ContentLimits::default(),
            &CancellationToken::default(),
        ) {
            Ok(()) => break,
            Err(SyntheticIndexError::Pending) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5))
            }
            result => panic!("partial publication: {result:?}"),
        }
    }
    let hits = db
        .search_synthetic_content(
            "firstmarker",
            ContentLimits::default(),
            &CancellationToken::default(),
        )
        .unwrap()
        .0;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].state, ContentState::Partial);
    let location = decode_index_location(hits[0].location_kind, &hits[0].location_data)
        .unwrap()
        .location;
    assert!(matches!(
        location,
        SourceLocation::Line { number: 1, .. } | SourceLocation::LineRange { start: 1, .. }
    ));
    drop(ticket);
    manager.shutdown();
}

fn run(
    request: &ExtractionRequest,
    budget: &ResourceBudget,
) -> recalldesk_extractor::ExtractionResult {
    let mut worker = SpawnedWorker::spawn_with_budget(worker_path(), budget).unwrap();
    worker
        .send_request(
            request,
            budget,
            &Cancellation::default(),
            Duration::from_secs(10),
        )
        .unwrap()
}

fn take_result(
    manager: &JobManager,
    id: JobId,
    timeout: Duration,
) -> std::sync::Arc<recalldesk_extractor::job::ManagedResult> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(result) = manager.take_result(id) {
            return result;
        }
        assert!(Instant::now() < deadline, "job {id:?} did not complete");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
#[cfg(debug_assertions)]
fn contained_worker_roundtrips_all_office_formats_with_isolated_contracts() {
    let budget = ResourceBudget::default();
    let cases = [
        (DocumentFormat::Office, docx(), "docx-core/1"),
        (DocumentFormat::Spreadsheet, xlsx(), "xlsx-core/1"),
        (DocumentFormat::Presentation, pptx(), "pptx-core/1"),
    ];
    for (index, (format, bytes, parser)) in cases.into_iter().enumerate() {
        let req = request(format, bytes, index as u64 + 1);
        let result = run(&req, &budget);
        let view =
            recalldesk_extractor::ValidatedContent::validate(&req, &result, &budget).unwrap();
        assert!(std::ptr::eq(view.result(), &result));
        assert_eq!(view.segments().count(), result.segments.len());
        for (index, resolved) in view.resolved_segments().enumerate() {
            let resolved = resolved.unwrap();
            assert!(std::ptr::eq(resolved.segment(), &result.segments[index]));
            assert!(std::ptr::eq(
                resolved.location(),
                &result.segments[index].location
            ));
            match resolved.metadata() {
                recalldesk_extractor::ResolvedMetadata::Worksheet(sheet) => {
                    assert!(std::ptr::eq(sheet, &result.worksheets[0]))
                }
                recalldesk_extractor::ResolvedMetadata::Slide(slide) => {
                    assert!(std::ptr::eq(slide, &result.presentation_slides[0]))
                }
                _ => assert_eq!(format, DocumentFormat::Office),
            }
        }
        assert!(view.resolve(result.segments.len()).is_err());
        assert_eq!(result.state, ExtractionState::Completed, "{format:?}");
        assert_eq!(result.parser_identity.as_deref(), Some(parser));
        assert!(!result.segments.is_empty(), "{format:?}");
        match format {
            DocumentFormat::Office => {
                assert!(!result.document_parts.is_empty() || result.worksheets.is_empty())
            }
            DocumentFormat::Spreadsheet => assert!(
                !result.worksheets.is_empty()
                    && result.document_parts.is_empty()
                    && result.presentation_slides.is_empty()
            ),
            DocumentFormat::Presentation => assert!(
                !result.presentation_slides.is_empty()
                    && result.document_parts.is_empty()
                    && result.worksheets.is_empty()
            ),
            _ => unreachable!(),
        }
    }
}

#[test]
#[cfg(debug_assertions)]
fn job_manager_mixed_formats_are_isolated_and_recover_after_malformed_input() {
    let budget = ResourceBudget::default();
    let manager = JobManager::new(
        budget.clone(),
        ParserRegistry::with_document_parsers(),
        Some(worker_path().to_path_buf()),
    )
    .unwrap();
    let jobs = [
        manager
            .submit(request(DocumentFormat::Office, docx(), 1))
            .unwrap(),
        manager
            .submit(request(DocumentFormat::Spreadsheet, xlsx(), 2))
            .unwrap(),
        manager
            .submit(request(DocumentFormat::Presentation, pptx(), 3))
            .unwrap(),
    ];
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut results = Vec::new();
    while results.len() < jobs.len() {
        for id in jobs {
            if let Some(result) = manager.take_result(id) {
                results.push(result);
            }
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        results
            .iter()
            .filter(|r| r.state == ExtractionState::Completed)
            .count(),
        3
    );
    assert!(results.iter().all(|r| r.failure.is_none()));
    manager.shutdown();

    let malformed = request(DocumentFormat::Presentation, b"not-a-zip".to_vec(), 9);
    let mut worker = SpawnedWorker::spawn_with_budget(worker_path(), &budget).unwrap();
    let failed = worker
        .send_request(
            &malformed,
            &budget,
            &Cancellation::default(),
            Duration::from_secs(10),
        )
        .unwrap();
    assert_ne!(failed.state, ExtractionState::Completed);
    let recovered = run(&request(DocumentFormat::Office, docx(), 10), &budget);
    assert_eq!(recovered.state, ExtractionState::Completed);
    assert_eq!(recovered.parser_identity.as_deref(), Some("docx-core/1"));
}

#[test]
#[cfg(debug_assertions)]
fn g6_isolated_mixed_format_stress_measures_reservations_and_backpressure() {
    const MIB: u64 = 1024 * 1024;
    let mut budget = ResourceBudget::default();
    budget.limits.max_concurrent_jobs = 2;
    budget.limits.max_queued_jobs = 4;
    budget.limits.max_ipc_request_bytes = (2 * MIB) as u32;
    budget.limits.max_ipc_response_bytes = (4 * MIB) as u32;
    budget.limits.parsing_duration = Duration::from_secs(15);
    let manager = JobManager::new(
        budget.clone(),
        ParserRegistry::with_document_parsers(),
        Some(worker_path().to_path_buf()),
    )
    .unwrap();
    let text = "bounded synthetic stress ".repeat(1600);
    let cases = [
        (DocumentFormat::Office, docx_with_text(&text)),
        (DocumentFormat::Spreadsheet, xlsx_with_text(&text)),
        (DocumentFormat::Presentation, pptx_with_text(&text)),
    ];
    let started = Instant::now();
    let mut pending = Vec::new();
    let mut ids = Vec::new();
    let mut latencies_ms = Vec::new();
    let mut retained_results = Vec::new();
    let mut peak_active = 0usize;
    let mut peak_queued = 0usize;
    for index in 0..6 {
        let (format, bytes) = &cases[index % cases.len()];
        let submitted = Instant::now();
        let id = manager
            .submit(request(*format, bytes.clone(), index as u64 + 100))
            .unwrap();
        pending.push((id, submitted));
        ids.push(id);
        let scheduling = manager.scheduling_snapshot().unwrap();
        peak_active = peak_active.max(scheduling.active_workers);
        peak_queued = peak_queued.max(
            ids.iter()
                .filter(|id| {
                    manager
                        .status(**id)
                        .is_some_and(|status| status.state == ExtractionState::Queued)
                })
                .count(),
        );
    }

    while !pending.is_empty() {
        let snapshot = manager.resource_snapshot().unwrap();
        assert!(snapshot.current_total <= snapshot.limits.managed_total);
        let scheduling = manager.scheduling_snapshot().unwrap();
        peak_active = peak_active.max(scheduling.active_workers);
        peak_queued = peak_queued.max(
            pending
                .iter()
                .filter(|(id, _)| {
                    manager
                        .status(*id)
                        .is_some_and(|status| status.state == ExtractionState::Queued)
                })
                .count(),
        );
        let mut index = 0;
        while index < pending.len() {
            let (id, submitted) = pending[index];
            if let Some(result) = manager.take_result(id) {
                assert_eq!(
                    result.state,
                    ExtractionState::Completed,
                    "job {id:?}: failure={:?}, statistics={:?}",
                    result.failure,
                    result.statistics
                );
                latencies_ms.push(submitted.elapsed().as_millis());
                retained_results.push(result);
                pending.swap_remove(index);
            } else {
                index += 1;
            }
        }
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(2));
    }
    let peak = manager.resource_snapshot().unwrap();
    assert_eq!(peak_active, 2);
    assert!(peak_queued > 0);
    assert_eq!(retained_results.len(), 6);
    let retained = manager.resource_snapshot().unwrap();
    assert!(retained.current.get(ResourceCategory::RetainedResults).0 > 0);
    assert_eq!(
        retained.current_total,
        retained.current.get(ResourceCategory::RetainedResults)
    );
    assert_eq!(
        peak.high_water.get(ResourceCategory::WorkerMemory),
        ResourceBytes(2 * budget.limits.max_worker_memory_bytes)
    );
    assert!(peak.high_water_total <= peak.limits.managed_total);
    latencies_ms.sort_unstable();
    let p50 = latencies_ms[latencies_ms.len() / 2];
    let p95 = latencies_ms[(latencies_ms.len() * 95).div_ceil(100) - 1];
    let elapsed = started.elapsed();
    eprintln!(
        "G6 mixed jobs: count={} peak_active={} peak_queued={} high_water_total_bytes={} worker_memory_reserved_bytes={} elapsed_ms={} throughput_jobs_s={:.2} p50_ms={} p95_ms={}",
        latencies_ms.len(),
        peak_active,
        peak_queued,
        peak.high_water_total.0,
        peak.high_water.get(ResourceCategory::WorkerMemory).0,
        elapsed.as_millis(),
        latencies_ms.len() as f64 / elapsed.as_secs_f64(),
        p50,
        p95
    );
    drop(retained_results);
    manager.shutdown();
    assert_eq!(
        manager.resource_snapshot().unwrap().current_total,
        ResourceBytes(0)
    );

    let defaults = AggregateResourceLimits::default();
    let mut saturated_budget = budget.clone();
    saturated_budget.limits.max_queued_jobs = 2;
    let one_worker_limit = AggregateResourceLimits {
        categories: defaults.categories.with(
            ResourceCategory::WorkerMemory,
            ResourceBytes(saturated_budget.limits.max_worker_memory_bytes),
        ),
        managed_total: ResourceBytes(
            defaults.managed_total.0 - saturated_budget.limits.max_worker_memory_bytes,
        ),
    };
    let saturated = JobManager::with_resource_limits(
        saturated_budget.clone(),
        ParserRegistry::with_document_parsers(),
        Some(worker_path().to_path_buf()),
        one_worker_limit,
    )
    .unwrap();
    let blocker = saturated
        .submit(request(DocumentFormat::Synthetic, b"timeout".to_vec(), 200))
        .unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let queued = [
        saturated
            .submit(request(DocumentFormat::Office, docx(), 201))
            .unwrap(),
        saturated
            .submit(request(DocumentFormat::Spreadsheet, xlsx(), 202))
            .unwrap(),
    ];
    assert!(
        queued
            .iter()
            .all(|id| saturated.status(*id).unwrap().state == ExtractionState::Queued)
    );
    assert!(
        saturated
            .submit(request(DocumentFormat::Presentation, pptx(), 203))
            .is_err(),
        "full queue must reject additional work"
    );
    let blocked = saturated.resource_snapshot().unwrap();
    assert_eq!(
        blocked.current.get(ResourceCategory::WorkerMemory),
        ResourceBytes(saturated_budget.limits.max_worker_memory_bytes)
    );
    assert_eq!(
        blocked.high_water.get(ResourceCategory::WorkerMemory),
        ResourceBytes(saturated_budget.limits.max_worker_memory_bytes)
    );
    assert!(blocked.rejected_operations > 0);
    assert!(saturated.cancel(blocker));
    assert_eq!(
        take_result(&saturated, blocker, Duration::from_secs(10)).state,
        ExtractionState::Cancelled
    );
    for id in queued {
        assert_eq!(
            take_result(&saturated, id, Duration::from_secs(10)).state,
            ExtractionState::Completed
        );
    }
    saturated.shutdown();
    assert_eq!(
        saturated.resource_snapshot().unwrap().current_total,
        ResourceBytes(0)
    );
}

#[cfg(windows)]
#[test]
#[cfg(debug_assertions)]
fn g6_worker_creation_cleanup_stress_holds_workers_for_memory_sampling() {
    let budget = ResourceBudget::default();
    let request = request(DocumentFormat::Synthetic, vec![b'x'; 64 * 1024], 300);
    let mut held = Vec::new();
    for _ in 0..3 {
        held.push(
            SpawnedWorker::spawn_synthetic_fixture(worker_path(), &budget, "hold-open").unwrap(),
        );
    }
    let pids: Vec<_> = held.iter().map(SpawnedWorker::process_id).collect();
    assert_eq!(
        pids.iter().copied().collect::<BTreeSet<_>>().len(),
        held.len()
    );
    eprintln!("G6 live isolated worker PIDs: {pids:?}; holding 2500 ms");
    std::thread::sleep(Duration::from_millis(2500));
    for (index, worker) in held.iter_mut().enumerate() {
        assert_eq!(
            worker
                .send_request(
                    &ExtractionRequest {
                        job_id: JobId(300 + index as u64),
                        ..request.clone()
                    },
                    &budget,
                    &Cancellation::default(),
                    Duration::from_secs(10),
                )
                .unwrap()
                .state,
            ExtractionState::Completed
        );
        assert!(
            worker.try_wait().is_some(),
            "worker cleanup was not confirmed"
        );
    }

    let started = Instant::now();
    let mut latencies_ms = Vec::new();
    for index in 0..8 {
        let cycle_started = Instant::now();
        let mut worker =
            SpawnedWorker::spawn_synthetic_fixture(worker_path(), &budget, "hold-open").unwrap();
        let result = worker
            .send_request(
                &ExtractionRequest {
                    job_id: JobId(400 + index as u64),
                    ..request.clone()
                },
                &budget,
                &Cancellation::default(),
                Duration::from_secs(10),
            )
            .unwrap();
        assert_eq!(result.state, ExtractionState::Completed);
        assert!(
            worker.try_wait().is_some(),
            "worker cleanup was not confirmed"
        );
        latencies_ms.push(cycle_started.elapsed().as_millis());
    }
    latencies_ms.sort_unstable();
    let elapsed = started.elapsed();
    eprintln!(
        "G6 worker lifecycle: profiles_created={} distinct_initial_pids={} cycles_per_s={:.2} p50_ms={} p95_ms={}",
        held.len() + latencies_ms.len(),
        pids.len(),
        latencies_ms.len() as f64 / elapsed.as_secs_f64(),
        latencies_ms[latencies_ms.len() / 2],
        latencies_ms[(latencies_ms.len() * 95).div_ceil(100) - 1]
    );
}

#[test]
fn direct_registry_office_admission_stays_contained() {
    let registry = ParserRegistry::with_document_parsers();
    let budget = ResourceBudget::default();
    for (format, bytes) in [
        (DocumentFormat::Office, docx()),
        (DocumentFormat::Spreadsheet, xlsx()),
        (DocumentFormat::Presentation, pptx()),
    ] {
        let result = registry.extract(
            &request(format, bytes, 90),
            &budget,
            &Cancellation::default(),
        );
        assert_eq!(result.failure, Some(ExtractionFailure::WorkerExited));
        assert!(result.segments.is_empty());
    }
}

#[test]
#[cfg(debug_assertions)]
fn resolved_metadata_preserves_ordinals_and_rejects_missing_references() {
    use recalldesk_extractor::{ResolvedMetadata, SourceLocation, ValidatedContent, WorksheetId};
    let budget = ResourceBudget::default();
    let req = request(DocumentFormat::Spreadsheet, xlsx(), 31);
    let mut result = run(&req, &budget);
    result.worksheets[0].workbook_ordinal = 4;
    let view = ValidatedContent::validate(&req, &result, &budget).unwrap();
    match view.resolve(0).unwrap().metadata() {
        ResolvedMetadata::Worksheet(sheet) => {
            assert_eq!(sheet.workbook_ordinal, 4);
            assert!(std::ptr::eq(sheet, &result.worksheets[0]));
        }
        _ => panic!("expected worksheet"),
    }
    if let SourceLocation::SpreadsheetCell { worksheet_id, .. } = &mut result.segments[0].location {
        *worksheet_id = WorksheetId(99);
    }
    assert!(ValidatedContent::validate(&req, &result, &budget).is_err());

    let req = request(DocumentFormat::Presentation, pptx(), 32);
    let mut result = run(&req, &budget);
    result.presentation_slides[0].presentation_ordinal = 5;
    let view = ValidatedContent::validate(&req, &result, &budget).unwrap();
    match view.resolve(0).unwrap().metadata() {
        ResolvedMetadata::Slide(slide) => assert_eq!(slide.presentation_ordinal, 5),
        _ => panic!("expected slide"),
    }
}

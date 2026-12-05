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

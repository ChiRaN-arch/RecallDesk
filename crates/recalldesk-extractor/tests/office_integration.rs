#[allow(dead_code)]
#[path = "support/office.rs"]
mod fixtures;

use recalldesk_extractor::{
    AuthorizedSourceIdentity, Cancellation, DocumentFormat, ExtractionFailure, ExtractionRequest,
    ExtractionState, JobId, JobManager, ParserRegistry, ResourceBudget, SpawnedWorker,
};
use std::{path::Path, time::Duration};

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
    let mut parts = fixtures::parts("docx");
    parts[2].1 = format!(
        "<w:document xmlns:w='{W}'><w:body><w:p><w:r><w:t>docx integration</w:t></w:r></w:p></w:body></w:document>"
    )
    .into_bytes();
    fixtures::stored(&parts)
}

fn xlsx() -> Vec<u8> {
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
            "<s:worksheet xmlns:s='{S}'><s:sheetData><s:row r='1'><s:c r='A1' t='inlineStr'><s:is><s:t>xlsx integration</s:t></s:is></s:c></s:row></s:sheetData></s:worksheet>"
        )
        .into_bytes(),
    ));
    fixtures::stored(&parts)
}

fn pptx() -> Vec<u8> {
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
            "<p:sld xmlns:p='{P}' xmlns:a='{A}'><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id='1' name='root'/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/><p:sp><p:nvSpPr><p:cNvPr id='2' name='text'/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>pptx integration</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"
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

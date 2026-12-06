#![cfg(debug_assertions)]

#[allow(dead_code)]
#[path = "support/office.rs"]
mod fixtures;

use recalldesk_extractor::{
    AuthorizedSourceIdentity, Cancellation, DocumentFormat, ExtractionFailure, ExtractionRequest,
    ExtractionResult, ExtractionState, IpcError, IpcMessage, JobId, JobManager, ParserRegistry,
    ResourceBudget, SegmentKind, SourceLocation, SpawnedWorker, SpreadsheetContentRole,
    SpreadsheetValueKind, WorksheetId, ipc, worker,
};
use std::{path::Path, time::Duration};

const SHEET_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
const SHEET_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";

fn request(bytes: Vec<u8>) -> ExtractionRequest {
    ExtractionRequest {
        job_id: JobId(57),
        source: AuthorizedSourceIdentity {
            root_id: 1,
            file_id: 2,
            observation_id: 3,
        },
        format_hint: DocumentFormat::Spreadsheet,
        filename_hint: Some("misleading.pdf".into()),
        bytes,
    }
}

fn workbook_parts() -> Vec<(String, Vec<u8>)> {
    let mut entries = fixtures::parts("xlsx");
    let sheets = [
        ("Data", "r1", ""),
        ("Hidden", "r2", " state='hidden'"),
        ("Empty", "r3", ""),
    ];
    let mut declarations = String::new();
    let mut overrides = String::new();
    let mut relations = Vec::new();
    for (index, (name, relation, state)) in sheets.iter().enumerate() {
        let n = index + 1;
        declarations.push_str(&format!(
            "<s:sheet name='{name}' sheetId='{n}'{state} r:id='{relation}'/>"
        ));
        overrides.push_str(&format!(
            "<Override PartName='/xl/worksheets/s{n}.xml' ContentType='{SHEET_TYPE}'/>"
        ));
        relations.push((relation.to_string(), format!("worksheets/s{n}.xml")));
    }
    entries[2].1 = format!(
        "<s:workbook xmlns:s='http://schemas.openxmlformats.org/spreadsheetml/2006/main' \
         xmlns:r='http://schemas.openxmlformats.org/officeDocument/2006/relationships'>\
         <s:sheets>{declarations}</s:sheets></s:workbook>"
    )
    .into_bytes();
    entries[0].1 = String::from_utf8(entries[0].1.clone())
        .unwrap()
        .replace("</Types>", &format!("{overrides}</Types>"))
        .into_bytes();
    entries.push((
        "xl/_rels/workbook.xml.rels".into(),
        fixtures::rels(
            &relations
                .iter()
                .map(|(id, target)| (id.as_str(), SHEET_REL, target.as_str()))
                .collect::<Vec<_>>(),
        ),
    ));
    entries.push((
        "xl/worksheets/s1.xml".into(),
        "<s:worksheet xmlns:s='http://schemas.openxmlformats.org/spreadsheetml/2006/main'>\
             <s:sheetData><s:row r='1'>\
             <s:c r='A1' t='b'><s:v>1</s:v></s:c>\
             <s:c r='B1'><s:v>2.5</s:v></s:c>\
             <s:c r='C1'><s:f>SUM(A1:B1)</s:f><s:v>3.5</s:v></s:c>\
             <s:c r='D1'><s:f>NO_CACHE()</s:f></s:c>\
             <s:c r='E1' t='d'><s:v>2026-12-05</s:v></s:c>\
             <s:c r='F1' t='e'><s:v>#N/A</s:v></s:c>\
             </s:row></s:sheetData></s:worksheet>"
            .as_bytes()
            .to_vec(),
    ));
    entries.push((
        "xl/worksheets/s2.xml".into(),
        b"<s:worksheet xmlns:s='http://schemas.openxmlformats.org/spreadsheetml/2006/main'><s:sheetData><s:row r='1'><s:c r='A1' t='inlineStr'><s:is><s:t>hidden value</s:t></s:is></s:c></s:row></s:sheetData></s:worksheet>".to_vec(),
    ));
    entries.push((
        "xl/worksheets/s3.xml".into(),
        b"<s:worksheet xmlns:s='http://schemas.openxmlformats.org/spreadsheetml/2006/main'/>"
            .to_vec(),
    ));
    entries
}

fn workbook() -> Vec<u8> {
    fixtures::stored(&workbook_parts())
}

fn run_with_startup_budget(
    request: &ExtractionRequest,
    budget: &ResourceBudget,
    startup_budget: &ResourceBudget,
) -> Result<ExtractionResult, ExtractionFailure> {
    let mut worker = SpawnedWorker::spawn_with_budget(worker_executable(), startup_budget)
        .expect("contained worker starts");
    worker.send_request(
        request,
        budget,
        &Cancellation::default(),
        Duration::from_secs(10),
    )
}

fn run(
    request: &ExtractionRequest,
    budget: &ResourceBudget,
) -> Result<ExtractionResult, ExtractionFailure> {
    run_with_startup_budget(request, budget, budget)
}

fn worker_executable() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_recalldesk-extractor-worker"))
}

#[path = "support/resolution.rs"]
mod resolution;

#[test]
fn consumer_resolves_worksheet_cells_and_roles() {
    let req = request(workbook());
    let result = run(&req, &ResourceBudget::default()).unwrap();
    resolution::assert_resolution(&req, &result);
}

fn successful_result() -> ExtractionResult {
    run(&request(workbook()), &ResourceBudget::default()).unwrap()
}

#[test]
fn parent_rejects_stored_string_without_formula_role() {
    let mut result = successful_result();
    if let SourceLocation::SpreadsheetCell { value_kind, .. } = &mut result.segments[0].location {
        *value_kind = SpreadsheetValueKind::StoredString;
    }
    assert_eq!(
        worker::validate_result(&request(workbook()), &result, &ResourceBudget::default()),
        Err(ExtractionFailure::IpcProtocol)
    );
}

#[test]
fn contained_xlsx_extracts_typed_locations_formulas_and_eligible_empty_sheets() {
    let budget = ResourceBudget::default();
    let request = request(workbook());
    let result = run(&request, &budget).unwrap();
    assert_eq!(result.state, ExtractionState::Completed);
    assert_eq!(result.parser_identity.as_deref(), Some("xlsx-core/1"));
    assert_eq!(result.worksheets.len(), 2);
    assert_eq!(result.worksheets[0].id, WorksheetId(1));
    assert_eq!(result.worksheets[0].name, "Data");
    assert_eq!(result.worksheets[0].workbook_ordinal, 1);
    assert_eq!(result.worksheets[1].name, "Empty");
    assert_eq!(result.worksheets[1].workbook_ordinal, 3);
    assert_eq!(result.worksheets[1].package_part, "xl/worksheets/s3.xml");
    assert_eq!(result.segments.len(), 7);
    assert!(
        result
            .segments
            .iter()
            .all(|segment| segment.kind == SegmentKind::Cell)
    );
    assert!(
        !result
            .segments
            .iter()
            .any(|segment| segment.text.contains("hidden"))
    );
    assert_eq!(
        result.segments[0].location,
        SourceLocation::SpreadsheetCell {
            worksheet_id: WorksheetId(1),
            row: 1,
            column: 1,
            value_kind: SpreadsheetValueKind::Boolean,
            role: SpreadsheetContentRole::Value
        }
    );
    assert_eq!(
        result.segments[2].location,
        SourceLocation::SpreadsheetCell {
            worksheet_id: WorksheetId(1),
            row: 1,
            column: 3,
            value_kind: SpreadsheetValueKind::Formula,
            role: SpreadsheetContentRole::FormulaText
        }
    );
    assert_eq!(
        result.segments[3].location,
        SourceLocation::SpreadsheetCell {
            worksheet_id: WorksheetId(1),
            row: 1,
            column: 3,
            value_kind: SpreadsheetValueKind::Number,
            role: SpreadsheetContentRole::CachedResult
        }
    );
    assert_eq!(result.segments[2].text, "SUM(A1:B1)");
    assert_eq!(result.segments[3].text, "3.5");
    assert_eq!(
        result.statistics.output_text_bytes,
        result
            .segments
            .iter()
            .map(|segment| segment.text.len() as u64)
            .sum::<u64>()
    );
    assert_eq!(
        result.statistics.segment_count as usize,
        result.segments.len()
    );
    assert_eq!(result.statistics.input_bytes, request.bytes.len() as u64);
}

#[test]
fn job_manager_dispatches_xlsx_through_the_contained_worker() {
    let budget = ResourceBudget::default();
    let manager = JobManager::new(
        budget,
        ParserRegistry::with_document_parsers(),
        Some(worker_executable().to_path_buf()),
    )
    .unwrap();
    let id = manager.submit(request(workbook())).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if manager
            .status(id)
            .is_some_and(|status| status.result.is_some())
        {
            let result = manager.take_result(id).unwrap();
            assert_eq!(result.state, ExtractionState::Completed);
            assert_eq!(result.parser_identity.as_deref(), Some("xlsx-core/1"));
            assert_eq!(result.worksheets.len(), 2);
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    manager.shutdown();
}

#[test]
fn xlsx_parser_is_contained_only_and_protocol_v3_is_rejected() {
    let request_value = request(workbook());
    let registry = ParserRegistry::with_document_parsers();
    let capability = registry
        .capabilities()
        .into_iter()
        .find(|capability| capability.name == "xlsx-core")
        .unwrap();
    assert_eq!(capability.version, 1);
    assert_eq!(capability.formats, [DocumentFormat::Spreadsheet]);
    assert_eq!(
        registry
            .extract(
                &request_value,
                &ResourceBudget::default(),
                &Cancellation::default()
            )
            .failure,
        Some(ExtractionFailure::WorkerExited)
    );

    let mut frame = ipc::encode_message(
        &IpcMessage::Request(request_value),
        ResourceBudget::default().limits.max_ipc_request_bytes,
    )
    .unwrap();
    frame[4..8].copy_from_slice(&3u32.to_le_bytes());
    assert_eq!(
        ipc::decode_message(
            &frame,
            ResourceBudget::default().limits.max_ipc_request_bytes
        ),
        Err(IpcError::InvalidProtocolVersion)
    );
    assert_eq!(recalldesk_extractor::PROTOCOL_VERSION, 5);
    let mut frame = ipc::encode_message(
        &IpcMessage::Request(request(workbook())),
        ResourceBudget::default().limits.max_ipc_request_bytes,
    )
    .unwrap();
    let mut envelope: serde_json::Value = serde_json::from_slice(&frame[8..]).unwrap();
    envelope["protocol_version"] = serde_json::json!(3);
    let payload = serde_json::to_vec(&envelope).unwrap();
    frame.truncate(8);
    frame.extend_from_slice(&payload);
    frame[..4].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    assert_eq!(
        ipc::decode_message(
            &frame,
            ResourceBudget::default().limits.max_ipc_request_bytes
        ),
        Err(IpcError::InvalidProtocolVersion)
    );
}

#[test]
fn xlsx_worker_receives_custom_segment_archive_and_deadline_limits() {
    for field in 0..3 {
        let mut budget = ResourceBudget::default();
        match field {
            0 => budget.limits.max_segments = 1,
            1 => budget.limits.max_archive_entries = 3,
            _ => budget.limits.max_xml_events = 1,
        }
        let result = run(&request(workbook()), &budget).unwrap();
        assert_eq!(
            result.failure,
            Some(ExtractionFailure::ResourceLimitExceeded),
            "limit {field}"
        );
        assert!(result.segments.is_empty());
        assert!(result.worksheets.is_empty());
    }

    let default = ResourceBudget::default();
    let mut worker_budget = default.clone();
    worker_budget.limits.parsing_duration = Duration::from_nanos(1);
    let result = run_with_startup_budget(&request(workbook()), &default, &worker_budget).unwrap();
    assert_eq!(result.state, ExtractionState::TimedOut);
    assert!(result.segments.is_empty());
    assert!(result.worksheets.is_empty());
}

#[test]
fn malformed_and_late_failing_xlsx_discard_all_output() {
    let malformed = request(b"not an xlsx archive".to_vec());
    let result = run(&malformed, &ResourceBudget::default()).unwrap();
    assert_ne!(result.state, ExtractionState::Completed);
    assert!(result.segments.is_empty());
    assert!(result.worksheets.is_empty());

    let mut late = workbook_parts();
    late.iter_mut()
        .find(|(name, _)| name == "xl/worksheets/s3.xml")
        .unwrap()
        .1 = b"<s:worksheet xmlns:s='http://schemas.openxmlformats.org/spreadsheetml/2006/main'><s:unsupported/></s:worksheet>".to_vec();
    let failed = run(
        &request(fixtures::stored(&late)),
        &ResourceBudget::default(),
    )
    .unwrap();
    assert_ne!(failed.state, ExtractionState::Completed);
    assert!(failed.segments.is_empty());
    assert!(failed.worksheets.is_empty());
}

#[test]
fn xlsx_cancellation_terminates_and_reaps_the_worker() {
    let mut entries = fixtures::parts("xlsx");
    let mut workbook_entries = vec![
        ("[Content_Types].xml".to_string(), entries.remove(0).1),
        ("_rels/.rels".to_string(), entries.remove(0).1),
        ("xl/workbook.xml".to_string(), Vec::new()),
    ];
    let mut overrides = String::new();
    let mut relations = Vec::new();
    let mut worksheet_xml = String::from(
        "<s:worksheet xmlns:s='http://schemas.openxmlformats.org/spreadsheetml/2006/main'><s:sheetData>",
    );
    for row in 1..=12_000u32 {
        worksheet_xml.push_str(&format!(
            "<s:row r='{row}'><s:c r='A{row}'><s:v>1</s:v></s:c></s:row>"
        ));
    }
    worksheet_xml.push_str("</s:sheetData></s:worksheet>");
    workbook_entries[2].1 =
        "<s:workbook xmlns:s='http://schemas.openxmlformats.org/spreadsheetml/2006/main' xmlns:r='http://schemas.openxmlformats.org/officeDocument/2006/relationships'><s:sheets><s:sheet name='Data' sheetId='1' r:id='r1'/></s:sheets></s:workbook>"
            .as_bytes()
            .to_vec();
    overrides.push_str(&format!(
        "<Override PartName='/xl/worksheets/s1.xml' ContentType='{SHEET_TYPE}'/>"
    ));
    let types = String::from_utf8(workbook_entries[0].1.clone()).unwrap();
    workbook_entries[0].1 = types
        .replace("</Types>", &format!("{overrides}</Types>"))
        .into_bytes();
    relations.push(("r1", SHEET_REL, "worksheets/s1.xml"));
    workbook_entries.push((
        "xl/_rels/workbook.xml.rels".into(),
        fixtures::rels(&relations),
    ));
    workbook_entries.push(("xl/worksheets/s1.xml".into(), worksheet_xml.into_bytes()));
    let mut budget = ResourceBudget::default();
    budget.limits.max_segments = 20_000;
    let mut worker = SpawnedWorker::spawn_with_budget(worker_executable(), &budget).unwrap();
    let request = request(fixtures::stored(&workbook_entries));
    let cancellation = Cancellation::default();
    let trigger = cancellation.clone();
    let cancel_thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(5));
        trigger.cancel();
    });
    let result = worker.send_request(&request, &budget, &cancellation, Duration::from_secs(10));
    cancel_thread.join().unwrap();
    assert_eq!(result, Err(ExtractionFailure::Cancelled));
    assert!(worker.try_wait().is_some());
}

#[test]
fn parent_rejects_forged_xlsx_metadata_locations_roles_and_statistics() {
    let request = request(workbook());
    let budget = ResourceBudget::default();
    let valid = successful_result();
    assert!(worker::validate_result(&request, &valid, &budget).is_ok());

    let mut forged = valid.clone();
    forged.worksheets[0].id = WorksheetId(9);
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    if let SourceLocation::SpreadsheetCell { worksheet_id, .. } = &mut forged.segments[0].location {
        *worksheet_id = WorksheetId(8);
    }
    assert!(worker::validate_result(&request, &forged, &budget).is_err());

    forged = valid.clone();
    forged.segments.swap(0, 1);
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.segments.swap(2, 3);
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.segments.push(forged.segments[0].clone());
    forged.statistics.segment_count += 1;
    forged.statistics.output_text_bytes += forged.segments.last().unwrap().text.len() as u64;
    assert!(worker::validate_result(&request, &forged, &budget).is_err());

    for (row, column) in [(0, 1), (1_048_577, 1), (1, 16_385)] {
        forged = valid.clone();
        if let SourceLocation::SpreadsheetCell {
            row: actual_row,
            column: actual_column,
            ..
        } = &mut forged.segments[0].location
        {
            *actual_row = row;
            *actual_column = column;
        }
        assert!(worker::validate_result(&request, &forged, &budget).is_err());
    }

    forged = valid.clone();
    if let SourceLocation::SpreadsheetCell {
        value_kind, role, ..
    } = &mut forged.segments[0].location
    {
        *value_kind = SpreadsheetValueKind::Formula;
        *role = SpreadsheetContentRole::Value;
    }
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.segments.remove(2);
    forged.statistics.segment_count -= 1;
    forged.statistics.output_text_bytes -= "SUM(A1:B1)".len() as u64;
    assert!(worker::validate_result(&request, &forged, &budget).is_err());

    forged = valid.clone();
    forged.segments[0].text = "2".into();
    forged.statistics.output_text_bytes = forged.segments.iter().map(|s| s.text.len() as u64).sum();
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.statistics.segment_count += 1;
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.statistics.output_text_bytes += 1;
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.job_id = JobId(58);
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.parser_identity = Some("forged/1".into());
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.worksheets[0].workbook_ordinal = 3;
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.worksheets[0].name = "Bad/Name".into();
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.worksheets[1].package_part = "../outside.xml".into();
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.worksheets[1].package_part = "xl/_rels/worksheets.xml".into();
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.worksheets[1].package_part = forged.worksheets[0].package_part.clone();
    assert!(worker::validate_result(&request, &forged, &budget).is_err());
    forged = valid.clone();
    forged.worksheets[1].name = forged.worksheets[0].name.clone();
    assert!(worker::validate_result(&request, &forged, &budget).is_err());

    for (segment, kind, value) in [
        (1, SpreadsheetValueKind::Number, "NaN"),
        (0, SpreadsheetValueKind::Boolean, "true"),
        (5, SpreadsheetValueKind::Date, "2026-02-30"),
        (6, SpreadsheetValueKind::Error, "#INVALID!"),
    ] {
        forged = valid.clone();
        if let SourceLocation::SpreadsheetCell { value_kind, .. } =
            &mut forged.segments[segment].location
        {
            *value_kind = kind;
        }
        forged.segments[segment].text = value.into();
        forged.statistics.output_text_bytes =
            forged.segments.iter().map(|s| s.text.len() as u64).sum();
        assert!(worker::validate_result(&request, &forged, &budget).is_err());
    }

    forged = valid.clone();
    if let SourceLocation::SpreadsheetCell { value_kind, .. } = &mut forged.segments[3].location {
        *value_kind = SpreadsheetValueKind::Formula;
    }
    assert!(worker::validate_result(&request, &forged, &budget).is_err());

    let mut limited = budget.clone();
    limited.limits.max_output_text_bytes = 1024;
    limited.limits.max_decoded_text_bytes = 1024;
    forged = valid.clone();
    forged.worksheets[0].package_part = format!("xl/{}", "x".repeat(900));
    assert_eq!(
        worker::validate_result(&request, &forged, &limited),
        Err(ExtractionFailure::ResourceLimitExceeded)
    );
    limited.limits.max_output_text_bytes = 1024;
    limited.limits.max_decoded_text_bytes = budget.limits.max_decoded_text_bytes;
    forged = valid.clone();
    forged.segments[2].text = "F".repeat(1025);
    forged.statistics.output_text_bytes = forged
        .segments
        .iter()
        .map(|segment| segment.text.len() as u64)
        .sum();
    assert_eq!(
        worker::validate_result(&request, &forged, &limited),
        Err(ExtractionFailure::ResourceLimitExceeded)
    );
    limited.limits.max_output_text_bytes = budget.limits.max_output_text_bytes;
    limited.limits.max_decoded_text_bytes = 1024;
    assert_eq!(
        worker::validate_result(&request, &forged, &limited),
        Err(ExtractionFailure::ResourceLimitExceeded)
    );
}

#[test]
fn parent_rejects_cross_format_metadata_and_forged_supervisor_content() {
    let request = request(workbook());
    let budget = ResourceBudget::default();
    let valid = successful_result();

    let mut other_format = request.clone();
    other_format.format_hint = DocumentFormat::Pdf;
    assert!(worker::validate_result(&other_format, &valid, &budget).is_err());

    let mut xlsx_with_docx = valid.clone();
    xlsx_with_docx
        .document_parts
        .push(recalldesk_extractor::DocumentPartMetadata {
            id: recalldesk_extractor::DocumentPartId(1),
            kind: recalldesk_extractor::DocumentPartKind::Header,
            package_part: "word/header1.xml".into(),
            associations: vec![recalldesk_extractor::SectionAssociation {
                section: 1,
                reference_type: recalldesk_extractor::SectionReferenceType::Default,
            }],
        });
    assert!(worker::validate_result(&request, &xlsx_with_docx, &budget).is_err());

    let mut docx_with_xlsx = valid.clone();
    let mut docx_request = request.clone();
    docx_request.format_hint = DocumentFormat::Office;
    assert!(worker::validate_result(&docx_request, &docx_with_xlsx, &budget).is_err());
    docx_with_xlsx.worksheets.clear();
    assert!(worker::validate_result(&docx_request, &docx_with_xlsx, &budget).is_err());

    let mut xlsx_with_pptx = valid.clone();
    xlsx_with_pptx
        .presentation_slides
        .push(recalldesk_extractor::PresentationSlideMetadata {
            id: recalldesk_extractor::PresentationSlideId(1),
            presentation_ordinal: 1,
            package_part: "ppt/slides/slide1.xml".into(),
            notes_part: None,
        });
    assert!(worker::validate_result(&request, &xlsx_with_pptx, &budget).is_err());

    let mut supervisor = valid;
    supervisor.state = ExtractionState::ParserFailed;
    supervisor.failure = Some(ExtractionFailure::WorkerExited);
    supervisor.segments.clear();
    supervisor.worksheets.clear();
    supervisor.parser_identity = None;
    supervisor.statistics.input_bytes = 0;
    supervisor.statistics.output_text_bytes = 0;
    supervisor.statistics.segment_count = 0;
    supervisor.statistics.elapsed_ms = 0;
    assert!(worker::validate_result(&request, &supervisor, &budget).is_ok());
    supervisor.parser_identity = Some("xlsx-core/1".into());
    assert!(worker::validate_result(&request, &supervisor, &budget).is_err());
    supervisor.parser_identity = None;
    supervisor.worksheets = successful_result().worksheets;
    assert!(worker::validate_result(&request, &supervisor, &budget).is_err());
    supervisor.worksheets.clear();
    supervisor.segments = successful_result().segments;
    assert!(worker::validate_result(&request, &supervisor, &budget).is_err());
}

#![cfg(debug_assertions)]

#[allow(dead_code)]
#[path = "support/office.rs"]
mod fixtures;
use recalldesk_extractor::*;
use std::{path::Path, time::Duration};

#[test]
fn parent_recomputes_aggregate_table_row_and_cell_budgets() {
    let req = request();
    let mut budget = ResourceBudget::default();
    let original = run(&req, &budget);
    budget.limits.max_segments = 2;
    for cells in [false, true] {
        let mut result = original.clone();
        result.document_parts.clear();
        result.segments.truncate(2);
        for (i, segment) in result.segments.iter_mut().enumerate() {
            segment.location = SourceLocation::TableParagraph {
                table: i as u32 + 1,
                row: if i == 0 && !cells { 2 } else { 1 },
                cell: if i == 0 && cells { 2 } else { 1 },
                paragraph: 1,
                heading_level: None,
                ancestors: vec![],
            };
        }
        result.statistics.segment_count = 2;
        result.statistics.output_text_bytes =
            result.segments.iter().map(|s| s.text.len() as u64).sum();
        assert_eq!(
            worker::validate_result(&req, &result, &budget),
            Err(ExtractionFailure::ResourceLimitExceeded)
        );
    }
}

#[test]
fn parent_rejects_forged_supervisor_parser_and_text_metadata() {
    let req = request();
    let budget = ResourceBudget::default();
    let mut result = run(&req, &budget);
    result.state = ExtractionState::ParserFailed;
    result.failure = Some(ExtractionFailure::WorkerExited);
    result.segments.clear();
    result.document_parts.clear();
    result.statistics.input_bytes = 0;
    result.statistics.output_text_bytes = 0;
    result.statistics.segment_count = 0;
    result.parser_identity = None;
    assert!(worker::validate_result(&req, &result, &budget).is_ok());
    result.parser_identity = Some("forged/1".into());
    assert_eq!(
        worker::validate_result(&req, &result, &budget),
        Err(ExtractionFailure::IpcProtocol)
    );
    result.parser_identity = None;
    result.text_metadata = Some(TextMetadata {
        encoding: DetectedEncoding::Utf8,
        language: SourceLanguage::Unknown,
    });
    assert_eq!(
        worker::validate_result(&req, &result, &budget),
        Err(ExtractionFailure::IpcProtocol)
    );
}

#[path = "support/resolution.rs"]
mod resolution;

#[test]
fn consumer_resolves_docx_parts_and_body() {
    let req = request();
    let result = run(&req, &ResourceBudget::default());
    resolution::assert_resolution(&req, &result);
}

fn request() -> ExtractionRequest {
    let w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let r = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut entries = fixtures::parts("docx");
    entries[2].1 = format!("<w:document xmlns:w='{w}' xmlns:r='{r}'><w:body>\
        <w:p><w:pPr><w:outlineLvl w:val='0'/></w:pPr><w:r><w:t>crash timeout unsupported</w:t></w:r></w:p>\
        <w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>\
        <w:sectPr><w:headerReference w:type='default' r:id='h'/><w:headerReference w:type='first' r:id='h'/>\
        <w:footerReference w:type='even' r:id='f'/></w:sectPr></w:body></w:document>").into_bytes();
    entries[0].1 = String::from_utf8(entries[0].1.clone()).unwrap().replace("</Types>",
        "<Override PartName='/word/h.xml' ContentType='application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml'/><Override PartName='/word/f.xml' ContentType='application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml'/></Types>").into_bytes();
    entries.push((
        "word/h.xml".into(),
        format!("<w:hdr xmlns:w='{w}'><w:p><w:r><w:t>header</w:t></w:r></w:p></w:hdr>")
            .into_bytes(),
    ));
    entries.push((
        "word/f.xml".into(),
        format!("<w:ftr xmlns:w='{w}'/>").into_bytes(),
    ));
    entries.push((
        "word/_rels/document.xml.rels".into(),
        fixtures::rels(&[
            ("h", &format!("{r}/header"), "h.xml"),
            ("f", &format!("{r}/footer"), "f.xml"),
        ]),
    ));
    ExtractionRequest {
        job_id: JobId(3),
        source: AuthorizedSourceIdentity {
            root_id: 1,
            file_id: 2,
            observation_id: 3,
        },
        format_hint: DocumentFormat::Office,
        filename_hint: Some("wrong.pdf".into()),
        bytes: fixtures::stored(&entries),
    }
}
fn run(req: &ExtractionRequest, budget: &ResourceBudget) -> ExtractionResult {
    let mut worker = SpawnedWorker::spawn_with_budget(
        Path::new(env!("CARGO_BIN_EXE_recalldesk-extractor-worker")),
        budget,
    )
    .unwrap();
    worker
        .send_request(
            req,
            budget,
            &Cancellation::default(),
            Duration::from_secs(10),
        )
        .unwrap()
}
#[test]
fn contained_docx_roundtrip_with_empty_footer_and_shared_header() {
    let mut req = request();
    for format in [DocumentFormat::Office, DocumentFormat::Unknown] {
        req.format_hint = format;
        let result = run(&req, &ResourceBudget::default());
        assert_eq!(result.state, ExtractionState::Completed);
        assert_eq!(result.parser_identity.as_deref(), Some("docx-core/1"));
        assert_eq!(result.segments.len(), 3);
        assert_eq!(result.document_parts.len(), 2);
        assert_eq!(result.document_parts[0].associations.len(), 2);
        assert!(matches!(
            result.segments[0].location,
            SourceLocation::Heading { level: 1, .. }
        ));
        assert!(matches!(
            result.segments[1].location,
            SourceLocation::TableParagraph { table: 1, .. }
        ));
        assert!(matches!(
            result.segments[2].location,
            SourceLocation::DocumentPart {
                part_id: DocumentPartId(1),
                ..
            }
        ));
    }
}
#[test]
fn contained_docx_custom_limits() {
    for field in 0..5 {
        let mut budget = ResourceBudget::default();
        match field {
            0 => budget.limits.max_segments = 2,
            1 => budget.limits.max_xml_events = 2,
            2 => budget.limits.max_relationships = 1,
            3 => budget.limits.max_archive_entries = 2,
            _ => budget.limits.max_decompressed_bytes = 1024,
        }
        let result = run(&request(), &budget);
        assert_eq!(
            result.state,
            ExtractionState::ResourceLimitExceeded,
            "{field}"
        );
        assert!(result.segments.is_empty());
        assert!(result.document_parts.is_empty());
    }
}
#[test]
fn parent_rejects_forged_docx_contracts() {
    let req = request();
    let budget = ResourceBudget::default();
    let valid = run(&req, &budget);
    for field in 0..18 {
        let mut forged = valid.clone();
        match field {
            0 => forged.document_parts[0].id = DocumentPartId(0),
            1 => forged.document_parts[1].id = DocumentPartId(1),
            2 => forged.document_parts[0].associations[0].section = 0,
            3 => {
                let a = forged.document_parts[0].associations[0].clone();
                forged.document_parts[0].associations.push(a);
            }
            4 => {
                forged.document_parts[1].package_part =
                    forged.document_parts[0].package_part.clone()
            }
            5 => forged.document_parts[0].package_part = "../bad.xml".into(),
            6 => {
                forged.segments[2].location = SourceLocation::DocumentPart {
                    part_id: DocumentPartId(8),
                    location: DocumentPartLocation::Paragraph { index: 1 },
                }
            }
            7 => {
                forged.segments[0].location = SourceLocation::Heading {
                    index: 1,
                    level: 10,
                }
            }
            8 => forged.segments.swap(0, 2),
            9 => forged.statistics.output_text_bytes += 1,
            10 => forged.statistics.segment_count += 1,
            11 => forged.parser_identity = Some("pdf/1".into()),
            12 => {
                forged.segments[1].location = SourceLocation::TableParagraph {
                    table: 1,
                    row: 0,
                    cell: 1,
                    paragraph: 1,
                    heading_level: None,
                    ancestors: vec![],
                }
            }
            13 => forged.document_parts[0].package_part = "x".repeat(1025),
            14 => {
                forged.document_parts[1].kind = DocumentPartKind::Header;
                forged.document_parts[1].associations =
                    vec![forged.document_parts[0].associations[0].clone()];
            }
            15 => {
                forged.segments[1].location = SourceLocation::TableParagraph {
                    table: 1,
                    row: 1,
                    cell: 1,
                    paragraph: 1,
                    heading_level: None,
                    ancestors: vec![(1, 1, 1)],
                }
            }
            16 => forged.segments[0].location = SourceLocation::Paragraph { index: 2 },
            _ => {
                forged.state = ExtractionState::Unsupported;
                forged.failure = Some(ExtractionFailure::UnsupportedFormat);
            }
        }
        assert!(
            worker::validate_result(&req, &forged, &budget).is_err(),
            "{field}"
        );
    }
    let mut oversized = valid.clone();
    oversized.document_parts[0].package_part = "a".repeat(900);
    oversized.document_parts[1].package_part = "b".repeat(900);
    let mut limited = budget.clone();
    limited.limits.max_decoded_text_bytes = 1024;
    assert_eq!(
        worker::validate_result(&req, &oversized, &limited),
        Err(ExtractionFailure::ResourceLimitExceeded)
    );
    let mut incompatible = req.clone();
    incompatible.format_hint = DocumentFormat::Synthetic;
    assert!(worker::validate_result(&incompatible, &valid, &budget).is_err());
}
#[test]
fn contained_docx_cancellation_deadline_and_old_protocol() {
    let req = request();
    let budget = ResourceBudget::default();
    let path = Path::new(env!("CARGO_BIN_EXE_recalldesk-extractor-worker"));
    let mut worker = SpawnedWorker::spawn_with_budget(path, &budget).unwrap();
    let cancel = Cancellation::default();
    cancel.cancel();
    assert_eq!(
        worker.send_request(&req, &budget, &cancel, Duration::from_secs(1)),
        Err(ExtractionFailure::Cancelled)
    );
    let mut worker = SpawnedWorker::spawn_with_budget(path, &budget).unwrap();
    assert_eq!(
        worker.send_request(&req, &budget, &Cancellation::default(), Duration::ZERO),
        Err(ExtractionFailure::TimedOut)
    );
    let mut frame = ipc::encode_message(
        &IpcMessage::Request(req.clone()),
        budget.limits.max_ipc_request_bytes,
    )
    .unwrap();
    frame[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert!(matches!(
        ipc::decode_message(&frame, budget.limits.max_ipc_request_bytes),
        Err(IpcError::InvalidProtocolVersion)
    ));
}

#[test]
fn contained_docx_late_selected_failure_discards_all_output() {
    use std::io::Read;
    let mut req = request();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&req.bytes)).unwrap();
    let mut entries = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).unwrap();
        let name = entry.name().unwrap().into_owned();
        if name == "word/f.xml" {
            data = b"<w:ftr xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:unsupported/></w:ftr>".to_vec();
        }
        entries.push((name, data));
    }
    drop(archive);
    req.bytes = fixtures::stored(&entries);
    let result = run(&req, &ResourceBudget::default());
    assert_eq!(result.state, ExtractionState::Unsupported);
    assert!(result.segments.is_empty());
    assert!(result.document_parts.is_empty());
    assert_eq!(result.statistics.output_text_bytes, 0);
}

use super::super::super::super::tests::fixtures;
use super::super::super::tests::{Entries, fixture, replace};
use super::super::tests::sheet;
use super::*;

fn request(entries: &Entries) -> ExtractionRequest {
    ExtractionRequest {
        job_id: crate::JobId(9),
        source: crate::AuthorizedSourceIdentity {
            root_id: 1,
            file_id: 2,
            observation_id: 3,
        },
        format_hint: crate::DocumentFormat::Spreadsheet,
        filename_hint: None,
        bytes: fixtures::stored(entries),
    }
}
fn run(entries: &Entries) -> ExtractionResult {
    public_result(
        &request(entries),
        &ResourceBudget::default(),
        &Cancellation::default(),
    )
}
fn values() -> Entries {
    let mut entries = fixture(4);
    replace(
        &mut entries,
        "xl/workbook.xml",
        "name='Sheet1'",
        "name='Hidden' state='hidden'",
    );
    replace(
        &mut entries,
        "xl/workbook.xml",
        "name='Sheet2'",
        "name='Visible'",
    );
    replace(
        &mut entries,
        "xl/workbook.xml",
        "name='Sheet3'",
        "name='VeryHidden' state='veryHidden'",
    );
    for n in [1, 3] {
        sheet(
            &mut entries,
            n,
            "<s:sheetData><s:row r='1'><s:c r='A1'><s:v>9999</s:v></s:c></s:row></s:sheetData>",
        );
    }
    sheet(
        &mut entries,
        2,
        "<s:sheetData><s:row r='4'><s:c r='B4' t='inlineStr'><s:is><s:t>text</s:t></s:is></s:c><s:c r='C4' t='b'><s:v>1</s:v></s:c><s:c r='D4'><s:f>1+1</s:f><s:v>2</s:v></s:c><s:c r='E4'><s:f>NO_CACHE()</s:f></s:c><s:c r='F4'/></s:row></s:sheetData>",
    );
    entries
}

#[test]
fn public_locations_roles_metadata_and_statistics() {
    let entries = values();
    let result = run(&entries);
    assert_eq!(result.state, ExtractionState::Completed);
    assert_eq!(result.worksheets.len(), 2);
    assert_eq!(
        result.worksheets[0],
        WorksheetMetadata {
            id: WorksheetId(1),
            name: "Visible".into(),
            workbook_ordinal: 2,
            package_part: "xl/worksheets/s2.xml".into()
        }
    );
    assert_eq!(result.worksheets[1].id, WorksheetId(2));
    assert_eq!(result.worksheets[1].workbook_ordinal, 4);
    assert_eq!(result.segments.len(), 6);
    for (i, (column, kind, role, text)) in [
        (
            2,
            SpreadsheetValueKind::InlineString,
            SpreadsheetContentRole::Value,
            "text",
        ),
        (
            3,
            SpreadsheetValueKind::Boolean,
            SpreadsheetContentRole::Value,
            "1",
        ),
        (
            4,
            SpreadsheetValueKind::Formula,
            SpreadsheetContentRole::FormulaText,
            "1+1",
        ),
        (
            4,
            SpreadsheetValueKind::Number,
            SpreadsheetContentRole::CachedResult,
            "2",
        ),
        (
            5,
            SpreadsheetValueKind::Formula,
            SpreadsheetContentRole::FormulaText,
            "NO_CACHE()",
        ),
        (
            6,
            SpreadsheetValueKind::Empty,
            SpreadsheetContentRole::Value,
            "",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let segment = &result.segments[i];
        assert_eq!(segment.kind, SegmentKind::Cell);
        assert_eq!(segment.text, text);
        assert_eq!(
            segment.location,
            SourceLocation::SpreadsheetCell {
                worksheet_id: WorksheetId(1),
                row: 4,
                column,
                value_kind: kind,
                role
            }
        );
    }
    assert_eq!(result.statistics.segment_count, 6);
    assert_eq!(
        result.statistics.output_text_bytes,
        result
            .segments
            .iter()
            .map(|s| s.text.len() as u64)
            .sum::<u64>()
    );
    assert_eq!(
        result.statistics.input_bytes,
        request(&entries).bytes.len() as u64
    );
}

#[test]
fn ids_and_segments_are_archive_order_independent_and_roundtrip() {
    let mut entries = values();
    let expected = run(&entries);
    let frame = crate::ipc::encode_message(
        &crate::IpcMessage::Result(expected.clone()),
        ResourceBudget::default().limits.max_ipc_response_bytes,
    )
    .unwrap();
    assert_eq!(
        crate::ipc::decode_message(
            &frame,
            ResourceBudget::default().limits.max_ipc_response_bytes
        )
        .unwrap(),
        crate::IpcMessage::Result(expected.clone())
    );
    entries.reverse();
    let actual = run(&entries);
    assert_eq!(actual.worksheets, expected.worksheets);
    assert_eq!(actual.segments, expected.segments);
}

#[test]
fn non_xlsx_metadata_is_empty_and_parent_rejects_new_semantics() {
    let entries = values();
    let result = run(&entries);
    let budget = ResourceBudget::default();
    let mut xlsx_request = request(&entries);
    let mut contained_result = result.clone();
    contained_result.parser_identity = Some("xlsx-core/1".into());
    assert_eq!(
        crate::worker::validate_result(&xlsx_request, &contained_result, &budget),
        Ok(())
    );
    xlsx_request.format_hint = crate::DocumentFormat::Office;
    assert_eq!(
        crate::worker::validate_result(&xlsx_request, &contained_result, &budget),
        Err(ExtractionFailure::IpcProtocol)
    );
    for format in [
        crate::DocumentFormat::Office,
        crate::DocumentFormat::Pdf,
        crate::DocumentFormat::PlainText,
        crate::DocumentFormat::Synthetic,
    ] {
        let mut req = request(&entries);
        req.format_hint = format;
        assert_eq!(
            crate::worker::validate_result(&req, &result, &budget),
            Err(ExtractionFailure::IpcProtocol)
        );
        let mut locations_only = result.clone();
        locations_only.worksheets.clear();
        assert_eq!(
            crate::worker::validate_result(&req, &locations_only, &budget),
            Err(ExtractionFailure::IpcProtocol)
        );
    }
    let mut req = request(&entries);
    req.format_hint = crate::DocumentFormat::Synthetic;
    req.bytes = b"ordinary".to_vec();
    let mut registry = crate::ParserRegistry::new();
    registry
        .register(Box::new(crate::SyntheticEchoParser))
        .unwrap();
    let result = registry.extract(&req, &budget, &Cancellation::default());
    assert!(result.worksheets.is_empty());
    let mut json = serde_json::to_value(&result).unwrap();
    assert!(json.get("worksheets").is_none());
    let decoded: ExtractionResult = serde_json::from_value(json.clone()).unwrap();
    assert!(decoded.worksheets.is_empty());
    json["worksheets"] = serde_json::json!([]);
    assert!(
        serde_json::from_value::<ExtractionResult>(json)
            .unwrap()
            .worksheets
            .is_empty()
    );
}

#[test]
fn formula_cache_expansion_obeys_real_segment_limit_atomically() {
    let mut entries = fixture(1);
    sheet(
        &mut entries,
        1,
        "<s:sheetData><s:row r='1'><s:c r='A1'><s:f>1</s:f><s:v>1</s:v></s:c></s:row></s:sheetData>",
    );
    let mut budget = ResourceBudget::default();
    budget.limits.max_segments = 1;
    assert!(extract(&request(&entries).bytes, &budget, &Cancellation::default()).is_ok());
    let result = public_result(&request(&entries), &budget, &Cancellation::default());
    assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);
    assert!(result.segments.is_empty());
    assert!(result.worksheets.is_empty());
    assert_eq!(result.statistics.output_text_bytes, 0);
    assert_eq!(result.statistics.segment_count, 0);
}

#[test]
fn publication_metadata_has_exact_cumulative_boundary() {
    let mut entries = fixture(2);
    for n in [1, 2] {
        let cells = (1..=20)
            .map(|r| format!("<s:row r='{r}'><s:c r='A{r}'><s:v>1</s:v></s:c></s:row>"))
            .collect::<String>();
        sheet(
            &mut entries,
            n,
            &format!("<s:sheetData>{cells}</s:sheetData>"),
        );
    }
    let data = request(&entries).bytes;
    let cancel = Cancellation::default();
    let base = ResourceBudget::default();
    let staged = extract(&data, &base, &cancel).unwrap();
    let published = publish(staged, &base, &cancel, Instant::now()).unwrap();
    let expected = 2 * std::mem::size_of::<WorksheetMetadata>() as u64
        + ("Sheet1".len()
            + "Sheet2".len()
            + "xl/worksheets/s1.xml".len()
            + "xl/worksheets/s2.xml".len()) as u64
        + 40 * std::mem::size_of::<SourceLocation>() as u64;
    assert_eq!(published.metadata_bytes, expected);
    assert!(expected > 1024);
    let mut budget = base.clone();
    budget.limits.max_decoded_text_bytes = expected;
    assert!(
        publish(
            extract(&data, &base, &cancel).unwrap(),
            &budget,
            &cancel,
            Instant::now()
        )
        .is_ok()
    );
    budget.limits.max_decoded_text_bytes -= 1;
    assert!(matches!(
        publish(
            extract(&data, &base, &cancel).unwrap(),
            &budget,
            &cancel,
            Instant::now()
        ),
        Err(OfficeError::Limit)
    ));
}

#[test]
fn cancellation_during_publication_and_late_parse_failure_release_all_content() {
    let entries = values();
    let cancel = Cancellation::default();
    let c = cancel.clone();
    let steps = std::rc::Rc::new(std::cell::Cell::new(0));
    let observed = steps.clone();
    PUBLIC_STEP.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            observed.set(observed.get() + 1);
            if observed.get() == 2 {
                c.cancel();
            }
        }))
    });
    let result = public_result(&request(&entries), &ResourceBudget::default(), &cancel);
    PUBLIC_STEP.with(|h| *h.borrow_mut() = None);
    assert_eq!(steps.get(), 2);
    assert_eq!(result.state, ExtractionState::Cancelled);
    assert!(result.segments.is_empty());
    assert!(result.worksheets.is_empty());
    let mut entries = entries;
    sheet(
        &mut entries,
        4,
        "<s:sheetData><s:row r='1'><s:c r='A1'><s:f t='array'>bad</s:f></s:c></s:row></s:sheetData>",
    );
    let result = run(&entries);
    assert_eq!(result.state, ExtractionState::Unsupported);
    assert!(result.segments.is_empty());
    assert!(result.worksheets.is_empty());
}

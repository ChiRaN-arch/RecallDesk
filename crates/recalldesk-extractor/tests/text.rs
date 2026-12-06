use recalldesk_extractor::{
    Cancellation, DetectedEncoding, DocumentFormat, ExtractionRequest, ExtractionState, JobManager,
    ParserRegistry, ResourceBudget, SourceLanguage,
};

fn request(format: DocumentFormat, name: &str, bytes: &[u8]) -> ExtractionRequest {
    ExtractionRequest {
        job_id: recalldesk_extractor::JobId(1),
        source: recalldesk_extractor::AuthorizedSourceIdentity {
            root_id: 1,
            file_id: 1,
            observation_id: 1,
        },
        format_hint: format,
        filename_hint: Some(name.into()),
        bytes: bytes.to_vec(),
    }
}

#[test]
fn parent_validation_rejects_out_of_range_text_locations_and_metadata() {
    let budget = ResourceBudget::default();
    let mut result = extract(DocumentFormat::PlainText, "a.txt", b"ok");
    result.segments[0].location = recalldesk_extractor::SourceLocation::Line {
        number: 1,
        start_byte: 2,
        end_byte: 1,
    };
    assert!(
        recalldesk_extractor::worker::validate_result(
            &request(DocumentFormat::PlainText, "a.txt", b"ok"),
            &result,
            &budget,
        )
        .is_err()
    );

    let mut result = extract(DocumentFormat::PlainText, "a.txt", b"ok");
    result.text_metadata = None;
    assert!(
        recalldesk_extractor::worker::validate_result(
            &request(DocumentFormat::PlainText, "a.txt", b"ok"),
            &result,
            &budget,
        )
        .is_err()
    );
}

fn extract(
    format: DocumentFormat,
    name: &str,
    bytes: &[u8],
) -> recalldesk_extractor::ExtractionResult {
    let registry = ParserRegistry::with_text_parsers();
    registry.extract(
        &request(format, name, bytes),
        &ResourceBudget::default(),
        &Cancellation::default(),
    )
}

#[test]
fn validated_consumer_borrows_content_and_rejects_invalid_results() {
    use recalldesk_extractor::{ExtractionFailure, ValidatedContent, ValidatedContentError};
    let budget = ResourceBudget::default();
    let req = request(DocumentFormat::PlainText, "a.txt", b"one\ntwo");
    let mut result = extract(DocumentFormat::PlainText, "a.txt", b"one\ntwo");
    let view = ValidatedContent::validate(&req, &result, &budget).unwrap();
    let segments: Vec<_> = view.segments().collect();
    assert_eq!(
        segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        ["one", "two"]
    );
    assert!(std::ptr::eq(segments[0], &result.segments[0]));
    assert!(std::ptr::eq(view.result(), &result));
    for (index, resolved) in view.resolved_segments().enumerate() {
        let resolved = resolved.unwrap();
        assert_eq!(resolved.text(), result.segments[index].text);
        assert!(std::ptr::eq(
            resolved.location(),
            &result.segments[index].location
        ));
    }
    result.statistics.segment_count += 1;
    assert!(matches!(
        ValidatedContent::validate(&req, &result, &budget),
        Err(ValidatedContentError::Invalid(_))
    ));

    let empty_req = request(DocumentFormat::PlainText, "a.txt", b"");
    let empty = extract(DocumentFormat::PlainText, "a.txt", b"");
    assert_eq!(
        ValidatedContent::validate(&empty_req, &empty, &budget)
            .unwrap()
            .segments()
            .count(),
        0
    );

    let mut partial_budget = budget.clone();
    partial_budget.limits.max_segments = 1;
    let partial = ParserRegistry::with_text_parsers().extract(
        &req,
        &partial_budget,
        &Cancellation::default(),
    );
    assert_eq!(partial.state, ExtractionState::Partial);
    assert_eq!(
        ValidatedContent::validate(&req, &partial, &partial_budget)
            .unwrap()
            .resolved_segments()
            .count(),
        1
    );
    assert_eq!(
        ValidatedContent::validate(&req, &partial, &partial_budget)
            .unwrap()
            .segments()
            .count(),
        1
    );

    for (state, failure) in [
        (ExtractionState::Cancelled, ExtractionFailure::Cancelled),
        (
            ExtractionState::ParserFailed,
            ExtractionFailure::ParserFailed("synthetic".into()),
        ),
    ] {
        let mut failed = empty.clone();
        failed.state = state;
        failed.failure = Some(failure);
        assert!(
            matches!(ValidatedContent::validate(&empty_req, &failed, &budget), Err(ValidatedContentError::NoContent(s)) if s == state)
        );
    }
}

#[test]
fn consumer_rejects_invalid_budget_and_oversized_input() {
    use recalldesk_extractor::{ExtractionFailure, ValidatedContent, ValidatedContentError};
    let req = request(DocumentFormat::PlainText, "budget.txt", &vec![b'x'; 1025]);
    let result = extract(DocumentFormat::PlainText, "budget.txt", &req.bytes);
    let mut invalid = ResourceBudget::default();
    invalid.limits.max_concurrent_jobs = 0;
    let mut limited = ResourceBudget::default();
    limited.limits.max_input_bytes = 1024;
    assert!(invalid.validate().is_err());
    assert!(limited.validate().is_ok());
    let rejected: Vec<_> = [&invalid, &limited]
        .into_iter()
        .map(|budget| {
            matches!(
                ValidatedContent::validate(&req, &result, budget),
                Err(ValidatedContentError::Invalid(
                    ExtractionFailure::ResourceLimitExceeded
                ))
            )
        })
        .collect();
    assert_eq!(rejected, [true, true]);
}

#[test]
fn utf8_ascii_bom_and_empty_documents() {
    let ascii = extract(DocumentFormat::PlainText, "a.txt", b"hello\nworld");
    assert_eq!(ascii.state, ExtractionState::Completed);
    assert_eq!(
        ascii.text_metadata.unwrap().encoding,
        DetectedEncoding::Ascii
    );
    assert_eq!(ascii.segments.len(), 2);
    assert_eq!(ascii.segments[0].text, "hello");

    let utf8 = extract(DocumentFormat::PlainText, "a.txt", "héllo\n世界".as_bytes());
    assert_eq!(utf8.text_metadata.unwrap().encoding, DetectedEncoding::Utf8);

    let bom = extract(
        DocumentFormat::PlainText,
        "a.txt",
        &[0xef, 0xbb, 0xbf, b'a'],
    );
    assert_eq!(
        bom.text_metadata.unwrap().encoding,
        DetectedEncoding::Utf8Bom
    );

    let empty = extract(DocumentFormat::PlainText, "a.txt", b"");
    assert_eq!(empty.state, ExtractionState::Completed);
    assert!(empty.segments.is_empty());
}

#[test]
fn utf16_le_be_and_unicode_offsets() {
    let le_text = "A\r\n😀\rZ";
    let mut le = vec![0xff, 0xfe];
    for unit in le_text.encode_utf16() {
        le.extend_from_slice(&unit.to_le_bytes());
    }
    let result = extract(DocumentFormat::PlainText, "a.txt", &le);
    assert_eq!(result.state, ExtractionState::Completed);
    assert_eq!(
        result.text_metadata.as_ref().unwrap().encoding,
        DetectedEncoding::Utf16LeBom
    );
    assert_eq!(result.segments.len(), 3);
    assert_eq!(result.segments[1].text, "😀");
    match result.segments[1].location {
        recalldesk_extractor::SourceLocation::Line {
            start_byte,
            end_byte,
            ..
        } => {
            assert_eq!((start_byte, end_byte), (8, 12));
        }
        _ => panic!("line byte range unavailable"),
    }

    let mut be = vec![0xfe, 0xff];
    for unit in "one\ntwo".encode_utf16() {
        be.extend_from_slice(&unit.to_be_bytes());
    }
    let result = extract(DocumentFormat::PlainText, "a.txt", &be);
    assert_eq!(
        result.text_metadata.as_ref().unwrap().encoding,
        DetectedEncoding::Utf16BeBom
    );
    assert_eq!(result.segments.len(), 2);
}

#[test]
fn lf_crlf_cr_line_endings_and_line_numbers() {
    let result = extract(DocumentFormat::PlainText, "a.txt", b"one\r\ntwo\rthree\n");
    assert_eq!(result.segments.len(), 3);
    assert_eq!(result.segments[0].text, "one");
    assert_eq!(result.segments[1].text, "two");
    assert_eq!(result.segments[2].text, "three");
    for (index, segment) in result.segments.iter().enumerate() {
        match segment.location {
            recalldesk_extractor::SourceLocation::Line { number, .. } => {
                assert_eq!(number, index as u32 + 1);
            }
            _ => panic!("missing line location"),
        }
    }
}

#[test]
fn invalid_utf8_utf16_binary_and_legacy_fail_structurally() {
    let invalid = extract(DocumentFormat::PlainText, "a.txt", &[0xc3, 0x28]);
    assert_eq!(invalid.state, ExtractionState::ParserFailed);

    let legacy = extract(DocumentFormat::PlainText, "a.txt", &[0x80, 0x81, 0x82]);
    assert_eq!(legacy.state, ExtractionState::Unsupported);

    let odd = extract(DocumentFormat::PlainText, "a.txt", &[0xff, 0xfe, b'x']);
    assert_eq!(odd.state, ExtractionState::ParserFailed);

    let binary = extract(
        DocumentFormat::PlainText,
        "fake.txt",
        &[0x89, 0x50, 0x4e, 0x47, 0x00, 0x01],
    );
    assert_eq!(binary.state, ExtractionState::Unsupported);
}

#[test]
fn language_identification_and_accurate_utf8_offsets() {
    let rust = extract(
        DocumentFormat::SourceCode,
        "main.rs",
        "fn main() {\r\n    println!(\"hé\");\r\n}\n".as_bytes(),
    );
    assert_eq!(rust.text_metadata.unwrap().language, SourceLanguage::Rust);
    assert_eq!(rust.segments.len(), 3);
    match rust.segments[1].location {
        recalldesk_extractor::SourceLocation::Line {
            start_byte,
            end_byte,
            ..
        } => {
            assert_eq!((start_byte, end_byte), (13, 33));
        }
        _ => panic!("missing byte range"),
    }

    let python = extract(DocumentFormat::SourceCode, "script.py", b"print('ok')\n");
    assert_eq!(
        python.text_metadata.unwrap().language,
        SourceLanguage::Python
    );
}

#[test]
fn segment_and_output_limits_return_partial_or_resource_failure() {
    let mut budget = ResourceBudget::default();
    budget.limits.max_segments = 2;
    let registry = ParserRegistry::with_text_parsers();
    let result = registry.extract(
        &request(DocumentFormat::PlainText, "a.txt", b"a\nb\nc"),
        &budget,
        &Cancellation::default(),
    );
    assert_eq!(result.state, ExtractionState::Partial);
    assert_eq!(result.segments.len(), 2);

    budget.limits.max_output_text_bytes = 1024;
    budget.limits.max_decoded_text_bytes = 1024;
    let result = registry.extract(
        &request(DocumentFormat::PlainText, "a.txt", &vec![b'x'; 2048]),
        &budget,
        &Cancellation::default(),
    );
    assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);
}

#[test]
fn cancellation_prevents_segments() {
    let cancellation = Cancellation::default();
    cancellation.cancel();
    let registry = ParserRegistry::with_text_parsers();
    let result = registry.extract(
        &request(DocumentFormat::PlainText, "a.txt", b"hello"),
        &ResourceBudget::default(),
        &cancellation,
    );
    assert_eq!(result.state, ExtractionState::Cancelled);
}

#[test]
#[cfg(debug_assertions)]
fn worker_process_extracts_text_end_to_end() {
    let budget = ResourceBudget::default();
    let executable = std::path::PathBuf::from(env!("CARGO_BIN_EXE_recalldesk-extractor-worker"));
    let mut registry = ParserRegistry::with_text_parsers();
    registry
        .register(Box::new(recalldesk_extractor::SyntheticEchoParser))
        .ok();
    let manager = JobManager::new(budget, registry, Some(executable)).unwrap();
    let id = manager
        .submit(request(
            DocumentFormat::PlainText,
            "sample.txt",
            b"one\ntwo",
        ))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if let Some(result) = manager.take_result(id) {
            assert_eq!(result.state, ExtractionState::Completed);
            assert_eq!(result.segments.len(), 2);
            assert_eq!(
                result.text_metadata.as_ref().unwrap().encoding,
                DetectedEncoding::Ascii
            );
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn bom_multibyte_surrogate_mixed_endings_have_exact_source_ranges() {
    let mut bytes = vec![0xef, 0xbb, 0xbf];
    bytes.extend_from_slice("hé\r\n😀\rfin".as_bytes());
    let result = extract(DocumentFormat::PlainText, "bom.txt", &bytes);
    assert_eq!(
        result.text_metadata.as_ref().unwrap().encoding,
        DetectedEncoding::Utf8Bom
    );
    assert_eq!(result.segments.len(), 3);
    match result.segments[1].location {
        recalldesk_extractor::SourceLocation::Line {
            start_byte,
            end_byte,
            ..
        } => {
            assert_eq!(start_byte, 8);
            assert_eq!(end_byte, 12);
        }
        _ => panic!("missing exact UTF-8 BOM range"),
    }
}

#[test]
fn very_long_lines_and_many_short_lines_are_bounded() {
    let long = vec![b'x'; 100_000];
    let result = extract(DocumentFormat::PlainText, "long.txt", &long);
    assert_eq!(result.segments.len(), 1);
    assert_eq!(result.segments[0].text.len(), 100_000);

    let short = "x\n".repeat(10_000);
    let mut budget = ResourceBudget::default();
    budget.limits.max_segments = 100;
    let registry = ParserRegistry::with_text_parsers();
    let result = registry.extract(
        &request(DocumentFormat::PlainText, "many.txt", short.as_bytes()),
        &budget,
        &Cancellation::default(),
    );
    assert_eq!(result.state, ExtractionState::Partial);
    assert_eq!(result.segments.len(), 100);
}

#[test]
fn null_bytes_and_null_disguised_text_are_rejected_conservatively() {
    let null = extract(DocumentFormat::PlainText, "fake.txt", b"text\0hidden");
    assert_eq!(null.state, ExtractionState::Unsupported);

    let signature = extract(
        DocumentFormat::PlainText,
        "document.txt",
        b"PK\x03\x04content",
    );
    assert_eq!(signature.state, ExtractionState::Unsupported);
}

#[test]
fn safe_content_hints_do_not_execute_source() {
    let rust = extract(
        DocumentFormat::SourceCode,
        "unknown",
        b"fn main() {\n    println!(\"safe\");\n}\n",
    );
    assert_eq!(
        rust.text_metadata.unwrap().language,
        SourceLanguage::Unknown
    );
    assert_eq!(rust.segments.len(), 3);

    let python = extract(DocumentFormat::SourceCode, "unknown.py", b"print('safe')\n");
    assert_eq!(
        python.text_metadata.unwrap().language,
        SourceLanguage::Python
    );
}

#[test]
#[cfg(debug_assertions)]
fn worker_receives_decoded_and_segment_limits() {
    let mut budget = ResourceBudget::default();
    budget.limits.max_decoded_text_bytes = 2048;
    budget.limits.max_segments = 2;
    let executable = std::path::PathBuf::from(env!("CARGO_BIN_EXE_recalldesk-extractor-worker"));
    let registry = ParserRegistry::with_text_parsers();
    let manager = JobManager::new(budget, registry, Some(executable)).unwrap();
    let id = manager
        .submit(request(DocumentFormat::PlainText, "limit.txt", b"a\nb\nc"))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if let Some(result) = manager.take_result(id) {
            assert_eq!(result.state, ExtractionState::Partial);
            assert_eq!(result.segments.len(), 2);
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

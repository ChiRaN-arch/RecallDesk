#[macro_use]
extern crate lopdf;
use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, Stream};
use recalldesk_extractor::{
    Cancellation, DocumentFormat, ExtractionFailure, ExtractionRequest, ExtractionState,
    JobManager, ParserRegistry, ResourceBudget,
};

fn source() -> recalldesk_extractor::AuthorizedSourceIdentity {
    recalldesk_extractor::AuthorizedSourceIdentity {
        root_id: 1,
        file_id: 2,
        observation_id: 3,
    }
}

fn request(bytes: Vec<u8>) -> ExtractionRequest {
    ExtractionRequest {
        job_id: recalldesk_extractor::JobId(1),
        source: source(),
        format_hint: DocumentFormat::Pdf,
        filename_hint: Some("fixture.pdf".into()),
        bytes,
    }
}

fn page_text(content: &str) -> lopdf::Stream {
    let content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec![Object::Name(b"F1".to_vec()), 12.into()]),
            Operation::new("Td", vec![72.into(), 720.into()]),
            Operation::new("Tj", vec![Object::string_literal(content)]),
            Operation::new("ET", vec![]),
        ],
    };
    Stream::new(lopdf::Dictionary::new(), content.encode().unwrap())
}

fn unicode_pdf_fixture() -> Vec<u8> {
    let mut document = Document::with_version("1.7");
    let pages_id = document.new_object_id();
    let cmap = b"/CIDInit /ProcSet findresource begin
12 dict begin
begincmap
/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def
/CMapName /Adobe-Identity-UCS def
/CMapType 2 def
1 begincodespacerange
<0000> <FFFF>
endcodespacerange
1 beginbfchar
<005F> <D83DDE00>
endbfchar
endcmap
CMapName currentdict /CMap defineresource pop
end
end";
    let cmap_id = document.add_object(Stream::new(dictionary! {}, cmap.to_vec()));
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => "DummyFont",
        "Encoding" => "Identity-H",
        "ToUnicode" => Object::Reference(cmap_id),
    });
    let resources_id = document.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });
    let content = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new(
                "Tj",
                vec![Object::String(
                    vec![0x00, 0x5f],
                    lopdf::StringFormat::Hexadecimal,
                )],
            ),
            Operation::new("ET", vec![]),
        ],
    };
    let content_id = document.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    document.compress();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

fn pdf_fixture(page_texts: &[&str]) -> Vec<u8> {
    let mut document = Document::with_version("1.7");
    document.trailer.set(
        "ID",
        Object::Array(vec![
            Object::string_literal(b"0123456789abcdef"),
            Object::string_literal(b"fedcba9876543210"),
        ]),
    );
    let pages_id = document.new_object_id();
    let font_id = document.add_object(lopdf::dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let resources_id = document.add_object(lopdf::dictionary! {
        "Font" => lopdf::dictionary! { "F1" => font_id },
    });
    let mut page_ids = Vec::new();
    for text in page_texts {
        let content_id = document.add_object(page_text(text));
        let page_id = document.add_object(lopdf::dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => resources_id,
        });
        page_ids.push(page_id);
    }
    let kids = page_ids
        .iter()
        .map(|id| Object::Reference(*id))
        .collect::<Vec<_>>();
    document.objects.insert(
        pages_id,
        Object::Dictionary(lopdf::dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => page_texts.len() as i32,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => resources_id,
        }),
    );
    let catalog_id = document.add_object(lopdf::dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    document.trailer.set("Root", catalog_id);
    document.compress();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
fn consumer_rejects_contradictory_pdf_metadata() {
    use recalldesk_extractor::{SegmentKind, ValidatedContent};
    let budget = ResourceBudget::default();
    let req = request(pdf_fixture(&["First", "Second"]));
    let good =
        ParserRegistry::with_document_parsers().extract(&req, &budget, &Cancellation::default());
    let rejected: Vec<_> = (0..5)
        .map(|case| {
            let mut forged = good.clone();
            let pdf = forged.pdf_metadata.as_mut().unwrap();
            match case {
                0 => {
                    pdf.pages_with_text = 0;
                    pdf.pages_without_text = 2;
                }
                1 => {
                    pdf.processed_pages = 1;
                    pdf.pages_with_text = 1;
                }
                2 => {
                    pdf.total_pages = 3;
                }
                3 => {
                    pdf.total_pages = 3;
                    pdf.processed_pages = 3;
                }
                _ => forged.segments[0].kind = SegmentKind::Line,
            }
            ValidatedContent::validate(&req, &forged, &budget).is_err()
        })
        .collect();
    assert_eq!(rejected, [true; 5]);
}

#[test]
fn consumer_preserves_partial_pdf_page_coordinates() {
    use recalldesk_extractor::{ResolvedMetadata, SourceLocation, ValidatedContent};
    let req = request(pdf_fixture(&["", "Second", "Third"]));
    let mut budget = ResourceBudget::default();
    budget.limits.max_segments = 1;
    let result =
        ParserRegistry::with_document_parsers().extract(&req, &budget, &Cancellation::default());
    assert_eq!(result.state, ExtractionState::Partial);
    let view = ValidatedContent::validate(&req, &result, &budget).unwrap();
    let segment = view.resolve(0).unwrap();
    assert_eq!(segment.location(), &SourceLocation::Page { number: 2 });
    assert!(matches!(segment.metadata(), ResolvedMetadata::Inline));
    assert_eq!(view.resolved_segments().len(), 1);
    assert_eq!(
        view.result().pdf_metadata.as_ref().unwrap().processed_pages,
        3
    );
}

#[test]
fn consumer_enforces_pdf_page_budget() {
    use recalldesk_extractor::{ValidatedContent, ValidatedContentError};
    let req = request(pdf_fixture(&["First", "Second"]));
    let mut budget = ResourceBudget::default();
    let result =
        ParserRegistry::with_document_parsers().extract(&req, &budget, &Cancellation::default());
    budget.limits.max_document_pages = 1;
    assert!(matches!(
        ValidatedContent::validate(&req, &result, &budget),
        Err(ValidatedContentError::Invalid(
            ExtractionFailure::ResourceLimitExceeded
        ))
    ));
}

#[test]
fn late_pdf_resource_failure_has_no_published_statistics() {
    let req = request(pdf_fixture(&["First", &"x".repeat(2048)]));
    let mut budget = ResourceBudget::default();
    budget.limits.max_output_text_bytes = 1024;
    let result =
        ParserRegistry::with_document_parsers().extract(&req, &budget, &Cancellation::default());
    assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);
    assert!(result.segments.is_empty());
    assert_eq!(
        (
            result.statistics.output_text_bytes,
            result.statistics.segment_count
        ),
        (0, 0)
    );
    assert!(recalldesk_extractor::worker::validate_result(&req, &result, &budget).is_ok());
}

#[test]
fn valid_single_and_multipage_pdfs_extract_in_page_order() {
    let registry = ParserRegistry::with_document_parsers();
    let budget = ResourceBudget::default();

    let single = registry.extract(
        &request(pdf_fixture(&["Hello PDF"])),
        &budget,
        &Cancellation::default(),
    );
    assert_eq!(single.state, ExtractionState::Completed);
    let req = request(pdf_fixture(&["Hello PDF"]));
    let content = recalldesk_extractor::ValidatedContent::validate(&req, &single, &budget).unwrap();
    assert_eq!(
        content.resolve(0).unwrap().location(),
        &recalldesk_extractor::SourceLocation::Page { number: 1 }
    );
    assert_eq!(single.segments.len(), 1);
    assert!(single.segments[0].text.contains("Hello PDF"));
    assert_eq!(
        single.segments[0].location,
        recalldesk_extractor::SourceLocation::Page { number: 1 }
    );

    let multiple = registry.extract(
        &request(pdf_fixture(&["First", "Second", "Third"])),
        &budget,
        &Cancellation::default(),
    );
    assert_eq!(multiple.state, ExtractionState::Completed);
    assert_eq!(multiple.segments.len(), 3);
    assert!(multiple.segments[0].text.contains("First"));
    assert!(multiple.segments[1].text.contains("Second"));
    assert!(multiple.segments[2].text.contains("Third"));
    let metadata = multiple.pdf_metadata.unwrap();
    assert_eq!(metadata.total_pages, 3);
    assert_eq!(metadata.processed_pages, 3);
    assert_eq!(metadata.pages_with_text, 3);
}

#[test]
fn invalid_binary_and_truncated_pdf_inputs_fail_structurally() {
    let registry = ParserRegistry::with_document_parsers();
    let budget = ResourceBudget::default();
    for bytes in [
        b"not a pdf".to_vec(),
        b"%PDF-1.7\n%%EOF".to_vec(),
        vec![0x25, 0x50, 0x44, 0x46, 0x00, 0x01],
    ] {
        let result = registry.extract(&request(bytes), &budget, &Cancellation::default());
        assert!(matches!(
            result.state,
            ExtractionState::Unsupported | ExtractionState::ParserFailed
        ));
    }
}

#[test]
fn empty_page_and_page_limit_are_structured() {
    let registry = ParserRegistry::with_document_parsers();
    let budget = ResourceBudget::default();
    let empty = registry.extract(
        &request(pdf_fixture(&[""])),
        &budget,
        &Cancellation::default(),
    );
    assert!(empty.warnings.iter().any(|warning| {
        matches!(
            warning.kind,
            recalldesk_extractor::ExtractionWarningKind::PossibleOcr
        )
    }));
    let metadata = empty.pdf_metadata.unwrap();
    assert_eq!(metadata.pages_without_text, 1);

    let mut budget = ResourceBudget::default();
    budget.limits.max_document_pages = 1;
    let result = registry.extract(
        &request(pdf_fixture(&["One", "Two"])),
        &budget,
        &Cancellation::default(),
    );
    assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);
}

#[test]
fn encrypted_pdf_returns_encrypted_state() {
    let mut document = lopdf::Document::load_mem(&pdf_fixture(&["Secret"])).unwrap();
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
        document: &document,
        owner_password: "owner",
        user_password: "secret",
        key_length: 128,
        permissions: lopdf::Permissions::all(),
    })
    .unwrap();
    document.encrypt(&state).unwrap();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();

    let registry = ParserRegistry::with_document_parsers();
    let result = registry.extract(
        &request(bytes),
        &ResourceBudget::default(),
        &Cancellation::default(),
    );
    assert_eq!(result.state, ExtractionState::Encrypted);
    assert_eq!(result.failure, Some(ExtractionFailure::EncryptedDocument));
}

#[test]
fn pdf_cancellation_and_output_limits_are_structured() {
    let registry = ParserRegistry::with_document_parsers();
    let cancel = Cancellation::default();
    cancel.cancel();
    let result = registry.extract(
        &request(pdf_fixture(&["Cancelled"])),
        &ResourceBudget::default(),
        &cancel,
    );
    assert_eq!(result.state, ExtractionState::Cancelled);

    let mut budget = ResourceBudget::default();
    budget.limits.max_output_text_bytes = 1024;
    let result = registry.extract(
        &request(pdf_fixture(&["x".repeat(2048).as_str()])),
        &budget,
        &Cancellation::default(),
    );
    assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);
}

#[test]
#[cfg(debug_assertions)]
fn worker_process_extracts_pdf_end_to_end() {
    let budget = ResourceBudget::default();
    let executable = std::path::PathBuf::from(env!("CARGO_BIN_EXE_recalldesk-extractor-worker"));
    let registry = ParserRegistry::with_document_parsers();
    let manager = JobManager::new(budget, registry, Some(executable)).unwrap();
    let id = manager
        .submit(request(pdf_fixture(&["Worker PDF"])))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(result) = manager.take_result(id) {
            assert_eq!(result.state, ExtractionState::Completed);
            assert!(
                result
                    .segments
                    .iter()
                    .any(|segment| segment.text.contains("Worker PDF"))
            );
            let metadata = result.pdf_metadata.as_ref().unwrap();
            assert_eq!(metadata.total_pages, 1);
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn unicode_compressed_pdf_and_empty_password_encryption() {
    let registry = ParserRegistry::with_document_parsers();
    let budget = ResourceBudget::default();
    let unicode_bytes = unicode_pdf_fixture();
    let unicode = registry.extract(&request(unicode_bytes), &budget, &Cancellation::default());
    assert_eq!(unicode.state, ExtractionState::Completed);
    assert!(unicode.segments[0].text.contains("😀"));

    let mut document = lopdf::Document::load_mem(&pdf_fixture(&["Secret"])).unwrap();
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
        document: &document,
        owner_password: "",
        user_password: "",
        key_length: 128,
        permissions: lopdf::Permissions::all(),
    })
    .unwrap();
    document.encrypt(&state).unwrap();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    let result = registry.extract(&request(bytes), &budget, &Cancellation::default());
    assert_eq!(result.state, ExtractionState::Encrypted);
}

#[test]
fn malformed_cycle_is_structured() {
    let registry = ParserRegistry::with_document_parsers();
    let mut cyclic = lopdf::Document::with_version("1.7");
    let page_id = cyclic.try_new_object_id().unwrap();
    cyclic.set_object(
        page_id,
        lopdf::dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        },
    );
    let catalog_id = cyclic.add_object(lopdf::dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(page_id),
    });
    cyclic.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    cyclic.save_to(&mut bytes).unwrap();
    let result = registry.extract(
        &request(bytes),
        &ResourceBudget::default(),
        &Cancellation::default(),
    );
    assert!(matches!(
        result.state,
        ExtractionState::ParserFailed | ExtractionState::Unsupported
    ));
}

#[test]
#[cfg(debug_assertions)]
fn custom_worker_page_limit_is_structured() {
    let mut budget = ResourceBudget::default();
    budget.limits.max_document_pages = 1;
    let executable = std::path::PathBuf::from(env!("CARGO_BIN_EXE_recalldesk-extractor-worker"));
    let manager = JobManager::new(
        budget,
        ParserRegistry::with_document_parsers(),
        Some(executable),
    )
    .unwrap();
    let id = manager
        .submit(request(pdf_fixture(&["One", "Two"])))
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(result) = manager.take_result(id) {
            assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn parent_rejects_duplicate_or_unordered_pdf_pages() {
    let bytes = pdf_fixture(&["One", "Two"]);
    let req = request(bytes);
    let budget = ResourceBudget::default();
    let mut result =
        recalldesk_extractor::pdf::extract_pdf(&req, &budget, &Cancellation::default());
    assert_eq!(result.state, ExtractionState::Completed);
    result.segments.push(result.segments[0].clone());
    result.statistics.segment_count = result.segments.len() as u32;
    result.statistics.output_text_bytes = result
        .segments
        .iter()
        .map(|segment| segment.text.len() as u64)
        .sum();
    assert!(recalldesk_extractor::worker::validate_result(&req, &result, &budget).is_err());
}

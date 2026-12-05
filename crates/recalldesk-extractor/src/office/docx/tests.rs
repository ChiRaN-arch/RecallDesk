use super::super::tests::fixtures;
use super::*;

#[test]
fn public_parts_share_metadata_and_preserve_order_statistics_and_roundtrip() {
    let mut entries = fixture();
    let run = |entries: &Entries| {
        extract(
            &request(entries),
            &ResourceBudget::default(),
            &Cancellation::default(),
        )
    };
    let result = run(&entries);
    assert_eq!(result.state, ExtractionState::Completed);
    assert_eq!(result.document_parts.len(), 3);
    assert_eq!(
        result.document_parts[0].associations,
        vec![
            SectionAssociation {
                section: 1,
                reference_type: SectionReferenceType::Default
            },
            SectionAssociation {
                section: 2,
                reference_type: SectionReferenceType::Even
            }
        ]
    );
    assert_eq!(result.document_parts[1].kind, DocumentPartKind::Footer);
    for (i, segment) in result.segments.iter().skip(1).enumerate() {
        let id = DocumentPartId(i as u32 + 1);
        assert_eq!(
            segment.location,
            SourceLocation::DocumentPart {
                part_id: id,
                location: DocumentPartLocation::Paragraph { index: 1 }
            }
        );
        assert_eq!(
            result.document_parts.iter().filter(|m| m.id == id).count(),
            1
        );
    }
    assert_ne!(
        result.document_parts[0].package_part,
        result.document_parts[2].package_part
    );
    assert_eq!(result.segments[1].text, result.segments[3].text);
    assert_eq!(result.statistics.segment_count, 4);
    assert_eq!(result.statistics.output_text_bytes, 22);
    let decoded: ExtractionResult =
        serde_json::from_slice(&serde_json::to_vec(&result).unwrap()).unwrap();
    assert_eq!(decoded, result);
    entries.reverse();
    let reordered = run(&entries);
    assert_eq!(reordered.segments, result.segments);
    assert_eq!(reordered.document_parts, result.document_parts);
    assert_eq!(
        crate::worker::validate_result(&request(&entries), &result, &ResourceBudget::default()),
        Ok(())
    );
}

#[test]
fn public_header_footer_headings_and_nested_tables_keep_local_locations() {
    let mut entries = fixture();
    for (name, root) in [("word/z-header.xml", "hdr"), ("word/a-footer.xml", "ftr")] {
        *entry_mut(&mut entries, name) = format!("<w:{root} xmlns:w='{W}'>\
            <w:p><w:pPr><w:outlineLvl w:val='2'/></w:pPr><w:r><w:t>heading</w:t></w:r></w:p>\
            <w:tbl><w:tr><w:tc><w:p/><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:tc></w:tr></w:tbl></w:{root}>").into_bytes();
    }
    let result = extract(
        &request(&entries),
        &ResourceBudget::default(),
        &Cancellation::default(),
    );
    assert_eq!(result.state, ExtractionState::Completed);
    let content =
        crate::ValidatedContent::validate(&request(&entries), &result, &ResourceBudget::default())
            .unwrap();
    for (offset, id) in [(1, DocumentPartId(1)), (4, DocumentPartId(2))] {
        for index in offset..offset + 3 {
            let resolved = content.resolve(index).unwrap();
            assert!(std::ptr::eq(
                resolved.location(),
                &result.segments[index].location
            ));
            match resolved.metadata() {
                crate::ResolvedMetadata::DocumentPart(part) => {
                    assert_eq!(part.id, id);
                    assert!(std::ptr::eq(
                        part,
                        &result.document_parts[id.0 as usize - 1]
                    ));
                }
                _ => panic!("expected header/footer metadata"),
            }
        }
        assert_eq!(
            result.segments[offset].location,
            SourceLocation::DocumentPart {
                part_id: id,
                location: DocumentPartLocation::Heading { index: 1, level: 3 }
            }
        );
        assert_eq!(
            result.segments[offset + 1].location,
            SourceLocation::DocumentPart {
                part_id: id,
                location: DocumentPartLocation::TableParagraph {
                    table: 1,
                    row: 1,
                    cell: 1,
                    paragraph: 1,
                    heading_level: None,
                    ancestors: vec![]
                }
            }
        );
        assert_eq!(
            result.segments[offset + 2].location,
            SourceLocation::DocumentPart {
                part_id: id,
                location: DocumentPartLocation::TableParagraph {
                    table: 2,
                    row: 1,
                    cell: 1,
                    paragraph: 1,
                    heading_level: None,
                    ancestors: vec![(1, 1, 1)]
                }
            }
        );
    }
}

#[test]
fn public_metadata_limit_and_cancellation_discard_all_output() {
    let mut entries = fixture();
    *entry_mut(&mut entries, "word/z-header.xml") =
        format!("<w:hdr xmlns:w='{W}'>{}</w:hdr>", "<w:p/>".repeat(100)).into_bytes();
    let mut metadata_budget = ResourceBudget::default();
    metadata_budget.limits.max_decoded_text_bytes = 4096;
    assert!(staged(&entries, &metadata_budget).is_ok());
    let result = extract(
        &request(&entries),
        &metadata_budget,
        &Cancellation::default(),
    );
    assert_eq!(result.state, ExtractionState::ResourceLimitExceeded);
    assert!(result.segments.is_empty());
    assert!(result.document_parts.is_empty());
    assert_eq!(result.statistics.output_text_bytes, 0);
    assert_eq!(result.statistics.segment_count, 0);

    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let make = || {
        let mut document = staged(&fixture(), &budget).unwrap();
        document.parts[0].identity.name = "x".repeat(1024);
        document
    };
    let mut limited = budget.clone();
    limited.limits.max_decoded_text_bytes = 1024;
    assert_eq!(
        publish_document(make(), &limited, &cancel, Instant::now()),
        Err(OfficeError::Limit)
    );
    cancel.cancel();
    assert_eq!(
        publish_document(make(), &budget, &cancel, Instant::now()),
        Err(OfficeError::Cancelled)
    );
}

#[test]
fn public_body_only_has_no_part_metadata() {
    let mut entries = fixtures::parts("docx");
    entries[2].1 = format!(
        "<w:document xmlns:w='{W}'><w:body>{}</w:body></w:document>",
        paragraph("body")
    )
    .into_bytes();
    let result = extract(
        &request(&entries),
        &ResourceBudget::default(),
        &Cancellation::default(),
    );
    assert_eq!(result.state, ExtractionState::Completed);
    assert!(result.document_parts.is_empty());
    assert_eq!(
        result.segments[0].location,
        SourceLocation::Paragraph { index: 1 }
    );
    assert_eq!(result.statistics.output_text_bytes, 4);
}

type Entries = Vec<(String, Vec<u8>)>;

fn paragraph(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

fn entry_mut<'a>(entries: &'a mut Entries, name: &str) -> &'a mut Vec<u8> {
    &mut entries.iter_mut().find(|(n, _)| n == name).unwrap().1
}

fn fixture() -> Entries {
    let mut entries = fixtures::parts("docx");
    // Reference order deliberately differs from canonical name order. Two IDs
    // select one shared header; another header has the same text but identity
    // must keep it separate. Both sections also select the same footer.
    entries[2].1 = format!(
        "<w:document xmlns:w='{W}' xmlns:r='{REL}'><w:body>\
         <w:p><w:pPr><w:sectPr>\
         <w:headerReference w:type='default' r:id='h'/>\
         <w:footerReference w:type='even' r:id='f'/>\
         </w:sectPr></w:pPr><w:r><w:t>body</w:t></w:r></w:p>\
         <w:sectPr><w:headerReference w:type='even' r:id='alias'/>\
         <w:headerReference w:type='default' r:id='distinct'/>\
         <w:footerReference w:type='first' r:id='f'/>\
         </w:sectPr></w:body></w:document>"
    )
    .into_bytes();
    let mut overrides = String::new();
    for (name, kind, text) in [
        ("word/z-header.xml", PartKind::Header, "shared"),
        ("word/a-footer.xml", PartKind::Footer, "footer"),
        ("word/m-header.xml", PartKind::Header, "shared"),
    ] {
        overrides.push_str(&format!(
            "<Override PartName='/{name}' ContentType='{}'/>",
            kind.content_type()
        ));
        entries.push((
            name.into(),
            format!(
                "<w:{root} xmlns:w='{W}'>{}</w:{root}>",
                paragraph(text),
                root = kind.root()
            )
            .into_bytes(),
        ));
    }
    entries[0].1 = String::from_utf8(entries[0].1.clone())
        .unwrap()
        .replace("</Types>", &format!("{overrides}</Types>"))
        .into_bytes();
    entries.push((
        "word/_rels/document.xml.rels".into(),
        fixtures::rels(&[
            ("distinct", PartKind::Header.role(), "m-header.xml"),
            ("alias", PartKind::Header.role(), "z-header.xml"),
            ("f", PartKind::Footer.role(), "a-footer.xml"),
            ("h", PartKind::Header.role(), "z-header.xml"),
        ]),
    ));
    entries
}

fn staged(entries: &Entries, budget: &ResourceBudget) -> super::super::Result<StagedDocument> {
    extract_part(&fixtures::stored(entries), budget, &Cancellation::default())
}

fn request(entries: &Entries) -> ExtractionRequest {
    ExtractionRequest {
        job_id: crate::JobId(1),
        source: crate::AuthorizedSourceIdentity {
            root_id: 1,
            file_id: 1,
            observation_id: 1,
        },
        format_hint: crate::DocumentFormat::Office,
        filename_hint: None,
        bytes: fixtures::stored(entries),
    }
}

#[test]
fn staged_body_headers_footers_deduplicate_by_canonical_identity() {
    let result = staged(&fixture(), &ResourceBudget::default()).unwrap();
    assert_eq!(result.body[0].text, "body");
    assert_eq!(
        result.body[0].location,
        SourceLocation::Paragraph { index: 1 }
    );
    assert_eq!(
        result
            .parts
            .iter()
            .map(|p| p.identity.name.as_str())
            .collect::<Vec<_>>(),
        [
            "word/z-header.xml",
            "word/a-footer.xml",
            "word/m-header.xml"
        ]
    );
    assert_eq!(
        result
            .parts
            .iter()
            .map(|p| p.identity.kind)
            .collect::<Vec<_>>(),
        [
            ReferenceKind::Header,
            ReferenceKind::Footer,
            ReferenceKind::Header
        ]
    );
    assert_eq!(
        result.parts[0].identity.associations,
        [(1, ReferenceType::Default), (2, ReferenceType::Even)]
    );
    assert_eq!(
        result.parts[1].identity.associations,
        [(1, ReferenceType::Even), (2, ReferenceType::First)]
    );
    assert_eq!(
        result.parts[2].identity.associations,
        [(2, ReferenceType::Default)]
    );
    for (part, text) in result.parts.iter().zip(["shared", "footer", "shared"]) {
        assert_eq!(part.segments.len(), 1);
        assert_eq!(part.segments[0].text, text);
        assert_eq!(
            part.segments[0].location,
            SourceLocation::Paragraph { index: 1 }
        );
    }
    assert_eq!(result.segment_count, 4);
    assert_eq!(result.output_text_bytes, 22);
}

#[test]
fn staged_first_reference_order_survives_archive_and_relationship_order() {
    let mut entries = fixture();
    let expected = staged(&entries, &ResourceBudget::default()).unwrap();
    *entry_mut(&mut entries, "word/_rels/document.xml.rels") = fixtures::rels(&[
        ("h", PartKind::Header.role(), "z-header.xml"),
        ("f", PartKind::Footer.role(), "a-footer.xml"),
        ("alias", PartKind::Header.role(), "z-header.xml"),
        ("distinct", PartKind::Header.role(), "m-header.xml"),
    ]);
    // Move the main part, relationships, and selected parts through every
    // archive position. Also reverse order and use actual deflation.
    for _ in 0..entries.len() {
        entries.rotate_left(1);
        assert_eq!(
            staged(&entries, &ResourceBudget::default()).unwrap(),
            expected
        );
    }
    entries.reverse();
    assert_eq!(
        extract_part(
            &fixtures::deflated(&entries),
            &ResourceBudget::default(),
            &Cancellation::default()
        )
        .unwrap(),
        expected
    );
}

#[test]
fn staged_parts_reuse_inherited_headings_and_keep_local_table_ordinals() {
    let mut entries = fixture();
    let content = format!(
        "{}<w:tbl><w:tr><w:tc>{}</w:tc></w:tr></w:tbl>\
        <w:p><w:pPr><w:outlineLvl w:val='9'/></w:pPr><w:r><w:t>plain</w:t></w:r></w:p>",
        paragraph("heading"),
        paragraph("cell")
    );
    let document = String::from_utf8(entries[2].1.clone()).unwrap();
    entries[2].1 = document
        .replace("<w:body>", &format!("<w:body>{content}"))
        .into_bytes();
    for (name, kind) in [
        ("word/z-header.xml", PartKind::Header),
        ("word/a-footer.xml", PartKind::Footer),
        ("word/m-header.xml", PartKind::Header),
    ] {
        *entry_mut(&mut entries, name) = format!(
            "<w:{root} xmlns:w='{W}'>{content}</w:{root}>",
            root = kind.root()
        )
        .into_bytes();
    }
    entries.push(("word/styles.xml".into(), format!("<w:styles xmlns:w='{W}'>\
        <w:style w:type='paragraph' w:styleId='derived' w:default='1'><w:basedOn w:val='base'/></w:style>\
        <w:style w:type='paragraph' w:styleId='base'><w:pPr><w:outlineLvl w:val='1'/></w:pPr></w:style>\
        </w:styles>").into_bytes()));
    let rels = entry_mut(&mut entries, "word/_rels/document.xml.rels");
    *rels = String::from_utf8(rels.clone())
        .unwrap()
        .replace(
            "</Relationships>",
            &format!(
                "<Relationship Id='s' Type='{REL}/styles' Target='styles.xml'/></Relationships>"
            ),
        )
        .into_bytes();
    let result = staged(&entries, &ResourceBudget::default()).unwrap();
    for segments in std::iter::once(&result.body).chain(result.parts.iter().map(|p| &p.segments)) {
        assert_eq!(
            segments[0].location,
            SourceLocation::Heading { index: 1, level: 2 }
        );
        assert_eq!(
            segments[1].location,
            SourceLocation::TableParagraph {
                table: 1,
                row: 1,
                cell: 1,
                paragraph: 1,
                heading_level: Some(2),
                ancestors: vec![]
            }
        );
        assert_eq!(segments[1].text, "cell");
        assert_eq!(segments[2].location, SourceLocation::Paragraph { index: 3 });
    }
}

#[test]
fn staged_selected_parts_reject_wrong_roots_namespaces_and_final_state() {
    for (name, invalid) in [
        ("word/z-header.xml", format!("<w:ftr xmlns:w='{W}'/>")),
        ("word/a-footer.xml", format!("<w:hdr xmlns:w='{W}'/>")),
        ("word/z-header.xml", "<w:hdr xmlns:w='urn:wrong'/>".into()),
        ("word/a-footer.xml", "<w:ftr xmlns:w='urn:wrong'/>".into()),
        ("word/m-header.xml", format!("<w:hdr xmlns:w='{W}'><w:p>")),
        (
            "word/m-header.xml",
            format!("<w:hdr xmlns:w='{W}'><w:tbl/></w:hdr>"),
        ),
    ] {
        let mut entries = fixture();
        *entry_mut(&mut entries, name) = invalid.into_bytes();
        assert!(
            staged(&entries, &ResourceBudget::default()).is_err(),
            "{name}"
        );
    }
}

#[test]
fn staged_output_and_segment_limits_are_shared_and_parts_are_read_once() {
    let mut entries = fixture();
    entries[2].1 = String::from_utf8(entries[2].1.clone())
        .unwrap()
        .replace(">body<", &format!(">{}<", "b".repeat(1008)))
        .into_bytes();
    let mut budget = ResourceBudget::default();
    budget.limits.max_output_text_bytes = 1026;
    budget.limits.max_segments = 4;
    assert!(staged(&entries, &budget).is_ok());
    budget.limits.max_output_text_bytes = 1025;
    assert_eq!(staged(&entries, &budget), Err(OfficeError::Limit));
    budget.limits.max_output_text_bytes = 1026;
    budget.limits.max_segments = 3;
    assert_eq!(staged(&entries, &budget), Err(OfficeError::Limit));
}

fn validation_work(entries: &Entries) -> (u64, u64, u64, u64) {
    let data = fixtures::stored(entries);
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut package = Package::open(&data, &mut work).unwrap();
    identify_package_with_xml(&mut package, &mut work, |_, _| Ok(())).unwrap();
    (
        work.decompressed,
        work.xml_bytes,
        work.xml_events,
        work.xml_text,
    )
}

fn selected_xml_work(entries: &Entries) -> (u64, u64, u64) {
    let budget = ResourceBudget::default();
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    for name in [
        "word/z-header.xml",
        "word/a-footer.xml",
        "word/m-header.xml",
    ] {
        xml::parse(
            &entries.iter().find(|(n, _)| n == name).unwrap().1,
            &mut work,
            |_| Ok(()),
        )
        .unwrap();
    }
    (work.xml_bytes, work.xml_events, work.xml_text)
}

#[test]
fn staged_repeated_reads_and_xml_charge_cumulative_work_exactly_once_per_part() {
    let entries = fixture();
    let (decompressed, xml_bytes, events, text) = validation_work(&entries);
    let (selected_bytes, selected_events, selected_text) = selected_xml_work(&entries);
    assert_eq!(decompressed, xml_bytes); // This fixture is XML-only.
    let mut budget = ResourceBudget::default();
    budget.limits.max_decompressed_bytes = decompressed + selected_bytes;
    budget.limits.max_xml_events = events + selected_events;
    budget.limits.max_decoded_text_bytes = text + selected_text;
    assert!(staged(&entries, &budget).is_ok());
    let mut bytes_limit = budget.clone();
    bytes_limit.limits.max_decompressed_bytes -= 1;
    assert_eq!(staged(&entries, &bytes_limit), Err(OfficeError::Limit));
    let mut event_limit = budget.clone();
    event_limit.limits.max_xml_events -= 1;
    assert_eq!(staged(&entries, &event_limit), Err(OfficeError::Limit));
    budget.limits.max_decoded_text_bytes -= 1;
    assert_eq!(staged(&entries, &budget), Err(OfficeError::Limit));
}

#[test]
fn retained_package_repeated_reads_and_xml_have_separate_cumulative_counters() {
    let entries = fixture();
    let data = fixtures::stored(&entries);
    let (decompressed, xml_bytes, events, text) = validation_work(&entries);
    let target = &entries
        .iter()
        .find(|(n, _)| n == "word/z-header.xml")
        .unwrap()
        .1;
    let mut budget = ResourceBudget::default();
    budget.limits.max_decompressed_bytes = decompressed + target.len() as u64;
    let cancel = Cancellation::default();
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut package = Package::open(&data, &mut work).unwrap();
    identify_package_with_xml(&mut package, &mut work, |_, _| Ok(())).unwrap();
    let selected = package.read("word/z-header.xml", &mut work).unwrap();
    assert_eq!(work.decompressed, decompressed + target.len() as u64);
    xml::parse(&selected, &mut work, |_| Ok(())).unwrap();
    assert_eq!(work.xml_bytes, xml_bytes + target.len() as u64);
    assert!(work.xml_events > events);
    assert!(work.xml_text > text);
    // Reusing the buffer cannot bypass XML work limits, even without a read.
    assert_eq!(
        xml::parse(&selected, &mut work, |_| Ok(())),
        Err(OfficeError::Limit)
    );
    assert_eq!(work.failure, Some(OfficeError::Limit));
    // Independently prove that a second archive read exhausts decompression.
    let mut work = Work::new(&budget, &cancel).unwrap();
    let mut package = Package::open(&data, &mut work).unwrap();
    identify_package_with_xml(&mut package, &mut work, |_, _| Ok(())).unwrap();
    package.read("word/z-header.xml", &mut work).unwrap();
    assert_eq!(
        package.read("word/z-header.xml", &mut work),
        Err(OfficeError::Limit)
    );
}

#[test]
fn staged_late_part_failure_returns_only_error_and_public_wrapper_discards_output() {
    let mut entries = fixture();
    // Well-formed XML passes package validation. The last selected part fails
    // semantic extraction after body, shared header, and footer were staged.
    *entry_mut(&mut entries, "word/m-header.xml") = format!(
        "<w:hdr xmlns:w='{W}'>{}<w:unsupported/></w:hdr>",
        paragraph("late")
    )
    .into_bytes();
    assert_eq!(
        staged(&entries, &ResourceBudget::default()),
        Err(OfficeError::Unsupported)
    );
    let result = extract(
        &request(&entries),
        &ResourceBudget::default(),
        &Cancellation::default(),
    );
    assert_eq!(result.state, ExtractionState::Unsupported);
    assert!(result.segments.is_empty());
    assert_eq!(result.statistics.output_text_bytes, 0);
    assert_eq!(result.statistics.segment_count, 0);
    // Successful validated parts now have public identities.
    let entries = fixture();
    assert!(staged(&entries, &ResourceBudget::default()).is_ok());
    let result = extract(
        &request(&entries),
        &ResourceBudget::default(),
        &Cancellation::default(),
    );
    assert_eq!(result.state, ExtractionState::Completed);
    assert_eq!(result.segments.len(), 4);
    assert_eq!(result.statistics.output_text_bytes, 22);
    assert_eq!(result.statistics.segment_count, 4);
}

#[test]
fn cancellation_during_selected_part_and_publication_discards_everything() {
    for publication in [false, true] {
        let mut entries = fixture();
        *entry_mut(&mut entries, "word/z-header.xml") =
            format!("<w:hdr xmlns:w='{W}'><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:hdr>")
                .into_bytes();
        let cancel = Cancellation::default();
        let c = cancel.clone();
        let hook: Box<dyn Fn()> = Box::new(move || c.cancel());
        if publication {
            PUBLIC_STEP.with(|s| *s.borrow_mut() = Some(hook));
        } else {
            TABLE_STEP.with(|s| *s.borrow_mut() = Some(hook));
        }
        let result = extract(&request(&entries), &ResourceBudget::default(), &cancel);
        PUBLIC_STEP.with(|s| *s.borrow_mut() = None);
        TABLE_STEP.with(|s| *s.borrow_mut() = None);
        assert_eq!(result.state, ExtractionState::Cancelled);
        assert!(result.segments.is_empty());
        assert!(result.document_parts.is_empty());
    }
}

#![cfg(debug_assertions)]

#[allow(dead_code)]
#[path = "support/office.rs"]
mod fixtures;
use recalldesk_extractor::{
    AuthorizedSourceIdentity, Cancellation, DocumentFormat, ExtractionRequest, ExtractionState,
    JobId, ResourceBudget, SourceLocation, worker::probe_synthetic_docx_core,
};

#[test]
fn docx_empty_rows_fail_without_leaking_prior_text() {
    for table in [
        "<w:tbl><w:tr/></w:tbl>",
        "<w:tbl><w:tr/><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>",
    ] {
        let result = extract(&format!("<w:p><w:r><w:t>staged</w:t></w:r></w:p>{table}"));
        assert_eq!(result.state, ExtractionState::ParserFailed);
        assert!(result.segments.is_empty());
        assert!(result.document_parts.is_empty());
    }
}

fn request(body: &str) -> ExtractionRequest {
    let mut parts = fixtures::parts("docx");
    parts[2].1 = format!("<w:document xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:body>{body}</w:body></w:document>").into_bytes();
    ExtractionRequest {
        job_id: JobId(1),
        source: AuthorizedSourceIdentity {
            root_id: 1,
            file_id: 2,
            observation_id: 3,
        },
        format_hint: DocumentFormat::Office,
        filename_hint: Some("wrong.pdf".into()),
        bytes: fixtures::stored(&parts),
    }
}
fn extract(body: &str) -> recalldesk_extractor::ExtractionResult {
    probe_synthetic_docx_core(
        &request(body),
        &ResourceBudget::default(),
        &Cancellation::default(),
    )
}
#[test]
fn docx_core_minimal_and_paragraph_order() {
    let r = extract(
        "<w:p/><w:p><w:r><w:t>first</w:t></w:r></w:p><w:p><w:r><w:t>second</w:t></w:r></w:p>",
    );
    assert_eq!(r.state, ExtractionState::Completed);
    assert_eq!(
        r.segments
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["", "first", "second"]
    );
    assert_eq!(
        r.segments[2].location,
        SourceLocation::Paragraph { index: 3 }
    );
}

#[test]
fn docx_section_reference_collection_preserves_body_text() {
    let body = "<w:p><w:pPr><w:sectPr xmlns:r='http://schemas.openxmlformats.org/officeDocument/2006/relationships'><w:headerReference w:type='default' r:id='h1'/></w:sectPr></w:pPr><w:r><w:t>body</w:t></w:r></w:p><w:sectPr xmlns:r='http://schemas.openxmlformats.org/officeDocument/2006/relationships'><w:footerReference w:type='even' r:id='f1'/></w:sectPr>";
    let result = extract(body);
    assert_eq!(result.state, ExtractionState::ParserFailed);
    assert!(result.segments.is_empty());
}
#[test]
fn docx_core_runs_unicode_whitespace_tabs_breaks_hyperlinks() {
    let r = extract(
        "<w:p><w:r><w:t xml:space='preserve'> \u{03b1} </w:t></w:r><w:hyperlink><w:r><w:t>\u{4e2d}</w:t><w:tab/><w:t>z</w:t><w:br/><w:cr/><w:t> next </w:t></w:r></w:hyperlink></w:p>",
    );
    assert_eq!(r.state, ExtractionState::Completed);
    assert_eq!(r.segments[0].text, " \u{03b1} \u{4e2d}\tz\n\nnext");
}
#[test]
fn docx_core_rejects_bad_xml_namespaces_and_unsupported_structures() {
    for body in [
        "<w:p><w:r>",
        "<w:p><w:r><w:t xml:space='wrong'>x</w:t></w:r></w:p>",
        "<w:tbl/>",
        "<w:p xmlns:w='urn:wrong'/>",
    ] {
        let r = extract(body);
        assert!(
            matches!(
                r.state,
                ExtractionState::ParserFailed | ExtractionState::Unsupported
            ),
            "{body}"
        );
        assert!(r.segments.is_empty());
    }
    let mut parts = fixtures::parts("xlsx");
    let mut req = request("");
    req.bytes = fixtures::stored(&parts);
    assert_eq!(
        probe_synthetic_docx_core(&req, &ResourceBudget::default(), &Cancellation::default()).state,
        ExtractionState::Unsupported
    );
    parts[2].1 = b"<x/>".to_vec();
    req.bytes = fixtures::stored(&parts);
    assert_ne!(
        probe_synthetic_docx_core(&req, &ResourceBudget::default(), &Cancellation::default()).state,
        ExtractionState::Completed
    );
}
#[test]
fn docx_core_never_returns_staged_text_after_late_relationship_failure() {
    let mut parts = fixtures::parts("docx");
    parts[2].1 = b"<w:document xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:body><w:p><w:r><w:t>secret</w:t></w:r></w:p></w:body></w:document>".to_vec();
    // Lexical ZIP order puts the relationship part before the main XML; rename
    // the main part to force its callback before the invalid relationship.
    parts[2].0 = "a.xml".into();
    parts[0].1 = String::from_utf8(parts[0].1.clone())
        .unwrap()
        .replace("word/document.xml", "a.xml")
        .into_bytes();
    parts[1].1 = String::from_utf8(parts[1].1.clone())
        .unwrap()
        .replace("word/document.xml", "a.xml")
        .into_bytes();
    parts.push((
        "z/_rels/other.xml.rels".into(),
        fixtures::rels(&[("r1", "urn:test", "missing.xml")]),
    ));
    parts.push(("z/other.xml".into(), b"<valid/>".to_vec()));
    let mut req = request("");
    req.bytes = fixtures::stored(&parts);
    let r = probe_synthetic_docx_core(&req, &ResourceBudget::default(), &Cancellation::default());
    assert_eq!(r.state, ExtractionState::ParserFailed);
    assert!(r.segments.is_empty());
}
#[test]
fn docx_core_limits_and_cancellation() {
    let mut b = ResourceBudget::default();
    b.limits.max_segments = 1;
    let r = probe_synthetic_docx_core(&request("<w:p/><w:p/>"), &b, &Cancellation::default());
    assert_eq!(r.state, ExtractionState::ResourceLimitExceeded);
    assert!(r.segments.is_empty());
    b.limits.max_output_text_bytes = 1024;
    let body = format!("<w:p><w:r><w:t>{}</w:t></w:r></w:p>", "x".repeat(1025));
    assert_eq!(
        probe_synthetic_docx_core(&request(&body), &b, &Cancellation::default()).state,
        ExtractionState::ResourceLimitExceeded
    );
    let cancel = Cancellation::default();
    cancel.cancel();
    assert_eq!(
        probe_synthetic_docx_core(&request("<w:p/>"), &b, &cancel).state,
        ExtractionState::Cancelled
    );
}

fn styled(body: &str, styles: &str) -> ExtractionRequest {
    let mut req = request(body);
    let mut parts = fixtures::parts("docx");
    parts[2].1 = format!("<w:document xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:body>{body}</w:body></w:document>").into_bytes();
    parts.push(("word/styles.xml".into(),format!("<w:styles xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'>{styles}</w:styles>").into_bytes()));
    parts.push((
        "word/_rels/document.xml.rels".into(),
        fixtures::rels(&[(
            "r1",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles",
            "styles.xml",
        )]),
    ));
    req.bytes = fixtures::stored(&parts);
    req
}
#[test]
fn docx_heading_explicit_and_body_levels() {
    let mut body = String::new();
    for level in 0..=9 {
        body.push_str(&format!("<w:p><w:pPr><w:jc w:val='center'/><w:outlineLvl w:val='{level}'/></w:pPr><w:r><w:t>H</w:t></w:r></w:p>"));
    }
    let result = extract(&body);
    assert_eq!(result.state, ExtractionState::Completed);
    for (level, segment) in result.segments.iter().take(9).enumerate() {
        assert_eq!(
            segment.location,
            SourceLocation::Heading {
                index: level as u32 + 1,
                level: level as u8 + 1
            }
        );
    }
    assert_eq!(
        result.segments[9].location,
        SourceLocation::Paragraph { index: 10 }
    );
}
#[test]
fn docx_heading_styles_inheritance_defaults_and_overrides() {
    let styles = "<w:style w:type='paragraph' w:styleId='base' w:default='1'><w:pPr><w:outlineLvl w:val='2'/></w:pPr></w:style><w:style w:type='paragraph' w:styleId='child'><w:basedOn w:val='base'/></w:style>";
    let body = "<w:p><w:pPr><w:pStyle w:val='child'/></w:pPr><w:r><w:t>A</w:t></w:r></w:p><w:p/><w:p><w:pPr><w:pStyle w:val='child'/><w:outlineLvl w:val='9'/></w:pPr></w:p><w:p><w:pPr><w:pStyle w:val='missing'/></w:pPr></w:p>";
    let r = probe_synthetic_docx_core(
        &styled(body, styles),
        &ResourceBudget::default(),
        &Cancellation::default(),
    );
    assert_eq!(r.state, ExtractionState::Completed);
    assert_eq!(
        r.segments.iter().map(|s| &s.location).collect::<Vec<_>>(),
        [
            &SourceLocation::Heading { index: 1, level: 3 },
            &SourceLocation::Heading { index: 2, level: 3 },
            &SourceLocation::Paragraph { index: 3 },
            &SourceLocation::Paragraph { index: 4 }
        ]
    );
    assert_eq!(r.segments[0].text, "A");
}
#[test]
fn docx_heading_styles_reject_duplicates_cycles_and_excessive_depth() {
    let b = ResourceBudget::default();
    let c = Cancellation::default();
    for styles in [
        "<w:style w:type='paragraph' w:styleId='a'/><w:style w:type='paragraph' w:styleId='a'/>",
        "<w:style w:type='paragraph' w:styleId='a'><w:basedOn w:val='b'/></w:style><w:style w:type='paragraph' w:styleId='b'><w:basedOn w:val='a'/></w:style>",
    ] {
        let r = probe_synthetic_docx_core(&styled("<w:p/>", styles), &b, &c);
        assert_eq!(r.state, ExtractionState::ParserFailed);
        assert!(r.segments.is_empty());
    }
    let mut b = ResourceBudget::default();
    b.limits.max_relationship_depth = 1;
    let styles = "<w:style w:type='paragraph' w:styleId='a'><w:basedOn w:val='b'/></w:style><w:style w:type='paragraph' w:styleId='b'/>";
    assert_eq!(
        probe_synthetic_docx_core(&styled("<w:p/>", styles), &b, &c).state,
        ExtractionState::ResourceLimitExceeded
    );
}

#[test]
fn docx_styles_realistic_mixed_types_and_formatting() {
    let styles = "<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii='Arial'/><w:sz w:val='22'/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after='120'/></w:pPr></w:pPrDefault></w:docDefaults><w:latentStyles><w:lsdException w:name='Normal'/></w:latentStyles><w:style w:type='paragraph' w:styleId='Normal' w:default='1'><w:name w:val='Normal'/><w:aliases w:val='Body'/><w:next w:val='Normal'/><w:qFormat/><w:pPr><w:spacing w:after='120'/><w:outlineLvl w:val='1'/></w:pPr><w:rPr><w:b/><w:color w:val='FF0000'/></w:rPr></w:style><w:style w:type='character' w:styleId='Emphasis' w:default='1'><w:rPr><w:i/></w:rPr></w:style><w:style w:type='table' w:styleId='Grid'><w:tblPr><w:tblBorders><w:top w:val='single'/></w:tblBorders></w:tblPr></w:style><w:style w:type='numbering' w:styleId='List'><w:name w:val='List'/></w:style>";
    let r = probe_synthetic_docx_core(
        &styled("<w:p><w:r><w:t>Hello</w:t></w:r></w:p>", styles),
        &ResourceBudget::default(),
        &Cancellation::default(),
    );
    assert_eq!(r.state, ExtractionState::Completed);
    assert_eq!(
        r.segments[0].location,
        SourceLocation::Heading { index: 1, level: 2 }
    );
    assert_eq!(r.segments[0].text, "Hello");
}
#[test]
fn docx_styles_cross_type_duplicate_and_unknown_formatting_fail() {
    for styles in [
        "<w:style w:type='paragraph' w:styleId='a'><w:basedOn w:val='b'/></w:style><w:style w:type='character' w:styleId='b'/>",
        "<w:style w:type='paragraph' w:styleId='a'/><w:style w:type='character' w:styleId='a'/>",
        "<w:style w:type='paragraph' w:styleId='a'><w:rPr><w:unknown/></w:rPr></w:style>",
        "<w:style w:type='paragraph' w:styleId='a'><w:rPr><x:b xmlns:x='urn:wrong'/></w:rPr></w:style>",
        "<w:style w:type='paragraph' w:styleId='a'><w:rPr>",
    ] {
        let r = probe_synthetic_docx_core(
            &styled("<w:p/>", styles),
            &ResourceBudget::default(),
            &Cancellation::default(),
        );
        assert_ne!(r.state, ExtractionState::Completed, "{styles}");
        assert!(r.segments.is_empty());
    }
}

#[test]
fn docx_styles_reject_invalid_formatting_boundaries() {
    for styles in [
        "<w:style w:type='paragraph' w:styleId='a'><w:rPr><w:pPr><w:outlineLvl w:val='0'/></w:pPr></w:rPr></w:style>",
        "<w:style w:type='paragraph' w:styleId='a'><w:rPr><w:b><w:vanish/></w:b></w:rPr></w:style>",
        "<w:style w:type='paragraph' w:styleId='a'><w:pPr><w:spacing><w:outlineLvl w:val='0'/></w:spacing></w:pPr></w:style>",
        "<w:docDefaults><w:rPrDefault><w:pPr/></w:rPrDefault></w:docDefaults>",
    ] {
        let r = probe_synthetic_docx_core(
            &styled("<w:p/>", styles),
            &ResourceBudget::default(),
            &Cancellation::default(),
        );
        assert_ne!(r.state, ExtractionState::Completed, "{styles}");
        assert!(r.segments.is_empty());
    }
    assert_eq!(
        extract("<w:p><w:pPr><w:spacing><w:outlineLvl w:val='0'/></w:spacing></w:pPr></w:p>").state,
        ExtractionState::Unsupported
    );
}

#[test]
fn docx_table_order_nested_cells_and_heading() {
    let body = "<w:p><w:r><w:t>before</w:t></w:r></w:p><w:tbl><w:tblGrid><w:gridCol/><w:gridCol/><w:gridCol/></w:tblGrid><w:tr><w:tc><w:tcPr><w:gridSpan w:val='2'/><w:vMerge w:val='restart'/></w:tcPr><w:p><w:pPr><w:outlineLvl w:val='0'/></w:pPr><w:r><w:t>outer</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>nested</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p><w:r><w:t>after nested</w:t></w:r></w:p></w:tc><w:tc><w:p/></w:tc></w:tr></w:tbl><w:p><w:r><w:t>after</w:t></w:r></w:p>";
    let r = extract(body);
    assert_eq!(r.state, ExtractionState::Completed);
    assert_eq!(
        r.segments
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["before", "outer", "nested", "after nested", "", "after"]
    );
    assert_eq!(
        r.segments[1].location,
        SourceLocation::TableParagraph {
            table: 1,
            row: 1,
            cell: 1,
            paragraph: 1,
            heading_level: Some(1),
            ancestors: vec![]
        }
    );
    assert_eq!(
        r.segments[2].location,
        SourceLocation::TableParagraph {
            table: 2,
            row: 1,
            cell: 1,
            paragraph: 1,
            heading_level: None,
            ancestors: vec![(1, 1, 1)]
        }
    );
    assert_eq!(
        r.segments[3].location,
        SourceLocation::TableParagraph {
            table: 1,
            row: 1,
            cell: 1,
            paragraph: 2,
            heading_level: None,
            ancestors: vec![]
        }
    );
}
#[test]
fn docx_table_rejects_bad_structure_and_limits() {
    for body in [
        "<w:tr/>",
        "<w:tbl><w:tc/></w:tbl>",
        "<w:tbl><w:tr><w:tc><w:tcPr><w:vMerge w:val='bad'/></w:tcPr></w:tc></w:tr></w:tbl>",
        "<w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val='0'/></w:tcPr></w:tc></w:tr></w:tbl>",
    ] {
        assert_ne!(extract(body).state, ExtractionState::Completed, "{body}");
    }
    let mut b = ResourceBudget::default();
    b.limits.max_segments = 1;
    assert_eq!(
        probe_synthetic_docx_core(
            &request("<w:tbl><w:tr><w:tc><w:p/><w:p/></w:tc></w:tr></w:tbl>"),
            &b,
            &Cancellation::default()
        )
        .state,
        ExtractionState::ResourceLimitExceeded
    );
}

#[test]
fn docx_table_merge_continuity_and_widths() {
    let valid = "<w:tbl><w:tblGrid><w:gridCol/><w:gridCol/></w:tblGrid><w:tr><w:tc><w:tcPr><w:gridSpan w:val='2'/><w:vMerge w:val='restart'/></w:tcPr><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:tcPr><w:gridSpan w:val='2'/><w:vMerge/></w:tcPr><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:tcPr><w:gridSpan w:val='2'/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>";
    let r = extract(valid);
    assert_eq!(r.state, ExtractionState::Completed);
    assert_eq!(
        r.segments
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["A", "B", ""]
    );
    for body in [
        "<w:tbl><w:tr><w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>",
        "<w:tbl><w:tr><w:tc><w:tcPr><w:vMerge w:val='restart'/></w:tcPr><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr><w:tr><w:tc><w:tcPr><w:gridSpan w:val='2'/><w:vMerge/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>",
        "<w:tbl><w:tblGrid><w:gridCol/></w:tblGrid><w:tr><w:tc><w:tcPr><w:gridSpan w:val='2'/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>",
        "<w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr><w:tr><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr></w:tbl>",
        "<w:tbl><w:tblPr/><w:tblPr/><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>",
        "<w:tbl><w:tr><w:tc><w:p/><w:tcPr/></w:tc></w:tr></w:tbl>",
        "<w:tbl><w:tr><w:tc><w:tcPr><w:hMerge/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>",
    ] {
        assert_ne!(extract(body).state, ExtractionState::Completed, "{body}");
    }
}

#[test]
fn docx_table_depth_and_late_relationship_failure() {
    let mut nested = "<w:p/>".to_owned();
    for _ in 0..8 {
        nested = format!("<w:tbl><w:tr><w:tc>{nested}</w:tc></w:tr></w:tbl>");
    }
    assert_eq!(extract(&nested).state, ExtractionState::Completed);
    nested = format!("<w:tbl><w:tr><w:tc>{nested}</w:tc></w:tr></w:tbl>");
    assert_eq!(
        extract(&nested).state,
        ExtractionState::ResourceLimitExceeded
    );
    let mut parts = fixtures::parts("docx");
    parts[2].0 = "a.xml".into();
    parts[2].1=b"<w:document xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:body><w:tbl><w:tr><w:tc><w:p><w:r><w:t>staged</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>".to_vec();
    parts[0].1 = String::from_utf8(parts[0].1.clone())
        .unwrap()
        .replace("word/document.xml", "a.xml")
        .into_bytes();
    parts[1].1 = String::from_utf8(parts[1].1.clone())
        .unwrap()
        .replace("word/document.xml", "a.xml")
        .into_bytes();
    parts.push((
        "z/_rels/other.xml.rels".into(),
        fixtures::rels(&[("bad", "urn:test", "missing.xml")]),
    ));
    parts.push(("z/other.xml".into(), b"<valid/>".to_vec()));
    let mut req = request("");
    req.bytes = fixtures::stored(&parts);
    let result =
        probe_synthetic_docx_core(&req, &ResourceBudget::default(), &Cancellation::default());
    assert_eq!(result.state, ExtractionState::ParserFailed);
    assert!(result.segments.is_empty());
}

#[test]
fn docx_table_merge_termination_and_table_isolation() {
    let start = "<w:tr><w:tc><w:tcPr><w:vMerge w:val='restart'/></w:tcPr><w:p/></w:tc></w:tr>";
    let normal = "<w:tr><w:tc><w:p/></w:tc></w:tr>";
    let continuation = "<w:tr><w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc></w:tr>";
    assert_ne!(
        extract(&format!("<w:tbl>{start}{normal}{continuation}</w:tbl>")).state,
        ExtractionState::Completed
    );
    assert_ne!(
        extract(&format!(
            "<w:tbl>{start}</w:tbl><w:tbl>{continuation}</w:tbl>"
        ))
        .state,
        ExtractionState::Completed
    );
    let nested = "<w:tbl><w:tr><w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>";
    let body = format!(
        "<w:tbl><w:tr><w:tc><w:tcPr><w:vMerge w:val='restart'/></w:tcPr><w:p/>{nested}</w:tc></w:tr></w:tbl>"
    );
    assert_ne!(extract(&body).state, ExtractionState::Completed);
    for span in ["4294967296", "4294967295", "0"] {
        let body = format!(
            "<w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val='{span}'/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>"
        );
        assert_ne!(extract(&body).state, ExtractionState::Completed);
    }
}
#[test]
fn docx_styles_relationship_validation_and_ignored_budget() {
    let mut parts = fixtures::parts("docx");
    parts[2].1=b"<w:document xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'><w:body><w:p/></w:body></w:document>".to_vec();
    parts.push((
        "word/styles.xml".into(),
        b"<w:styles xmlns:w='http://schemas.openxmlformats.org/wordprocessingml/2006/main'/>"
            .to_vec(),
    ));
    for rel in [fixtures::rels(&[("r1","urn:wrong","styles.xml")]), fixtures::rels(&[("r1","http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles","missing.xml")]), b"<Relationships xmlns='urn:wrong'/>".to_vec(), b"<Relationships xmlns='http://schemas.openxmlformats.org/package/2006/relationships'><Relationship Id='r1' Type='http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles' Target='https://example.invalid' TargetMode='External'/></Relationships>".to_vec()] {
        let mut p=parts.clone(); p.push(("word/_rels/document.xml.rels".into(),rel)); let mut req=request(""); req.bytes=fixtures::stored(&p);
        let r=probe_synthetic_docx_core(&req,&ResourceBudget::default(),&Cancellation::default()); assert_ne!(r.state,ExtractionState::Completed); assert!(r.segments.is_empty());
    }
    let mut b = ResourceBudget::default();
    b.limits.max_xml_depth = 4;
    let req = styled(
        "<w:p/>",
        "<w:docDefaults><w:rPrDefault><w:rPr><w:color/></w:rPr></w:rPrDefault></w:docDefaults>",
    );
    assert_eq!(
        probe_synthetic_docx_core(&req, &b, &Cancellation::default()).state,
        ExtractionState::ResourceLimitExceeded
    );
}

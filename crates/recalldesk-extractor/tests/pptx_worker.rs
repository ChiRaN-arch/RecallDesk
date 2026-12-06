#![cfg(debug_assertions)]

#[allow(dead_code)]
#[path = "support/office.rs"]
mod fixtures;
use recalldesk_extractor::*;
use std::{
    path::Path,
    time::{Duration, Instant},
};
const P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
fn nv(id: u32, wrap: &str, prop: &str, ph: &str) -> String {
    format!(
        "<p:{wrap}><p:cNvPr id='{id}' name='fixture'/><p:{prop}/><p:nvPr>{ph}</p:nvPr></p:{wrap}>"
    )
}
fn body(text: &str) -> String {
    format!("<a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>{text}</a:t></a:r></a:p>")
}
fn shape(id: u32, ph: &str, text: &str) -> String {
    format!(
        "<p:sp>{}<p:spPr/><p:txBody>{}</p:txBody></p:sp>",
        nv(id, "nvSpPr", "cNvSpPr", ph),
        body(text)
    )
}
fn doc(root: &str, children: &str, attrs: &str) -> String {
    format!(
        "<p:{root} xmlns:p='{P}' xmlns:a='{A}' xmlns:r='{R}' {attrs}><p:cSld><p:spTree>{}<p:grpSpPr/>{children}</p:spTree></p:cSld></p:{root}>",
        nv(1, "nvGrpSpPr", "cNvGrpSpPr", "")
    )
}
fn parts() -> Vec<(String, Vec<u8>)> {
    let mut e = fixtures::parts("pptx");
    let table = format!(
        "<p:graphicFrame>{}<p:xfrm/><a:graphic><a:graphicData uri='http://schemas.openxmlformats.org/drawingml/2006/table'><a:tbl><a:tblPr/><a:tblGrid><a:gridCol w='100'/></a:tblGrid><a:tr h='100'><a:tc><a:txBody>{}</a:txBody><a:tcPr/></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>",
        nv(4, "nvGraphicFramePr", "cNvGraphicFramePr", ""),
        body("cell")
    );
    let group = format!(
        "<p:grpSp>{}<p:grpSpPr/>{}</p:grpSp>",
        nv(8, "nvGrpSpPr", "cNvGrpSpPr", ""),
        shape(3, "", "group")
    );
    let hidden = shape(6, "", "secret").replace("id='6'", "id='6' hidden='1'");
    let content = format!(
        "{}{group}{table}{hidden}",
        shape(20, "<p:ph type='title'/>", "Title")
    );
    let mut types = String::from_utf8(e[0].1.clone()).unwrap();
    let mut declarations = String::new();
    let relations: Vec<_> = (1..=3)
        .map(|n| (format!("r{n}"), format!("slides/s{n}.xml")))
        .collect();
    for n in 1..=3 {
        declarations.push_str(&format!("<p:sldId id='{}' r:id='r{n}'/>", 255 + n));
        types = types.replace("</Types>", &format!("<Override PartName='/ppt/slides/s{n}.xml' ContentType='application/vnd.openxmlformats-officedocument.presentationml.slide+xml'/></Types>"));
        e.push((
            format!("ppt/slides/s{n}.xml"),
            doc(
                "sld",
                if n == 1 { &content } else { "" },
                if n == 2 { "show='0'" } else { "" },
            )
            .into_bytes(),
        ));
    }
    types=types.replace("</Types>","<Override PartName='/ppt/notes/n.xml' ContentType='application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml'/></Types>");
    e[0].1 = types.into_bytes();
    e[2].1=format!("<p:presentation xmlns:p='{P}' xmlns:r='{R}'><p:sldIdLst>{declarations}</p:sldIdLst></p:presentation>").into_bytes();
    let rel = format!("{R}/slide");
    e.push((
        "ppt/_rels/presentation.xml.rels".into(),
        fixtures::rels(
            &relations
                .iter()
                .map(|(id, t)| (id.as_str(), rel.as_str(), t.as_str()))
                .collect::<Vec<_>>(),
        ),
    ));
    e.push((
        "ppt/slides/_rels/s1.xml.rels".into(),
        fixtures::rels(&[("n", &format!("{R}/notesSlide"), "../notes/n.xml")]),
    ));
    e.push((
        "ppt/notes/_rels/n.xml.rels".into(),
        fixtures::rels(&[("s", &rel, "../slides/s1.xml")]),
    ));
    e.push((
        "ppt/notes/n.xml".into(),
        doc("notes", &shape(2, "<p:ph type='body'/>", "notes"), "").into_bytes(),
    ));
    e
}
#[path = "support/resolution.rs"]
mod resolution;

#[test]
fn consumer_resolves_presentation_shapes_tables_and_notes() {
    let req = request();
    let result = run(&req, &ResourceBudget::default());
    resolution::assert_resolution(&req, &result);
}

fn request() -> ExtractionRequest {
    ExtractionRequest {
        job_id: JobId(17),
        source: AuthorizedSourceIdentity {
            root_id: 1,
            file_id: 2,
            observation_id: 3,
        },
        format_hint: DocumentFormat::Presentation,
        filename_hint: Some("wrong.txt".into()),
        bytes: fixtures::stored(&parts()),
    }
}
fn executable() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_recalldesk-extractor-worker"))
}
fn run(r: &ExtractionRequest, b: &ResourceBudget) -> ExtractionResult {
    SpawnedWorker::spawn_with_budget(executable(), b)
        .unwrap()
        .send_request(r, b, &Cancellation::default(), Duration::from_secs(10))
        .unwrap()
}
#[test]
fn contained_slides_groups_tables_notes_visibility_and_empty_metadata() {
    let r = request();
    let b = ResourceBudget::default();
    let result = run(&r, &b);
    assert_eq!(result.state, ExtractionState::Completed);
    assert_eq!(result.parser_identity.as_deref(), Some("pptx-core/1"));
    assert_eq!(
        result
            .presentation_slides
            .iter()
            .map(|s| s.presentation_ordinal)
            .collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(
        result
            .segments
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>(),
        ["Title", "group", "cell", "notes"]
    );
    assert!(matches!(
        &result.segments[0].location,
        SourceLocation::PresentationText {
            title_kind: PresentationTitleKind::Title,
            ..
        }
    ));
    assert!(
        matches!(&result.segments[1].location,SourceLocation::PresentationText {ancestors,..} if ancestors == &[1,8])
    );
    assert!(worker::validate_result(&r, &result, &b).is_ok());
}
#[test]
fn job_manager_and_direct_admission() {
    let r = request();
    let b = ResourceBudget::default();
    let registry = ParserRegistry::with_document_parsers();
    assert_eq!(
        registry.extract(&r, &b, &Cancellation::default()).failure,
        Some(ExtractionFailure::WorkerExited)
    );
    let manager = JobManager::new(b, registry, Some(executable().to_path_buf())).unwrap();
    let id = manager.submit(r).unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if manager.status(id).is_some_and(|s| s.result.is_some()) {
            assert_eq!(
                manager.take_result(id).unwrap().state,
                ExtractionState::Completed
            );
            break;
        }
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    manager.shutdown();
}
#[test]
fn protocol_four_rejected_in_header_and_envelope() {
    let b = ResourceBudget::default();
    let frame = ipc::encode_message(
        &IpcMessage::Request(request()),
        b.limits.max_ipc_request_bytes,
    )
    .unwrap();
    let mut old = frame.clone();
    old[4..8].copy_from_slice(&4u32.to_le_bytes());
    assert_eq!(
        ipc::decode_message(&old, b.limits.max_ipc_request_bytes),
        Err(IpcError::InvalidProtocolVersion)
    );
    let payload = String::from_utf8(frame[8..].to_vec())
        .unwrap()
        .replace("\"protocol_version\":5", "\"protocol_version\":4");
    let mut old = frame[..8].to_vec();
    old.extend_from_slice(payload.as_bytes());
    assert_eq!(
        ipc::decode_message(&old, b.limits.max_ipc_request_bytes),
        Err(IpcError::InvalidProtocolVersion)
    );
}
#[test]
fn actual_worker_limits_cancellation_timeout_and_late_failure() {
    let r = request();
    for change in 0..5 {
        let mut b = ResourceBudget::default();
        match change {
            0 => b.limits.max_segments = 2,
            1 => b.limits.max_document_pages = 1,
            2 => b.limits.max_xml_events = 10,
            3 => b.limits.max_relationships = 1,
            _ => b.limits.max_decoded_text_bytes = 1024,
        }
        let out = run(&r, &b);
        assert_eq!(
            out.state,
            ExtractionState::ResourceLimitExceeded,
            "{change}"
        );
        assert!(out.segments.is_empty() && out.presentation_slides.is_empty());
    }
    for timeout in [false, true] {
        let b = ResourceBudget::default();
        let c = Cancellation::default();
        if !timeout {
            c.cancel();
        }
        let mut w = SpawnedWorker::spawn_with_budget(executable(), &b).unwrap();
        assert_eq!(
            w.send_request(
                &r,
                &b,
                &c,
                if timeout {
                    Duration::ZERO
                } else {
                    Duration::from_secs(1)
                }
            ),
            Err(if timeout {
                ExtractionFailure::TimedOut
            } else {
                ExtractionFailure::Cancelled
            })
        );
    }
    let mut e = parts();
    e.iter_mut()
        .find(|(n, _)| n == "ppt/slides/s3.xml")
        .unwrap()
        .1 = doc("sld", "<p:bad/>", "").into_bytes();
    let mut r = r;
    r.bytes = fixtures::stored(&e);
    let out = run(&r, &ResourceBudget::default());
    assert_ne!(out.state, ExtractionState::Completed);
    assert!(out.segments.is_empty() && out.presentation_slides.is_empty());
}
#[test]
fn forged_parent_structures_and_statistics() {
    let r = request();
    let b = ResourceBudget::default();
    let good = run(&r, &b);
    for attack in 0..24 {
        let mut f = good.clone();
        match attack {
            0 => f.job_id = JobId(99),
            1 => f.parser_identity = Some("fake/1".into()),
            2 => f.presentation_slides[0].id = PresentationSlideId(0),
            3 => f.presentation_slides[1].presentation_ordinal = 1,
            4 => {
                f.presentation_slides[1].package_part =
                    f.presentation_slides[0].package_part.clone()
            }
            5 => f.presentation_slides[0].notes_part = None,
            6 => f.presentation_slides[0].notes_part = Some("../escape.xml".into()),
            7 => f.segments.swap(0, 3),
            8 => f.statistics.output_text_bytes += 1,
            9 => f.statistics.segment_count += 1,
            10 => f.state = ExtractionState::Partial,
            11 => f.document_parts.push(DocumentPartMetadata {
                id: DocumentPartId(1),
                kind: DocumentPartKind::Header,
                package_part: "word/h.xml".into(),
                associations: vec![],
            }),
            12 => f.segments[1] = f.segments[0].clone(),
            13 => {
                if let SourceLocation::PresentationText { slide_id, .. } =
                    &mut f.segments[0].location
                {
                    *slide_id = PresentationSlideId(9)
                }
            }
            14 => {
                if let SourceLocation::PresentationText { shape_id, .. } =
                    &mut f.segments[0].location
                {
                    *shape_id = 0
                }
            }
            15 => {
                if let SourceLocation::PresentationText { ancestors, .. } =
                    &mut f.segments[0].location
                {
                    *ancestors = vec![20]
                }
            }
            16 => {
                if let SourceLocation::PresentationText { ancestors, .. } =
                    &mut f.segments[1].location
                {
                    *ancestors = vec![8, 8]
                }
            }
            17 => {
                if let SourceLocation::PresentationText { paragraph, .. } =
                    &mut f.segments[0].location
                {
                    *paragraph = 0
                }
            }
            18 => {
                if let SourceLocation::PresentationTableCell { row, .. } =
                    &mut f.segments[2].location
                {
                    *row = 0
                }
            }
            19 => {
                if let SourceLocation::PresentationTableCell { table, .. } =
                    &mut f.segments[2].location
                {
                    *table = 0
                }
            }
            20 => {
                if let SourceLocation::PresentationTableCell { role, .. } =
                    &mut f.segments[2].location
                {
                    *role = PresentationContentRole::SpeakerNotes
                }
            }
            21 => f.parser_identity = None,
            22 => {
                f.presentation_slides[0].notes_part =
                    Some(f.presentation_slides[1].package_part.clone())
            }
            _ => f.presentation_slides[0].presentation_ordinal = 0,
        }
        assert!(
            worker::validate_result(&r, &f, &b).is_err(),
            "attack {attack}"
        );
    }
    for format in [
        DocumentFormat::Office,
        DocumentFormat::Spreadsheet,
        DocumentFormat::PlainText,
        DocumentFormat::Pdf,
    ] {
        let mut other = r.clone();
        other.format_hint = format;
        assert!(worker::validate_result(&other, &good, &b).is_err());
    }
    for n in [1, 2, 3] {
        let mut b = b.clone();
        b.limits.max_segments = n;
        assert!(worker::validate_result(&r, &good, &b).is_err());
    }
    let mut f = good;
    f.segments.clear();
    f.presentation_slides.clear();
    f.parser_identity = None;
    f.state = ExtractionState::ParserFailed;
    f.failure = Some(ExtractionFailure::WorkerExited);
    f.statistics = ExtractionStatistics {
        input_bytes: 0,
        output_text_bytes: 0,
        segment_count: 0,
        elapsed_ms: 0,
    };
    assert!(worker::validate_result(&r, &f, &b).is_ok());
    f.parser_identity = Some("pptx-core/1".into());
    f.statistics.input_bytes = r.bytes.len() as u64;
    assert!(worker::validate_result(&r, &f, &b).is_err());
    f.parser_identity = None;
    f.statistics.input_bytes = 0;
    f.presentation_slides.push(PresentationSlideMetadata {
        id: PresentationSlideId(1),
        presentation_ordinal: 1,
        package_part: "ppt/s.xml".into(),
        notes_part: None,
    });
    assert!(worker::validate_result(&r, &f, &b).is_err());
}

#[test]
fn independent_metadata_rectangle_and_shape_consistency_limits() {
    let r = request();
    let b = ResourceBudget::default();
    let mut good = run(&r, &b);
    // Keep the exact metadata boundary above the shared budget's 1024-byte
    // minimum. The parent checks canonical identity syntax, not source fidelity.
    good.presentation_slides[1].package_part = format!("ppt/slides/{}.xml", "s".repeat(900));
    let metadata: u64 = good
        .presentation_slides
        .iter()
        .map(|s| {
            (std::mem::size_of::<PresentationSlideMetadata>()
                + s.package_part.len()
                + s.notes_part.as_ref().map_or(0, |n| n.len())) as u64
        })
        .sum::<u64>()
        + good
            .segments
            .iter()
            .map(|s| {
                let a = match &s.location {
                    SourceLocation::PresentationText { ancestors, .. }
                    | SourceLocation::PresentationTableCell { ancestors, .. } => ancestors.len(),
                    _ => 0,
                };
                (std::mem::size_of::<SourceLocation>() + a * 4) as u64
            })
            .sum::<u64>();
    let mut exact = b.clone();
    exact.limits.max_decoded_text_bytes = metadata;
    assert!(exact.validate().is_ok());
    assert!(worker::validate_result(&r, &good, &exact).is_ok());
    exact.limits.max_decoded_text_bytes -= 1;
    assert_eq!(
        worker::validate_result(&r, &good, &exact),
        Err(ExtractionFailure::ResourceLimitExceeded)
    );
    for attack in 0..6 {
        let mut f = good.clone();
        if attack < 3 {
            let mut repeated = f.segments[0].clone();
            if let SourceLocation::PresentationText {
                paragraph,
                title_kind,
                ancestors,
                ..
            } = &mut repeated.location
            {
                *paragraph = 2;
                if attack == 0 {
                    *title_kind = PresentationTitleKind::CenteredTitle;
                }
                if attack == 1 {
                    *ancestors = vec![9];
                }
            }
            f.segments.insert(if attack == 2 { 2 } else { 1 }, repeated);
        } else {
            let mut repeated = f.segments[2].clone();
            if let SourceLocation::PresentationTableCell {
                table,
                graphic_frame_id,
                paragraph,
                ..
            } = &mut repeated.location
            {
                *paragraph = 2;
                if attack == 3 {
                    *table = 2;
                }
                if attack == 4 {
                    *graphic_frame_id = 9;
                }
            }
            if attack == 5 {
                if let SourceLocation::PresentationText { shape_id, .. } =
                    &mut f.segments[3].location
                {
                    *shape_id = 0;
                }
            } else {
                f.segments.insert(3, repeated);
            }
        }
        f.statistics.segment_count = f.segments.len() as u32;
        f.statistics.output_text_bytes = f.segments.iter().map(|s| s.text.len() as u64).sum();
        assert!(worker::validate_result(&r, &f, &b).is_err(), "{attack}");
    }
    let mut f = good;
    if let SourceLocation::PresentationTableCell { row, cell, .. } = &mut f.segments[2].location {
        *row = 100;
        *cell = 100;
    }
    let mut limited = b;
    limited.limits.max_segments = 100;
    assert_eq!(
        worker::validate_result(&r, &f, &limited),
        Err(ExtractionFailure::ResourceLimitExceeded)
    );
}

#[test]
fn child_deadline_and_active_pipe_cancellation_are_supervised() {
    let r = request();
    let b = ResourceBudget::default();
    let mut child_budget = b.clone();
    child_budget.limits.parsing_duration = Duration::from_nanos(1);
    let mut w = SpawnedWorker::spawn_with_budget(executable(), &child_budget).unwrap();
    let out = w
        .send_request(&r, &b, &Cancellation::default(), Duration::from_secs(10))
        .unwrap();
    assert_eq!(out.state, ExtractionState::TimedOut);
    assert!(out.segments.is_empty() && out.presentation_slides.is_empty());
    for cancel in [false, true] {
        let c = Cancellation::default();
        let other = c.clone();
        let mut w = SpawnedWorker::spawn_synthetic_fixture(executable(), &b, "never-read").unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            if cancel {
                other.cancel();
            }
        });
        let started = Instant::now();
        assert_eq!(
            w.send_request(&r, &b, &c, Duration::from_millis(50)),
            Err(if cancel {
                ExtractionFailure::Cancelled
            } else {
                ExtractionFailure::TimedOut
            })
        );
        t.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}

#[test]
fn acceptance_parent_charges_unpublished_tables_implied_by_ordinals() {
    let r = request();
    let b = ResourceBudget::default();
    let mut forged = run(&r, &b);
    forged.presentation_slides.truncate(1);
    forged.presentation_slides[0].notes_part = None;
    forged.segments = vec![forged.segments[2].clone()];
    if let SourceLocation::PresentationTableCell { table, .. } = &mut forged.segments[0].location {
        *table = 3;
    }
    forged.statistics.segment_count = 1;
    forged.statistics.output_text_bytes = forged.segments[0].text.len() as u64;
    for (rmax, cmax, cap, allowed) in [
        (1, 1, 3, false),
        (1, 1, 4, true),
        (3, 1, 4, false),
        (3, 1, 5, true),
        (3, 2, 7, false),
        (3, 2, 8, true),
    ] {
        if let SourceLocation::PresentationTableCell { row, cell, .. } =
            &mut forged.segments[0].location
        {
            *row = rmax;
            *cell = cmax;
        }
        let mut limited = b.clone();
        limited.limits.max_segments = cap;
        assert_eq!(
            worker::validate_result(&r, &forged, &limited),
            if allowed {
                Ok(())
            } else {
                Err(ExtractionFailure::ResourceLimitExceeded)
            },
            "row={rmax}, cell={cmax}, cap={cap}"
        );
    }
}

#[test]
fn acceptance_actual_worker_rejects_long_cycles_without_partial_output() {
    let mut entries = parts();
    entries
        .iter_mut()
        .find(|(n, _)| n == "ppt/notes/_rels/n.xml.rels")
        .unwrap()
        .1 = fixtures::rels(&[
        ("slide", &format!("{R}/slide"), "../slides/s1.xml"),
        ("next", &format!("{R}/hyperlink"), "../slides/s3.xml"),
    ]);
    entries.push((
        "ppt/slides/_rels/s3.xml.rels".into(),
        fixtures::rels(&[("next", &format!("{R}/hyperlink"), "s1.xml")]),
    ));
    let mut r = request();
    r.bytes = fixtures::stored(&entries);
    let result = run(&r, &ResourceBudget::default());
    assert_eq!(result.state, ExtractionState::ParserFailed);
    assert!(result.segments.is_empty() && result.presentation_slides.is_empty());
    assert_eq!(result.statistics.segment_count, 0);
    assert_eq!(result.statistics.output_text_bytes, 0);
}

#[test]
fn acceptance_parent_charges_required_package_parts_and_relationships() {
    let r = request();
    let b = ResourceBudget::default();
    let good = run(&r, &b);
    let mut entries = b.clone();
    entries.limits.max_archive_entries = 9;
    let mut relationships = b;
    relationships.limits.max_relationships = 5;
    // Three controls + three ordinal-implied slides + slide-list relationships
    // + one notes part and its two relationship parts = ten entries.
    // Office root + three slide links + both notes links = six relationships.
    assert_eq!(
        [
            worker::validate_result(&r, &good, &entries),
            worker::validate_result(&r, &good, &relationships),
        ],
        [
            Err(ExtractionFailure::ResourceLimitExceeded),
            Err(ExtractionFailure::ResourceLimitExceeded)
        ]
    );
    entries.limits.max_archive_entries = 10;
    relationships.limits.max_relationships = 6;
    assert!(worker::validate_result(&r, &good, &entries).is_ok());
    assert!(worker::validate_result(&r, &good, &relationships).is_ok());
}
